//! Zips the launcher reads and writes itself (save backups and exports, mods, releases), with
//! no outside program. Names use '/'; one that could leave the folder (`..`, a drive, a leading
//! `/`) refuses the whole zip. Every entry's size and CRC-32 are checked as it is read.

use crate::util::Progress;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    index: usize,
}

/// An open zip. Opening reads its whole list of files, so one is opened for all of them.
pub type Archive = ZipArchive<BufReader<File>>;

pub fn open(zip: &Path) -> Result<Archive, String> {
    let f = File::open(zip).map_err(|e| format!("cannot open {}: {e}", zip.display()))?;
    ZipArchive::new(BufReader::new(f)).map_err(|e| format!("not a zip ({e})"))
}

fn safe(name: &str) -> bool {
    let n = name.replace('\\', "/");
    !n.starts_with('/')
        && !n.contains(':')
        && Path::new(&n)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

pub fn list(a: &mut Archive) -> Result<Vec<Entry>, String> {
    let mut out = Vec::with_capacity(a.len());
    for i in 0..a.len() {
        let e = a.by_index_raw(i).map_err(|e| format!("entry {i}: {e}"))?;
        let name = e
            .name()
            .map_err(|err| format!("entry {i}: {err}"))?
            .replace('\\', "/");
        if !safe(&name) {
            return Err(format!("it names a file outside its folder ({name})"));
        }
        out.push(Entry {
            is_dir: e.is_dir(),
            size: e.size(),
            name,
            index: i,
        });
    }
    Ok(out)
}

fn copy_counted(from: &mut impl Read, to: &mut impl Write, p: Option<&Progress>) -> io::Result<()> {
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n])?;
        if let Some(p) = p {
            p.add(n as u64);
            if p.cancelled() {
                return Err(io::Error::other("cancelled"));
            }
        }
    }
}

/// Writes one entry to `rel` in `dir` (its folders made), adding to `p.done`. "cancelled" when
/// stopped.
pub fn unpack_entry(
    a: &mut Archive,
    e: &Entry,
    dir: &Path,
    rel: &str,
    p: Option<&Progress>,
) -> Result<(), String> {
    let to = &dir.join(rel);
    no_link_above(dir, rel)?;
    let mut f = a
        .by_index(e.index)
        .map_err(|err| format!("{}: {err}", e.name))?;
    if let Some(d) = to.parent() {
        fs::create_dir_all(d).map_err(|err| format!("cannot create {}: {err}", d.display()))?;
    }
    #[cfg(unix)]
    if f.is_symlink() {
        // A release's libraries name each other by links (libX.dylib -> libX.1.dylib).
        let mut target = String::new();
        f.read_to_string(&mut target)
            .map_err(|err| format!("{}: {err}", e.name))?;
        return link_inside(&e.name, &target, to);
    }
    let mut out =
        File::create(to).map_err(|err| format!("cannot write {}: {err}", to.display()))?;
    copy_counted(&mut f, &mut out, p).map_err(|err| {
        let _ = fs::remove_file(to);
        if err.to_string() == "cancelled" {
            "cancelled".to_string()
        } else {
            format!("{}: {err}", e.name)
        }
    })?;
    #[cfg(unix)]
    if let Some(mode) = f.unix_mode() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(to, fs::Permissions::from_mode(mode & 0o777));
    }
    Ok(())
}

/// Refuses an entry whose folder is really a link an earlier entry made: it would be written
/// wherever that leads.
fn no_link_above(dir: &Path, rel: &str) -> Result<(), String> {
    let mut at = dir.to_path_buf();
    let mut parts = Path::new(rel).components().peekable();
    while let Some(part) = parts.next()
        && parts.peek().is_some()
    {
        at.push(part);
        if fs::symlink_metadata(&at).is_ok_and(|m| m.is_symlink()) {
            return Err(format!("{rel} is inside a link"));
        }
    }
    Ok(())
}

/// A link from entry `name` to `target`, refused when it points out of the zip's own folder. The
/// system follows links on the way, so what comes after one can't be counted: `..` only leads.
#[cfg(unix)]
fn link_inside(name: &str, target: &str, to: &Path) -> Result<(), String> {
    let mut depth = name.split('/').count() as i32 - 2; // below the top folder
    let mut named = false;
    let inside = !target.starts_with('/')
        && target.split('/').all(|part| {
            match part {
                ".." if named => return false,
                ".." => depth -= 1,
                "" | "." => {}
                _ => named = true,
            }
            depth >= 0
        });
    if !inside {
        return Err(format!("{name} links outside its folder"));
    }
    let _ = fs::remove_file(to);
    std::os::unix::fs::symlink(target, to).map_err(|err| format!("{name}: {err}"))
}

/// The parts of a release's .tar.gz that `wanted` takes, unpacked into `to_dir` without the
/// folder they are packed in.
pub fn untar(
    tgz: &Path,
    to_dir: &Path,
    wanted: impl Fn(&str) -> bool,
    p: &Progress,
) -> Result<(), String> {
    let fail = |e: io::Error| format!("{}: {e}", tgz.display());
    let f = io::BufReader::with_capacity(1 << 20, File::open(tgz).map_err(fail)?);
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    for e in tar.entries().map_err(fail)? {
        let mut e = e.map_err(fail)?;
        if p.cancelled() {
            return Err("cancelled".into());
        }
        let name = e.path().map_err(fail)?.to_string_lossy().into_owned();
        if !safe(&name) {
            return Err(format!("it names a file outside its folder ({name})"));
        }
        let Some((_, rel)) = name.split_once('/') else {
            continue;
        };
        let kind = e.header().entry_type();
        if !wanted(rel) || kind.is_dir() {
            continue;
        }
        let to = to_dir.join(rel);
        no_link_above(to_dir, rel)?;
        if let Some(d) = to.parent() {
            fs::create_dir_all(d).map_err(fail)?;
        }
        #[cfg(unix)]
        if kind.is_symlink() {
            let target = e.link_name().map_err(fail)?.unwrap_or_default();
            link_inside(&name, &target.to_string_lossy(), &to)?;
            continue;
        }
        if !kind.is_file() {
            return Err(format!("{name} is neither a file nor a folder"));
        }
        e.unpack(&to).map_err(fail)?;
    }
    Ok(())
}

/// Every entry into `to_dir`.
pub fn extract(zip: &Path, to_dir: &Path) -> Result<(), String> {
    let mut a = open(zip)?;
    let entries = list(&mut a)?;
    fs::create_dir_all(to_dir).map_err(|e| format!("cannot create {}: {e}", to_dir.display()))?;
    for e in &entries {
        if e.is_dir {
            let dst = to_dir.join(&e.name);
            no_link_above(to_dir, &e.name)?;
            fs::create_dir_all(&dst)
                .map_err(|err| format!("cannot create {}: {err}", dst.display()))?;
        } else {
            unpack_entry(&mut a, e, to_dir, &e.name, None)?;
        }
    }
    Ok(())
}

fn walk(dir: &Path, rel: &Path, out: &mut Vec<(PathBuf, String, bool)>) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for e in entries {
        let r = rel.join(e.file_name());
        let name = r.to_string_lossy().replace('\\', "/");
        if e.file_type()?.is_dir() {
            out.push((e.path(), format!("{name}/"), true));
            walk(&e.path(), &r, out)?;
        } else {
            out.push((e.path(), name, false));
        }
    }
    Ok(())
}

/// A zip of `from_dir`'s contents (not the folder itself), replacing `zip`.
pub fn create(from_dir: &Path, zip: &Path) -> Result<(), String> {
    let fail = |e: &dyn std::fmt::Display| {
        let _ = fs::remove_file(zip);
        format!("making the zip failed ({e})")
    };
    if let Some(d) = zip.parent() {
        let _ = fs::create_dir_all(d);
    }
    let _ = fs::remove_file(zip);
    let mut items = Vec::new();
    walk(from_dir, Path::new(""), &mut items).map_err(|e| fail(&e))?;
    let f = File::create(zip).map_err(|e| fail(&e))?;
    let mut w = ZipWriter::new(f);
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    for (path, name, is_dir) in items {
        if is_dir {
            w.add_directory(name, opts).map_err(|e| fail(&e))?;
        } else {
            w.start_file(name, opts).map_err(|e| fail(&e))?;
            let mut src = File::open(&path).map_err(|e| fail(&e))?;
            copy_counted(&mut src, &mut w, None).map_err(|e| fail(&e))?;
        }
    }
    w.finish().map_err(|e| fail(&e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_names_that_leave_the_folder() {
        assert!(safe("a/b.txt") && safe("./a"));
        assert!(!safe("../a") && !safe("/etc/x") && !safe("C:/x") && !safe("a\\..\\..\\b"));
    }

    #[cfg(unix)]
    #[test]
    fn links_stay_in_their_folder() {
        let t = std::env::temp_dir().join(format!("aph-link-{}", std::process::id()));
        fs::create_dir_all(&t).unwrap();
        let to = t.join("l");
        assert!(link_inside("kit/lib/l", "l.1", &to).is_ok());
        assert_eq!(fs::read_link(&to).unwrap(), Path::new("l.1"));
        assert!(link_inside("kit/lib/l", "../share/x", &to).is_ok());
        assert!(link_inside("kit/lib/l", "../../data/x", &to).is_err());
        assert!(link_inside("kit/lib/l", "/etc/passwd", &to).is_err());
        // `up` may be a link itself.
        assert!(link_inside("T/kit/out", "a/b/up/../../..", &to).is_err());
        fs::remove_dir_all(&t).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_written_through_a_link() {
        let t = std::env::temp_dir().join(format!("aph-link-in-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        let tgz = t.join("r.tar.gz");
        let gz =
            flate2::write::GzEncoder::new(File::create(&tgz).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        b.append_link(&mut h, "Aphelion-1/kit/out", "..").unwrap();
        let mut h = tar::Header::new_gnu();
        h.set_size(3);
        h.set_mode(0o644);
        b.append_data(&mut h, "Aphelion-1/kit/out/data/settings.txt", &b"abc"[..])
            .unwrap();
        b.into_inner().unwrap().finish().unwrap();
        let e = untar(&tgz, &t.join("new"), |_| true, &Progress::default()).unwrap_err();
        assert!(e.contains("inside a link"), "{e}");
        assert!(!t.join("new/data").exists());
        // The same for a zip.
        let zip = t.join("r.zip");
        let mut w = ZipWriter::new(File::create(&zip).unwrap());
        w.add_symlink("T/a/out", "..", SimpleFileOptions::default())
            .unwrap_or_else(|e| panic!("{e}"));
        w.start_file("T/a/out/a.txt", SimpleFileOptions::default())
            .unwrap();
        w.finish().unwrap();
        let e = extract(&zip, &t.join("z")).unwrap_err();
        assert!(e.contains("inside a link"), "{e}");
        assert!(!t.join("z/T/a.txt").exists());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_linux_release_unpacks_only_its_parts() {
        let t = std::env::temp_dir().join(format!("aph-tgz-{}", std::process::id()));
        fs::create_dir_all(&t).unwrap();
        let tgz = t.join("r.tar.gz");
        let gz =
            flate2::write::GzEncoder::new(File::create(&tgz).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for name in ["aphelion", "kit/bin/tool", "data/settings.txt"] {
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o755);
            b.append_data(&mut h, format!("Aphelion-1/{name}"), &b"abc"[..])
                .unwrap();
        }
        b.into_inner().unwrap().finish().unwrap();
        let p = Progress::default();
        untar(&tgz, &t.join("new"), |n| !n.starts_with("data/"), &p).unwrap();
        assert_eq!(fs::read(t.join("new/kit/bin/tool")).unwrap(), b"abc");
        assert!(!t.join("new/data").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(t.join("new/aphelion")).unwrap().permissions();
            assert_eq!(mode.mode() & 0o111, 0o111);
        }
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn round_trips_a_folder() {
        let t = std::env::temp_dir().join(format!("aph-zip-test-{}", std::process::id()));
        let src = t.join("src");
        fs::create_dir_all(src.join("BCUS98124_SAVE_0")).unwrap();
        fs::write(src.join("BCUS98124_SAVE_0/GAME.SAV"), b"save").unwrap();
        create(&src, &t.join("a.zip")).unwrap();
        let names: Vec<_> = list(&mut open(&t.join("a.zip")).unwrap())
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["BCUS98124_SAVE_0/", "BCUS98124_SAVE_0/GAME.SAV"]);
        extract(&t.join("a.zip"), &t.join("out")).unwrap();
        assert_eq!(
            fs::read(t.join("out/BCUS98124_SAVE_0/GAME.SAV")).unwrap(),
            b"save"
        );
        fs::remove_dir_all(&t).unwrap();
    }
}
