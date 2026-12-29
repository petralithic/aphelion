//! The keyboard menu archive the game makes for itself (issue #22), and the Quit Game and
//! Restart Game rows in the pause and main menus.
//!
//! The first read-only open of `global_cached.psarc` makes a copy of it in a `menu-keycaps`
//! folder beside the settings file: every Scaleform movie with a `ButtonPrompt` gets the
//! compiled keyboard actions (`games/acit/game/menu_keycaps.actions.bin`, from
//! `menu_keycaps.as`) as a DoAction tag before its first ShowFrame, and the pause and main
//! menus get their two extra rows ([`quit_row`]). Later starts reuse the copy while the
//! original's size and time match and its `.ok` marker says this game checked it. It is the
//! same archive the old prepare_menu_keycaps.py made (`APH_MENU_ARCHIVE`), byte for byte on
//! the same zlib.
//!
//! Ported from games/acit/game/menu_archive.cpp. The deflate is the game's own zlib
//! (`compress2` at level 9), so the archive is byte for byte the one the C++ made.

use std::collections::BTreeMap;
use std::ffi::{c_int, c_uint, c_ulong};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::UNIX_EPOCH;

/// The compiled menu actions that go into each ButtonPrompt movie.
pub const ACTIONS: &[u8] = include_bytes!("../../../games/acit/game/menu_keycaps.actions.bin");
/// `menu_options.as` compiled: our pages in the game's Options menu (`option_pages.rs`).
pub const OPTION_PAGES: &[u8] = include_bytes!("../../../games/acit/game/menu_options.actions.bin");

/// The largest manifest or menu movie read whole.
const MEMBER_LIMIT: u64 = 8 * 1024 * 1024;

/// What failed, as the log says it.
pub type Error = &'static str;
type Result<T> = std::result::Result<T, Error>;

const fn require(ok: bool, message: Error) -> Result<()> {
    if ok { Ok(()) } else { Err(message) }
}

/// zlib, from the game's own link (system zlib on macOS, Linux, iOS and Android, the bundled
/// sources on Windows). Desktop tests and tools that link the engine get the system one.
mod zlib {
    use super::{c_int, c_uint, c_ulong};

    #[cfg_attr(
        any(
            target_os = "macos",
            all(target_os = "linux", not(target_env = "ohos"))
        ),
        link(name = "z")
    )]
    unsafe extern "C" {
        #[link_name = "compressBound"]
        pub fn compress_bound(source_len: c_ulong) -> c_ulong;
        pub fn compress2(
            dest: *mut u8,
            dest_len: *mut c_ulong,
            source: *const u8,
            source_len: c_ulong,
            level: c_int,
        ) -> c_int;
        pub fn uncompress2(
            dest: *mut u8,
            dest_len: *mut c_ulong,
            source: *const u8,
            source_len: *mut c_ulong,
        ) -> c_int;
        pub fn crc32(crc: c_ulong, buf: *const u8, len: c_uint) -> c_ulong;
    }

    pub const Z_OK: c_int = 0;
}

/// A zlib stream that must inflate to exactly `wanted` bytes and end at the end of `src`.
fn inflate_exact(src: &[u8], wanted: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; wanted + 1];
    let mut produced = c_ulong::try_from(out.len()).map_err(|_| "invalid compressed data")?;
    let mut consumed = c_ulong::try_from(src.len()).map_err(|_| "invalid compressed data")?;
    // SAFETY: both buffers are live for the call and their lengths are the ones passed.
    let status = unsafe {
        zlib::uncompress2(
            out.as_mut_ptr(),
            &raw mut produced,
            src.as_ptr(),
            &raw mut consumed,
        )
    };
    // Z_OK only when the stream ended; Z_BUF_ERROR when it holds more than `wanted + 1`.
    require(
        status == zlib::Z_OK && consumed as usize == src.len() && produced as usize == wanted,
        "invalid compressed data",
    )?;
    out.truncate(wanted);
    Ok(out)
}

/// zlib `compress2` at level 9: the archive's and the script's deflate.
fn deflate9(src: &[u8]) -> Result<Vec<u8>> {
    let len = c_ulong::try_from(src.len()).map_err(|_| "zlib compress failed")?;
    // SAFETY: a pure function of its argument.
    let mut length = unsafe { zlib::compress_bound(len) };
    let mut out = vec![0u8; length as usize];
    // SAFETY: `out` holds `length` bytes and `src` holds `len`.
    let status =
        unsafe { zlib::compress2(out.as_mut_ptr(), &raw mut length, src.as_ptr(), len, 9) };
    require(status == zlib::Z_OK, "zlib compress failed")?;
    out.truncate(length as usize);
    Ok(out)
}

/// zlib's CRC-32 of `data` (each slice is far below 4 GiB).
fn crc32(data: &[u8]) -> u32 {
    let mut crc: c_ulong = 0;
    for chunk in data.chunks(1 << 30) {
        // SAFETY: `chunk` is live and its length fits in c_uint.
        crc = unsafe { zlib::crc32(crc, chunk.as_ptr(), chunk.len() as c_uint) };
    }
    crc as u32
}

/// A big-endian number of `bytes.len()` bytes.
fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |v, &b| (v << 8) | u64::from(b))
}

/// `value`'s low bytes, big-endian, into `out`.
fn put_be(out: &mut [u8], mut value: u64) {
    for b in out.iter_mut().rev() {
        *b = value as u8;
        value >>= 8;
    }
}

fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn put_le32(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// One archive member: its first block-size entry, its length, where its blocks start, each
/// block's stored size and their sum.
struct Member {
    first: u64,
    length: u64,
    offset: u64,
    sizes: Vec<u32>,
    span: u64,
}

/// A replacement member's stored blocks and their table entries.
struct Encoded {
    data: Vec<u8>,
    sizes: Vec<u32>,
}

/// A zlib PSARC: header, table of contents (entries, then the block-size table) and blocks.
struct Archive<F> {
    file: F,
    header: [u8; 32],
    toc_size: u32,
    entry_size: u32,
    count: u32,
    block: u32,
    width: usize,
    toc: Vec<u8>,
    length: u64,
    members: Vec<Member>,
}

impl<F: Read + Seek> Archive<F> {
    fn open(mut file: F) -> Result<Self> {
        let mut header = [0u8; 32];
        require(
            file.read_exact(&mut header).is_ok()
                && &header[..4] == b"PSAR"
                && &header[8..12] == b"zlib",
            "expected a zlib PSARC archive",
        )?;
        let field = |at: usize| be(&header[at..at + 4]) as u32;
        let (toc_size, entry_size, count, block) = (field(12), field(16), field(20), field(24));
        require(
            (32..=64 * 1024 * 1024).contains(&toc_size)
                && entry_size >= 30
                && count > 0
                && u64::from(count) * u64::from(entry_size) <= u64::from(toc_size - 32)
                && block > 0
                && block <= 1024 * 1024,
            "invalid archive table",
        )?;
        let width = if block <= 65536 { 2 } else { 3 };
        let mut toc = vec![0u8; toc_size as usize - 32];
        require(file.read_exact(&mut toc).is_ok(), "truncated archive table")?;
        let length = file
            .seek(SeekFrom::End(0))
            .map_err(|_| "truncated archive table")?;
        let block64 = u64::from(block);
        let mut members = Vec::with_capacity(count as usize);
        for entry in toc.chunks_exact(entry_size as usize).take(count as usize) {
            let (first, member_length, offset) =
                (be(&entry[16..20]), be(&entry[20..25]), be(&entry[25..30]));
            let blocks = member_length.div_ceil(block64);
            let table = u64::from(count) * u64::from(entry_size) + first * width as u64;
            require(
                table + blocks * width as u64 <= toc.len() as u64,
                "member exceeds block table",
            )?;
            let sizes = toc[table as usize..(table + blocks * width as u64) as usize]
                .chunks_exact(width)
                .map(|w| match be(w) as u32 {
                    0 => block,
                    size => size,
                })
                .collect::<Vec<u32>>();
            require(
                sizes.iter().all(|&s| s <= block),
                "invalid member block size",
            )?;
            let span = sizes.iter().map(|&s| u64::from(s)).sum::<u64>();
            require(
                offset + span <= length && (member_length == 0 || offset >= u64::from(toc_size)),
                "invalid member extent",
            )?;
            members.push(Member {
                first,
                length: member_length,
                offset,
                sizes,
                span,
            });
        }
        Ok(Self {
            file,
            header,
            toc_size,
            entry_size,
            count,
            block,
            width,
            toc,
            length,
            members,
        })
    }

    /// Member `index`, inflated (a manifest or a menu movie: at most 8 MiB).
    fn read(&mut self, index: usize) -> Result<Vec<u8>> {
        let m = &self.members[index];
        require(m.length <= MEMBER_LIMIT, "menu or manifest exceeds 8 MiB")?;
        self.file
            .seek(SeekFrom::Start(m.offset))
            .map_err(|_| "truncated member")?;
        let mut result = Vec::with_capacity(m.length as usize);
        let mut raw = Vec::new();
        for &size in &m.sizes {
            raw.resize(size as usize, 0);
            require(self.file.read_exact(&mut raw).is_ok(), "truncated member")?;
            let wanted = u64::from(self.block).min(m.length.wrapping_sub(result.len() as u64));
            if u64::from(size) == wanted {
                result.extend_from_slice(&raw);
            } else {
                result.extend(inflate_exact(&raw, wanted as usize)?);
            }
        }
        Ok(result)
    }

    /// The original's bytes `start..end` to `out`.
    fn copy(&mut self, out: &mut impl Write, start: u64, end: u64) -> Result<()> {
        require(end >= start, "replacement physical extents overlap")?;
        self.file
            .seek(SeekFrom::Start(start))
            .map_err(|_| "truncated archive while copying")?;
        let copied =
            io::copy(&mut (&mut self.file).take(end - start), out).map_err(|_| "write failed")?;
        require(copied == end - start, "truncated archive while copying")
    }

    /// The archive with `replacements` in place of those members, the rest copied as they
    /// are: every block table and member offset after a replaced one moves by as much as it
    /// grew. The same layout as the old prepare_menu_keycaps.py's `Archive.write`.
    fn write(
        &mut self,
        out: &mut impl Write,
        replacements: &BTreeMap<usize, Vec<u8>>,
    ) -> Result<()> {
        let block = self.block as usize;
        let mut encoded = BTreeMap::new();
        for (&index, data) in replacements {
            let mut e = Encoded {
                data: Vec::new(),
                sizes: Vec::new(),
            };
            for chunk in data.chunks(block) {
                let z = deflate9(chunk)?;
                let stored = if z.len() < chunk.len() { &z[..] } else { chunk };
                e.data.extend_from_slice(stored);
                e.sizes.push((stored.len() % block) as u32);
            }
            encoded.insert(index, e);
        }
        let members = &self.members;
        let mut by_first: Vec<usize> = encoded.keys().copied().collect();
        let mut by_offset = by_first.clone();
        by_first.sort_by_key(|&i| members[i].first);
        by_offset.sort_by_key(|&i| members[i].offset);

        let width = self.width;
        let table = self.count as usize * self.entry_size as usize;
        let toc = &self.toc;
        let mut out_toc = toc[..table].to_vec();
        let mut cursor = table;
        for &index in &by_first {
            let m = &members[index];
            let start = table + m.first as usize * width;
            require(start >= cursor, "replacement block tables overlap")?;
            out_toc.extend_from_slice(&toc[cursor..start]);
            for &size in &encoded[&index].sizes {
                let mut w = [0u8; 3];
                put_be(&mut w[..width], u64::from(size));
                out_toc.extend_from_slice(&w[..width]);
            }
            cursor = start + m.sizes.len() * width;
        }
        out_toc.extend_from_slice(&toc[cursor..]);
        let toc_delta = out_toc.len() as i64 - toc.len() as i64;

        for (member, m) in members.iter().enumerate() {
            let mut new_first = m.first as i64;
            let mut new_offset = if m.length != 0 || m.offset != 0 {
                m.offset as i64 + toc_delta
            } else {
                0
            };
            for &index in &by_first {
                let old = &members[index];
                let old_end = old.offset + old.span;
                let old_blocks = old.sizes.len() as u64;
                if member != index && m.length != 0 {
                    require(
                        m.first + m.sizes.len() as u64 <= old.first
                            || m.first >= old.first + old_blocks,
                        "replacement shares another member block table",
                    )?;
                    require(
                        m.offset + m.span <= old.offset || m.offset >= old_end,
                        "replacement overlaps another member",
                    )?;
                }
                let e = &encoded[&index];
                if m.first >= old.first + old_blocks {
                    new_first += e.sizes.len() as i64 - old_blocks as i64;
                }
                if m.offset >= old_end {
                    new_offset += e.data.len() as i64 - old.span as i64;
                }
            }
            let entry = &mut out_toc[member * self.entry_size as usize..];
            put_be(&mut entry[16..20], new_first as u64);
            put_be(&mut entry[25..30], new_offset as u64);
            if let Some(r) = replacements.get(&member) {
                put_be(&mut entry[20..25], r.len() as u64);
            }
        }
        let mut header = self.header;
        put_be(&mut header[12..16], 32 + out_toc.len() as u64);
        out.write_all(&header).map_err(|_| "write failed")?;
        out.write_all(&out_toc).map_err(|_| "write failed")?;
        let mut pos = u64::from(self.toc_size);
        for &index in &by_offset {
            let (offset, span) = (self.members[index].offset, self.members[index].span);
            self.copy(out, pos, offset)?;
            out.write_all(&encoded[&index].data)
                .map_err(|_| "write failed")?;
            pos = offset + span;
        }
        let length = self.length;
        self.copy(out, pos, length)
    }
}

// ---- Quit Game in the game's own pause menu and main menu ----------------------------------
// Both movies (the North American disc's, which update 1.20 keeps unchanged) get a QUIT GAME
// row whose choice calls fscommand("AphQuitGame") and a RESTART GAME row
// (fscommand("AphRestartGame")); acit/menus.rs hands them from the game's command handlers
// to crates/engine (menu.rs), which asks to confirm in the Settings menu.
// The edits are at fixed places in the fingerprinted original movies (uncompressed GFX, AVM1
// actions), found with a disassembly of each: a few actions go in, and every length that
// spans them grows by as much (the DoAction tag, the functions around them, the one branch
// over them, the file). Any other movie, or one that doesn't match byte for byte where it
// is edited, is left as it is: the menus then have no Quit Game row, and the Settings
// menu's Quit Game still works.

/// An AVM1 action with a payload.
fn avm1(op: u8, payload: &[u8]) -> Vec<u8> {
    let n = payload.len() as u16;
    let mut b = vec![op];
    b.extend_from_slice(&n.to_le_bytes());
    b.extend_from_slice(payload);
    b
}

/// A Push payload's string: type 0 and the NUL-terminated text.
fn push_string(payload: &mut Vec<u8>, s: &str) {
    payload.push(0);
    payload.extend_from_slice(s.as_bytes());
    payload.push(0);
}

/// Ends a test: when the value on the stack is false, skip `handled`.
fn skip_unless(handled: &[u8]) -> Vec<u8> {
    let mut b = vec![0x12]; // Not
    b.extend(avm1(0x9d, &(handled.len() as u16).to_le_bytes())); // If
    b.extend_from_slice(handled);
    b
}

/// `Timing.DelayFunc("_root.mainMenu.MaxPauseMenu", 0.1)`. The pause menu folds its list away
/// after any choice, and a row's own screen unfolds it again. Ours has none in the game, so
/// without this a player came back from Settings, or from not quitting, to a menu with no rows.
fn unfold_pause_menu() -> Vec<u8> {
    let mut call = vec![6]; // a double: its high word first
    let delay = 0.1f64.to_bits();
    call.extend_from_slice(&((delay >> 32) as u32).to_le_bytes());
    call.extend_from_slice(&(delay as u32).to_le_bytes());
    push_string(&mut call, "_root.mainMenu.MaxPauseMenu");
    call.extend_from_slice(&[7, 2, 0, 0, 0]); // two arguments
    push_string(&mut call, "Timing");
    let mut b = avm1(0x96, &call);
    b.push(0x1c); // GetVariable
    let mut name = Vec::new();
    push_string(&mut name, "DelayFunc");
    b.extend(avm1(0x96, &name));
    b.extend_from_slice(&[0x52, 0x17]); // CallMethod, Pop
    b
}

/// `this.currentMenu = this.lastMenu`: the page beside the list is still the one it was. Without
/// this the next page opened over it, as the menu closed ours instead.
fn stay_on_this_menu() -> Vec<u8> {
    let mut b = vec![4, 1];
    push_string(&mut b, "currentMenu");
    b.extend_from_slice(&[4, 1]);
    push_string(&mut b, "lastMenu");
    let mut out = avm1(0x96, &b);
    out.extend_from_slice(&[0x4e, 0x4f]); // GetMember, SetMember
    out
}

/// fscommand(command), in the pause menu its list unfolded again, then return undefined.
fn menu_command(command: &str, pause: bool) -> Vec<u8> {
    let mut payload = format!("FSCommand:{command}").into_bytes();
    payload.push(0);
    payload.push(0); // empty target
    let mut b = avm1(0x83, &payload); // GetURL
    if pause {
        b.extend(stay_on_this_menu());
        b.extend(unfold_pause_menu());
    }
    b.extend(avm1(0x96, &[3])); // Push undefined
    b.push(0x3e); // Return
    b
}

/// One fingerprinted movie's edit.
struct MovieEdit {
    name: &'static str,
    size: usize,
    crc: u32,
    /// Original bytes that must be there.
    expect: &'static [(usize, &'static [u8])],
    /// u16 length fields, each with the last original offset of the inserts it spans.
    u16_spans: &'static [(usize, usize)],
    /// The DoAction tag's u32 length.
    tag_length: usize,
    /// An If whose i16 jumps over every insert, or 0.
    branch: usize,
    /// The list's item count (a Push of an int).
    count: usize,
}

/// The two rows at the end, in the order they're pushed: QUIT GAME first, RESTART GAME after it.
const ROWS: [(&str, &str); 2] = [
    ("AphQuitGame", "Quit game"),
    ("AphRestartGame", "Restart game"),
];

/// The two rows' words in the game's language, in capitals as the menus' own are.
pub struct RowWords {
    labels: [String; 2],
    /// Ends the prepared archive's name, so each language has its own. Digits only, as
    /// [`temporary_pid`] reads it.
    suffix: String,
}

/// The prepared archive's version. "q7" has our pages in the game's Options and the two rows in
/// the pause menu and the main menu ([`quit_row`]) on every platform, Android included; one made
/// before them is made again. Another language than English adds its number.
const VERSION: &str = "-q7";

impl RowWords {
    /// `language` is the game's number for it (`CELL_SYSUTIL_LANG_*`), 1 for English; what
    /// `words` doesn't know stays English.
    pub fn new(language: u32, words: Option<aphelion_settings::words::Lookup>) -> Self {
        let label =
            |(_, en): (&str, &'static str)| words.and_then(|w| w(en)).unwrap_or(en).to_uppercase();
        Self {
            labels: ROWS.map(label),
            suffix: match (words, language) {
                (Some(_), n) => format!("{VERSION}{n}"),
                (None, _) => VERSION.into(),
            },
        }
    }
}

static PAUSE_MENU: MovieEdit = MovieEdit {
    // PauseMenu.Init's pauseMenuArray is built bottom up as [label, command] pairs; the new
    // pairs go before LOAD's, so they show between LOAD and MAIN MENU, and the Array of 9
    // grows. SwitchMenu and OpenMenu (which act on the selected command, r3) get the test
    // first. The class's outer If (0x3062C) jumps over all of it.
    name: "/scaleform/pausemenu.swf",
    size: 344_586,
    crc: 0x5568_4145,
    expect: &[
        (0x2f8c7, &[0xff, 0x0e]),
        (0x3062c, &[0x9d, 2, 0, 0xec, 0x21]),
        (0x30758, &[0x96, 7, 0, 7, 9, 0, 0, 0]),
        (0x306cb, &[0x96]),
        (0x30705, &[0x1c, 0x96]),
        (0x3070e, &[0x42, 0x96]),
        (0x30db1, &[0x96]),
        (0x30f50, &[0x96]),
    ],
    u16_spans: &[(0x3068d, 0x3070f), (0x30d69, 0x30db1), (0x30f1a, 0x30f50)],
    tag_length: 0x2f8c9,
    branch: 0x3062f,
    count: 0x3075c,
};

static MAIN_MENU: MovieEdit = MovieEdit {
    // Init's mainOptions is built bottom up as [command, label] pairs; the new pairs go after
    // DELETE's, so they show between OPTIONS and DELETE, and the 5 grows. OptionSelected (r1
    // the chosen row) gets the test first. No branch crosses them.
    name: "/scaleform/mainmenu.swf",
    size: 248_013,
    crc: 0xfe38_69ed,
    expect: &[
        (0x186f0, &[0x3f, 0x03]),
        (0x1cba5, &[0x96, 5, 0, 7, 5, 0, 0, 0, 0x42]),
        (0x1cb09, &[0x96]),
        (0x1cb2f, &[0x42, 0x96]),
        (0x1dd1d, &[0x96]),
    ],
    u16_spans: &[(0x1caae, 0x1cb30), (0x1dd1b, 0x1dd1d)],
    tag_length: 0x186f2,
    branch: 0,
    count: 0x1cba9,
};

/// `original` with `inserts` (at original offsets, ascending) and every length over them grown.
fn apply_edit(
    e: &MovieEdit,
    inserts: &[(usize, Vec<u8>)],
    rows: u32,
    original: &[u8],
) -> Result<Vec<u8>> {
    let mut m = original.to_vec();
    let all: usize = inserts.iter().map(|(_, b)| b.len()).sum();
    for &(field, last) in e.u16_spans {
        let grow: usize = inserts
            .iter()
            .filter(|(at, _)| (field..=last).contains(at))
            .map(|(_, b)| b.len())
            .sum();
        let v = usize::from(u16::from_le_bytes([m[field], m[field + 1]])) + grow;
        require(v <= 0xFFFF, "function grows too long")?;
        m[field..field + 2].copy_from_slice(&(v as u16).to_le_bytes());
    }
    if e.branch != 0 {
        let v = i64::from(i16::from_le_bytes([m[e.branch], m[e.branch + 1]])) + all as i64;
        require(v <= 0x7FFF, "branch grows too long")?;
        m[e.branch..e.branch + 2].copy_from_slice(&(v as u16).to_le_bytes());
    }
    if e.count != 0 {
        let v = le32(&m, e.count) + rows;
        put_le32(&mut m, e.count, v);
    }
    let v = le32(&m, e.tag_length) + all as u32;
    put_le32(&mut m, e.tag_length, v);
    let total = (m.len() + all) as u32;
    put_le32(&mut m, 4, total);
    for (at, bytes) in inserts.iter().rev() {
        m.splice(at..at, bytes.iter().copied());
    }
    Ok(m)
}

/// The pause or main menu movie with its Quit Game and Restart Game rows; any other movie,
/// or one that isn't the fingerprinted original, as it is (`None`).
pub fn quit_row(name: &str, movie: &[u8], words: &RowWords) -> Result<Option<Vec<u8>>> {
    let Some(e) = [&PAUSE_MENU, &MAIN_MENU]
        .into_iter()
        .find(|e| e.name == name)
    else {
        return Ok(None);
    };
    if movie.len() != e.size || crc32(movie) != e.crc {
        println!(
            "[menu-keycaps] {name} isn't the movie Quit Game knows; its menu keeps its own rows"
        );
        return Ok(None);
    }
    if let Some((at, _)) = e
        .expect
        .iter()
        .find(|(at, bytes)| !movie[*at..].starts_with(bytes))
    {
        println!(
            "[menu-keycaps] {name}: bytes at 0x{at:x} aren't as expected; its menu keeps its own rows"
        );
        return Ok(None);
    }
    let pause = e.name == PAUSE_MENU.name;
    let pair = |(command, label): (&str, &str)| {
        let mut row = Vec::new();
        if pause {
            // [label, command] read as command, label on the stack.
            push_string(&mut row, command);
            push_string(&mut row, label);
        } else {
            push_string(&mut row, label);
            push_string(&mut row, command);
        }
        row.extend_from_slice(&[7, 2, 0, 0, 0]);
        let mut b = avm1(0x96, &row);
        b.push(0x42); // InitArray
        b
    };
    let pairs = [0, 1].map(|i| pair((ROWS[i].0, &words.labels[i]))).concat();
    let mut checks = Vec::new();
    for (command, _) in ROWS {
        if pause {
            // r3, the selected command, == command
            let mut test = vec![4, 3];
            push_string(&mut test, command);
            checks.extend(avm1(0x96, &test));
            checks.push(0x49); // Equals2
        } else {
            // mainOptions[r1][0] === command
            let mut name = Vec::new();
            push_string(&mut name, "mainOptions");
            checks.extend(avm1(0x96, &name));
            checks.push(0x1c); // GetVariable
            checks.extend(avm1(0x96, &[4, 1]));
            checks.push(0x4e); // GetMember
            checks.extend(avm1(0x96, &[7, 0, 0, 0, 0]));
            checks.push(0x4e);
            let mut text = Vec::new();
            push_string(&mut text, command);
            checks.extend(avm1(0x96, &text));
            checks.push(0x66); // StrictEquals
        }
        checks.extend(skip_unless(&menu_command(command, pause)));
    }
    let inserts = if pause {
        vec![
            (0x306cb, pairs),
            (0x30db1, checks.clone()),
            (0x30f50, checks),
        ]
    } else {
        vec![(0x1cb09, pairs), (0x1dd1d, checks)]
    };
    let out = apply_edit(e, &inserts, ROWS.len() as u32, movie)?;
    println!("[menu-keycaps] Quit Game and Restart Game added to {name}");
    Ok(Some(out))
}

/// The movie with the keyboard actions as a DoAction tag before its first ShowFrame, as
/// The old prepare_menu_keycaps.py's `movie_actions`; `None` when it has no ButtonPrompt.
pub fn movie_actions(original: &[u8]) -> Result<Option<Vec<u8>>> {
    require(
        original.len() >= 14 && matches!(&original[..3], b"FWS" | b"CWS" | b"GFX" | b"CFX"),
        "unsupported menu movie format",
    )?;
    let length = le32(original, 4) as usize;
    require(
        (14..=MEMBER_LIMIT as usize).contains(&length),
        "movie exceeds 8 MiB",
    )?;
    let compressed = original[0] == b'C';
    let movie = if compressed {
        let mut m = original[..8].to_vec();
        m[0] = if original[1] == b'W' { b'F' } else { b'G' };
        m.extend(inflate_exact(&original[8..], length - 8)?);
        m
    } else {
        original.to_vec()
    };
    require(movie.len() == length, "movie length mismatch")?;
    let contains = |text: &[u8]| movie.windows(text.len()).any(|w| w == text);
    if !contains(b"ButtonPrompt") {
        return Ok(None);
    }
    require(
        !contains(b"__rccitPromptDriver"),
        "input movie already contains keyboard actions",
    )?;
    // Header: signature, version, length, the frame RECT (5 + 4 * nbits bits), rate, count.
    let mut position = 8 + (5 + 4 * usize::from(movie[8] >> 3)).div_ceil(8) + 4;
    let mut insertion = None;
    let mut code = u32::MAX;
    while position < movie.len() {
        let start = position;
        require(position + 2 <= movie.len(), "truncated movie tag")?;
        let tag = u32::from(u16::from_le_bytes([movie[position], movie[position + 1]]));
        code = tag >> 6;
        let mut size = (tag & 63) as usize;
        position += 2;
        if size == 63 {
            require(position + 4 <= movie.len(), "truncated long movie tag")?;
            size = le32(&movie, position) as usize;
            position += 4;
        }
        position += size;
        require(position <= movie.len(), "movie tag exceeds member")?;
        if code == 1 && insertion.is_none() {
            insertion = Some(start);
        }
        if code == 0 {
            require(position == movie.len(), "bytes follow movie End tag")?;
            break;
        }
    }
    let insertion = match insertion {
        Some(at) if code == 0 => at,
        _ => return Err("movie needs ShowFrame and End tags"),
    };
    let mut patched = Vec::with_capacity(movie.len() + 6 + ACTIONS.len());
    patched.extend_from_slice(&movie[..insertion]);
    patched.extend_from_slice(&((12u16 << 6) | 63).to_le_bytes()); // DoAction, long form
    patched.extend_from_slice(&(ACTIONS.len() as u32).to_le_bytes());
    patched.extend_from_slice(ACTIONS);
    // A movie with the game's Options menu gets our pages in it.
    if contains(b"optionCategories") && contains(b"OptionList") {
        patched.extend_from_slice(&((12u16 << 6) | 63).to_le_bytes());
        patched.extend_from_slice(&(OPTION_PAGES.len() as u32).to_le_bytes());
        patched.extend_from_slice(OPTION_PAGES);
    }
    patched.extend_from_slice(&movie[insertion..]);
    let total = patched.len() as u32;
    put_le32(&mut patched, 4, total);
    if !compressed {
        return Ok(Some(patched));
    }
    let mut out = original[..4].to_vec();
    out.extend_from_slice(&patched[4..8]);
    out.extend(deflate9(&patched[8..])?);
    Ok(Some(out))
}

// ---- The prepared archive's cache ------------------------------------------------------------

/// A file's modification time in nanoseconds since 1970 (what the cache names and markers hold).
fn stamp(meta: &fs::Metadata) -> Option<i128> {
    let t = meta.modified().ok()?;
    Some(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    })
}

/// A readable PSARC whose header and table are sane. `original_size > 0` also asks for a
/// size near the original's: the prepared archive only swaps a few menu movies.
pub fn usable_archive(path: &Path, original_size: u64) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let length = meta.len();
    let mut header = [0u8; 32];
    if File::open(path)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_err()
    {
        return false;
    }
    let word = |at: usize| be(&header[at..at + 4]);
    let (toc, entry, count, block) = (word(12), word(16), word(20), word(24));
    if &header[..4] != b"PSAR"
        || &header[8..12] != b"zlib"
        || toc < 32
        || toc >= length
        || entry < 30
        || count == 0
        || entry * count > toc - 32
        || block == 0
        || block > 1024 * 1024
    {
        return false;
    }
    original_size == 0 || (length >= original_size / 2 && length <= original_size * 2)
}

/// `<archive>.ok`, written after an archive this game made was checked and published: its
/// size and modification time. Only an archive whose marker still matches is reused, so a
/// file someone else put there (or one that changed since) is made again.
fn marker_text(archive: &Path) -> Option<String> {
    let meta = fs::metadata(archive).ok()?;
    Some(format!("{} {}\n", meta.len(), stamp(&meta)? as i64))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

fn trusted_archive(archive: &Path, original_size: u64) -> bool {
    usable_archive(archive, original_size)
        && marker_text(archive).is_some_and(|want| {
            fs::read(with_suffix(archive, ".ok")).is_ok_and(|have| have == want.as_bytes())
        })
}

fn write_marker(archive: &Path, temporary: &Path) {
    let Some(text) = marker_text(archive) else {
        return;
    };
    if fs::write(temporary, text).is_err()
        || fs::rename(temporary, with_suffix(archive, ".ok")).is_err()
    {
        let _ = fs::remove_file(temporary);
    }
}

/// Whether process `pid` is still running (a game whose temporary may be in use).
fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    if pid.cast_unsigned() == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        let found = unsafe { libc::kill(pid, 0) == 0 };
        found || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_TIMEOUT: u32 = 0x102;
        const ERROR_ACCESS_DENIED: u32 = 5;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
            fn CloseHandle(handle: *mut c_void) -> i32;
            fn GetLastError() -> u32;
        }
        // SAFETY: plain Win32 calls; the handle is closed once.
        unsafe {
            let h = OpenProcess(SYNCHRONIZE, 0, pid.cast_unsigned());
            if h.is_null() {
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let running = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
            CloseHandle(h);
            running
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

/// The game's process id in a temporary's name,
/// `.global_cached-<size>-<time>-<crc>[-q<n>].psarc.<pid>-<n>.tmp[.ok]`.
fn temporary_pid(name: &str) -> Option<i32> {
    fn digits(s: &str, hex: bool) -> usize {
        s.bytes()
            .take_while(|b| {
                if hex {
                    b.is_ascii_digit() || (b'a'..=b'f').contains(b)
                } else {
                    b.is_ascii_digit()
                }
            })
            .count()
    }
    let mut s = name.strip_prefix(".global_cached-")?;
    let n = digits(s, false);
    s = s.get(n..)?.strip_prefix('-').filter(|_| n > 0)?;
    let n = digits(s, true);
    s = s
        .get(n..)?
        .strip_prefix('-')
        .filter(|_| (1..=16).contains(&n))?;
    let n = digits(s, true).min(9);
    (n >= 8).then_some(())?;
    s = &s[8..];
    if let Some(rest) = s.strip_prefix("-q") {
        let n = digits(rest, false);
        s = rest.get(n..).filter(|_| n > 0)?;
    }
    s = s.strip_prefix(".psarc.")?;
    let n = digits(s, false);
    let pid = s.get(..n).filter(|_| n > 0)?;
    s = s[n..].strip_prefix('-')?;
    let n = digits(s, false);
    s = s.get(n..).filter(|_| n > 0)?;
    matches!(s, ".tmp" | ".tmp.ok").then_some(())?;
    pid.parse().ok()
}

/// Temporaries left by games that have exited (one that couldn't publish its archive used
/// it for its session), and their markers.
fn remove_old_temporaries(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        if let Some(pid) = name.to_str().and_then(temporary_pid)
            && pid > 0
            && !process_alive(pid)
        {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// One temporary per process and call, so two games starting at once never share it.
static TEMPORARIES: AtomicU32 = AtomicU32::new(0);

/// The prepared archive for `original` in `cache`: found and reused, or made, checked and
/// published. Returns the path the game opens instead of `original`.
pub fn prepare(original: &Path, cache: &Path, words: &RowWords) -> Result<PathBuf> {
    let meta = fs::metadata(original).map_err(|_| "can't read the original archive")?;
    let size = meta.len();
    let time = stamp(&meta).ok_or("can't read the original archive")? as u64;
    let actions_crc = crc32(ACTIONS) ^ crc32(OPTION_PAGES);
    let base = format!("global_cached-{size}-{time:x}-{actions_crc:08x}");
    let name = format!("{base}{}.psarc", words.suffix);
    let destination = cache.join(&name);
    if trusted_archive(&destination, size) {
        remove_old_temporaries(cache);
        return Ok(destination);
    }
    if destination.exists() {
        // Torn, changed or not ours: made again, then renamed over it.
        println!(
            "[menu-keycaps] {} isn't one this game checked; preparing it again",
            destination.display()
        );
    }
    fs::create_dir_all(cache).map_err(|_| "can't create the menu-keycaps folder")?;
    remove_old_temporaries(cache);
    let unique = format!(
        ".{}-{}.tmp",
        std::process::id(),
        TEMPORARIES.fetch_add(1, Ordering::Relaxed)
    );
    let temporary = cache.join(format!(".{name}{unique}"));
    let source = File::open(original).map_err(|_| "can't open the original archive")?;
    let made = make(source, &temporary, words);
    let count = match made {
        Ok(count) => count,
        Err(e) => {
            let _ = fs::remove_file(&temporary);
            return Err(e);
        }
    };
    // Renamed over whatever is at the destination, in one step.
    if let Err(error) = fs::rename(&temporary, &destination) {
        if trusted_archive(&destination, size) {
            // Another game published and checked it first.
            let _ = fs::remove_file(&temporary);
            return Ok(destination);
        }
        // The checked temporary serves this session; the next start removes it.
        println!(
            "[menu-keycaps] can't publish {} ({error}); this session uses {}",
            destination.display(),
            temporary.display()
        );
        return Ok(temporary);
    }
    write_marker(&destination, &with_suffix(&temporary, ".ok"));
    println!(
        "[menu-keycaps] prepared {count} menu movies in {}",
        destination.display()
    );
    // The same archive made before these rows, or in another language: this one replaces it.
    let before = std::iter::once(String::new()).chain((1..=6).map(|n| format!("-q{n}")));
    let languages = std::iter::once(VERSION.into()).chain((2..=6).map(|n| format!("{VERSION}{n}")));
    for older in before.chain(languages).filter(|o| *o != words.suffix) {
        let old = cache.join(format!("{base}{older}.psarc"));
        if fs::remove_file(&old).is_ok() {
            println!(
                "[menu-keycaps] removed {}, made with other rows",
                old.file_name().unwrap_or_default().to_string_lossy()
            );
        }
        let _ = fs::remove_file(with_suffix(&old, ".ok"));
    }
    Ok(destination)
}

/// The members' names, in order; member 0 is the list itself.
fn names<F: Read + Seek>(archive: &mut Archive<F>) -> Result<Vec<Vec<u8>>> {
    let manifest = archive.read(0)?;
    // One name per line, carriage returns dropped; a last line without a newline counts.
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut line = Vec::new();
    for &c in &manifest {
        match c {
            b'\n' => names.push(std::mem::take(&mut line)),
            b'\r' => {}
            _ => line.push(c),
        }
    }
    if !line.is_empty() {
        names.push(line);
    }
    require(
        names.len() + 1 == archive.count as usize,
        "manifest/member count mismatch",
    )?;
    Ok(names)
}

/// The movie with the letters of the game's own menus, from the player's `global_cached.psarc`,
/// and what they are called: the wide ones of its titles, and the plain ones.
pub fn letters(original: &Path) -> Result<Vec<u8>> {
    let source = File::open(original).map_err(|_| "can't open the original archive")?;
    let mut archive = Archive::open(io::BufReader::new(source))?;
    let at = names(&mut archive)?
        .iter()
        .position(|n| n == b"/scaleform/gfxfontlib_latin.swf")
        .ok_or("the archive has no menu letters")?;
    archive.read(at + 1)
}
pub const WIDE_LETTERS: &str = "Eurostile ExtendedTwo";
pub const PLAIN_LETTERS: &str = "Eurostile";

/// Writes the prepared archive from `source` to `temporary` and reads it back; returns how
/// many movies it replaced.
fn make(source: File, temporary: &Path, words: &RowWords) -> Result<usize> {
    let mut archive = Archive::open(io::BufReader::new(source))?;
    let names = names(&mut archive)?;
    let mut replacements = BTreeMap::new();
    for (i, name) in names.iter().enumerate() {
        if !name.starts_with(b"/scaleform/") || !name.ends_with(b".swf") {
            continue;
        }
        let index = i + 1;
        let original_movie = archive.read(index)?;
        let name = String::from_utf8_lossy(name);
        let edited = quit_row(&name, &original_movie, words)?;
        let movie = edited.as_deref().unwrap_or(&original_movie);
        let replacement = match movie_actions(movie)? {
            Some(r) => Some(r),
            None => edited.clone(),
        };
        if let Some(r) = replacement {
            replacements.insert(index, r);
        }
    }
    require(
        !replacements.is_empty(),
        "no ButtonPrompt menu movies found",
    )?;
    {
        let file = File::create(temporary).map_err(|_| "can't write the menu-keycaps folder")?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        archive.write(&mut out, &replacements)?;
        // Closed here, before it is read back and renamed.
        drop(out.into_inner().map_err(|_| "write failed")?);
    }
    let check = File::open(temporary).map_err(|_| "can't reopen the prepared archive")?;
    let mut prepared = Archive::open(io::BufReader::new(check))?;
    require(prepared.read(0)? == archive.read(0)?, "manifest changed")?;
    for (&index, expected) in &replacements {
        require(
            &prepared.read(index)? == expected,
            "patched movie readback mismatch",
        )?;
    }
    Ok(replacements.len())
}

/// The menu-keycaps folder beside the settings file (or the HDD folder); `None` when there's
/// neither.
pub fn cache_folder() -> Option<PathBuf> {
    let location = std::env::var_os("APH_SETTINGS_FILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("PS3_HDD0_ROOT").filter(|v| !v.is_empty()))?;
    let absolute = std::path::absolute(&location).ok()?;
    // As std::filesystem's parent_path: a trailing separator names the folder itself.
    let text = absolute.as_os_str().to_string_lossy();
    let base = if text.ends_with('/') || (cfg!(windows) && text.ends_with('\\')) {
        PathBuf::from(text.trim_end_matches(['/', '\\']).to_owned())
    } else {
        absolute.parent()?.to_path_buf()
    };
    (!base.as_os_str().is_empty()).then(|| base.join("menu-keycaps"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "aph-menu-prepare-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// A minimal movie: a DoAction tag (holding the class name or not), ShowFrame, End.
    fn swf(prompt: bool, compressed: bool) -> Vec<u8> {
        let tag = |code: u16, data: &[u8]| {
            let mut t = ((code << 6) | 63).to_le_bytes().to_vec();
            t.extend_from_slice(&(data.len() as u32).to_le_bytes());
            t.extend_from_slice(data);
            t
        };
        let mut body = vec![0u8];
        body.extend_from_slice(&0x1800u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        let text: &[u8] = if prompt {
            b"ButtonPrompt\0"
        } else {
            b"SomethingElse\0"
        };
        body.extend(tag(12, text));
        body.extend_from_slice(&(1u16 << 6).to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        let mut movie = b"FWS\x0a".to_vec();
        movie.extend_from_slice(&(8 + body.len() as u32).to_le_bytes());
        movie.extend(body);
        if compressed {
            let mut c = b"CWS".to_vec();
            c.extend_from_slice(&movie[3..8]);
            c.extend(deflate9(&movie[8..]).unwrap());
            return c;
        }
        movie
    }

    /// A zlib PSARC with a manifest (member 0) and `members`, one block size of 65536.
    fn psarc(path: &Path, members: &[(&str, Vec<u8>)]) {
        let block = 65536usize;
        let manifest = members
            .iter()
            .map(|(n, _)| *n)
            .collect::<Vec<_>>()
            .join("\n")
            .into_bytes();
        let datas: Vec<&[u8]> = std::iter::once(&manifest[..])
            .chain(members.iter().map(|(_, d)| &d[..]))
            .collect();
        let (count, entry) = (datas.len(), 30usize);
        let mut sizes: Vec<Vec<u16>> = Vec::new();
        let mut blobs: Vec<Vec<u8>> = Vec::new();
        for data in &datas {
            let mut s = Vec::new();
            let chunks: Vec<&[u8]> = if data.is_empty() {
                vec![&[][..]]
            } else {
                data.chunks(block).collect()
            };
            for chunk in chunks {
                let z = deflate9(chunk).unwrap();
                let used = if z.len() < chunk.len() {
                    z
                } else {
                    chunk.to_vec()
                };
                s.push((used.len() % block) as u16);
                blobs.push(used);
            }
            sizes.push(s);
        }
        let toc_size = 32 + count * entry + 2 * sizes.iter().map(Vec::len).sum::<usize>();
        let (mut entries, mut table) = (Vec::new(), Vec::new());
        let (mut offset, mut first, mut blob) = (toc_size, 0usize, 0usize);
        for (data, s) in datas.iter().zip(&sizes) {
            let span: usize = blobs[blob..blob + s.len()].iter().map(Vec::len).sum();
            entries.extend_from_slice(&[0u8; 16]);
            entries.extend_from_slice(&(first as u32).to_be_bytes());
            entries.extend_from_slice(&(data.len() as u64).to_be_bytes()[3..]);
            entries.extend_from_slice(&(offset as u64).to_be_bytes()[3..]);
            for v in s {
                table.extend_from_slice(&v.to_be_bytes());
            }
            first += s.len();
            offset += span;
            blob += s.len();
        }
        let mut out = b"PSAR".to_vec();
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(b"zlib");
        for v in [toc_size, entry, count, block, 2] {
            out.extend_from_slice(&(v as u32).to_be_bytes());
        }
        out.extend(entries);
        out.extend(table);
        for b in blobs {
            out.extend(b);
        }
        fs::write(path, out).unwrap();
    }

    fn members_of(path: &Path) -> Vec<Vec<u8>> {
        let mut a = Archive::open(File::open(path).unwrap()).unwrap();
        (0..a.count as usize).map(|i| a.read(i).unwrap()).collect()
    }

    fn other_data() -> Vec<u8> {
        // 70000 bytes that don't compress (two blocks, the first stored).
        let mut x: u32 = 0x1234_5678;
        (0..70000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    fn sample(path: &Path) {
        psarc(
            path,
            &[
                ("/scaleform/pausemenu.swf", swf(true, false)),
                ("/scaleform/options.swf", swf(true, true)),
                ("/scaleform/loading.swf", swf(false, false)),
                ("/levels/other.dat", other_data()),
            ],
        );
    }

    #[test]
    fn button_prompt_movies_get_the_actions_and_nothing_else_changes() {
        let d = scratch("actions");
        let original = d.join("global_cached.psarc");
        sample(&original);
        let cache = d.join("menu-keycaps");
        let prepared = prepare(&original, &cache, &english()).unwrap();
        assert_eq!(prepared.parent(), Some(cache.as_path()));
        let (before, after) = (members_of(&original), members_of(&prepared));
        assert_eq!(before[0], after[0], "manifest changed");
        let has = |hay: &[u8]| hay.windows(ACTIONS.len()).position(|w| w == ACTIONS);
        let end = [0x40u8, 0, 0, 0];
        let pause = &after[1];
        let at = has(pause).expect("pause menu has no actions");
        assert!(at < pause.windows(4).position(|w| w == end).unwrap());
        let options = &after[2];
        assert_eq!(&options[..3], b"CWS");
        let length = le32(options, 4) as usize;
        assert!(has(&inflate_exact(&options[8..], length - 8).unwrap()).is_some());
        assert_eq!(before[3], after[3], "a movie without ButtonPrompt changed");
        assert_eq!(before[4], after[4], "other data changed");
        assert!(trusted_archive(
            &prepared,
            fs::metadata(&original).unwrap().len()
        ));
        // A second start reuses it.
        assert_eq!(prepare(&original, &cache, &english()).unwrap(), prepared);
        fs::remove_dir_all(d).unwrap();
    }

    /// The check against the C++ it replaces, on a real archive (never in the repo):
    /// `APH_MENU_PARITY=<global_cached.psarc>:<cache folder> cargo test -p aphelion-engine
    /// --lib prepares_a_real_archive -- --ignored --nocapture`, then compare with the archive
    /// menu_archive.cpp made from the same file.
    #[test]
    #[ignore = "needs a real global_cached.psarc in APH_MENU_PARITY"]
    fn prepares_a_real_archive() {
        let spec = std::env::var("APH_MENU_PARITY").expect("APH_MENU_PARITY=<original>:<cache>");
        let (original, cache) = spec.split_once(':').unwrap();
        let made = prepare(Path::new(original), Path::new(cache), &english()).unwrap();
        println!("prepared: {}", made.display());
    }

    /// SHA-256 of the archive prepare_menu_keycaps.py made from [`sample`]. The script is gone
    /// (the game prepares the archive itself); recorded on 2026-12-21, when this test last ran
    /// the script beside [`prepare`] and both made this archive byte for byte.
    const SCRIPT_SAMPLE_SHA: &str =
        "1655930c7b75a3a44c23231f9cbbfc0fa33b11213b3315fa5c35e765dc4835b6";

    #[test]
    fn the_same_archive_as_the_script() {
        let d = scratch("script");
        let original = d.join("global_cached.psarc");
        sample(&original);
        let prepared = prepare(&original, &d.join("menu-keycaps"), &english()).unwrap();
        assert_eq!(
            sha256_hex(&fs::read(&prepared).unwrap()),
            SCRIPT_SAMPLE_SHA,
            "the game no longer makes the archive the script made"
        );
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn only_its_own_checked_archive_is_reused() {
        let d = scratch("reuse");
        let original = d.join("global_cached.psarc");
        sample(&original);
        let cache = d.join("menu-keycaps");
        let opened = prepare(&original, &cache, &english()).unwrap();
        let marker = with_suffix(&opened, ".ok");
        let good = fs::read(&opened).unwrap();
        // A file the game didn't check (no marker): made again over it.
        fs::remove_file(&marker).unwrap();
        let mut junk = b"PSAR".to_vec();
        junk.extend_from_slice(&[0; 28]);
        junk.extend(b"junk".repeat(100));
        fs::write(&opened, junk).unwrap();
        assert_eq!(prepare(&original, &cache, &english()).unwrap(), opened);
        assert_eq!(fs::read(&opened).unwrap(), good);
        assert!(marker.exists());
        // Changed since its marker: made again too.
        let mut tampered = good.clone();
        *tampered.last_mut().unwrap() ^= 0xFF;
        fs::write(&opened, tampered).unwrap();
        prepare(&original, &cache, &english()).unwrap();
        assert_eq!(fs::read(&opened).unwrap(), good);
        let left: Vec<_> = fs::read_dir(&cache)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "temporaries left behind");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn an_unpublishable_archive_serves_its_session_from_the_temporary() {
        let d = scratch("unpublishable");
        let original = d.join("global_cached.psarc");
        sample(&original);
        let cache = d.join("menu-keycaps");
        let opened = prepare(&original, &cache, &english()).unwrap();
        let good = fs::read(&opened).unwrap();
        fs::remove_file(&opened).unwrap();
        fs::remove_file(with_suffix(&opened, ".ok")).unwrap();
        fs::create_dir(&opened).unwrap();
        fs::write(opened.join("not-an-archive"), b"x").unwrap();
        let first = prepare(&original, &cache, &english()).unwrap();
        assert_ne!(first, opened);
        assert_eq!(first.parent(), opened.parent());
        assert!(first.to_string_lossy().ends_with(".tmp"));
        assert_eq!(fs::read(&first).unwrap(), good);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn temporaries_of_exited_games_are_recognized() {
        let name = ".global_cached-222161505-18e6d7dda29aacaa-331e533a-q5.psarc.4242-0.tmp";
        assert_eq!(temporary_pid(name), Some(4242));
        assert_eq!(temporary_pid(&format!("{name}.ok")), Some(4242));
        assert_eq!(
            temporary_pid(".global_cached-1-a-0000000f.psarc.7-3.tmp"),
            Some(7)
        );
        for bad in [
            "global_cached-1-a-0000000f.psarc.7-3.tmp",
            ".global_cached-1-a-000000f.psarc.7-3.tmp",
            ".global_cached-1-a-0000000f0.psarc.7-3.tmp",
            ".global_cached-1-a-0000000f.psarc.7-3.tmpx",
            ".global_cached-1-A-0000000f.psarc.7-3.tmp",
            ".global_cached-1-a-0000000f-q.psarc.7-3.tmp",
            ".global_cached-1-a-0000000f.psarc.-3.tmp",
        ] {
            assert_eq!(temporary_pid(bad), None, "{bad}");
        }
        assert!(process_alive(std::process::id().cast_signed()));
        assert!(!process_alive(0));
    }

    fn english() -> RowWords {
        RowWords::new(1, None)
    }

    #[test]
    fn the_rows_speak_the_games_language() {
        let en = english();
        assert_eq!(en.labels, ["QUIT GAME", "RESTART GAME"]);
        assert_eq!(en.suffix, "-q7");
        let fr = RowWords::new(2, aphelion_settings::words::lookup("fr"));
        assert_eq!(fr.labels, ["QUITTER LE JEU", "REDÉMARRER LE JEU"]);
        let name = format!(".global_cached-1-a-0000000f{}.psarc.42-0.tmp", fr.suffix);
        assert_eq!(temporary_pid(&name), Some(42));
    }

    #[test]
    fn edits_only_the_fingerprinted_movies() {
        // Any other bytes under a menu's name: left as they are.
        let movie = swf(true, false);
        assert!(
            quit_row("/scaleform/pausemenu.swf", &movie, &english())
                .unwrap()
                .is_none()
        );
        assert!(
            quit_row("/scaleform/options.swf", &movie, &english())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn the_rows_grow_every_length_over_them() {
        // A stand-in with the pause menu's fields: each u16 span, the branch, the count and
        // the tag length grow by what goes in under them.
        let mut m = vec![0u8; 0x31000];
        let total = m.len() as u32;
        m[4..8].copy_from_slice(&total.to_le_bytes());
        let inserts = vec![
            (0x306cb, vec![1u8; 10]),
            (0x30db1, vec![2; 5]),
            (0x30f50, vec![3; 5]),
        ];
        let out = apply_edit(&PAUSE_MENU, &inserts, 2, &m).unwrap();
        assert_eq!(out.len(), m.len() + 20);
        assert_eq!(le32(&out, 4) as usize, out.len());
        assert_eq!(u16::from_le_bytes([out[0x3068d], out[0x3068e]]), 10);
        assert_eq!(
            u16::from_le_bytes([out[0x30d69 + 10], out[0x30d6a + 10]]),
            5
        );
        assert_eq!(i16::from_le_bytes([out[0x3062f], out[0x30630]]), 20);
        assert_eq!(le32(&out, 0x3075c + 10), 2);
        assert_eq!(le32(&out, 0x2f8c9), 20);
        assert_eq!(&out[0x306cb..0x306cb + 10], &[1; 10]);
    }

    fn sha256_hex(data: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn the_compiled_actions_are_in_the_repository_and_current() {
        assert_eq!(
            sha256_hex(ACTIONS),
            "2edc51a2e75270b7f2df9850fbca6245ad8841307a4d4d7013132cae26e991d3"
        );
        let source = fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../games/acit/game/menu_keycaps.as"
        ))
        .unwrap();
        assert_eq!(
            sha256_hex(&source),
            "a647e066c7611e4725b6f25c4d20746e6854618450bf392549d90a75042a9e15",
            "menu_keycaps.as changed: recompile the actions"
        );
        // JPEXS 26.6 `-importScript` compiles both, each as the one DoAction of an empty movie.
        let source = fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../games/acit/game/menu_options.as"
        ))
        .unwrap();
        assert_eq!(
            (
                sha256_hex(&source).as_str(),
                sha256_hex(OPTION_PAGES).as_str()
            ),
            (
                "10d4b1e18d77548c4a34af40825ff9bee83655d5762f1d47492cd56e29fe523b",
                "c5054be6cfb727fd6d7fe64facd2fbe62a16d23341eba2c09c95ccbf125b67b2"
            ),
            "menu_options.as changed: recompile it"
        );
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn gitignore_keeps_the_actions() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let Ok(status) = std::process::Command::new("git")
            .args(["-C", root, "check-ignore", "--no-index", "-q"])
            .arg("games/acit/game/menu_keycaps.actions.bin")
            .status()
        else {
            return; // no git here
        };
        assert_eq!(
            status.code(),
            Some(1),
            ".gitignore ignores the compiled actions"
        );
    }
}
