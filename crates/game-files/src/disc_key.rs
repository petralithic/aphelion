//! A PS3 disc's key in the forms players have it: a `.dkey` or `.txt` with its 32 hex digits, a
//! `.key` of 16 bytes, or the small zip Redump gives either in. A file only offers a key: what
//! shows whose it is, is whether it unlocks the disc ([`crate::game_import::unlock`]).

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use ::zip::ZipArchive;

/// Longer files aren't key files.
const ZIP_MOST: u64 = 64 << 10;
const TEXT_MOST: u64 = 4 << 10;
/// Entries looked at in a zip, and other files looked at beside an image.
const ENTRIES: usize = 16;
const BESIDE: usize = 64;

/// 32 hex digits. No `Debug`: a key is never shown or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct DiscKey(String);

impl DiscKey {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.0
    }
}

fn extension(name: &str) -> String {
    Path::new(name)
        .extension()
        .map_or_else(String::new, |e| e.to_string_lossy().to_ascii_lowercase())
}

/// The keys in a file's bytes; most files have one, a list of the player's own has several.
fn in_bytes(extension: &str, bytes: &[u8]) -> Vec<DiscKey> {
    if extension == "key" && bytes.len() == 16 {
        let mut hex = String::with_capacity(32);
        for b in bytes {
            let _ = write!(hex, "{b:02x}");
        }
        return vec![DiscKey(hex)];
    }
    let hex = |s: &str| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit());
    // Without the zeros and marks of Notepad's Unicode files.
    let text: String = bytes
        .iter()
        .filter(|b| **b != 0 && b.is_ascii())
        .map(|b| char::from(*b))
        .collect();
    let whole: String = text.split_ascii_whitespace().collect();
    if hex(&whole) {
        return vec![DiscKey(whole)];
    }
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.strip_prefix("0x").unwrap_or(w))
        .filter(|w| hex(w))
        .map(|w| DiscKey(w.to_owned()))
        .collect()
}

/// The keys `file` offers; none when it isn't a key file.
#[must_use]
pub fn read(file: &Path) -> Vec<DiscKey> {
    let ext = extension(&file.to_string_lossy());
    let most = match ext.as_str() {
        "zip" => ZIP_MOST,
        "dkey" | "key" | "txt" => TEXT_MOST,
        _ => return Vec::new(),
    };
    if !fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= most) {
        return Vec::new();
    }
    if ext != "zip" {
        return fs::read(file).map_or_else(|_| Vec::new(), |b| in_bytes(&ext, &b));
    }
    let Some(mut zip) = File::open(file).ok().and_then(|f| ZipArchive::new(f).ok()) else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for i in 0..zip.len().min(ENTRIES) {
        let Ok(entry) = zip.by_index(i) else { continue };
        let Ok(ext) = entry.name().map(|n| extension(&n)) else {
            continue;
        };
        if !matches!(ext.as_str(), "dkey" | "key" | "txt") {
            continue;
        }
        let mut bytes = Vec::new();
        if entry.take(TEXT_MOST).read_to_end(&mut bytes).is_ok() {
            keys.extend(in_bytes(&ext, &bytes));
        }
    }
    keys
}

/// The files beside `image` that may hold its key: the one of the same name, then those that are
/// keys by their extension, then texts and zips, of which a downloads folder can have any number.
#[must_use]
pub fn beside(image: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = image
        .parent()
        .and_then(|d| fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            matches!(
                extension(&p.to_string_lossy()).as_str(),
                "dkey" | "key" | "txt" | "zip"
            )
        })
        .collect();
    files.sort_by_key(|p| {
        let key = matches!(extension(&p.to_string_lossy()).as_str(), "dkey" | "key");
        (p.file_stem() != image.file_stem(), !key, p.clone())
    });
    files.truncate(BESIDE);
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    const MADE_UP: &str = "00112233445566778899aabbccddeeff";

    fn zipped(at: &Path, name: &str, data: &[u8]) {
        let mut w = ::zip::ZipWriter::new(File::create(at).unwrap());
        w.start_file(name, ::zip::write::SimpleFileOptions::default())
            .unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap();
    }

    #[test]
    fn reads_every_form_a_key_comes_in() {
        let t = std::env::temp_dir().join(format!("aph-disc-key-{}", std::process::id()));
        fs::create_dir_all(&t).unwrap();
        let none: [String; 0] = [];
        let has = |name: &str, data: &[u8]| {
            let p = t.join(name);
            fs::write(&p, data).unwrap();
            read(&p)
                .iter()
                .map(|k| k.text().to_ascii_lowercase())
                .collect::<Vec<_>>()
        };
        assert_eq!(has("a.dkey", MADE_UP.as_bytes()), [MADE_UP]);
        let upper = format!("{}\r\n", MADE_UP.to_uppercase());
        assert_eq!(has("b.DKEY", upper.as_bytes()), [MADE_UP]);
        assert_eq!(
            has("c.dkey", b"00112233 44556677 8899AABB CCDDEEFF\n"),
            [MADE_UP]
        );
        let wide: Vec<u8> = "\u{feff}"
            .encode_utf16()
            .chain(MADE_UP.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(has("d.txt", &wide), [MADE_UP]);
        let raw: Vec<u8> = (0..16).map(|n| n * 0x11).collect();
        assert_eq!(has("e.key", &raw), [MADE_UP]);
        let list = format!(
            "# mine\nBCUS98124 A game {MADE_UP}\nOther 0x{}\n",
            "12".repeat(16)
        );
        assert_eq!(has("f.txt", list.as_bytes()), [MADE_UP, &"12".repeat(16)]);
        zipped(&t.join("g.zip"), "Game (USA).dkey", upper.as_bytes());
        assert!(
            read(&t.join("g.zip"))[0]
                .text()
                .eq_ignore_ascii_case(MADE_UP)
        );

        assert_eq!(has("h.txt", b"no key in these notes"), none);
        assert_eq!(has("i.dkey", b"0011"), none);
        let long = [MADE_UP.as_bytes(), &[b' '; 5000]].concat();
        assert_eq!(has("j.txt", &long), none);
        assert_eq!(has("k.zip", b"not a zip"), none);
        zipped(&t.join("l.zip"), "save.dat", upper.as_bytes());
        assert!(read(&t.join("l.zip")).is_empty());

        // The one of the image's name comes first.
        fs::write(t.join("g.iso"), b"").unwrap();
        assert_eq!(beside(&t.join("g.iso"))[0], t.join("g.zip"));
        // A key isn't lost among a folder's other files.
        for n in 0..BESIDE {
            fs::write(t.join(format!("note {n}.txt")), b"").unwrap();
        }
        fs::write(t.join("zz.dkey"), MADE_UP).unwrap();
        assert!(beside(&t.join("g.iso")).contains(&t.join("zz.dkey")));
        fs::remove_dir_all(&t).unwrap();
    }
}
