//! lift-stamp: lets acit-lift's pipeline skip the lift (stages 1 to 4) when nothing it
//! reads has changed and its published output is as the last lift left it.
//!
//! `lift-stamp check STAMP --root ROOT --elf ELF --libsre PRX --profile ID OUTPUT_DIR...`
//! exits 0 when STAMP matches, 1 when the lift must run. `lift-stamp write ...` (same
//! arguments) records the current state after a lift.
//!
//! Inputs: the executable and libsre bytes, the profile, PS3RECOMP_CHUNK_LINES and
//! PS3RECOMP_STRAIGHT_MIN, and every
//! file under the lift's code and data (Perihelion's compiler crate, which
//! writes the lifted files, scripts/, versions/, this crate,
//! analysis/ghidra). `--game DIR` adds another game's game.toml and scripts/, and
//! --libsre may then be left out. Outputs: path, size and modification time of every published file, so
//! an edited or deleted lifted file means a fresh lift. Anything unreadable means a fresh
//! lift too. APH_RELIFT=1 always lifts.
//!
//! A lift cache (`APH_LIFT_CACHE`, acit-lift's pipeline) keeps the published output of recent
//! lifts by their input hash, so a fresh worktree, or a switch between branches whose lift
//! inputs match an earlier lift, copies that lift instead of running it again.
//! `lift-stamp restore CACHE ...` makes the output directories equal to the cached copy and
//! exits 0, or exits 1 when the cache has none. `lift-stamp save CACHE ...` stores them after
//! a lift and keeps the newest `APH_LIFT_CACHE_KEEP` (default 3). Copies are clones on APFS.
//! Every file a restore writes gets the current time, so make and the hook check see it as
//! changed; files that are already the same are left alone, so their objects stay current.

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

type Result<T> = std::result::Result<T, String>;

const INPUT_DIRS: &[&str] = &[
    "tools/perihelion/crates/compiler",
    "scripts",
    "versions",
    "rust/acit-lift/src",
    "analysis/ghidra",
];
const INPUT_FILES: &[&str] = &[
    "rust/acit-lift/Cargo.toml",
    "rust/acit-lift/Cargo.lock",
    "tools/perihelion/Cargo.lock",
];

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name();
        if matches!(name.to_str(), Some("__pycache__" | "target" | ".git")) {
            continue;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => files(&p, out),
            Ok(_) => out.push(p),
            Err(_) => {}
        }
    }
}

/// The files under DIR, sorted.
fn listed(dir: &Path) -> Vec<PathBuf> {
    let mut list = Vec::new();
    files(dir, &mut list);
    list.sort();
    list
}

fn hash_file(h: &mut Sha256, label: &str, path: &Path) -> Result<()> {
    let data = at(fs::read(path), path)?;
    h.update(label.as_bytes());
    h.update([0]);
    h.update((data.len() as u64).to_le_bytes());
    h.update(&data);
    Ok(())
}

fn inputs(
    root: &Path,
    elf: &Path,
    libsre: Option<&Path>,
    game: Option<&Path>,
    profile: &str,
) -> Result<String> {
    let mut h = Sha256::new();
    h.update(b"lift-stamp 1\0");
    h.update(profile.as_bytes());
    h.update([0]);
    for var in [
        "PS3RECOMP_CHUNK_LINES",
        "PS3RECOMP_STRAIGHT_MIN",
        "APH_REG_LOCALS",
    ] {
        h.update(std::env::var(var).unwrap_or_default().as_bytes());
        h.update([0]);
    }
    hash_file(&mut h, "elf", elf)?;
    if let Some(p) = libsre {
        hash_file(&mut h, "libsre", p)?;
    }
    if let Some(dir) = game {
        for p in std::iter::once(dir.join("game.toml")).chain(listed(&dir.join("scripts"))) {
            hash_file(
                &mut h,
                &p.strip_prefix(dir).unwrap_or(&p).to_string_lossy(),
                &p,
            )?;
        }
    }
    let mut list = Vec::new();
    for d in INPUT_DIRS {
        files(&root.join(d), &mut list);
    }
    list.extend(INPUT_FILES.iter().map(|f| root.join(f)));
    list.sort();
    for p in list {
        hash_file(
            &mut h,
            &p.strip_prefix(root).unwrap_or(&p).to_string_lossy(),
            &p,
        )?;
    }
    Ok(hex(&h.finalize()))
}

fn outputs(dirs: &[PathBuf]) -> Result<String> {
    let mut h = Sha256::new();
    for d in dirs {
        let list = listed(d);
        if list.is_empty() {
            return Err(format!("{} is empty", d.display()));
        }
        h.update(d.to_string_lossy().as_bytes());
        h.update([0]);
        for p in list {
            let m = at(fs::metadata(&p), &p)?;
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            h.update(p.strip_prefix(d).unwrap_or(&p).to_string_lossy().as_bytes());
            h.update([0]);
            h.update(m.len().to_le_bytes());
            h.update(mtime.to_le_bytes());
        }
    }
    Ok(hex(&h.finalize()))
}

/// Marker written last into a cache entry: an entry without it is incomplete.
const COMPLETE: &str = "complete";

/// R, or its error after `PATH: `.
fn at<T>(r: std::io::Result<T>, path: &Path) -> Result<T> {
    r.map_err(|e| format!("{}: {e}", path.display()))
}

/// Whether A and B hold the same bytes, read 1 MB at a time.
fn same_bytes(a: &Path, b: &Path) -> bool {
    use std::io::{BufRead, BufReader};
    let (Ok(fa), Ok(fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    if fa.metadata().map(|m| m.len()).ok() != fb.metadata().map(|m| m.len()).ok() {
        return false;
    }
    let (mut ra, mut rb) = (
        BufReader::with_capacity(1 << 20, fa),
        BufReader::with_capacity(1 << 20, fb),
    );
    loop {
        let (Ok(x), Ok(y)) = (ra.fill_buf(), rb.fill_buf()) else {
            return false;
        };
        let k = x.len().min(y.len());
        if k == 0 || x[..k] != y[..k] {
            return k == 0;
        }
        ra.consume(k);
        rb.consume(k);
    }
}

/// Copies `from` to `to` (a clone where the file system has them) and gives the copy the
/// current modification time: a clone keeps the cached file's time, which can be older than
/// an object built from a different file at that path.
fn copy_fresh(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        at(fs::create_dir_all(parent), parent)?;
    }
    // A clone can't replace an existing file.
    if let Err(e) = fs::remove_file(to)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("{}: {e}", to.display()));
    }
    at(fs::copy(from, to), from)?;
    at(
        fs::File::options()
            .write(true)
            .open(to)
            .and_then(|f| f.set_modified(SystemTime::now())),
        to,
    )
}

/// Makes `dest` hold exactly the files under `src`: differing or missing files are copied,
/// files `src` doesn't have are removed, identical files are not touched.
fn mirror(src: &Path, dest: &Path) -> Result<(usize, usize, usize)> {
    let mut keep = HashSet::new();
    let (mut copied, mut same, mut removed) = (0, 0, 0);
    for f in listed(src) {
        let target = dest.join(f.strip_prefix(src).map_err(|e| e.to_string())?);
        if same_bytes(&f, &target) {
            same += 1;
        } else {
            copy_fresh(&f, &target)?;
            copied += 1;
        }
        keep.insert(target);
    }
    for f in listed(dest).into_iter().filter(|f| !keep.contains(f)) {
        at(fs::remove_file(&f), &f)?;
        removed += 1;
    }
    Ok((copied, same, removed))
}

/// Restores the cached lift for `key` into `outs`; false when the cache has none.
fn restore(cache: &Path, key: &str, outs: &[PathBuf]) -> Result<bool> {
    let entry = cache.join(key);
    if !entry.join(COMPLETE).is_file()
        || (0..outs.len()).any(|i| !entry.join(i.to_string()).is_dir())
    {
        return Ok(false);
    }
    for (i, out) in outs.iter().enumerate() {
        let (copied, same, removed) = mirror(&entry.join(i.to_string()), out)?;
        eprintln!(
            "lift-stamp: {}: {copied} copied, {same} unchanged, {removed} removed",
            out.display()
        );
    }
    // Most recently used: what eviction keeps.
    at(fs::write(entry.join(COMPLETE), key), &entry)?;
    Ok(true)
}

/// Stores `outs` in the cache under `key`, then evicts all but the newest `keep` entries.
fn save(cache: &Path, key: &str, outs: &[PathBuf], keep: usize) -> Result<()> {
    let entry = cache.join(key);
    if entry.join(COMPLETE).is_file() {
        return Ok(());
    }
    let tmp = cache.join(format!(".tmp-{key}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let filled = (|| -> Result<()> {
        for (i, out) in outs.iter().enumerate() {
            for f in listed(out) {
                let to = tmp
                    .join(i.to_string())
                    .join(f.strip_prefix(out).map_err(|e| e.to_string())?);
                at(fs::create_dir_all(to.parent().unwrap_or(&tmp)), &to)?;
                at(fs::copy(&f, &to), &f)?;
            }
        }
        at(fs::write(tmp.join(COMPLETE), key), &tmp)
    })();
    if let Err(e) = filled {
        // A half copy is a whole lift's worth of disk: never left behind.
        let _ = fs::remove_dir_all(&tmp);
        return Err(e);
    }
    // Another build may have saved the same lift meanwhile: keep that one.
    if !entry.join(COMPLETE).is_file() {
        let _ = fs::remove_dir_all(&entry);
        let _ = fs::rename(&tmp, &entry);
    }
    let _ = fs::remove_dir_all(&tmp);
    let mut done: Vec<_> = fs::read_dir(cache)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .filter_map(|p| {
            Some((
                fs::metadata(p.join(COMPLETE))
                    .and_then(|m| m.modified())
                    .ok()?,
                p,
            ))
        })
        .collect();
    done.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, p) in done.into_iter().skip(keep.max(1)) {
        let _ = fs::remove_dir_all(p);
    }
    // Copies a killed save left (`.tmp-KEY-PID`): no live save takes a day.
    let day_ago = SystemTime::now() - std::time::Duration::from_secs(24 * 3600);
    for e in fs::read_dir(cache).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(".tmp-")
            && e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t < day_ago)
        {
            let _ = fs::remove_dir_all(e.path());
        }
    }
    Ok(())
}

fn run() -> Result<bool> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: lift-stamp check|write STAMP|restore CACHE|save CACHE --root ROOT --elf ELF --libsre PRX [--game DIR] --profile ID OUTPUT_DIR...";
    let mode = args.next().ok_or(usage)?;
    let stamp = PathBuf::from(args.next().ok_or(usage)?);
    let (mut root, mut elf, mut libsre, mut game, mut profile, mut outs) =
        (None, None, None, None, None, Vec::new());
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--root" => root = Some(PathBuf::from(val()?)),
            "--elf" => elf = Some(PathBuf::from(val()?)),
            "--libsre" => libsre = Some(PathBuf::from(val()?)),
            "--game" => game = Some(PathBuf::from(val()?)),
            "--profile" => profile = Some(val()?),
            _ => outs.push(PathBuf::from(a)),
        }
    }
    let (Some(root), Some(elf), Some(profile)) = (root, elf, profile) else {
        return Err(usage.into());
    };
    if outs.is_empty() || (libsre.is_none() && game.is_none()) {
        return Err(usage.into());
    }
    let input = inputs(&root, &elf, libsre.as_deref(), game.as_deref(), &profile)?;
    let relift = std::env::var("APH_RELIFT").is_ok_and(|v| v == "1");
    match mode.as_str() {
        "check" if relift => Ok(false),
        "check" => {
            let Ok(saved) = fs::read_to_string(&stamp) else {
                return Ok(false);
            };
            let Ok(output) = outputs(&outs) else {
                return Ok(false);
            };
            Ok(saved == format!("inputs {input}\noutputs {output}\n"))
        }
        "write" => {
            let output = outputs(&outs)?;
            at(
                fs::write(&stamp, format!("inputs {input}\noutputs {output}\n")),
                &stamp,
            )?;
            Ok(true)
        }
        // For these the STAMP argument is the cache directory.
        "restore" => Ok(!relift && restore(&stamp, &input, &outs)?),
        "save" => {
            let keep = std::env::var("APH_LIFT_CACHE_KEEP")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(3);
            // The cache only saves time: a failed save (a full disk) never fails the build
            // whose lift just worked.
            if let Err(e) = save(&stamp, &input, &outs, keep) {
                eprintln!("lift-stamp: the lift cache was not saved ({e}); the build goes on");
            }
            Ok(true)
        }
        _ => Err(usage.into()),
    }
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("lift-stamp: {e}");
            std::process::exit(2);
        }
    }
}

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lift-stamp-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn restore_mirrors_the_saved_lift() {
        let d = scratch("cache");
        let (out, cache) = (d.join("recomp"), d.join("cache"));
        fs::create_dir_all(out.join("sub")).unwrap();
        fs::write(out.join("a.cpp"), "a").unwrap();
        fs::write(out.join("sub/b.c"), "b").unwrap();
        let outs = vec![out.clone()];
        assert!(!restore(&cache, "k1", &outs).unwrap());
        save(&cache, "k1", &outs, 3).unwrap();
        // Another lift: one file changed, one added, one gone.
        fs::write(out.join("a.cpp"), "a2").unwrap();
        fs::write(out.join("c.cpp"), "c").unwrap();
        let old = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(out.join("sub/b.c"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(restore(&cache, "k1", &outs).unwrap());
        assert_eq!(fs::read_to_string(out.join("a.cpp")).unwrap(), "a");
        assert_eq!(fs::read_to_string(out.join("sub/b.c")).unwrap(), "b");
        assert!(!out.join("c.cpp").exists());
        // The unchanged file keeps its time; the rewritten one is newer than it.
        let mtime = |p: &str| fs::metadata(out.join(p)).unwrap().modified().unwrap();
        assert_eq!(mtime("sub/b.c"), old);
        assert!(mtime("a.cpp") > old);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn save_keeps_the_newest_entries() {
        let d = scratch("evict");
        let (out, cache) = (d.join("o"), d.join("cache"));
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("x"), "x").unwrap();
        let outs = vec![out];
        for k in ["k1", "k2", "k3"] {
            save(&cache, k, &outs, 2).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!cache.join("k1").exists());
        assert!(cache.join("k2/complete").is_file() && cache.join("k3/complete").is_file());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    #[cfg(unix)]
    fn a_failed_or_killed_save_leaves_no_copy() {
        let d = scratch("tmp");
        let (out, cache) = (d.join("o"), d.join("cache"));
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("x"), "x").unwrap();
        // A killed save's copy from two days ago goes with the next save.
        let stale = cache.join(".tmp-old-1");
        fs::create_dir_all(&stale).unwrap();
        fs::File::open(&stale)
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 3600))
            .unwrap();
        save(&cache, "k1", std::slice::from_ref(&out), 2).unwrap();
        assert!(!stale.exists());
        // A copy that fails partway is removed at once.
        fs::write(out.join("y"), "y").unwrap();
        let mut locked = fs::metadata(out.join("y")).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut locked, 0);
        fs::set_permissions(out.join("y"), locked).unwrap();
        assert!(save(&cache, "k2", std::slice::from_ref(&out), 2).is_err());
        let left: Vec<_> = fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-"))
            .collect();
        assert!(left.is_empty());
        let _ = fs::remove_dir_all(&d);
    }
}
