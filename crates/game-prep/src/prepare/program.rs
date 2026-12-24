//! A signed program (`EBOOT.BIN`, `libsre.sprx`) back to the ELF file inside it. Its headers lie
//! open near the start; its segments are a Certified File's.

use super::bytes::{place, size_at, slice, u16_at, u32_at, u64_at};
use super::certified::{self, Certified};
use super::keys::{self, Key, Kind};
use super::{Progress, damaged, no_keys};
use crate::{Result, failed};
use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit};

/// The game's program is 23 MB.
const LARGEST: usize = 64 << 20;
const ELF_HEADER: usize = 0x40;
const PROGRAM_HEADER: usize = 0x38;
const SECTION_HEADER: usize = 0x40;
const APPLICATION: u32 = 4;
const NETWORK: u32 = 8;
const FREE: u32 = 3;
/// Supplemental headers: a program has three or four.
const MOST_EXTRAS: usize = 16;

/// Where the plain part of the file keeps things.
struct Layout<'a> {
    program_type: u32,
    header: &'a [u8],
    programs: &'a [u8],
    programs_at: usize,
    sections: &'a [u8],
    sections_at: usize,
}

fn layout(file: &[u8]) -> Option<Layout<'_>> {
    let extended = slice(file, 0x20, 0x50)?;
    let identity = size_at(extended, 0x08)?;
    let header = slice(file, size_at(extended, 0x10)?, ELF_HEADER)?;
    // A 64-bit big-endian ELF with entries of the usual sizes.
    if !header.starts_with(b"\x7fELF\x02\x02")
        || usize::from(u16_at(header, 0x36)?) != PROGRAM_HEADER
    {
        return None;
    }
    let programs = usize::from(u16_at(header, 0x38)?) * PROGRAM_HEADER;
    let sections = usize::from(u16_at(header, 0x3c)?) * SECTION_HEADER;
    if sections > 0 && usize::from(u16_at(header, 0x3a)?) != SECTION_HEADER {
        return None;
    }
    Some(Layout {
        program_type: u32_at(file, identity.checked_add(12)?)?,
        header,
        programs: slice(file, size_at(extended, 0x18)?, programs)?,
        programs_at: size_at(header, 0x20)?,
        sections: if sections == 0 {
            &[]
        } else {
            slice(file, size_at(extended, 0x20)?, sections)?
        },
        sections_at: size_at(header, 0x28)?,
    })
}

/// The ELF file in `file`.
pub fn elf(file: &[u8], keys: &str, progress: &mut Progress<'_, '_>) -> Result<Vec<u8>> {
    let layout = layout(file).ok_or_else(damaged)?;
    let revision = certified::revision(file).ok_or_else(damaged)?;
    let (kind, licence) = match layout.program_type {
        APPLICATION => (Kind::Application, None),
        NETWORK if licence_type(file) == Some(FREE) => {
            (Kind::Network, Some(licence(keys).ok_or_else(no_keys)?))
        }
        NETWORK => {
            return Err(failed(
                "This program is tied to a purchase. Aphelion only uses the game's free update.",
            ));
        }
        _ => return Err(damaged()),
    };
    let pair = keys::program(keys, kind, revision).ok_or_else(no_keys)?;
    let certified =
        certified::open(file, certified::PROGRAM, &pair, licence.as_ref()).ok_or_else(damaged)?;
    build(&layout, &certified, progress)
}

fn build(
    layout: &Layout<'_>,
    certified: &Certified<'_>,
    progress: &mut Progress<'_, '_>,
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut put = |at, part: &[u8]| place(&mut out, at, part, LARGEST).ok_or_else(damaged);
    put(0, layout.header)?;
    put(layout.programs_at, layout.programs)?;
    for segment in certified.segments.iter().filter(|s| s.kind == 2) {
        let (at, size) = layout
            .programs
            .as_chunks::<PROGRAM_HEADER>()
            .0
            .get(segment.id)
            .and_then(|p| Some((size_at(p, 8)?, size_at(p, 0x20)?)))
            .filter(|(_, size)| *size <= LARGEST)
            .ok_or_else(damaged)?;
        let part = certified.contents(segment, size as u64, progress, |from, _| {
            let mut part = Vec::new();
            from.read_to_end(&mut part).map_err(|_| damaged())?;
            Ok(part)
        })?;
        if part.len() != size {
            return Err(damaged());
        }
        put(at, &part)?;
    }
    if !layout.sections.is_empty() {
        put(layout.sections_at, layout.sections)?;
    }
    Ok(out)
}

/// What kind of licence a network program asks for, from its supplemental headers.
fn licence_type(file: &[u8]) -> Option<u32> {
    let mut left = slice(file, size_at(file, 0x58)?, size_at(file, 0x60)?)?;
    for _ in 0..MOST_EXTRAS {
        let size: usize = u32_at(left, 4)?.try_into().ok()?;
        let entry = left.get(..size)?;
        if u32_at(entry, 0)? == 3 {
            return (entry.get(16..20)? == b"NPD\0").then(|| u32_at(entry, 24))?;
        }
        if u64_at(entry, 8)? == 0 || size == 0 {
            return None;
        }
        left = &left[size..];
    }
    None
}

/// The key of the extra layer: the shared licence, itself decrypted.
fn licence(keys: &str) -> Option<Key<16>> {
    let (licence, under) = keys::free_licence(keys)?;
    let mut block = (*licence).into();
    Aes128::new((&*under).into()).decrypt_block(&mut block);
    let key = Key::new(block.into());
    zeroize::Zeroize::zeroize(block.as_mut_slice());
    Some(key)
}
