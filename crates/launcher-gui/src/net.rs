//! HTTPS GETs in Rust (ureq with rustls and the Mozilla roots), so no system curl is needed,
//! set up as the launcher always was: user agent Aphelion-Launcher, 10 s to connect, a stalled
//! transfer given up after 30 s, redirects followed but never from https to http, and only a
//! 200 counts.

use crate::util::Progress;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Why a GET failed, and what the server answered (0: no answer at all).
#[derive(Debug)]
pub struct Failure {
    pub why: String,
    pub status: u32,
}

impl Failure {
    fn new(why: impl Into<String>, status: u32) -> Self {
        Self {
            why: why.into(),
            status,
        }
    }
}

// ring: rustls's other provider, aws-lc-rs, needs CMake and a C toolchain for every target.
#[allow(deprecated, reason = "ring has no post-quantum key exchange")]
fn agent(https: bool) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent("Aphelion-Launcher")
        .https_only(https)
        .max_redirects(10)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn get(url: &str, headers: &[&str]) -> Result<ureq::http::Response<ureq::Body>, Failure> {
    let low = url.to_ascii_lowercase();
    let https = low.starts_with("https://");
    if !https && !low.starts_with("http://") {
        return Err(Failure::new(
            if low.contains("://") {
                "only http(s) addresses".into()
            } else {
                format!("not a valid address: {url}")
            },
            0,
        ));
    }
    let mut req = agent(https).get(url);
    for h in headers {
        if let Some((k, v)) = h.split_once(':') {
            req = req.header(k.trim(), v.trim());
        }
    }
    let resp = req
        .call()
        .map_err(|_| Failure::new("no response from the server", 0))?;
    let status = u32::from(resp.status().as_u16());
    if status == 200 {
        Ok(resp)
    } else {
        Err(Failure::new(
            format!("the server answered {status}"),
            status,
        ))
    }
}

/// The body of a GET (an API answer: small).
pub fn get_text(url: &str, headers: &[&str]) -> Result<String, Failure> {
    get(url, headers)?
        .into_body()
        .read_to_string()
        .map_err(|_| Failure::new("the download broke off", 200))
}

/// A download into `to`, counted in `p` (its total: `size` when known). Removed on failure,
/// and a body shorter or longer than `size` (or, without it, the Content-Length) is a failure.
pub fn download(url: &str, to: &Path, size: u64, p: &Progress) -> Result<(), Failure> {
    if let Some(d) = to.parent() {
        let _ = fs::create_dir_all(d);
    }
    p.set(0, size);
    let resp = get(url, &[])?;
    let expected = if size > 0 {
        Some(size)
    } else {
        resp.headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok())
    };
    let result = (|| {
        let mut written = 0u64;
        let mut out = File::create(to)
            .map_err(|e| Failure::new(format!("couldn't write {}: {e}", to.display()), 200))?;
        let mut body = resp.into_body();
        let mut r = body.with_config().limit(u64::MAX).reader();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            if p.cancelled() {
                return Err(Failure::new("cancelled", 0));
            }
            let n = r
                .read(&mut buf)
                .map_err(|_| Failure::new("the download broke off", 200))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| Failure::new(format!("couldn't write {}: {e}", to.display()), 200))?;
            p.add(n as u64);
            written += n as u64;
        }
        out.flush()
            .map_err(|e| Failure::new(format!("couldn't write {}: {e}", to.display()), 200))?;
        match expected {
            Some(want) if want != written => Err(Failure::new("the download broke off", 200)),
            _ => Ok(()),
        }
    })();
    if result.is_err() {
        let _ = fs::remove_file(to);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_addresses_that_are_not_http() {
        assert_eq!(
            get_text("ftp://x/y", &[]).unwrap_err().why,
            "only http(s) addresses"
        );
        assert_eq!(
            get_text("example", &[]).unwrap_err().why,
            "not a valid address: example"
        );
    }
}
