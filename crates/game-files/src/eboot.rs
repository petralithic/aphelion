//! The decrypted EBOOT.elf: checked as a big-endian 64-bit PowerPC PS3 executable whose load
//! segments fit the 32-bit address space, and staged into the app with its SHA-256. Ported
//! from the launcher's EbootFile.java.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{Result, invalid};

pub const MAX_BYTES: u64 = 512 << 20;
/// USA BCUS98124 update 1.20's program, the one the lift is built from (the only version
/// Aphelion plays).
pub const KNOWN_SHA256: &str = "dd304912f85cb9afc344f4a0d4e071d05a08b2af8de216d458b26060417549ad";

/// Copies `source` into a pending file in `directory`, checks it and returns it with its SHA-256
/// (lowercase hex). The pending file is removed if anything fails.
pub fn stage(source: &mut dyn Read, directory: &Path) -> Result<(PathBuf, String)> {
    fs::create_dir_all(directory)
        .map_err(|_| invalid("Could not create the app's program folder."))?;
    let part = directory.join(format!(
        ".eboot-{}-{}.pending",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let result = (|| {
        let mut digest = Sha256::new();
        let mut out = File::create(&part)?;
        let mut buffer = vec![0u8; 1 << 16];
        let mut count = 0u64;
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            count += n as u64;
            if count > MAX_BYTES {
                return Err(invalid("The program exceeds the 512 MB size limit."));
            }
            out.write_all(&buffer[..n])?;
            digest.update(&buffer[..n]);
        }
        out.sync_all()?;
        drop(out);
        validate(&part)?;
        let hash = digest
            .finalize()
            .iter()
            .fold(String::with_capacity(64), |mut s, b| {
                use std::fmt::Write as _;
                let _ = write!(s, "{b:02x}");
                s
            });
        Ok((part.clone(), hash))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// `name` is a pending file of [`stage`]: a copy that was cut short, once nothing is staging.
pub(crate) fn is_staged(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with(".eboot-") && name.ends_with(".pending")
}

/// `path` is update 1.20's decrypted program, byte for byte.
#[must_use]
pub fn is_known(path: &Path) -> bool {
    is(path, KNOWN_SHA256)
}

/// `path` is the program with this SHA-256 (lowercase hex).
#[must_use]
pub fn is(path: &Path, sha256: &str) -> bool {
    let right_size = fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES);
    right_size
        && fs::read(path).is_ok_and(|bytes| {
            let hash = Sha256::digest(&bytes);
            hash.iter()
                .zip(sha256.as_bytes().as_chunks::<2>().0)
                .all(|(b, hex)| format!("{b:02x}").as_bytes() == hex)
        })
}

pub fn validate(path: &Path) -> Result<()> {
    let data = fs::read(path)?;
    validate_bytes(&data)
}

pub fn validate_bytes(d: &[u8]) -> Result<()> {
    let size = d.len() as u64;
    if !(64..=MAX_BYTES).contains(&size) {
        return Err(invalid(
            "The selected file is truncated or too large for a PS3 program.",
        ));
    }
    if &d[0..3] == b"SCE" {
        return Err(invalid(
            "This is the encrypted EBOOT.BIN. Select the decrypted EBOOT.elf from your own dump.",
        ));
    }
    if &d[0..4] != b"\x7fELF" {
        return Err(invalid("The selected file is not an ELF program."));
    }
    let u16_at = |p: usize| u32::from(u16::from_be_bytes([d[p], d[p + 1]]));
    if d[4] != 2 || d[5] != 2 || d[6] != 1 || u16_at(18) != 21 || u16_at(16) != 2 {
        return Err(invalid(
            "This is not a big-endian 64-bit PowerPC PS3 executable.",
        ));
    }
    let positive64 = |b: &[u8], p: usize| -> Result<u64> {
        let v = u64::from_be_bytes(b[p..p + 8].try_into().expect("8 bytes"));
        if v >> 63 != 0 {
            return Err(invalid("The ELF contains an unsupported 64-bit offset."));
        }
        Ok(v)
    };
    let phoff = positive64(d, 32)?;
    let (ehsize, stride, count) = (u16_at(52), u64::from(u16_at(54)), u64::from(u16_at(56)));
    if ehsize != 64
        || stride < 56
        || !(1..=4096).contains(&count)
        || phoff < 64
        || phoff > size.saturating_sub(stride * count)
    {
        return Err(invalid(
            "The ELF program-header table is invalid or truncated.",
        ));
    }
    let mut load = false;
    for i in 0..count {
        let at = (phoff + i * stride) as usize;
        let ph = &d[at..at + 56];
        if u32::from_be_bytes([ph[0], ph[1], ph[2], ph[3]]) != 1 {
            continue;
        }
        load = true;
        let (offset, address) = (positive64(ph, 8)?, positive64(ph, 16)?);
        let (filesz, memsz) = (positive64(ph, 32)?, positive64(ph, 40)?);
        if filesz > memsz || offset > size || filesz > size - offset {
            return Err(invalid("The ELF has an invalid or truncated load segment."));
        }
        if address >= 1 << 32 || memsz > (1u64 << 32) - address {
            return Err(invalid(
                "The ELF load segment extends outside the 32-bit PS3 address space.",
            ));
        }
    }
    if !load {
        return Err(invalid("The ELF has no loadable program segment."));
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A smallest valid PS3 ELF: header plus one load segment.
    #[must_use]
    pub fn elf() -> Vec<u8> {
        let mut d = vec![0u8; 0x100];
        d[0..4].copy_from_slice(b"\x7fELF");
        d[4] = 2;
        d[5] = 2;
        d[6] = 1;
        d[16..18].copy_from_slice(&2u16.to_be_bytes());
        d[18..20].copy_from_slice(&21u16.to_be_bytes());
        d[32..40].copy_from_slice(&64u64.to_be_bytes());
        d[52..54].copy_from_slice(&64u16.to_be_bytes());
        d[54..56].copy_from_slice(&56u16.to_be_bytes());
        d[56..58].copy_from_slice(&1u16.to_be_bytes());
        let ph = 64;
        d[ph..ph + 4].copy_from_slice(&1u32.to_be_bytes());
        d[ph + 8..ph + 16].copy_from_slice(&0x80u64.to_be_bytes());
        d[ph + 16..ph + 24].copy_from_slice(&0x10000u64.to_be_bytes());
        d[ph + 32..ph + 40].copy_from_slice(&0x40u64.to_be_bytes());
        d[ph + 40..ph + 48].copy_from_slice(&0x40u64.to_be_bytes());
        d
    }

    #[test]
    fn accepts_a_ps3_elf_and_rejects_others() {
        assert!(validate_bytes(&elf()).is_ok());
        let mut sce = elf();
        sce[0..4].copy_from_slice(b"SCE\0");
        assert!(
            validate_bytes(&sce)
                .unwrap_err()
                .to_string()
                .contains("encrypted")
        );
        let mut x86 = elf();
        x86[18] = 0;
        x86[19] = 62;
        assert!(validate_bytes(&x86).is_err());
        let mut high = elf();
        high[64 + 16..64 + 24].copy_from_slice(&0xFFFF_FFF0u64.to_be_bytes());
        assert!(validate_bytes(&high).is_err());
    }

    #[test]
    fn stages_with_its_hash() {
        let dir = std::env::temp_dir().join(format!("aph-eboot-{}", std::process::id()));
        let (path, hash) = stage(&mut &elf()[..], &dir).unwrap();
        assert!(path.is_file());
        assert_eq!(hash.len(), 64);
        let _ = fs::remove_dir_all(&dir);
    }
}
