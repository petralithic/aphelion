//! Big-endian fields and ranges of an untrusted file: `None` for whatever isn't there.

fn field<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

pub fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    field(data, at).map(u16::from_be_bytes)
}

pub fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    field(data, at).map(u32::from_be_bytes)
}

pub fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    field(data, at).map(u64::from_be_bytes)
}

/// A 64-bit field used as a position or a size.
pub fn size_at(data: &[u8], at: usize) -> Option<usize> {
    u64_at(data, at)?.try_into().ok()
}

pub fn block_at(data: &[u8], at: usize) -> Option<[u8; 16]> {
    field(data, at)
}

pub fn slice(data: &[u8], at: usize, size: usize) -> Option<&[u8]> {
    data.get(at..at.checked_add(size)?)
}

/// Puts `part` at `at`, growing `out` with zeros up to `cap` bytes.
pub fn place(out: &mut Vec<u8>, at: usize, part: &[u8], cap: usize) -> Option<()> {
    let end = at.checked_add(part.len()).filter(|end| *end <= cap)?;
    if out.len() < end {
        out.resize(end, 0);
    }
    out.get_mut(at..end)?.copy_from_slice(part);
    Some(())
}
