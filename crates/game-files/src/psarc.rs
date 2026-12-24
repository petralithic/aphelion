//! PSARC archives (zlib only, as the game's): the manifest's names and one entry at a time,
//! every offset and size checked against the file. Ported from the launcher's Psarc.java.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use flate2::{Decompress, FlushDecompress, Status};

use crate::{Result, be32, invalid};

const MAX_ENTRY: u64 = 256 << 20;
const MAX_MANIFEST: u64 = 16 << 20;

pub struct Psarc {
    file: File,
    file_length: u64,
    toc_entry: u64,
    block: u64,
    size_bytes: usize,
    files: u64,
    toc_end: u64,
    sizes_offset: u64,
    size_count: u64,
    /// Entry 0's manifest: entry i + 1 is names[i].
    pub names: Vec<String>,
}

fn be_n(d: &[u8]) -> u64 {
    d.iter().fold(0, |v, &b| v << 8 | u64::from(b))
}

fn read_at(file: &File, offset: u64, buffer: &mut [u8]) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::FileExt::read_exact_at(file, buffer, offset)?;
    #[cfg(not(unix))]
    {
        use std::io::{Seek, SeekFrom};
        let mut f = file;
        f.seek(SeekFrom::Start(offset))?;
        f.read_exact(buffer)?;
    }
    Ok(())
}

impl Psarc {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let file_length = file.metadata()?.len();
        let mut h = [0u8; 32];
        file.read_exact(&mut h)?;
        if &h[0..4] != b"PSAR" {
            return Err(invalid(format!("not a PSARC: {}", path.display())));
        }
        if &h[8..12] != b"zlib" {
            return Err(invalid("unsupported PSARC compression"));
        }
        let toc_end = u64::from(be32(&h, 12));
        let toc_entry = u64::from(be32(&h, 16));
        let files = u64::from(be32(&h, 20));
        let block = u64::from(be32(&h, 24));
        if toc_entry < 30 || !(1..=1 << 24).contains(&files) || !(1..=16 << 20).contains(&block) {
            return Err(invalid("invalid PSARC header"));
        }
        let sizes_offset = 32 + files * toc_entry;
        let size_bytes = if block <= 0x1_0000 {
            2
        } else if block <= 0x100_0000 {
            3
        } else {
            4
        };
        if toc_end < sizes_offset
            || toc_end > file_length
            || (toc_end - sizes_offset) % size_bytes as u64 != 0
        {
            return Err(invalid("invalid PSARC index bounds"));
        }
        let mut p = Self {
            file,
            file_length,
            toc_entry,
            block,
            size_bytes,
            files,
            toc_end,
            sizes_offset,
            size_count: (toc_end - sizes_offset) / size_bytes as u64,
            names: Vec::new(),
        };
        let manifest = p.read_limited(0, MAX_MANIFEST)?;
        if !manifest.is_empty() {
            // ISO-8859-1: every byte is its own char.
            let text: String = manifest.iter().map(|&b| char::from(b)).collect();
            p.names = text.split('\n').map(str::to_owned).collect();
        }
        if p.names.len() as u64 > files - 1 {
            return Err(invalid("PSARC manifest exceeds file count"));
        }
        Ok(p)
    }

    /// An entry by its manifest name, with or without the leading slash; None when absent.
    pub fn read_named(&self, name: &str) -> Result<Option<Vec<u8>>> {
        self.read_named_up_to(name, MAX_ENTRY)
    }

    /// [`Self::read_named`] with the caller's size limit, for entries past 256 MiB (a level's
    /// `highmips.dat`, the texture tools only).
    pub fn read_named_up_to(&self, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let slashed = if name.starts_with('/') {
            name.to_owned()
        } else {
            format!("/{name}")
        };
        self.names
            .iter()
            .position(|n| *n == slashed || n == name)
            .map_or(Ok(None), |k| {
                self.read_limited(k as u64 + 1, limit).map(Some)
            })
    }

    fn read_limited(&self, i: u64, limit: u64) -> Result<Vec<u8>> {
        if i >= self.files {
            return Err(invalid("PSARC entry outside index"));
        }
        let mut entry = [0u8; 30];
        read_at(&self.file, 32 + i * self.toc_entry, &mut entry)?;
        let idx = u64::from(be32(&entry, 16));
        let ulen = be_n(&entry[20..25]);
        let mut off = be_n(&entry[25..30]);
        let count = ulen.div_ceil(self.block);
        if ulen > limit {
            return Err(invalid("PSARC entry too large"));
        }
        if idx > self.size_count
            || count > self.size_count - idx
            || off < self.toc_end
            || off > self.file_length
        {
            return Err(invalid("PSARC entry outside archive"));
        }
        let mut out = vec![0u8; ulen as usize];
        if count == 0 {
            return Ok(out);
        }
        let mut sizes = vec![0u8; count as usize * self.size_bytes];
        read_at(
            &self.file,
            self.sizes_offset + idx * self.size_bytes as u64,
            &mut sizes,
        )?;
        let mut compressed = Vec::new();
        let mut inflate = Decompress::new(true);
        let mut at = 0usize;
        for b in 0..count as usize {
            let mut csz = be_n(&sizes[b * self.size_bytes..(b + 1) * self.size_bytes]);
            if csz == 0 {
                csz = self.block;
            }
            let want = self.block.min((out.len() - at) as u64);
            if csz > self.block || csz > self.file_length - off {
                return Err(invalid("invalid PSARC block bounds"));
            }
            let dest = &mut out[at..at + want as usize];
            if csz == want || csz == self.block {
                // Stored, not compressed (a full block, or the last one with padding).
                read_at(&self.file, off, dest)?;
            } else {
                compressed.resize(csz as usize, 0);
                read_at(&self.file, off, &mut compressed)?;
                inflate.reset(true);
                let status = inflate
                    .decompress(&compressed, dest, FlushDecompress::Finish)
                    .map_err(|_| invalid("damaged PSARC compressed block"))?;
                if status != Status::StreamEnd
                    || inflate.total_out() != want
                    || inflate.total_in() != csz
                {
                    return Err(invalid("invalid PSARC compressed block length"));
                }
            }
            at += want as usize;
            off += csz;
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    /// A one-file archive in 64 KB blocks: the manifest and the file, the file's blocks compressed.
    pub fn build(name: &str, data: &[u8]) -> Vec<u8> {
        let block = 0x1_0000usize;
        let manifest = name.as_bytes().to_vec();
        let mut blocks: Vec<Vec<u8>> = Vec::new();
        let mut sizes: Vec<u16> = Vec::new();
        let mut entries = Vec::new();
        for (k, bytes) in [&manifest[..], data].iter().enumerate() {
            let first = sizes.len() as u32;
            let mut offset = 0u64;
            for chunk in bytes.chunks(block) {
                let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
                z.write_all(chunk).unwrap();
                let c = z.finish().unwrap();
                let stored = if c.len() < chunk.len() {
                    c
                } else {
                    chunk.to_vec()
                };
                sizes.push(if stored.len() == block {
                    0
                } else {
                    stored.len() as u16
                });
                offset += stored.len() as u64;
                blocks.push(stored);
            }
            entries.push((k, first, bytes.len() as u64, offset));
        }
        let toc_entry = 30u32;
        let toc_end = 32 + 2 * toc_entry + sizes.len() as u32 * 2;
        let mut out = vec![0u8; toc_end as usize];
        out[0..4].copy_from_slice(b"PSAR");
        out[4..8].copy_from_slice(&0x0001_0003u32.to_be_bytes());
        out[8..12].copy_from_slice(b"zlib");
        out[12..16].copy_from_slice(&toc_end.to_be_bytes());
        out[16..20].copy_from_slice(&toc_entry.to_be_bytes());
        out[20..24].copy_from_slice(&2u32.to_be_bytes());
        out[24..28].copy_from_slice(&(block as u32).to_be_bytes());
        let mut data_at = u64::from(toc_end);
        for (k, first, ulen, total) in entries {
            let e = 32 + k * 30;
            out[e + 16..e + 20].copy_from_slice(&first.to_be_bytes());
            out[e + 20..e + 25].copy_from_slice(&ulen.to_be_bytes()[3..]);
            out[e + 25..e + 30].copy_from_slice(&data_at.to_be_bytes()[3..]);
            data_at += total;
        }
        for (i, s) in sizes.iter().enumerate() {
            let o = 32 + 60 + i * 2;
            out[o..o + 2].copy_from_slice(&s.to_be_bytes());
        }
        for b in blocks {
            out.extend(b);
        }
        out
    }

    #[test]
    fn reads_an_entry_by_name() {
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let path = std::env::temp_dir().join(format!("aph-psarc-{}.psarc", std::process::id()));
        std::fs::write(&path, build("/built/x.dat", &data)).unwrap();
        let p = Psarc::open(&path).unwrap();
        assert_eq!(p.names, vec!["/built/x.dat"]);
        assert_eq!(p.read_named("built/x.dat").unwrap().unwrap(), data);
        assert!(p.read_named("/nope").unwrap().is_none());
        let _ = std::fs::remove_file(path);
    }
}
