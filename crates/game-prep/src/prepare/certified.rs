//! Certified Files, the wrapper around programs and system packages: a root header under two
//! long-lived values, a certification header under the values in the root header, and data
//! segments under the values in the certification header.

use super::bytes::{block_at, size_at, slice, u16_at, u32_at};
use super::keys::{Key, Pair};
use super::{Progress, damaged};
use crate::Result;
use aes::{Aes128, Aes256};
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, StreamCipher};
use ctr::Ctr128BE;
use flate2::read::ZlibDecoder;
use hmac::{Hmac, KeyInit, Mac};
use sha1::Sha1;
use std::io::Read;
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"SCE\0";
const HEADER: usize = 0x20;
const ROOT: usize = 0x40;
/// A certification header and each of its segment entries.
const CERTIFICATION: usize = 0x20;
const SEGMENT: usize = 0x30;
/// The certification of a program with every section listed is a few KB.
const LARGEST_CERTIFICATION: usize = 1 << 16;
const STEP: usize = 1 << 20;

pub const PROGRAM: u16 = 1;
pub const PACKAGE: u16 = 3;

/// The key revision, which says what opens the file.
pub fn revision(file: &[u8]) -> Option<u16> {
    u16_at(file, 8)
}

pub struct Segment {
    at: usize,
    size: usize,
    /// 1 for the section table, 2 for a program segment.
    pub kind: u32,
    pub id: usize,
    signed: u32,
    signature: usize,
    encrypted: u32,
    key: usize,
    iv: usize,
    compressed: u32,
}

pub struct Certified<'a> {
    file: &'a [u8],
    pub segments: Vec<Segment>,
    /// Keys, start values and signatures, 16 bytes each.
    attributes: Zeroizing<Vec<u8>>,
}

/// Opens `file`, a Certified File of this category. `licence` is the extra layer free downloads
/// have around the root header.
pub fn open<'a>(
    file: &'a [u8],
    category: u16,
    pair: &Pair,
    licence: Option<&Key<16>>,
) -> Option<Certified<'a>> {
    if !file.starts_with(MAGIC) || u32_at(file, 4)? != 2 || u16_at(file, 10)? != category {
        return None;
    }
    let root_at = HEADER.checked_add(u32_at(file, 12)?.try_into().ok()?)?;
    let body_at = root_at.checked_add(ROOT)?;
    let body_size = size_at(file, 16)?.checked_sub(body_at)?;
    if body_size > LARGEST_CERTIFICATION {
        return None;
    }

    let mut root = Zeroizing::new(slice(file, root_at, ROOT)?.to_vec());
    if let Some(key) = licence {
        cbc::Decryptor::<Aes128>::new((&**key).into(), (&[0; 16]).into())
            .decrypt_padded::<NoPadding>(&mut root)
            .ok()?;
    }
    cbc::Decryptor::<Aes256>::new((&*pair.key).into(), (&*pair.iv).into())
        .decrypt_padded::<NoPadding>(&mut root)
        .ok()?;
    // Key, 16 zeros, start value, 16 zeros: anything else means the wrong pair or a damaged file.
    if root[16..32] != [0; 16] || root[48..] != [0; 16] {
        return None;
    }
    let key = Key::new(block_at(&root, 0)?);
    let iv = Key::new(block_at(&root, 32)?);
    let mut body = Zeroizing::new(slice(file, body_at, body_size)?.to_vec());
    Ctr128BE::<Aes128>::new((&*key).into(), (&*iv).into())
        .try_apply_keystream(&mut body)
        .ok()?;

    let segments: usize = u32_at(&body, 12)?.try_into().ok()?;
    let attributes: usize = u32_at(&body, 16)?.try_into().ok()?;
    let attributes_at = CERTIFICATION.checked_add(segments.checked_mul(SEGMENT)?)?;
    Some(Certified {
        file,
        attributes: Zeroizing::new(
            slice(&body, attributes_at, attributes.checked_mul(16)?)?.to_vec(),
        ),
        segments: slice(&body, CERTIFICATION, segments * SEGMENT)?
            .as_chunks::<SEGMENT>()
            .0
            .iter()
            .map(|entry| segment(entry))
            .collect::<Option<_>>()?,
    })
}

fn segment(entry: &[u8]) -> Option<Segment> {
    // "None" is written as the largest number, which no attribute has.
    let index = |at| u32_at(entry, at)?.try_into().ok();
    Some(Segment {
        at: size_at(entry, 0)?,
        size: size_at(entry, 8)?,
        kind: u32_at(entry, 16)?,
        id: index(20)?,
        signed: u32_at(entry, 24)?,
        signature: index(28)?,
        encrypted: u32_at(entry, 32)?,
        key: index(36)?,
        iv: index(40)?,
        compressed: u32_at(entry, 44)?,
    })
}

impl Certified<'_> {
    fn attribute(&self, index: usize, count: usize) -> Option<&[u8]> {
        slice(
            &self.attributes,
            index.checked_mul(16)?,
            count.checked_mul(16)?,
        )
    }

    /// The segment's bytes as stored, decrypted and checked against their signature.
    fn stored(&self, segment: &Segment, progress: &mut Progress<'_, '_>) -> Result<Vec<u8>> {
        let mut data = slice(self.file, segment.at, segment.size)
            .ok_or_else(damaged)?
            .to_vec();
        match segment.encrypted {
            1 => {}
            3 => {
                let value = |index| Some(Key::new(block_at(self.attribute(index, 1)?, 0)?));
                let key = value(segment.key).ok_or_else(damaged)?;
                let iv = value(segment.iv).ok_or_else(damaged)?;
                let mut stream = Ctr128BE::<Aes128>::new((&*key).into(), (&*iv).into());
                for part in data.chunks_mut(STEP) {
                    stream.try_apply_keystream(part).map_err(|_| damaged())?;
                    progress.again()?;
                }
            }
            _ => return Err(damaged()),
        }
        // HMAC-SHA1: 20 bytes in two attributes, then its 64-byte key in four.
        if segment.signed == 2 {
            let checked = || {
                let signature = self.attribute(segment.signature, 2)?.get(..20)?;
                let key = self.attribute(segment.signature.checked_add(2)?, 4)?;
                let mut mac = Hmac::<Sha1>::new_from_slice(key).ok()?;
                mac.update(&data);
                mac.verify_slice(signature).ok()
            };
            checked().ok_or_else(damaged)?;
        }
        Ok(data)
    }

    /// Hands `read` the segment's contents, unpacked as they are read and cut off after `most`
    /// bytes.
    pub fn contents<T>(
        &self,
        segment: &Segment,
        most: u64,
        progress: &mut Progress<'_, '_>,
        read: impl FnOnce(&mut dyn Read, &mut Progress<'_, '_>) -> Result<T>,
    ) -> Result<T> {
        let data = self.stored(segment, progress)?;
        match segment.compressed {
            1 => read(&mut data.as_slice().take(most), progress),
            2 => read(&mut ZlibDecoder::new(data.as_slice()).take(most), progress),
            _ => Err(damaged()),
        }
    }
}
