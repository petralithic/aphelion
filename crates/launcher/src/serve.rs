//! `aphelion serve`: the web build's local server. It serves the player's own web build (what
//! `aphelion build --web` made on this computer) and, read-only, the player's own game data, to
//! a browser on this computer only: it listens on 127.0.0.1 and never on the network, and
//! nothing game-derived ever comes from anywhere else.
//!
//! - `/` and below: the web build's folder (`builds/web/latest`, or `--web DIR`).
//! - `/game/` and below: the game data folder from `aphelion.toml` (or `--game DIR`), read-only.
//!   Single byte ranges (`Range: bytes=A-B`) are answered with 206, which is how the game reads
//!   its disc files from a worker without loading them whole. `/game/.index` lists every file
//!   under it with its size, one `SIZE PATH` line each, for the page's file system.
//!
//! Every response carries `Cross-Origin-Opener-Policy: same-origin` and
//! `Cross-Origin-Embedder-Policy: require-corp`, the cross-origin isolation browsers require for
//! `SharedArrayBuffer`, which the game's threads need. Paths that leave either folder (`..`, or
//! a link pointing outside) are refused.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::home::Home;

const USAGE: &str = "\
aphelion serve [--port N] [--web DIR] [--game DIR]
  Serve your web build and, read-only, your game data to a browser on this computer
  (http://127.0.0.1:N/, default port 8642; only this computer can connect).
  --web DIR    the web build's folder (default: builds/web/latest in the data home)
  --game DIR   the game data folder (default: game_data in aphelion.toml)";

const DEFAULT_PORT: u16 = 8642;
/// Threads answering requests.
const WORKERS: usize = 8;

/// What to serve, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub port: u16,
    pub web: Option<PathBuf>,
    pub game: Option<PathBuf>,
}

/// Parses `serve`'s arguments; `Ok(None)` for `--help`.
pub fn parse(args: &[OsString]) -> Result<Option<Options>, String> {
    let mut opts = Options {
        port: DEFAULT_PORT,
        web: None,
        game: None,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let arg = arg.to_str().ok_or("arguments must be valid UTF-8")?;
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match arg {
            "--port" => {
                opts.port = value("--port")?
                    .to_str()
                    .and_then(|s| s.parse().ok())
                    .filter(|&p| p != 0)
                    .ok_or("--port needs a port number")?;
            }
            "--web" => opts.web = Some(value("--web")?.into()),
            "--game" => opts.game = Some(value("--game")?.into()),
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown option {other}\n{USAGE}")),
        }
    }
    Ok(Some(opts))
}

pub fn main(args: &[OsString]) -> io::Result<()> {
    let Some(opts) = parse(args).map_err(io::Error::other)? else {
        println!("{USAGE}");
        return Ok(());
    };
    let (web, game) = match (&opts.web, &opts.game) {
        (Some(w), Some(g)) => (w.clone(), g.clone()),
        _ => {
            let home = Home::load()?;
            (
                opts.web
                    .clone()
                    .unwrap_or_else(|| home.builds().join("web/latest")),
                opts.game.clone().unwrap_or(home.game_data),
            )
        }
    };
    let roots = std::sync::Arc::new(Roots::new(&web, &game)?.for_port(opts.port));
    let server = Server::http(("127.0.0.1", opts.port)).map_err(|e| {
        io::Error::other(format!("couldn't listen on 127.0.0.1:{}: {e}", opts.port))
    })?;
    println!(
        "Serving {} and your game data ({}, read-only) at http://127.0.0.1:{}/ (this computer only). Ctrl-C stops it.",
        roots.web.display(),
        roots.game.display(),
        opts.port
    );
    // The game's workers read disc files in parallel: answer on several threads, so one
    // long read doesn't hold up the rest.
    let server = std::sync::Arc::new(server);
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (server, roots) = (server.clone(), roots.clone());
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    let reply = roots.answer(&request);
                    if let Err(e) = request.respond(reply) {
                        eprintln!("aphelion serve: {e}");
                    }
                }
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    Ok(())
}

/// The two folders, resolved.
pub struct Roots {
    web: PathBuf,
    game: PathBuf,
    /// The `Host` values a request may carry: `127.0.0.1:PORT` and `localhost:PORT`.
    hosts: Vec<String>,
}

/// A response with a file (or part of one) or a short text.
type Reply = Response<Box<dyn Read + Send>>;

impl Roots {
    pub fn new(web: &Path, game: &Path) -> io::Result<Self> {
        let resolve = |p: &Path, what: &str| {
            fs::canonicalize(p).map_err(|e| {
                io::Error::other(format!(
                    "the {what} folder {} isn't there ({e})",
                    p.display()
                ))
            })
        };
        Ok(Self {
            web: resolve(web, "web build")?,
            game: resolve(game, "game data")?,
            hosts: Self::hosts(DEFAULT_PORT),
        })
    }

    /// The same folders, answering for `port`.
    #[must_use]
    pub fn for_port(self, port: u16) -> Self {
        Self {
            hosts: Self::hosts(port),
            ..self
        }
    }

    fn hosts(port: u16) -> Vec<String> {
        let mut h = vec![format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        if port == 80 {
            // Browsers leave the default port out.
            h.extend(["127.0.0.1".into(), "localhost".into()]);
        }
        h
    }

    /// Whether the request names this server as its host. A page on another site can make the
    /// browser send requests here through DNS rebinding (its own name, re-pointed at
    /// 127.0.0.1), and those carry that site's name: refusing them keeps the game data to the
    /// pages this server serves.
    fn host_ok(&self, req: &Request) -> bool {
        req.headers()
            .iter()
            .find(|h| h.field.equiv("Host"))
            .is_some_and(|h| {
                let v = h.value.as_str().trim();
                self.hosts.iter().any(|ok| ok.eq_ignore_ascii_case(v))
            })
    }

    fn answer(&self, req: &Request) -> Reply {
        if !self.host_ok(req) {
            return text(
                403,
                "this server only answers http://127.0.0.1 and http://localhost",
            );
        }
        if !matches!(req.method(), Method::Get | Method::Head) {
            return text(405, "only GET and HEAD");
        }
        let url = req.url().split(['?', '#']).next().unwrap_or("/");
        let Some(path) = decode(url) else {
            return text(400, "bad path");
        };
        let range = req
            .headers()
            .iter()
            .find(|h| h.field.equiv("Range"))
            .map(|h| h.value.as_str().to_owned());
        let head = *req.method() == Method::Head;
        if path == "/game/.index" {
            return match index(&self.game) {
                Ok(list) => isolated(Response::from_data(list.into_bytes()).boxed())
                    .with_header(header("Content-Type", "text/plain; charset=utf-8")),
                Err(e) => text(500, &format!("couldn't list the game data: {e}")),
            };
        }
        let (root, rest) = match path.strip_prefix("/game/") {
            Some(rest) => (&self.game, rest),
            None => (&self.web, path.trim_start_matches('/')),
        };
        let rest = if rest.is_empty() || rest.ends_with('/') {
            format!("{rest}index.html")
        } else {
            rest.to_owned()
        };
        match resolve(root, &rest) {
            Some(file) => serve_file(&file, range.as_deref(), head),
            None => text(404, "not found"),
        }
    }
}

/// `rel` under `root`, if it names a file that is really inside `root` (links included).
fn resolve(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    let full = fs::canonicalize(root.join(rel)).ok()?;
    (full.starts_with(root) && full.is_file()).then_some(full)
}

/// Percent-decodes a URL path; `None` if it isn't valid UTF-8 or holds a NUL.
fn decode(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = path.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.contains('\0'))
}

/// A single `bytes=A-B`, `bytes=A-` or `bytes=-N` range of a `len`-byte file, as (start, end
/// exclusive); `None` when it can't be satisfied or isn't one range.
fn byte_range(spec: &str, len: u64) -> Option<(u64, u64)> {
    let spec = spec.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (start, end) = match (a.trim(), b.trim()) {
        ("", n) => {
            let n: u64 = n.parse().ok()?;
            (len.checked_sub(n.min(len))?, len)
        }
        (a, "") => (a.parse().ok()?, len),
        (a, b) => (
            a.parse().ok()?,
            b.parse::<u64>().ok()?.saturating_add(1).min(len),
        ),
    };
    (start < end).then_some((start, end))
}

fn serve_file(path: &Path, range: Option<&str>, head: bool) -> Reply {
    let Ok(mut file) = fs::File::open(path) else {
        return text(404, "not found");
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let kind = header("Content-Type", content_type(path));
    let ranges = header("Accept-Ranges", "bytes");
    let Some(spec) = range else {
        let body: Box<dyn Read + Send> = if head {
            Box::new(io::empty())
        } else {
            Box::new(file)
        };
        return isolated(Response::new(
            StatusCode(200),
            Vec::new(),
            body,
            usize::try_from(len).ok(),
            None,
        ))
        .with_header(kind)
        .with_header(ranges);
    };
    let Some((start, end)) = byte_range(spec, len) else {
        return text(416, "range not satisfiable")
            .with_header(header("Content-Range", &format!("bytes */{len}")));
    };
    if file.seek(SeekFrom::Start(start)).is_err() {
        return text(500, "couldn't read the file");
    }
    let body: Box<dyn Read + Send> = if head {
        Box::new(io::empty())
    } else {
        Box::new(file.take(end - start))
    };
    isolated(Response::new(
        StatusCode(206),
        Vec::new(),
        body,
        usize::try_from(end - start).ok(),
        None,
    ))
    .with_header(kind)
    .with_header(ranges)
    .with_header(header(
        "Content-Range",
        &format!("bytes {start}-{}/{len}", end - 1),
    ))
}

/// Every file under `root`, `SIZE PATH` per line (paths relative, `/`-separated), sorted. Links
/// are followed as [`resolve`] follows them: listed when they lead to a file or folder inside
/// `root`, left out when they lead outside (or nowhere), and each folder entered through a link
/// once, so a link loop ends. A real folder is always listed under its own name.
fn index(root: &Path) -> io::Result<String> {
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    seen.insert(root.to_path_buf());
    // (the folder's path as listed, under root; its real path)
    let mut dirs = vec![(PathBuf::new(), root.to_path_buf())];
    while let Some((listed, real)) = dirs.pop() {
        for entry in fs::read_dir(&real)? {
            let entry = entry?;
            let name = listed.join(entry.file_name());
            let ty = entry.file_type()?;
            let target = if ty.is_symlink() {
                match fs::canonicalize(entry.path()) {
                    Ok(t) if t.starts_with(root) => t,
                    _ => continue,
                }
            } else {
                entry.path()
            };
            let meta = fs::metadata(&target)?;
            if meta.is_dir() {
                // Only links can loop: each folder is entered through a link once. A real
                // folder is always walked, or a link to it read first would hide its own name.
                if !ty.is_symlink() || seen.insert(target.clone()) {
                    dirs.push((name, target));
                }
            } else if meta.is_file() {
                let rel: Vec<_> = name
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect();
                files.push((rel.join("/"), meta.len()));
            }
        }
    }
    files.sort();
    let mut out = String::new();
    for (path, len) in files {
        let _ = writeln!(out, "{len} {path}");
    }
    Ok(out)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "css" => "text/css; charset=utf-8",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("ASCII header")
}

/// Adds the cross-origin isolation headers (and no caching: builds change under the same
/// names).
fn isolated(r: Reply) -> Reply {
    r.with_header(header("Cross-Origin-Opener-Policy", "same-origin"))
        .with_header(header("Cross-Origin-Embedder-Policy", "require-corp"))
        .with_header(header("Cross-Origin-Resource-Policy", "same-origin"))
        .with_header(header("Cache-Control", "no-cache"))
}

fn text(code: u16, msg: &str) -> Reply {
    isolated(Response::from_string(msg).with_status_code(code).boxed())
        .with_header(header("Content-Type", "text/plain; charset=utf-8"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(byte_range("bytes=0-9", 100), Some((0, 10)));
        assert_eq!(byte_range("bytes=90-", 100), Some((90, 100)));
        assert_eq!(byte_range("bytes=-10", 100), Some((90, 100)));
        assert_eq!(byte_range("bytes=95-200", 100), Some((95, 100)));
        assert_eq!(byte_range("bytes=100-", 100), None);
        assert_eq!(byte_range("bytes=0-1,4-5", 100), None);
        assert_eq!(byte_range("items=0-1", 100), None);
        assert_eq!(byte_range("bytes=-0", 100), None);
    }

    #[test]
    fn decoding() {
        assert_eq!(decode("/game/a%20b").as_deref(), Some("/game/a b"));
        assert_eq!(decode("/a%2"), None);
        assert_eq!(decode("/a%00"), None);
    }

    #[test]
    fn paths_stay_inside_their_folder() {
        let dir = std::env::temp_dir().join(format!("aph-serve-test-{}", std::process::id()));
        let root = dir.join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/f.bin"), b"0123456789").unwrap();
        fs::write(dir.join("outside"), b"x").unwrap();
        let root = fs::canonicalize(&root).unwrap();
        assert!(resolve(&root, "sub/f.bin").is_some());
        assert!(resolve(&root, "../outside").is_none());
        assert!(resolve(&root, "/etc/hosts").is_none());
        assert!(resolve(&root, "sub").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.join("outside"), root.join("link")).unwrap();
            assert!(resolve(&root, "link").is_none());
            // Links inside the folder are listed, as resolve serves them; a loop ends.
            std::os::unix::fs::symlink(root.join("sub/f.bin"), root.join("inlink")).unwrap();
            std::os::unix::fs::symlink(&root, root.join("sub/loop")).unwrap();
            assert!(resolve(&root, "inlink").is_some());
            assert_eq!(index(&root).unwrap(), "10 inlink\n10 sub/f.bin\n");
            fs::remove_file(root.join("inlink")).unwrap();
            fs::remove_file(root.join("sub/loop")).unwrap();
            // A link to a folder doesn't take the place of the folder itself, whichever the
            // directory lists first.
            for link in ["a", "z"] {
                std::os::unix::fs::symlink(root.join("sub"), root.join(link)).unwrap();
                let listed = index(&root).unwrap();
                assert!(listed.contains("10 sub/f.bin\n"), "{listed}");
                assert!(listed.contains(&format!("10 {link}/f.bin\n")), "{listed}");
                fs::remove_file(root.join(link)).unwrap();
            }
        }
        assert_eq!(index(&root).unwrap(), "10 sub/f.bin\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_default_port_may_be_left_out() {
        assert!(Roots::hosts(80).iter().any(|h| h == "localhost"));
        assert!(!Roots::hosts(8000).iter().any(|h| h == "localhost"));
    }

    #[test]
    fn options() {
        let args: Vec<OsString> = ["--port", "9000", "--web", "w", "--game", "g"]
            .iter()
            .map(Into::into)
            .collect();
        assert_eq!(
            parse(&args).unwrap(),
            Some(Options {
                port: 9000,
                web: Some("w".into()),
                game: Some("g".into())
            })
        );
        assert!(parse(&["--port".into(), "0".into()]).is_err());
        assert_eq!(parse(&["--help".into()]).unwrap(), None);
    }
}
