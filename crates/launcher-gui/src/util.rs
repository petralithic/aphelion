//! Small helpers for the launcher: text, sizes and times, files and folders, SHA-256, and the
//! progress of a long job that the window reads while a worker thread does it.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

/// Up to `max` bytes of a file as text (lossy UTF-8, a UTF-8 BOM dropped); empty when it can't
/// be read.
pub fn read_text(p: &Path, max: usize) -> String {
    let Ok(f) = File::open(p) else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = f.take(max as u64).read_to_end(&mut buf);
    let bytes = buf.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&buf);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Writes beside `p`, flushes to disk, then renames over it: a crash never leaves half a file.
pub fn write_text_atomic(p: &Path, text: &str) -> bool {
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let ok = File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(text.as_bytes())?;
            f.sync_all()
        })
        .is_ok();
    if !ok {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    fs::rename(&tmp, p).is_ok()
}

/// Trims spaces and control characters at both ends (everything up to ' ').
pub fn trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

pub fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// A path as text, for the screens.
pub fn u8p(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// A path to show: from the home folder (`~`), and with the middle left out when it is long,
/// never the end, which says which folder it is.
pub fn short_path(p: &Path) -> String {
    const MOST: usize = 60;
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let s = home
        .as_deref()
        .and_then(|h| p.strip_prefix(h).ok())
        .map_or_else(
            || u8p(p),
            |rest| format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        );
    let n = s.chars().count();
    if n <= MOST {
        return s;
    }
    let head: String = s.chars().take(16).collect();
    let tail: String = s.chars().skip(n - (MOST - 17)).collect();
    // From a folder's start, if one is near.
    let cut = tail
        .find(std::path::MAIN_SEPARATOR)
        .filter(|i| *i < tail.len() / 2)
        .unwrap_or(0);
    format!("{head}…{}", &tail[cut..])
}

/// A file or folder name as text.
pub fn name_of(p: &Path) -> String {
    p.file_name()
        .map_or_default(|n| n.to_string_lossy().into_owned())
}

pub fn stem_of(p: &Path) -> String {
    p.file_stem()
        .map_or_default(|n| n.to_string_lossy().into_owned())
}

pub fn format_size(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{:.1} GB", b as f64 / 1_073_741_824.0)
    } else if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / 1_048_576.0)
    } else if b >= 1024 {
        format!("{:.0} KB", b as f64 / 1024.0)
    } else {
        format!("{b} bytes")
    }
}

/// Now, local time, as `20261024-071530` (file names).
pub fn stamp_now() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// A file's modification time, local, as `2026-10-24 07:15`; `?` when it can't be read.
pub fn file_date(p: &Path) -> String {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .map_or_else(|_| "?".to_string(), date_text)
}

/// A time, local, as `2026-10-24 07:15`.
pub fn date_text(t: std::time::SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(t)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// What `done` and `total` of a [`Progress`] count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Unit {
    Bytes = 0,
    Count = 1,
    /// Tenths of a percent (`aphelion build`'s overall progress).
    Permille = 2,
}

/// A long job's progress, written by its worker thread and read by the window each frame.
/// Every field is a display value or a stop request: nothing else is published through them,
/// so relaxed ordering is enough (the window reads a slightly old value at worst).
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    unit: AtomicU8,
    /// The work ahead runs at another speed, so what is done says nothing about the time left.
    uneven: AtomicBool,
    line: Mutex<String>,
}

impl Progress {
    pub fn set_line(&self, s: impl Into<String>) {
        if let Ok(mut l) = self.line.lock() {
            *l = s.into();
        }
    }

    pub fn line(&self) -> String {
        self.line.lock().map_or_default(|l| l.clone())
    }

    pub fn set_unit(&self, u: Unit) {
        self.unit.store(u as u8, Ordering::Relaxed);
    }

    pub fn unit(&self) -> Unit {
        match self.unit.load(Ordering::Relaxed) {
            1 => Unit::Count,
            2 => Unit::Permille,
            _ => Unit::Bytes,
        }
    }

    pub fn set_uneven(&self, on: bool) {
        self.uneven.store(on, Ordering::Relaxed);
    }

    pub fn uneven(&self) -> bool {
        self.uneven.load(Ordering::Relaxed)
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }

    pub fn set(&self, done: u64, total: u64) {
        self.done.store(done, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn get(&self) -> (u64, u64) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

/// The bytes of every file under `dir`.
pub fn tree_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                total += e.metadata().map_or(0, |m| m.len());
            }
        }
    }
    total
}

/// Copies `src`'s contents into `dst` (created), file by file, with their times, adding to
/// `p.done`. A folder that can't be read fails the copy rather than leaving a partial game or
/// update that looks complete.
pub fn copy_tree(src: &Path, dst: &Path, p: &Progress) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| format!("cannot create {}: {e}", dst.display()))?;
    let rd = fs::read_dir(src).map_err(|e| format!("reading {}: {e}", src.display()))?;
    let mut buf = vec![0u8; 4 << 20];
    for e in rd {
        if p.cancelled() {
            return Err("cancelled".into());
        }
        let e = e.map_err(|e| format!("reading {}: {e}", src.display()))?;
        let from = e.path();
        let to = dst.join(e.file_name());
        let t = e
            .file_type()
            .map_err(|e| format!("reading {}: {e}", from.display()))?;
        if t.is_dir() {
            copy_tree(&from, &to, p)?;
            continue;
        }
        if !(t.is_file() || t.is_symlink() && from.is_file()) {
            continue;
        }
        if let Ok(rel) = from.strip_prefix(src) {
            p.set_line(u8p(rel));
        }
        copy_file_counted(&from, &to, p, &mut buf)?;
    }
    Ok(())
}

fn copy_file_counted(from: &Path, to: &Path, p: &Progress, buf: &mut [u8]) -> Result<(), String> {
    let mut input = File::open(from).map_err(|_| format!("cannot read {}", from.display()))?;
    let meta = input
        .metadata()
        .map_err(|_| format!("cannot read {}", from.display()))?;
    let mut out = File::create(to).map_err(|_| format!("cannot write {}", to.display()))?;
    let fail = |cancel: bool| {
        let _ = fs::remove_file(to);
        if cancel {
            "cancelled".to_string()
        } else {
            format!("write failed (disk full?) at {}", to.display())
        }
    };
    loop {
        let n = match input.read(buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(fail(false)),
        };
        if out.write_all(&buf[..n]).is_err() {
            return Err(fail(false));
        }
        p.add(n as u64);
        if p.cancelled() {
            drop(out);
            return Err(fail(true));
        }
    }
    if let Ok(m) = meta.modified() {
        let _ = out.set_modified(m);
    }
    let _ = fs::set_permissions(to, meta.permissions());
    Ok(())
}

/// `p` with every link resolved, as `canonicalize` gives it but without the `\\?\` that Windows
/// puts in front: no program takes `\\?\C:\a/b`, and the game and the build join paths with `/`.
pub fn canonical(p: &Path) -> io::Result<PathBuf> {
    let full = p.canonicalize()?;
    Ok(if cfg!(windows) {
        full.to_str()
            .and_then(plain)
            .map_or_else(|| full.clone(), PathBuf::from)
    } else {
        full
    })
}

/// A `\\?\` path the ordinary way, when there is one.
fn plain(p: &str) -> Option<String> {
    if let Some(share) = p.strip_prefix(r"\\?\UNC\") {
        return (share.len() + 2 < 260).then(|| format!(r"\\{share}"));
    }
    p.strip_prefix(r"\\?\")
        .filter(|r| r.as_bytes().get(1) == Some(&b':') && r.len() < 260)
        .map(str::to_owned)
}

/// Removes a file, a whole folder, or a link (never what it leads to). True when it's gone (or
/// never was).
pub fn delete_tree(p: &Path) -> bool {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
        // A junction counts as a link, yet only remove_dir takes it.
        #[cfg(windows)]
        Ok(m) if std::os::windows::fs::FileTypeExt::is_symlink_dir(&m.file_type()) => {
            fs::remove_dir(p).is_ok()
        }
        Ok(m) if m.is_dir() => fs::remove_dir_all(p).is_ok(),
        Ok(_) => fs::remove_file(p).is_ok(),
    }
}

/// SHA-256 of a file, lowercase hex; empty when it can't be read or the job was cancelled.
pub fn sha256_file(p: &Path, prog: Option<&Progress>) -> String {
    let Ok(mut f) = File::open(p) else {
        return String::new();
    };
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                h.update(&buf[..n]);
                if let Some(pr) = prog {
                    pr.add(n as u64);
                    if pr.cancelled() {
                        return String::new();
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return String::new(),
        }
    }
    hex(&h.finalize())
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Copies a file, replacing what is there.
pub fn copy_over(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(d) = to.parent() {
        fs::create_dir_all(d)?;
    }
    fs::copy(from, to).map(|_| ())
}

/// Both paths name the same existing file or folder.
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations_read_as_before() {
        assert_eq!(format_size(512), "512 bytes");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(3 << 20), "3.0 MB");
        assert_eq!(format_size(25 << 30), "25.0 GB");
    }

    #[test]
    fn long_paths_keep_their_end() {
        let sep = std::path::MAIN_SEPARATOR;
        let long: PathBuf = std::iter::once("/media/games")
            .chain(std::iter::repeat_n("été folder", 12))
            .chain(["BCUS98124"])
            .collect();
        let s = short_path(&long);
        assert!(s.chars().count() <= 60 && s.contains('…'), "{s}");
        assert!(s.ends_with(&format!("{sep}BCUS98124")), "{s}");
        assert_eq!(short_path(Path::new("/a/b")), "/a/b");
    }

    #[test]
    fn windows_paths_lose_their_prefix() {
        assert_eq!(
            plain(r"\\?\C:\Games\Aphelion").unwrap(),
            r"C:\Games\Aphelion"
        );
        assert_eq!(plain(r"\\?\UNC\nas\games").unwrap(), r"\\nas\games");
        assert_eq!(plain(r"C:\Games"), None);
        // Only the long form reaches a path this long.
        assert_eq!(plain(&format!(r"\\?\C:\{}", "a".repeat(300))), None);
        assert_eq!(plain(&format!(r"\\?\UNC\nas\{}", "a".repeat(300))), None);
    }

    #[test]
    fn deleting_a_link_keeps_what_it_leads_to() {
        let d = std::env::temp_dir().join(format!("aph-folder-link-{}", std::process::id()));
        let game = d.join("R&C ^100% (été)");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("PARAM.SFO"), b"x").unwrap();
        // Twice: a build that is carried on links over the last one's links.
        for _ in 0..2 {
            crate::build_step::link(&game, &d.join("game")).unwrap();
            assert!(d.join("game").join("PARAM.SFO").is_file());
        }
        assert!(delete_tree(&d.join("game")));
        assert!(!d.join("game").exists() && game.join("PARAM.SFO").is_file());
        assert!(delete_tree(&d));
    }

    #[test]
    fn trim_takes_controls_too() {
        assert_eq!(trim("\t a b \r\n"), "a b");
        assert_eq!(trim(""), "");
    }
}
