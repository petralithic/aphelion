//! `PS3UPDAT.PUP` down to one file, `libsre.sprx`. The PUP holds `update_files.tar`, which holds
//! system packages (Certified Files), some of which hold a compressed tar of `dev_flash`. They
//! are read one at a time until the file turns up; nothing is unpacked to disk.

use super::bytes::u64_at;
use super::{Progress, certified, damaged, keys, no_keys};
use crate::{Error, Result, failed};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

const MAGIC: &[u8] = b"SCEUF\0\0";
/// A PUP has about ten parts.
const MOST_PARTS: u64 = 64;
const UPDATE_FILES: u64 = 0x300;
const LIBRARY: &[u8] = b"sys/external/libsre.sprx";
const BLOCK: usize = 512;
/// System packages are a few MB packed; these are far above any of them.
const LARGEST_PACKAGE: u64 = 64 << 20;
const LARGEST_UNPACKED: u64 = 256 << 20;
const LARGEST_LIBRARY: u64 = 4 << 20;

/// `libsre.sprx`, as the system software has it.
pub fn library(pup: &mut File, keys: &str, progress: &mut Progress<'_, '_>) -> Result<Vec<u8>> {
    let pair = keys::system(keys).ok_or_else(no_keys)?;
    let (mut at, end) = update_files(pup, progress.total)?;
    while at < end {
        pup.seek(SeekFrom::Start(at))?;
        let Some(entry) = entry(pup)? else { break };
        at += BLOCK as u64;
        // `dev_flash_`, not `dev_flash3_`.
        if entry.name.starts_with(b"dev_flash_") {
            if entry.size > LARGEST_PACKAGE || entry.size > end.saturating_sub(at) {
                return Err(damaged());
            }
            let mut package = Vec::new();
            pup.take(entry.size).read_to_end(&mut package)?;
            if let Some(found) = in_package(&package, &pair, progress)? {
                return Ok(found);
            }
        }
        // `size` has at most 11 octal digits, so none of this comes near overflowing.
        at += entry.size.next_multiple_of(BLOCK as u64);
        progress.at(at)?;
    }
    Err(failed(
        "This PS3 system software doesn't have the file Aphelion needs. Use the PS3UPDAT.PUP from your own disc.",
    ))
}

/// Where `update_files.tar` starts and ends in the PUP.
fn update_files(pup: &mut File, length: u64) -> Result<(u64, u64)> {
    let mut header = [0; 0x30];
    whole(pup, &mut header)?;
    let parts = u64_at(&header, 0x18).filter(|n| header.starts_with(MAGIC) && *n <= MOST_PARTS);
    for _ in 0..parts.ok_or_else(damaged)? {
        let mut part = [0; 0x20];
        whole(pup, &mut part)?;
        if u64_at(&part, 0) == Some(UPDATE_FILES) {
            let range = || {
                let at = u64_at(&part, 8)?;
                let end = at.checked_add(u64_at(&part, 16)?)?;
                (end <= length).then_some((at, end))
            };
            return range().ok_or_else(damaged);
        }
    }
    Err(damaged())
}

/// Fills `to`; a file that ends early is damaged rather than unreadable.
fn whole(from: &mut (impl Read + ?Sized), to: &mut [u8]) -> Result<()> {
    from.read_exact(to).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => {
            damaged()
        }
        _ => Error::from(e),
    })
}

struct Entry {
    name: Vec<u8>,
    size: u64,
}

/// The next header of a tar file, or `None` at its end.
fn entry(from: &mut (impl Read + ?Sized)) -> Result<Option<Entry>> {
    let mut block = [0; BLOCK];
    whole(from, &mut block)?;
    if block[0] == 0 {
        return Ok(None);
    }
    let name = block[..100].split(|b| *b == 0).next().unwrap_or_default();
    let digits = block[124..136]
        .split(|b| matches!(b, 0 | b' '))
        .find(|part| !part.is_empty());
    let size = digits.and_then(|d| u64::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
    Ok(Some(Entry {
        name: name.to_vec(),
        size: size.ok_or_else(damaged)?,
    }))
}

/// Looks for the library in one system package.
fn in_package(
    package: &[u8],
    pair: &keys::Pair,
    progress: &mut Progress<'_, '_>,
) -> Result<Option<Vec<u8>>> {
    let certified = certified::open(package, certified::PACKAGE, pair, None).ok_or_else(damaged)?;
    // Two segments of headers, then the files.
    let segment = certified.segments.get(2).ok_or_else(damaged)?;
    certified.contents(segment, LARGEST_UNPACKED, progress, |tar, progress| {
        while let Some(entry) = entry(tar)? {
            progress.again()?;
            if entry.name.ends_with(LIBRARY) {
                if entry.size > LARGEST_LIBRARY {
                    return Err(damaged());
                }
                let mut found = vec![0; usize::try_from(entry.size).map_err(|_| damaged())?];
                whole(tar, &mut found)?;
                return Ok(Some(found));
            }
            let size = entry.size.next_multiple_of(BLOCK as u64);
            let skipped = io::copy(&mut tar.take(size), &mut io::sink()).map_err(|_| damaged())?;
            if skipped != size {
                return Err(damaged());
            }
        }
        Ok(None)
    })
}
