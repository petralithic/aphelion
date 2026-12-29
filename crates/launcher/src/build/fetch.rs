//! Downloading and unpacking the pinned toolchain archives in Rust, so no system curl or tar
//! is needed (Windows before 10 1803 has neither, and neither does Wine): HTTPS through ureq
//! with rustls and the Mozilla roots, a `.part` file that resumes with a Range request, and
//! zip, tar.gz and tar.xz unpacked by the zip, tar, flate2 and lzma-rust2 crates.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

// ring, as the rest of the launcher's TLS (iroh) already uses: rustls's other provider,
// aws-lc-rs, needs CMake and a C toolchain for every target. Post-quantum key exchange matters
// little for fetching public archives whose SHA-256 is pinned.
#[allow(
    deprecated,
    reason = "ring has no post-quantum key exchange; see above"
)]
fn agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(30)))
        // A stalled transfer, not a slow one: the archives run to hundreds of MB.
        .timeout_per_read(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// Fetches `url` into `part`, continuing a partial file where it stopped (as `curl -C -`).
/// A server that ignores the range sends the whole file, which then starts `part` over.
pub fn download(url: &str, part: &Path) -> io::Result<()> {
    let have = fs::metadata(part).map_or(0, |m| m.len());
    let mut req = agent().get(url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let resp = req.call().map_err(io::Error::other)?;
    let status = resp.status().as_u16();
    let mut out = match status {
        206 => OpenOptions::new().append(true).open(part)?,
        // The range starts at the end: the file is already whole.
        416 if have > 0 => return Ok(()),
        200 => File::create(part)?,
        _ => return Err(io::Error::other(format!("HTTP {status} from {url}"))),
    };
    let mut body = resp.into_body();
    let mut w = BufWriter::with_capacity(1 << 20, &mut out);
    io::copy(&mut body.with_config().limit(u64::MAX).reader(), &mut w)?;
    w.flush()?;
    drop(w);
    out.sync_all()
}

/// Unpacks `archive` (`.zip`, `.tar`, `.tar.gz` or `.tgz`, `.tar.xz`) into `dest`, keeping Unix
/// permission bits and links.
pub fn unpack(archive: &Path, dest: &Path) -> io::Result<()> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let file = BufReader::with_capacity(1 << 20, File::open(archive)?);
    if name.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(file).map_err(io::Error::other)?;
        return zip.extract(dest).map_err(io::Error::other);
    }
    let reader: Box<dyn io::Read> = if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        Box::new(flate2::read::GzDecoder::new(file))
    } else if name.ends_with(".tar.xz") {
        Box::new(lzma_rust2::XzReader::new(file, true))
    } else if name.ends_with(".tar") {
        Box::new(file)
    } else {
        return Err(io::Error::other(format!(
            "{} is not a zip, tar, tar.gz or tar.xz archive",
            archive.display()
        )));
    };
    let mut tar = tar::Archive::new(reader);
    tar.set_preserve_permissions(true);
    tar.set_overwrite(true);
    tar.unpack(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aph-fetch-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn unpacks_tar_and_zip_with_their_folders() {
        let d = scratch("unpack");
        // tar.gz with an executable in a folder.
        let tgz = d.join("t.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(
                File::create(&tgz).unwrap(),
                flate2::Compression::fast(),
            );
            let mut b = tar::Builder::new(gz);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o755);
            h.set_cksum();
            b.append_data(&mut h, "top/bin/tool", &b"abc"[..]).unwrap();
            b.into_inner().unwrap().finish().unwrap();
        }
        unpack(&tgz, &d.join("a")).unwrap();
        let tool = d.join("a/top/bin/tool");
        assert_eq!(fs::read(&tool).unwrap(), b"abc");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&tool).unwrap().permissions().mode() & 0o111,
                0o111
            );
        }
        // A plain tar, as MoltenVK's.
        let tar = d.join("t.tar");
        let mut plain = Vec::new();
        io::Read::read_to_end(
            &mut flate2::read::GzDecoder::new(File::open(&tgz).unwrap()),
            &mut plain,
        )
        .unwrap();
        fs::write(&tar, plain).unwrap();
        unpack(&tar, &d.join("p")).unwrap();
        assert_eq!(fs::read(d.join("p/top/bin/tool")).unwrap(), b"abc");
        // zip.
        let z = d.join("t.zip");
        {
            let mut w = zip::ZipWriter::new(File::create(&z).unwrap());
            w.start_file("dir/x.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"MZ").unwrap();
            w.finish().unwrap();
        }
        unpack(&z, &d.join("b")).unwrap();
        assert_eq!(fs::read(d.join("b/dir/x.exe")).unwrap(), b"MZ");
        assert!(unpack(&d.join("t.rar"), &d.join("c")).is_err());
        fs::remove_dir_all(&d).unwrap();
    }
}

/// Live: fetches the pinned Ninja zip, cuts it short, resumes it, and unpacks it
/// (`cargo test -p aphelion-launcher -- --ignored fetch`).
#[cfg(test)]
#[test]
#[ignore = "downloads from GitHub"]
fn fetch_resumes_and_unpacks_a_pinned_archive() {
    use sha2::{Digest, Sha256};
    let a = super::toolchain::archives("windows", "x86_64")[2]
        .take()
        .unwrap();
    let d = std::env::temp_dir().join(format!("aph-fetch-live-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    let part = d.join("ninja-win.zip");
    download(a.url, &part).unwrap();
    let f = OpenOptions::new().write(true).open(&part).unwrap();
    f.set_len(a.bytes / 2).unwrap();
    drop(f);
    download(a.url, &part).unwrap();
    let sum = Sha256::digest(fs::read(&part).unwrap());
    let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, a.sha256);
    download(a.url, &part).unwrap(); // already whole: 416, kept
    assert_eq!(fs::metadata(&part).unwrap().len(), a.bytes);
    unpack(&part, &d.join("out")).unwrap();
    assert!(d.join("out").join(a.exe).is_file());
    fs::remove_dir_all(&d).unwrap();
}
