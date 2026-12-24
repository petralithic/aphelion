//! The update's `.pkg`: a plain header, then a table of names and files under one AES-128-CTR
//! stream whose start value is in the header.

use super::bytes::{size_at, slice, u16_at, u32_at};
use super::keys::{self, Key};
use super::{Progress, damaged, no_keys};
use crate::Result;
use aes::Aes128;
use ctr::Ctr128BE;
use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};

const MAGIC: &[u8] = b"\x7fPKG";
const FINALIZED: u16 = 0x8000;
const FOR_PS3: u16 = 1;
const MOST_ITEMS: u32 = 1024;
const LONGEST_NAME: usize = 256;
const ITEM: usize = 32;
/// Decrypted between two looks at the cancel button.
const STEP: usize = 1 << 20;

struct Contents<'a> {
    /// The part under the stream.
    data: &'a [u8],
    key: Key<16>,
    start: [u8; 16],
}

impl Contents<'_> {
    fn read(&self, at: usize, size: usize, progress: &mut Progress<'_, '_>) -> Result<Vec<u8>> {
        let mut out = slice(self.data, at, size).ok_or_else(damaged)?.to_vec();
        let mut stream = Ctr128BE::<Aes128>::new((&*self.key).into(), (&self.start).into());
        stream.try_seek(at as u64).map_err(|_| damaged())?;
        for part in out.chunks_mut(STEP) {
            stream.try_apply_keystream(part).map_err(|_| damaged())?;
            progress.at(progress.done + part.len() as u64)?;
        }
        Ok(out)
    }
}

/// The files called `names`, in that order. All have to be there, once each; whatever else the
/// package holds is left alone.
pub fn files(
    package: &[u8],
    names: &[&str],
    keys: &str,
    progress: &mut Progress<'_, '_>,
) -> Result<Vec<Vec<u8>>> {
    let (contents, count) = open(package, keys::package(keys).ok_or_else(no_keys)?)?;
    let table = contents.read(0, count * ITEM, progress)?;
    let mut found: Vec<Option<Vec<u8>>> = vec![None; names.len()];
    for item in table.as_chunks::<ITEM>().0 {
        let (name_at, name_size, at, size, flags) = fields(item).ok_or_else(damaged)?;
        // The key this module has is for type 0, the console's own.
        if name_size > LONGEST_NAME || (flags >> 28) & 7 != 0 {
            continue;
        }
        let name = contents.read(name_at, name_size, progress)?;
        let Some(which) = names.iter().position(|n| n.as_bytes() == name) else {
            continue;
        };
        if found[which].is_some() {
            return Err(damaged());
        }
        found[which] = Some(contents.read(at, size, progress)?);
    }
    found.into_iter().collect::<Option<_>>().ok_or_else(damaged)
}

fn fields(item: &[u8]) -> Option<(usize, usize, usize, usize, u32)> {
    Some((
        u32_at(item, 0)?.try_into().ok()?,
        u32_at(item, 4)?.try_into().ok()?,
        size_at(item, 8)?,
        size_at(item, 16)?,
        u32_at(item, 24)?,
    ))
}

fn open(package: &[u8], key: Key<16>) -> Result<(Contents<'_>, usize)> {
    let read = || {
        let right = package.starts_with(MAGIC)
            && u16_at(package, 4)? == FINALIZED
            && u16_at(package, 6)? == FOR_PS3;
        let count = u32_at(package, 0x14).filter(|n| right && *n <= MOST_ITEMS)?;
        let data = slice(package, size_at(package, 0x20)?, size_at(package, 0x28)?)?;
        let start = super::bytes::block_at(package, 0x70)?;
        Some((Contents { data, key, start }, count as usize))
    };
    read().ok_or_else(damaged)
}
