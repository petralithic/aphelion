//! Folder copies for profiles and builds: files (APFS clones through `fs::copy`), symlinks as
//! links and folders, with permissions and modification times kept, then checked byte for byte.

use crate::os::{mode, set_mode, symlink};
use std::fs;
use std::io::{self, Read};
use std::path::Path;

/// A file's SHA-256 as lowercase hex.
pub fn sha256(path: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        match file.read(&mut buf)? {
            0 => break,
            n => hasher.update(&buf[..n]),
        }
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Copies `source` to `dest`, which must not exist.
pub fn copy(source: &Path, dest: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if !meta.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a folder",
            source.display()
        )));
    }
    fs::create_dir(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = dest.join(entry.file_name());
        if kind.is_symlink() {
            symlink(&fs::read_link(entry.path())?, &target)?;
        } else if kind.is_dir() {
            copy(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &target)?;
            crate::os::set_modified(&target, entry.metadata()?.modified()?)?;
        } else {
            return Err(io::Error::other(format!(
                "{} is not a file, folder or symlink",
                entry.path().display()
            )));
        }
    }
    set_mode(dest, mode(&meta))?;
    // Creating children changed the folder's modification time.
    crate::os::set_modified(dest, meta.modified()?)
}

/// Totals of a verified tree.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Verified {
    pub files: u64,
    pub bytes: u64,
    pub links: u64,
}

/// Checks `copy` holds exactly what `original` does: the same names, kinds, file bytes,
/// permissions and symlink targets.
pub fn verify(original: &Path, copy: &Path) -> io::Result<Verified> {
    let mut total = Verified::default();
    verify_into(original, copy, &mut total)?;
    Ok(total)
}

fn differs(what: &str, path: &Path) -> io::Error {
    io::Error::other(format!("copy differs ({what}): {}", path.display()))
}

fn verify_into(a: &Path, b: &Path, total: &mut Verified) -> io::Result<()> {
    let mut names_a: Vec<_> = fs::read_dir(a)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<_>>()?;
    let mut names_b: Vec<_> = fs::read_dir(b)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<_>>()?;
    names_a.sort();
    names_b.sort();
    if names_a != names_b {
        return Err(differs("entries", b));
    }
    for name in names_a {
        let (pa, pb) = (a.join(&name), b.join(&name));
        let (ma, mb) = (fs::symlink_metadata(&pa)?, fs::symlink_metadata(&pb)?);
        if ma.file_type() != mb.file_type() {
            return Err(differs("kind", &pb));
        }
        if ma.is_symlink() {
            if fs::read_link(&pa)? != fs::read_link(&pb)? {
                return Err(differs("link target", &pb));
            }
            total.links += 1;
            continue;
        }
        if mode(&ma) != mode(&mb) {
            return Err(differs("permissions", &pb));
        }
        if ma.is_dir() {
            verify_into(&pa, &pb, total)?;
        } else {
            if ma.len() != mb.len() || !same_bytes(&pa, &pb)? {
                return Err(differs("bytes", &pb));
            }
            total.files += 1;
            total.bytes += ma.len();
        }
    }
    Ok(())
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut fa, mut fb) = (fs::File::open(a)?, fs::File::open(b)?);
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let n = read_full(&mut fa, &mut ba)?;
        if n != read_full(&mut fb, &mut bb)? || ba[..n] != bb[..n] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

fn read_full(f: &mut fs::File, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aphelion-tree-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn copies_and_verifies() {
        let dir = scratch("copy");
        let src = dir.join("src");
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::write(src.join("a/b/f"), vec![7u8; 3 << 20]).unwrap();
        fs::write(src.join("g"), "x").unwrap();
        symlink(Path::new("/nowhere/at/all"), &src.join("link")).unwrap();
        set_mode(&src.join("a"), 0o700).unwrap();
        copy(&src, &dir.join("dst")).unwrap();
        let v = verify(&src, &dir.join("dst")).unwrap();
        assert_eq!(
            v,
            Verified {
                files: 2,
                bytes: (3 << 20) + 1,
                links: 1
            }
        );
        assert_eq!(
            fs::metadata(src.join("a/b/f")).unwrap().modified().unwrap(),
            fs::metadata(dir.join("dst/a/b/f"))
                .unwrap()
                .modified()
                .unwrap()
        );
        fs::write(dir.join("dst/g"), "y").unwrap();
        assert!(verify(&src, &dir.join("dst")).is_err());
        fs::write(dir.join("dst/g"), "x").unwrap();
        fs::write(dir.join("dst/extra"), "").unwrap();
        assert!(verify(&src, &dir.join("dst")).is_err());
        assert!(copy(&src, &dir.join("dst")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
