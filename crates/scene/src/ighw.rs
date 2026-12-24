//! Insomniac's IGHW container: a header, then a table of sections (id, offset, a flag and count
//! word, item size), all big-endian. A `.dat` file is one IGHW after another.

/// A file's bytes with big-endian reads; a read past the end is zero, so a damaged file gives a
/// broken mesh rather than a panic.
#[derive(Clone, Copy)]
pub struct Be<'a>(pub &'a [u8]);

impl Be<'_> {
    #[must_use]
    pub fn u8(self, o: usize) -> u8 {
        self.0.get(o).copied().unwrap_or(0)
    }

    fn take<const N: usize>(self, o: usize) -> [u8; N] {
        self.0
            .get(o..o.saturating_add(N))
            .and_then(|b| b.try_into().ok())
            .unwrap_or([0; N])
    }

    #[must_use]
    pub fn u16(self, o: usize) -> u16 {
        u16::from_be_bytes(self.take(o))
    }

    #[must_use]
    pub fn i16(self, o: usize) -> i16 {
        self.u16(o).cast_signed()
    }

    #[must_use]
    pub fn u32(self, o: usize) -> u32 {
        u32::from_be_bytes(self.take(o))
    }

    #[must_use]
    pub fn u64(self, o: usize) -> u64 {
        u64::from_be_bytes(self.take(o))
    }

    #[must_use]
    pub fn f32(self, o: usize) -> f32 {
        f32::from_bits(self.u32(o))
    }

    #[must_use]
    pub fn f32s<const N: usize>(self, o: usize) -> [f32; N] {
        std::array::from_fn(|i| self.f32(o + i * 4))
    }

    /// An IEEE half.
    #[must_use]
    pub fn half(self, o: usize) -> f32 {
        half(self.u16(o))
    }

    /// The bytes from `o`, at most `n` (fewer at the end).
    #[must_use]
    pub fn sub(self, o: usize, n: usize) -> Self {
        let e = o.saturating_add(n).min(self.0.len());
        Be(self.0.get(o..e).unwrap_or(&[]))
    }

    #[must_use]
    pub const fn len(self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0.is_empty()
    }

    /// Fixed-size records.
    pub fn records(self, size: usize) -> impl ExactSizeIterator<Item = Self> + Clone {
        self.0.chunks_exact(size).map(Be)
    }
}

/// An IEEE half as f32.
#[must_use]
pub fn half(h: u16) -> f32 {
    let sign = u32::from(h >> 15) << 31;
    let exp = u32::from(h >> 10 & 31);
    let man = u32::from(h & 1023);
    match exp {
        0 => {
            let v = man as f32 * 2f32.powi(-24);
            if sign == 0 { v } else { -v }
        }
        // The RSX has no infinities in its halves' use here; keep them large but finite.
        31 => f32::from_bits(sign | 0x4780_0000),
        _ => f32::from_bits(sign | (exp + 112) << 23 | man << 13),
    }
}

/// The RSX's packed normal (`CMP`): signed 11, 11 and 10 bits, x lowest.
#[must_use]
pub fn cmp(v: u32) -> [f32; 3] {
    let s = v.cast_signed();
    [
        (s << 21 >> 21) as f32 / 1023.0,
        (s << 10 >> 21) as f32 / 1023.0,
        (s >> 22) as f32 / 511.0,
    ]
}

/// One IGHW file.
#[derive(Clone, Copy)]
pub struct Ighw<'a> {
    /// The whole file, which the offsets in its records count from.
    pub all: Be<'a>,
}

impl<'a> Ighw<'a> {
    #[must_use]
    pub fn new(d: &'a [u8]) -> Option<Self> {
        (d.get(0..4)? == b"IGHW").then_some(Self { all: Be(d) })
    }

    fn entry(self, id: u32) -> Option<(usize, usize, usize)> {
        let d = self.all;
        (0..d.u32(8) as usize).find_map(|i| {
            let o = 0x20 + i * 16;
            (d.u32(o) == id).then(|| {
                let c = d.u32(o + 8);
                let size = d.u32(o + 12) as usize;
                let n = if c >> 28 == 1 {
                    (c & 0x0fff_ffff) as usize
                } else {
                    1
                };
                (d.u32(o + 4) as usize, n, size)
            })
        })
    }

    /// A section's bytes, empty when the file has none.
    #[must_use]
    pub fn section(self, id: u32) -> Be<'a> {
        self.entry(id)
            .map_or(Be(&[]), |(o, n, s)| self.all.sub(o, n.saturating_mul(s)))
    }

    /// A section's offset in the file.
    #[must_use]
    pub fn offset(self, id: u32) -> Option<usize> {
        self.entry(id).map(|e| e.0)
    }

    /// A text section, up to its first NUL.
    #[must_use]
    pub fn text(self, id: u32) -> String {
        let b = self.section(id).0;
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
}

/// A `.dat` file's IGHW files by an `assetlookup.dat` table: 16 bytes each, the 8-byte id, the
/// offset and the size.
pub fn table<'a>(lookup: Be<'a>, data: &'a [u8]) -> impl Iterator<Item = (u64, Option<Ighw<'a>>)> {
    lookup.records(16).map(move |r| {
        let (o, n) = (r.u32(8) as usize, r.u32(12) as usize);
        (r.u64(0), Ighw::new(Be(data).sub(o, n).0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_and_packed_normals_decode() {
        for (h, f) in [
            (0x3c00, 1.0),
            (0xc000, -2.0),
            (0x3800, 0.5),
            (0, 0.0),
            (0x0400, 6.103_515_6e-5),
        ] {
            assert!((half(h) - f).abs() < 1e-9, "{h:x}");
        }
        assert_eq!(cmp(0x3ff), [1.0, 0.0, 0.0]);
        assert_eq!(cmp(511 << 22), [0.0, 0.0, 1.0]);
        assert_eq!(cmp(0x401 << 11), [0.0, -1.0, 0.0]);
    }

    #[test]
    fn sections_are_found_and_a_short_file_reads_zeros() {
        let mut f = vec![0u8; 0x40];
        f[..4].copy_from_slice(b"IGHW");
        f[11] = 1;
        for (o, v) in [
            (0x20, 0x7240u32),
            (0x24, 0x30),
            (0x28, 0x1000_0002),
            (0x2c, 8),
        ] {
            f[o..o + 4].copy_from_slice(&v.to_be_bytes());
        }
        f[0x38] = 7;
        let g = Ighw::new(&f).unwrap();
        assert_eq!(g.section(0x7240).len(), 16);
        assert_eq!(g.section(0x7240).u8(8), 7);
        assert!(g.section(1).is_empty());
        assert_eq!(g.all.u32(0x3e), 0);
        assert!(Ighw::new(b"IGH").is_none());
    }
}
