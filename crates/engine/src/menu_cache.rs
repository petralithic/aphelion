//! The game's HDD cache, removed when it holds pieces of another menu archive than the one this
//! start serves.
//!
//! The game keeps 1 MB pieces of the disc's archives in `/dev_hdd1/cache/<title>/` and finds
//! them by path and offset alone, not by the file's date. Turning keyboard menus on or off, or
//! another build's prepared archive, so mixed pieces of two archives: the table of one with the
//! data of the other, menu movies that don't unpack, a grey screen after the loading moon. It
//! shows while there is no game data, as the game reads the disc's archive then; with its own
//! copy in the game data it reads that one directly, so nothing is checked.
//!
//! `cache.idx` is a 512-byte header (`fioscach`, the piece count at 24, the piece size at 28),
//! then 512 bytes per piece: its offset in the file at 24, its length at 32 (big-endian; 0 is
//! unused), and at 40 the MD5 of the file's path below USRDIR. `cache.dat` is 512 bytes, then the
//! pieces. Anything unexpected in them is left alone.
//!
//! From RACiT (HighDrexler/RACiT deb5d44 and 7d4e8a3, MIT, Copyright (c) 2026 HighDrexler).

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const HEAD: usize = 512;
const PIECE: u64 = 1 << 20;
/// Bytes compared at the start of every [`STEP`] of a piece, and at its end.
const SAMPLE: u64 = 4096;
const STEP: u64 = 65536;
/// The MD5 of `/packed/game/global_cached.psarc`.
const NAME: [u8; 16] = [
    0x9d, 0x9b, 0x90, 0xf0, 0x14, 0x73, 0x0f, 0xbd, 0xde, 0xe1, 0x1b, 0x51, 0xa3, 0x67, 0x14, 0x73,
];

struct Piece {
    /// Where its bytes are in `cache.dat`.
    data: u64,
    /// Which part of the archive it holds.
    offset: u64,
    len: u64,
}

/// The menu archive's pieces an index lists; `None` when it isn't an index as expected.
fn pieces(index: &[u8]) -> Option<Vec<Piece>> {
    let be32 = |b: &[u8], at: usize| {
        Some(u64::from(u32::from_be_bytes(
            b.get(at..at + 4)?.try_into().ok()?,
        )))
    };
    if !index.starts_with(b"fioscach") || be32(index, 28)? != PIECE {
        return None;
    }
    let entries = index.get(HEAD..)?;
    if entries.len() as u64 != be32(index, 24)? * HEAD as u64 {
        return None;
    }
    let of = |(i, e): (usize, &[u8; HEAD])| {
        let len = be32(e, 32)?;
        (len != 0 && len <= PIECE && e.get(40..56)? == NAME).then_some(Piece {
            data: HEAD as u64 + i as u64 * PIECE,
            offset: u64::from_be_bytes(e.get(24..32)?.try_into().ok()?),
            len,
        })
    };
    Some(
        entries
            .as_chunks::<HEAD>()
            .0
            .iter()
            .enumerate()
            .filter_map(of)
            .collect(),
    )
}

/// Whether the cached piece holds what `archive` (of `size` bytes) has there. An error is the
/// archive's: a piece the cache doesn't fully hold is as bad as a wrong one.
fn current(cache: &mut File, archive: &mut File, size: u64, p: &Piece) -> io::Result<bool> {
    // The archive's last piece is short; any other archive's ends elsewhere.
    if p.offset >= size || p.len != PIECE.min(size - p.offset) {
        return Ok(false);
    }
    let end = p.len.saturating_sub(SAMPLE);
    let (mut a, mut b) = ([0u8; SAMPLE as usize], [0u8; SAMPLE as usize]);
    for at in (0..p.len).step_by(STEP as usize).chain([end]) {
        let n = SAMPLE.min(p.len - at) as usize;
        archive.seek(SeekFrom::Start(p.offset + at))?;
        archive.read_exact(&mut a[..n])?;
        let held = cache
            .seek(SeekFrom::Start(p.data + at))
            .and_then(|_| cache.read_exact(&mut b[..n]));
        if held.is_err() || a[..n] != b[..n] {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Removes the cache in `folder` when a piece of the menu archive in it isn't `served`'s; the
/// game makes a new one. The number of stale pieces.
fn check(folder: &Path, served: impl FnOnce() -> std::path::PathBuf) -> io::Result<usize> {
    let (index, data) = (folder.join("cache.idx"), folder.join("cache.dat"));
    let Some(pieces) = fs::read(&index).ok().and_then(|i| pieces(&i)) else {
        return Ok(0);
    };
    if pieces.is_empty() {
        return Ok(0);
    }
    let mut archive = File::open(served())?;
    let size = archive.metadata()?.len();
    let mut cache = File::open(&data)?;
    let mut stale = 0;
    for p in &pieces {
        stale += usize::from(!current(&mut cache, &mut archive, size, p)?);
    }
    drop(cache);
    if stale != 0 {
        // The index first: without it the game doesn't use the data.
        fs::remove_file(index)?;
        fs::remove_file(data)?;
    }
    Ok(stale)
}

/// At each start, before the game runs: checks every title's cache under `hdd1`. `served` gives
/// the archive the game's reads of the disc's get.
pub fn check_all(hdd1: &Path, hdd0: Option<&Path>, served: impl Fn() -> std::path::PathBuf) {
    let Ok(titles) = fs::read_dir(hdd1.join("cache")) else {
        return;
    };
    for t in titles.flatten() {
        let own = hdd0.map(|h| {
            h.join("game")
                .join(t.file_name())
                .join("USRDIR/packed/game/global_cached.psarc")
        });
        if own.is_some_and(|p| p.exists()) {
            continue;
        }
        let folder = t.path();
        match check(&folder, &served) {
            Ok(0) => {}
            Ok(n) => println!(
                "[menu-keycaps] the game's cache in {} held {n} pieces of another menu archive; removed, the game makes a new one",
                folder.display()
            ),
            Err(e) => println!(
                "[menu-keycaps] can't check or remove the game's cache in {} ({e}); delete that folder if the screen stays grey",
                folder.display()
            ),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A cache of `archive`'s pieces, the first slot another file's.
    pub fn cache_of(folder: &Path, archive: &[u8]) {
        let mut idx = vec![0u8; HEAD * 2];
        idx[..8].copy_from_slice(b"fioscach");
        idx[28..32].copy_from_slice(&(PIECE as u32).to_be_bytes());
        idx[HEAD + 32..HEAD + 36].copy_from_slice(&9u32.to_be_bytes());
        let mut dat = vec![0u8; HEAD + PIECE as usize];
        for (i, c) in archive.chunks(PIECE as usize).enumerate() {
            let mut e = vec![0u8; HEAD];
            e[24..32].copy_from_slice(&(i as u64 * PIECE).to_be_bytes());
            e[32..36].copy_from_slice(&(c.len() as u32).to_be_bytes());
            e[40..56].copy_from_slice(&NAME);
            idx.extend(e);
            dat.extend(c);
        }
        let n = (idx.len() / HEAD - 1) as u32;
        idx[24..28].copy_from_slice(&n.to_be_bytes());
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join("cache.idx"), idx).unwrap();
        fs::write(folder.join("cache.dat"), dat).unwrap();
    }

    #[test]
    fn a_cache_of_another_archive_is_removed_and_the_right_one_kept() {
        let t = std::env::temp_dir().join(format!("aph-menu-cache-{}", std::process::id()));
        let (hdd1, hdd0) = (t.join("disc"), t.join("hdd0"));
        let folder = hdd1.join("cache/BCUS98124");
        fs::create_dir_all(&folder).unwrap();
        let ours: Vec<u8> = (0..PIECE as usize + 7000)
            .map(|i| (i / 4096) as u8)
            .collect();
        let served = t.join("served.psarc");
        fs::write(&served, &ours).unwrap();
        let run = || check_all(&hdd1, Some(&hdd0), || served.clone());

        cache_of(&folder, &ours);
        run();
        assert!(folder.join("cache.idx").exists(), "the same archive");

        // One table entry differs, as between a menu archive and the disc's.
        let mut other = ours.clone();
        other[3] ^= 1;
        cache_of(&folder, &other);
        let own = hdd0.join("game/BCUS98124/USRDIR/packed/game");
        fs::create_dir_all(&own).unwrap();
        fs::write(own.join("global_cached.psarc"), b"x").unwrap();
        run();
        assert!(folder.join("cache.idx").exists(), "the game has its own");
        fs::remove_file(own.join("global_cached.psarc")).unwrap();
        run();
        assert!(!folder.join("cache.idx").exists() && !folder.join("cache.dat").exists());

        // Longer than ours: only the last piece's length tells.
        let mut longer = ours.clone();
        longer.extend([0; 100]);
        cache_of(&folder, &longer);
        run();
        assert!(!folder.join("cache.idx").exists());

        // Not an index we know: left alone.
        fs::write(folder.join("cache.idx"), b"fioscach?").unwrap();
        run();
        assert!(folder.join("cache.idx").exists());
        fs::remove_dir_all(&t).unwrap();
    }
}
