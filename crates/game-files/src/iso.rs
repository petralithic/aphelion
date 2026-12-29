//! A read-only ISO 9660 reader for a PS3 disc image, with Joliet names, multi-extent files and the
//! PS3's encrypted sector regions (AES-128-CBC per sector, IV = the sector number, with the
//! 16-byte disc key from the player's own dump). Ported from the launcher's IsoImage.java.
//!
//! Everything read from the image is checked before use: volume bounds, byte-order pairs,
//! names (no path escapes), directory cycles, and limits on files, depth and total size.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit};

use crate::{Error, Progress, Result, invalid};

const SECTOR: u64 = 2048;
const CHUNK_SECTORS: u64 = 512;
const MAX_FILES: usize = 100_000;
const MAX_DIRECTORIES: usize = 10_000;
const MAX_DEPTH: u32 = 32;
const MAX_EXTENTS: usize = 64;
const MAX_DIRECTORY_BYTES: u64 = 64 << 20;
const MAX_TOTAL_BYTES: u64 = 1 << 40;

/// Random-access bytes of an image: a local file, or a test buffer.
pub trait Source {
    fn size(&self) -> io::Result<u64>;
    fn read_exact_at(&self, position: u64, buffer: &mut [u8]) -> io::Result<()>;
}

#[cfg(unix)]
impl Source for File {
    fn size(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }
    fn read_exact_at(&self, position: u64, buffer: &mut [u8]) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buffer, position)
    }
}

#[cfg(windows)]
impl Source for File {
    fn size(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }
    fn read_exact_at(&self, position: u64, buffer: &mut [u8]) -> io::Result<()> {
        // seek_read may return fewer bytes than asked: read until the buffer is full.
        let mut done = 0;
        while done < buffer.len() {
            match std::os::windows::fs::FileExt::seek_read(
                self,
                &mut buffer[done..],
                position + done as u64,
            ) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl Source for Vec<u8> {
    fn size(&self) -> io::Result<u64> {
        Ok(self.len() as u64)
    }
    fn read_exact_at(&self, position: u64, buffer: &mut [u8]) -> io::Result<()> {
        let start = usize::try_from(position).map_err(|_| io::ErrorKind::UnexpectedEof)?;
        let src = self
            .get(start..start + buffer.len())
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buffer.copy_from_slice(src);
        Ok(())
    }
}

/// One file in the image.
#[derive(Debug, Clone)]
pub struct Entry {
    pub path: String,
    pub size: u64,
    extents: Vec<(u64, u64)>,
}

struct Record {
    name: String,
    sector: u64,
    bytes: u64,
    flags: u8,
    special: bool,
}

pub struct IsoImage<S: Source> {
    source: S,
    entries: Vec<Entry>,
    lookup: HashMap<String, usize>,
    paths: HashSet<String>,
    directories: HashSet<u64>,
    /// Inclusive sector ranges the PS3 encrypts.
    encrypted: Vec<(u64, u64)>,
    image_bytes: u64,
    volume_bytes: u64,
    total_bytes: u64,
    cipher: Option<Aes128>,
    joliet: bool,
}

impl<S: Source> IsoImage<S> {
    /// Reads and checks the image's volume descriptors and its whole directory tree.
    pub fn open(source: S) -> Result<Self> {
        let mut image = Self {
            source,
            entries: Vec::new(),
            lookup: HashMap::new(),
            paths: HashSet::new(),
            directories: HashSet::new(),
            encrypted: Vec::new(),
            image_bytes: 0,
            volume_bytes: 0,
            total_bytes: 0,
            cipher: None,
            joliet: false,
        };
        image.scan()?;
        Ok(image)
    }

    pub fn files(&self) -> &[Entry] {
        &self.entries
    }

    /// A file by its path, any case.
    pub fn find(&self, path: &str) -> Option<&Entry> {
        self.lookup
            .get(&path.to_ascii_lowercase())
            .map(|&i| &self.entries[i])
    }

    pub const fn has_encryption_regions(&self) -> bool {
        !self.encrypted.is_empty()
    }

    pub const fn keyed(&self) -> bool {
        self.cipher.is_some()
    }

    pub const fn total_file_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// The disc key: 32 hex digits, whitespace allowed (a .dkey file's text).
    pub fn set_disc_key(&mut self, text: &str) -> Result<()> {
        let digits: Vec<u8> = text
            .bytes()
            .filter(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0c))
            .collect();
        let bad = || invalid("A disc key must contain exactly 32 hexadecimal digits");
        if digits.len() != 32 || !digits.iter().all(u8::is_ascii_hexdigit) {
            return Err(bad());
        }
        let mut key = [0u8; 16];
        for (i, pair) in digits.chunks(2).enumerate() {
            let hex = std::str::from_utf8(pair).map_err(|_| bad())?;
            key[i] = u8::from_str_radix(hex, 16).map_err(|_| bad())?;
        }
        self.cipher = Some(Aes128::new(&key.into()));
        key.fill(0);
        Ok(())
    }

    /// Up to `max_bytes` of a file.
    pub fn read(&self, entry: &Entry, max_bytes: usize) -> Result<Vec<u8>> {
        if max_bytes > 64 << 20 {
            return Err(invalid("Read limit must be between 0 and 64 MiB"));
        }
        let mut out = Vec::with_capacity(entry.size.min(max_bytes as u64) as usize);
        self.copy_limited(entry, &mut out, None, max_bytes as u64)?;
        Ok(out)
    }

    /// Writes the whole file at `path` (any case) to `out`, decrypted; `false` when the image has
    /// no such file. Used to rebuild one damaged file without a whole import.
    pub fn copy_file(&self, path: &str, out: &mut dyn Write) -> Result<bool> {
        let Some(entry) = self.find(path) else {
            return Ok(false);
        };
        if self.copy_limited(entry, out, None, u64::MAX)? != entry.size {
            return Err(invalid(format!("{path} is cut short in the image.")));
        }
        Ok(true)
    }

    /// Writes a file into `root` at its own path, through a `.part` file renamed into place.
    pub fn extract_to(
        &self,
        entry: &Entry,
        root: &Path,
        progress: Option<&mut dyn Progress>,
    ) -> Result<PathBuf> {
        fs::create_dir_all(root)?;
        let root = root.canonicalize()?;
        let mut target = root.clone();
        for part in Path::new(&entry.path).components() {
            match part {
                Component::Normal(p) => target.push(p),
                _ => return Err(invalid("ISO path escapes extraction root")),
            }
        }
        let parent = target
            .parent()
            .ok_or_else(|| invalid("ISO path escapes extraction root"))?;
        fs::create_dir_all(parent).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("Cannot create directory for {}: {e}", entry.path),
            )
        })?;
        if !parent.canonicalize()?.starts_with(&root) {
            return Err(invalid("ISO path escapes extraction root"));
        }
        let part = parent.join(format!(
            ".acit-iso-{}.part",
            target.file_name().unwrap_or_default().to_string_lossy()
        ));
        let result = (|| {
            let mut out = io::BufWriter::with_capacity(1 << 20, File::create(&part)?);
            self.copy_limited(entry, &mut out, progress, u64::MAX)?;
            // On the disk before it takes its place: an import carried on after a power cut
            // trusts the files that are there.
            out.into_inner()
                .map_err(io::IntoInnerError::into_error)?
                .sync_data()?;
            fs::rename(&part, &target)?;
            Ok(target.clone())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }

    fn copy_limited(
        &self,
        entry: &Entry,
        output: &mut dyn Write,
        mut progress: Option<&mut dyn Progress>,
        maximum: u64,
    ) -> Result<u64> {
        let limit = entry.size.min(maximum);
        let mut done = 0u64;
        if let Some(p) = progress.as_deref_mut()
            && !p.update(&entry.path, 0, limit)
        {
            return Err(Error::Cancelled);
        }
        if limit == 0 {
            return Ok(0);
        }
        let mut buffer = vec![0u8; (CHUNK_SECTORS * SECTOR) as usize];
        let result = (|| {
            for &(first, bytes) in &entry.extents {
                let mut remaining = bytes.min(limit - done);
                let mut sector = first;
                while remaining > 0 {
                    let count = CHUNK_SECTORS.min(remaining.div_ceil(SECTOR));
                    let chunk = &mut buffer[..(count * SECTOR) as usize];
                    self.read_sectors(sector, chunk)?;
                    if let Some(cipher) = &self.cipher {
                        self.decrypt_sectors(cipher, sector, chunk);
                    }
                    let take = remaining.min(count * SECTOR);
                    output.write_all(&chunk[..take as usize])?;
                    done += take;
                    remaining -= take;
                    sector += count;
                    if let Some(p) = progress.as_deref_mut()
                        && !p.update(&entry.path, done, limit)
                    {
                        return Err(Error::Cancelled);
                    }
                }
                if done == limit {
                    break;
                }
            }
            Ok(done)
        })();
        buffer.fill(0);
        result
    }

    /// CBC with the sector number (big-endian, in the IV's last four bytes) as each sector's IV.
    fn decrypt_sectors(&self, cipher: &Aes128, first: u64, bytes: &mut [u8]) {
        let end_exclusive = first + bytes.len() as u64 / SECTOR;
        for &(lo, hi) in &self.encrypted {
            let start = first.max(lo);
            let end = end_exclusive.min(hi + 1);
            for sector in start..end {
                let at = ((sector - first) * SECTOR) as usize;
                let data = &mut bytes[at..at + SECTOR as usize];
                let mut previous = [0u8; 16];
                previous[12..].copy_from_slice(&(sector as u32).to_be_bytes());
                for block in data.as_chunks_mut::<16>().0 {
                    let cipher_text: [u8; 16] = *block;
                    let mut b = aes::Block::from(cipher_text);
                    cipher.decrypt_block(&mut b);
                    for (i, byte) in block.iter_mut().enumerate() {
                        *byte = b[i] ^ previous[i];
                    }
                    previous = cipher_text;
                }
            }
        }
    }

    fn scan(&mut self) -> Result<()> {
        self.image_bytes = self.source.size()?;
        if self.image_bytes < 18 * SECTOR || !self.image_bytes.is_multiple_of(SECTOR) {
            return Err(invalid(
                "this isn't a whole disc image. It may be cut short: copy or dump it again",
            ));
        }
        self.volume_bytes = self.image_bytes;
        let mut sector = vec![0u8; SECTOR as usize];
        self.read_sectors(0, &mut sector)?;
        self.read_regions(&sector)?;
        let (mut primary, mut supplementary, mut terminated) = (None, None, false);
        for index in 16..64 {
            self.read_sectors(index, &mut sector)?;
            if &sector[1..7] != b"CD001\x01" {
                return Err(invalid("Invalid ISO9660 volume descriptor"));
            }
            match sector[0] {
                255 => {
                    terminated = true;
                    break;
                }
                1 if primary.is_none() => primary = Some(sector.clone()),
                2 if sector[88] == b'%'
                    && sector[89] == b'/'
                    && matches!(sector[90], b'@' | b'C' | b'E') =>
                {
                    supplementary = Some(sector.clone());
                }
                _ => {}
            }
        }
        let primary = match primary {
            Some(p) if terminated => p,
            _ => return Err(invalid("No complete ISO9660 volume descriptor set")),
        };
        let primary_size = self.volume_size(&primary)?;
        self.joliet = supplementary.is_some();
        let descriptor = supplementary.unwrap_or(primary);
        let selected = self.volume_size(&descriptor)?;
        if selected != primary_size {
            return Err(invalid("Conflicting ISO volume sizes"));
        }
        self.volume_bytes = selected;
        let root = self.record(&descriptor, 156, SECTOR as usize - 156, false)?;
        if root.flags & 2 == 0 || !root.special {
            return Err(invalid("Invalid ISO root directory"));
        }
        self.walk(root.sector, root.bytes, "", 0)?;
        if self.entries.is_empty() {
            return Err(invalid("ISO contains no files"));
        }
        Ok(())
    }

    fn volume_size(&self, descriptor: &[u8]) -> Result<u64> {
        let block = both16(descriptor, 128)?;
        let sectors = both32(descriptor, 80)?;
        if u64::from(block) != SECTOR || sectors < 18 || sectors > self.image_bytes / SECTOR {
            return Err(invalid("Unsupported or truncated ISO logical volume"));
        }
        Ok(sectors * SECTOR)
    }

    /// Sector 0 of a PS3 disc: the count and the inclusive ranges left unencrypted.
    fn read_regions(&mut self, sector: &[u8]) -> Result<()> {
        let count = big32(sector, 0);
        if !(1..=200).contains(&count) || big32(sector, 4) != 0 {
            return Ok(()); // An ordinary ISO, not a PS3 region table.
        }
        let (mut previous, mut prior_end) = (None::<u64>, 0u64);
        for i in 0..count as usize {
            let first = big32(sector, 8 + i * 8);
            let last = big32(sector, 12 + i * 8);
            if (i == 0 && first != 0)
                || previous.is_some_and(|p| first < p)
                || last < first
                || last >= self.image_bytes / SECTOR
            {
                return Err(invalid("Invalid PS3 unencrypted-sector table"));
            }
            if i > 0 && first > prior_end + 1 {
                self.encrypted.push((prior_end + 1, first - 1));
            }
            previous = Some(last);
            prior_end = last;
        }
        Ok(())
    }

    fn read_sectors(&self, first: u64, destination: &mut [u8]) -> Result<()> {
        let length = destination.len() as u64;
        if first > self.volume_bytes / SECTOR || length > self.volume_bytes - first * SECTOR {
            return Err(invalid("ISO extent is outside the image"));
        }
        self.source.read_exact_at(first * SECTOR, destination)?;
        Ok(())
    }

    fn validate_extent(&self, sector: u64, bytes: u64) -> Result<()> {
        let padded = bytes.div_ceil(SECTOR) * SECTOR;
        if sector > self.volume_bytes / SECTOR || padded > self.volume_bytes - sector * SECTOR {
            return Err(invalid("ISO file extent is outside its volume"));
        }
        Ok(())
    }

    fn record(
        &self,
        data: &[u8],
        offset: usize,
        available: usize,
        decode_name: bool,
    ) -> Result<Record> {
        let length = usize::from(data[offset]);
        if length < 34 || length > available || offset + length > data.len() {
            return Err(invalid("Malformed ISO directory record"));
        }
        let name_length = usize::from(data[offset + 32]);
        if name_length < 1 || 33 + name_length > length {
            return Err(invalid("Invalid ISO filename length"));
        }
        if data[offset + 26] != 0 || data[offset + 27] != 0 {
            return Err(invalid("Interleaved ISO files are not supported"));
        }
        if both16(data, offset + 28)? != 1 {
            return Err(invalid("Multi-volume ISO files are not supported"));
        }
        let raw = &data[offset + 33..offset + 33 + name_length];
        let mut record = Record {
            name: String::new(),
            sector: both32(data, offset + 2)? + u64::from(data[offset + 1]),
            bytes: both32(data, offset + 10)?,
            flags: data[offset + 25],
            special: name_length == 1 && (raw[0] == 0 || raw[0] == 1),
        };
        self.validate_extent(record.sector, record.bytes)?;
        if decode_name && !record.special {
            let mut name = if self.joliet {
                if name_length % 2 != 0 {
                    return Err(invalid("Odd-length Joliet name"));
                }
                let units: Vec<u16> = raw
                    .chunks(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16(&units).map_err(|_| invalid("Malformed Joliet name"))?
            } else {
                if !raw.is_ascii() {
                    return Err(invalid("Non-ASCII ISO9660 name without Joliet"));
                }
                String::from_utf8_lossy(raw).into_owned()
            };
            if let Some(semicolon) = name.find(';') {
                name.truncate(semicolon);
            }
            if !self.joliet && name.ends_with('.') {
                name.pop();
            }
            validate_name(&name)?;
            record.name = name;
        }
        Ok(record)
    }

    fn walk(&mut self, sector: u64, bytes: u64, prefix: &str, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH
            || bytes == 0
            || bytes > MAX_DIRECTORY_BYTES
            || self.directories.len() >= MAX_DIRECTORIES
        {
            return Err(invalid("ISO directory traversal limit exceeded"));
        }
        if !self.directories.insert(sector) {
            return Err(invalid("Cyclic or aliased ISO directory extent"));
        }
        let mut data = vec![0u8; SECTOR as usize];
        let mut pending: Option<String> = None;
        let mut pending_extents = Vec::new();
        let mut pending_bytes = 0u64;
        let mut at = 0;
        while at < bytes {
            self.read_sectors(sector + at / SECTOR, &mut data)?;
            let available = SECTOR.min(bytes - at) as usize;
            let mut offset = 0;
            while offset < available {
                let length = usize::from(data[offset]);
                if length == 0 {
                    break;
                }
                let entry = self.record(&data, offset, available - offset, true)?;
                offset += length;
                if entry.special {
                    continue;
                }
                let path = format!("{prefix}{}", entry.name);
                if path.len() > 4096 {
                    return Err(invalid("ISO path exceeds supported length"));
                }
                if entry.flags & 2 != 0 {
                    if pending.is_some() || entry.flags & 128 != 0 {
                        return Err(invalid("Invalid multi-extent directory sequence"));
                    }
                    self.register_path(&path)?;
                    self.walk(entry.sector, entry.bytes, &format!("{path}/"), depth + 1)?;
                    continue;
                }
                match &pending {
                    Some(p) if *p != path => {
                        return Err(invalid("Interrupted multi-extent ISO file"));
                    }
                    None => pending = Some(path),
                    _ => {}
                }
                if pending_extents.len() >= MAX_EXTENTS {
                    return Err(invalid("Too many extents in one ISO file"));
                }
                pending_extents.push((entry.sector, entry.bytes));
                pending_bytes += entry.bytes;
                if entry.flags & 128 != 0 {
                    if entry.bytes == 0 || entry.bytes % SECTOR != 0 {
                        return Err(invalid("Non-final ISO extent is not sector-aligned"));
                    }
                    continue;
                }
                if self.entries.len() >= MAX_FILES
                    || pending_bytes > MAX_TOTAL_BYTES - self.total_bytes
                {
                    return Err(invalid("ISO file list exceeds supported limits"));
                }
                let path = pending.take().expect("set above");
                self.register_path(&path)?;
                self.lookup
                    .insert(path.to_ascii_lowercase(), self.entries.len());
                self.entries.push(Entry {
                    path,
                    size: pending_bytes,
                    extents: std::mem::take(&mut pending_extents),
                });
                self.total_bytes += pending_bytes;
                pending_bytes = 0;
            }
            at += SECTOR;
        }
        if pending.is_some() {
            return Err(invalid("Unterminated multi-extent ISO file"));
        }
        Ok(())
    }

    fn register_path(&mut self, path: &str) -> Result<()> {
        if !self.paths.insert(path.to_ascii_lowercase()) {
            return Err(invalid(format!("Ambiguous duplicate ISO path: {path}")));
        }
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(invalid("Unsafe ISO filename"));
    }
    if name
        .chars()
        .any(|c| (c as u32) < 32 || c == '\u{7f}' || matches!(c, '/' | '\\' | ':'))
    {
        return Err(invalid("Unsafe character in ISO filename"));
    }
    Ok(())
}

fn little32(b: &[u8], p: usize) -> u64 {
    u64::from(u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]))
}

fn big32(b: &[u8], p: usize) -> u64 {
    u64::from(u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]))
}

fn both32(b: &[u8], p: usize) -> Result<u64> {
    let value = little32(b, p);
    if value != big32(b, p + 4) {
        return Err(invalid("Conflicting ISO byte-order fields"));
    }
    Ok(value)
}

fn both16(b: &[u8], p: usize) -> Result<u16> {
    let value = u16::from_le_bytes([b[p], b[p + 1]]);
    if value != u16::from_be_bytes([b[p + 2], b[p + 3]]) {
        return Err(invalid("Conflicting ISO byte-order fields"));
    }
    Ok(value)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A minimal ISO: primary descriptor, terminator, a root holding the given files (ISO9660
    /// names, one extent each), files one sector each from sector 20. `regions` writes a PS3
    /// unencrypted-sector table into sector 0.
    #[must_use]
    pub fn build(files: &[(&str, &[u8])], regions: Option<&[(u32, u32)]>) -> Vec<u8> {
        let first_data = 20u32;
        let sectors: u32 = first_data
            + files
                .iter()
                .map(|(_, d)| d.len().div_ceil(2048).max(1) as u32)
                .sum::<u32>();
        let mut img = vec![0u8; sectors as usize * 2048];
        if let Some(r) = regions {
            img[0..4].copy_from_slice(&(r.len() as u32).to_be_bytes());
            for (i, (a, b)) in r.iter().enumerate() {
                img[8 + i * 8..12 + i * 8].copy_from_slice(&a.to_be_bytes());
                img[12 + i * 8..16 + i * 8].copy_from_slice(&b.to_be_bytes());
            }
        }
        let both32 = |v: u32| [v.to_le_bytes(), v.to_be_bytes()].concat();
        let both16 = |v: u16| [v.to_le_bytes(), v.to_be_bytes()].concat();
        let rec = |name: &[u8], sector: u32, bytes: u32, flags: u8| {
            let len = 33 + name.len() + (name.len() + 1) % 2;
            let mut r = vec![0u8; len];
            r[0] = len as u8;
            r[2..10].copy_from_slice(&both32(sector));
            r[10..18].copy_from_slice(&both32(bytes));
            r[25] = flags;
            r[28..32].copy_from_slice(&both16(1));
            r[32] = name.len() as u8;
            r[33..33 + name.len()].copy_from_slice(name);
            r
        };
        let root_sector = 18u32;
        let mut pvd = vec![0u8; 2048];
        pvd[0] = 1;
        pvd[1..7].copy_from_slice(b"CD001\x01");
        pvd[80..88].copy_from_slice(&both32(sectors));
        pvd[128..132].copy_from_slice(&both16(2048));
        let root = rec(&[0], root_sector, 2048, 2);
        pvd[156..156 + root.len()].copy_from_slice(&root);
        img[16 * 2048..17 * 2048].copy_from_slice(&pvd);
        img[17 * 2048] = 255;
        img[17 * 2048 + 1..17 * 2048 + 7].copy_from_slice(b"CD001\x01");
        let mut dir = Vec::new();
        dir.extend(rec(&[0], root_sector, 2048, 2));
        dir.extend(rec(&[1], root_sector, 2048, 2));
        let mut at = first_data;
        for (name, data) in files {
            dir.extend(rec(
                format!("{name};1").as_bytes(),
                at,
                data.len() as u32,
                0,
            ));
            let o = at as usize * 2048;
            img[o..o + data.len()].copy_from_slice(data);
            at += data.len().div_ceil(2048).max(1) as u32;
        }
        let o = root_sector as usize * 2048;
        img[o..o + dir.len()].copy_from_slice(&dir);
        img
    }

    #[test]
    fn lists_and_reads_files() {
        let img = build(&[("A.TXT", b"hello"), ("B.BIN", &[7u8; 3000])], None);
        let iso = IsoImage::open(img).unwrap();
        assert_eq!(iso.files().len(), 2);
        let a = iso.find("a.txt").unwrap();
        assert_eq!(iso.read(a, 100).unwrap(), b"hello");
        let b = iso.find("B.BIN").unwrap().clone();
        assert_eq!(iso.read(&b, 1 << 20).unwrap(), vec![7u8; 3000]);
        assert!(!iso.has_encryption_regions());
    }

    #[test]
    fn decrypts_encrypted_regions_with_the_disc_key() {
        use aes::cipher::BlockCipherEncrypt;
        let plain = vec![0x5au8; 2048];
        // Sectors 0-19 and 21 clear, F.BIN (sector 20) encrypted.
        let mut img = build(
            &[("F.BIN", &plain), ("G.BIN", b"g")],
            Some(&[(0, 19), (21, 21)]),
        );
        let key = [0x11u8; 16];
        let cipher = Aes128::new(&key.into());
        let o = 20 * 2048;
        let mut previous = [0u8; 16];
        previous[12..].copy_from_slice(&20u32.to_be_bytes());
        for block in img[o..o + 2048].as_chunks_mut::<16>().0 {
            let mut b = [0u8; 16];
            for i in 0..16 {
                b[i] = block[i] ^ previous[i];
            }
            let mut blk = aes::Block::from(b);
            cipher.encrypt_block(&mut blk);
            block.copy_from_slice(&blk);
            previous.copy_from_slice(&blk);
        }
        let mut iso = IsoImage::open(img).unwrap();
        assert!(iso.has_encryption_regions());
        let f = iso.find("F.BIN").unwrap().clone();
        assert_ne!(iso.read(&f, 4096).unwrap(), plain);
        iso.set_disc_key(&"11".repeat(16)).unwrap();
        assert_eq!(iso.read(&f, 4096).unwrap(), plain);
    }

    #[test]
    fn rejects_bad_keys_and_truncated_images() {
        let img = build(&[("A", b"x")], None);
        let mut iso = IsoImage::open(img.clone()).unwrap();
        assert!(iso.set_disc_key("abc").is_err());
        assert!(iso.set_disc_key(&"zz".repeat(16)).is_err());
        assert!(
            iso.set_disc_key(&format!(" {} \n", "0f".repeat(16)))
                .is_ok()
        );
        assert!(IsoImage::open(img[..img.len() - 2048 * 3].to_vec()).is_err());
    }

    #[test]
    fn extracts_into_a_root() {
        let dir = std::env::temp_dir().join(format!("aph-iso-{}", std::process::id()));
        let img = build(&[("A.TXT", b"hello")], None);
        let iso = IsoImage::open(img).unwrap();
        let a = iso.find("A.TXT").unwrap().clone();
        let out = iso.extract_to(&a, &dir, None).unwrap();
        assert_eq!(fs::read(out).unwrap(), b"hello");
        let _ = fs::remove_dir_all(&dir);
    }
}
