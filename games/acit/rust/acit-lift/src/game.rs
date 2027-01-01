//! A game other than A Crack in Time, as its `games/<game>/game.toml` describes it: which
//! executable, where its Lua and SPU code sits, and how the runtime's memory is laid out for it.
//! A Crack in Time has no such file: its tables are in the tools themselves.
//!
//! ```toml
//! title = "Ratchet & Clank: Into the Nexus"
//! title_id = "BCUS99245"
//! version = "1.00"
//! elf_sha256 = "ca1a..."      # all 64 digits
//! code_end = 0xA10000         # optional: nothing from here on is code
//!
//! [boot]                      # each optional: the runtime's own value without it
//! gcm_window = 0xE0100000     # the 16 MB window of the RSX's control words and labels
//! mapper_base = 0x40000000    # the first address sys_mmapper hands out
//! env = { NAME = "value" }    # runtime switches the game needs, where nobody has set them
//! max_fps = 60                # the most frames a second, whatever the player picks (only for a game that
//!                             # waits for vblanks; a test lifts it with APH_GAME_MAX_FPS=0)
//! frame_vblanks = 2           # the vblanks the game waits for each frame (1 without it)
//!
//! [[boot.patch]]              # a 32-bit word of the game's data, changed before the game starts
//! address = 0x8AA558          # (APH_GAME_PATCHES=0 leaves them all out). In the program's
//!                             # zeroed data from is 0
//! from = 0x3C5A740E
//! to = 0x3A83126F
//! in_code = true              # only for a number the program loads from between its functions;
//!                             # an instruction is refused, as the lift holds those itself
//!
//! [lua]                       # optional: the guest's setjmp and longjmp
//! setjmp = 0xA084CC
//! longjmp = 0xA085F0
//!
//! [[constant]]                # a 32-bit constant one function loads (lis, ori)
//! function = 0x5F6DC8
//! from = 0x0BE420E0
//! to = 0x5F2EDC00
//!
//! [[store_byte]]              # the byte one function stores at an offset, always `value`: an option's
//! function = 0x35EE40         # default
//! offset = 0x2B
//! value = 0
//!
//! [frame_count]               # optional: code that reads the frame counter as time gets a count
//! clock = 0x10731D00          # of `hz` a second (APH_GAME_PATCHES=0: the counter). The game's
//! tick = 0x69B200             # clock (counter at +0xD0, step at +0x44), and what ticks it
//! hz = 60                     # the frame rate a console holds the game to: 60 or 30
//!
//! [[frame_count.reader]]
//! load = 0x4AC44              # the instruction that reads the counter
//! kind = "gate"               # "every N frames"; "plain" for elapsed times and thresholds
//! every = 8                   # a gate's N: needed when it tests a remainder other than 0
//!
//! [half_step]                 # optional, with [frame_count]: above its hz, jumps are as high as
//!                             # at it (APH_HALF_STEP=0: as the game makes them)
//! load = 0x504F34             # where the move loads gravity's share of an object's speed
//! pull = 0x508400             # the function that lets gravity change that share
//! measure = 0x504550          # the one that measures the push after the move
//! steepest = 40               # a push that grows by more a second was set, not grown
//! push = 0x1818C0             # the function that lets a jump's push grow
//! wind_up = 0x182170          # the one that ends the wind-up before it (wind_up.rs)
//!                             # or, for a jump with a speed apart from the pull's share:
//! load = 0x2CB468             # where the move loads the pull's share
//! contact = 0x2CB68C          # and where it does again, sliding off something
//! pull = 0x2CCB70             # the function that pulls
//! gains = [0x1801F0]          # where the held button's gain is added to the jump's own speed
//!
//! [[spu.policy]]              # a raw SPURS policy module, lifted at LS 0xA00
//! name = "pm_igpm"
//! address = 0xC14800
//! size = 0x230
//! sizes = [0x200, 0x280]      # optional: the sizes the game may give it
//! entries = [0xA2C]           # optional: functions nothing in it branches to
//! image = 2                   # optional: the image id its functions get
//!
//! [[spu.block]]               # code a policy module copies into local store
//! name = "igpm_rt"
//! address = 0xC14A80
//! size = 0x580
//! base = 0x3F580
//! entries = [0x3F5A0]         # optional
//! code_end = 0x3FA00          # optional
//!
//! [[spu.jobs]]                # where to look for job modules (four `ila r2` words)
//! from = 0xC15000
//! to = 0xD19B00
//! relocatable = false         # true: also lifted to run wherever a parent job loads them
//!
//! [[spu.module]]              # a module without a header, which its parent job copies into place
//! address = 0x8CE900
//! size = 0xBC0
//! base = 0x1A930              # where in local store; without it, wherever the parent likes
//! entries = [0x120]           # optional: offsets of functions besides its start
//!
//! [spu]
//! wws_jobs = true             # the executable's own WWS job modules (0xC0DEC0DE headers)
//! direct_exits = true         # optional: they jump straight to targets the lift knows
//! wws_entries = [0x5300]      # optional: where they are entered through a pointer or a return the
//!                             # lift can't see. Local store addresses, tried in every module
//!
//! [[spu.raw]]                 # a program the PPU copies into a raw SPU's local store itself
//! name = "igCollBroadSpu"
//! address = 0x10175180
//! size = 0x6DA0
//! base = 0x60                 # where in local store it is copied
//! entry = 0x100               # and started
//! varies = [0x6D50, 0x50]     # optional: offset and size of what the PPU fills in first
//! entries = [0x1C98]          # optional: more places it is entered at, in local store
//! ```

use crate::Result;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// The file's name in the game's folder.
pub const FILE: &str = "game.toml";
/// The game's constants for the engine ([`Game::boot_c`]), in the lift's host folder.
pub const BOOT_FILE: &str = "game_boot.c";
/// The layout of that file's table.
pub const BOOT_VERSION: u32 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Game {
    pub title: String,
    pub title_id: String,
    pub version: String,
    pub elf_sha256: String,
    pub code_end: Option<u64>,
    #[serde(default)]
    pub boot: Boot,
    pub lua: Option<Lua>,
    #[serde(default, rename = "constant")]
    pub constants: Vec<Constant>,
    #[serde(default, rename = "store_byte")]
    pub store_bytes: Vec<StoreByte>,
    pub frame_count: Option<FrameCount>,
    pub half_step: Option<HalfSteps>,
    #[serde(default)]
    pub spu: Spu,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Boot {
    pub gcm_window: Option<u32>,
    pub mapper_base: Option<u32>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub max_fps: Option<u32>,
    pub frame_vblanks: Option<u32>,
    #[serde(default, rename = "patch")]
    pub patches: Vec<Patch>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub address: u32,
    pub from: u32,
    pub to: u32,
    /// The word is in a code segment: a number kept beside the functions that load it.
    #[serde(default)]
    pub in_code: bool,
}

/// `s` as a C string literal: anything but plain ASCII in octal, which ends after three digits.
fn c_string(s: &str) -> String {
    let mut text = String::from("\"");
    for b in s.bytes() {
        if matches!(b, b' '..=b'~') && !matches!(b, b'"' | b'\\' | b'?') {
            text.push(b as char);
        } else {
            text += &format!("\\{b:03o}");
        }
    }
    text + "\""
}

/// Every patch changes a word of its own.
fn check_patch_table(patches: &[Patch]) -> Result<()> {
    for (i, p) in patches.iter().enumerate() {
        let at = |e: &str| Err(format!("boot.patch {:#X}: {e}", p.address));
        if p.address % 4 != 0 {
            return at("the address must be 4-byte aligned");
        }
        if p.from == p.to {
            return at("from and to are the same");
        }
        if patches[..i].iter().any(|q| q.address == p.address) {
            return at("overlaps another patch");
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lua {
    pub setjmp: u32,
    pub longjmp: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Constant {
    pub function: u32,
    pub from: u32,
    pub to: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreByte {
    pub function: u32,
    pub offset: u16,
    pub value: u8,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrameCount {
    pub clock: u32,
    pub tick: u32,
    pub hz: u32,
    #[serde(default, rename = "reader")]
    pub readers: Vec<Reader>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reader {
    pub load: u32,
    pub kind: Kind,
    pub every: Option<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Gate,
    Plain,
}

/// `[half_step]`, by how the game's jump keeps its speed.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum HalfSteps {
    Measured(HalfStep),
    Apart(ApartStep),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HalfStep {
    pub load: u32,
    pub pull: u32,
    pub measure: u32,
    pub steepest: u32,
    pub push: u32,
    pub wind_up: u32,
}

/// See `half_step_apart.rs`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApartStep {
    pub load: u32,
    pub contact: u32,
    pub pull: u32,
    pub gains: Vec<u32>,
}

fn check_half_step(t: &HalfSteps, clock: Option<&FrameCount>) -> Result<()> {
    if clock.is_none() {
        return Err("half_step: it needs [frame_count]'s clock and hz".into());
    }
    let addresses = match t {
        HalfSteps::Measured(t) => vec![t.load, t.pull, t.measure, t.push, t.wind_up],
        HalfSteps::Apart(t) => [&[t.load, t.contact, t.pull], &t.gains[..]].concat(),
    };
    if addresses.iter().any(|a| a % 4 != 0) {
        return Err("half_step: the addresses must be 4-byte aligned".into());
    }
    match t {
        HalfSteps::Measured(t) if !(1..1000).contains(&t.steepest) => {
            return Err("half_step: steepest is from 1 to 999".into());
        }
        HalfSteps::Apart(t) if t.gains.is_empty() => return Err("half_step: no gains".into()),
        _ => {}
    }
    Ok(())
}

/// Every reader is another load, and only a gate has turns.
fn check_frame_count(t: &FrameCount) -> Result<()> {
    if t.clock == 0 || t.clock % 4 != 0 || t.readers.is_empty() {
        return Err("frame_count: a 4-byte aligned clock and at least one reader".into());
    }
    if !matches!(t.hz, 30 | 60) {
        return Err("frame_count: hz is 30 or 60".into());
    }
    for (i, r) in t.readers.iter().enumerate() {
        let at = |e: &str| Err(format!("frame_count.reader {:#X}: {e}", r.load));
        if r.load % 4 != 0 || t.readers[..i].iter().any(|q| q.load == r.load) {
            return at("listed twice, or not 4-byte aligned");
        }
        if r.every.is_some_and(|n| n < 2 || r.kind == Kind::Plain) {
            return at("every is a gate's, from 2");
        }
    }
    Ok(())
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spu {
    #[serde(default)]
    pub policy: Vec<Policy>,
    #[serde(default, rename = "block")]
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub jobs: Vec<Jobs>,
    #[serde(default)]
    pub wws_jobs: bool,
    /// The [`Spu::wws_jobs`] jump straight to a target the lift knows.
    #[serde(default)]
    pub direct_exits: bool,
    /// More entries of the [`Spu::wws_jobs`], offered to every module that spans them.
    #[serde(default)]
    pub wws_entries: Vec<u32>,
    #[serde(default)]
    pub raw: Vec<Raw>,
    #[serde(default, rename = "module")]
    pub modules: Vec<ListedModule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub name: String,
    pub address: u64,
    pub size: u64,
    /// The first and last size to register, 16 bytes apart: the runtime knows a module by a
    /// hash over the size the game gives it. Without it, [`Policy::size`] only.
    pub sizes: Option<[u64; 2]>,
    #[serde(default)]
    pub entries: Vec<u64>,
    /// The runtime knows the WWS job manager of a game with [`Spu::wws_jobs`] by image 2.
    /// Without it, the next number from 100.
    pub image: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub base: u64,
    #[serde(default)]
    pub entries: Vec<u64>,
    pub code_end: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jobs {
    pub from: u64,
    pub to: u64,
    #[serde(default)]
    pub relocatable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raw {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub base: u64,
    pub entry: u64,
    #[serde(default)]
    pub entries: Vec<u64>,
    /// The bytes the PPU writes before each copy, which can't tell the program: their offset
    /// in it and their size.
    pub varies: Option<[u64; 2]>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListedModule {
    pub address: u64,
    pub size: u64,
    pub base: Option<u64>,
    #[serde(default)]
    pub entries: Vec<u64>,
}

/// Every listed module stands alone: on 16 bytes, inside local store, and on nothing else the
/// file names.
fn check_modules(spu: &Spu) -> Result<()> {
    let mut taken: Vec<(u64, u64)> = (spu.jobs.iter().map(|j| (j.from, j.to)))
        .chain(spu.policy.iter().map(|p| (p.address, p.address + p.size)))
        .chain(spu.blocks.iter().map(|b| (b.address, b.address + b.size)))
        .chain(spu.raw.iter().map(|r| (r.address, r.address + r.size)))
        .collect();
    for m in &spu.modules {
        let at = |e: &str| Err(format!("spu.module {:#X}: {e}", m.address));
        // Without a base it is lifted at 0x10000.
        let base = m.base.unwrap_or(0x10000);
        if m.address % 16 != 0 || base % 16 != 0 || m.size % 4 != 0 {
            return at("address and base must be 16-byte aligned, size 4-byte aligned");
        }
        if m.size < 16 || base.checked_add(m.size).is_none_or(|end| end > 0x40000) {
            return at("smaller than 16 bytes, or outside local store");
        }
        if m.entries.iter().any(|&e| e >= m.size || e % 4 != 0) {
            return at("an entry is outside it or not 4-byte aligned");
        }
        let Some(end) = m.address.checked_add(m.size) else {
            return at("outside the address space");
        };
        if let Some(t) = taken.iter().find(|t| m.address < t.1 && t.0 < end) {
            return at(&format!("overlaps {:#X}..{:#X}", t.0, t.1));
        }
        taken.push((m.address, end));
    }
    Ok(())
}

/// Letters, digits and `extra`, and not empty: what may go into a path or a C name.
fn plain(what: &str, s: &str, extra: &str) -> Result<()> {
    let ok = |c: char| c.is_ascii_alphanumeric() || extra.contains(c);
    if !s.is_empty() && s.chars().all(ok) && !s.starts_with('.') {
        Ok(())
    } else {
        Err(format!("{what} \"{s}\": letters, digits and {extra} only"))
    }
}

impl Game {
    /// The game described in `dir` (games/<game>).
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(FILE);
        let at = |e: String| format!("{}: {e}", path.display());
        let text = std::fs::read_to_string(&path).map_err(|e| at(e.to_string()))?;
        Self::parse(&text).map_err(at)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let g: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        plain("title_id", &g.title_id, "")?;
        plain("version", &g.version, ".")?;
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        if g.elf_sha256.len() != 64 || !g.elf_sha256.bytes().all(hex) {
            return Err("elf_sha256: 64 lower-case hex digits".into());
        }
        for name in g.boot.env.keys() {
            plain("boot.env", name, "_")?;
        }
        if g.boot
            .env
            .values()
            .chain([&g.title])
            .any(|s| s.contains('\0'))
        {
            return Err("title and boot.env: no NUL".into());
        }
        // 0 in the engine's table is a value the game doesn't give.
        if [g.boot.gcm_window, g.boot.mapper_base].contains(&Some(0)) {
            return Err("boot.gcm_window and boot.mapper_base: not 0".into());
        }
        if g.boot.max_fps.is_some_and(|n| n < 30) {
            return Err("boot.max_fps: 30 or more".into());
        }
        if g.boot.frame_vblanks.is_some_and(|n| !(1..=8).contains(&n)) {
            return Err("boot.frame_vblanks: 1 to 8".into());
        }
        for p in &g.spu.policy {
            plain("spu.policy name", &p.name, "_")?;
            let sizes = p.sizes.unwrap_or([p.size; 2]);
            if p.size == 0 || sizes[0] == 0 || sizes[0] > sizes[1] {
                return Err(format!("{}: sizes must be a first and a last size", p.name));
            }
        }
        for b in &g.spu.blocks {
            plain("spu.block name", &b.name, "_")?;
            if b.size == 0 || b.base.checked_add(b.size).is_none_or(|end| end > 0x40000) {
                return Err(format!("{}: outside local store", b.name));
            }
        }
        if g.spu
            .wws_entries
            .iter()
            .any(|a| a % 4 != 0 || *a >= 0x40000)
        {
            return Err("spu.wws_entries: not an instruction in local store".into());
        }
        for r in &g.spu.raw {
            plain("spu.raw name", &r.name, "_")?;
            let end = r.base.checked_add(r.size).filter(|&end| end <= 0x40000);
            if r.size == 0 || end.is_none_or(|end| !(r.base..end).contains(&r.entry)) {
                return Err(format!("{}: outside local store, or its entry is", r.name));
            }
            let inside = |a: &u64| a % 4 == 0 && (r.base..r.base + r.size).contains(a);
            if !r.entries.iter().all(inside) {
                return Err(format!("{}: entries are not inside it", r.name));
            }
            let [at, len] = r.varies.unwrap_or_default();
            if at.checked_add(len).is_none_or(|end| end > r.size) {
                return Err(format!("{}: varies is not inside it", r.name));
            }
        }
        for j in &g.spu.jobs {
            if j.from >= j.to || j.from % 16 != 0 {
                return Err(format!(
                    "spu.jobs {:#X}..{:#X}: from must be 16-byte aligned and below to",
                    j.from, j.to
                ));
            }
        }
        check_patch_table(&g.boot.patches)?;
        g.frame_count.as_ref().map_or(Ok(()), check_frame_count)?;
        let half_step = g.half_step.as_ref();
        half_step.map_or(Ok(()), |t| check_half_step(t, g.frame_count.as_ref()))?;
        check_modules(&g.spu)?;
        Ok(g)
    }

    /// The name of its lift's folder under out/.
    pub fn profile(&self) -> String {
        format!("{}-{}", self.title_id, self.version)
    }

    /// The game's constants as the C file the build links into the engine, which reads them
    /// through `BootFile` in crates/engine/src/boot/game.rs: the two layouts go together, and
    /// [`BOOT_VERSION`] changes with them.
    pub fn boot_c(&self) -> String {
        let b = &self.boot;
        let mut text = String::from(
            "/* Written by Aphelion's build from the game's game.toml. */\n#include <stdint.h>\n\n",
        );
        let mut table = |kind: &str, name: &str, rows: Vec<String>| {
            if rows.is_empty() {
                return "0".to_owned();
            }
            text += &format!("static {kind} = {{\n    {},\n}};\n", rows.join(",\n    "));
            name.to_owned()
        };
        let patches = table(
            "const uint32_t patches[][3]",
            "patches",
            (b.patches.iter())
                .map(|p| format!("{{{:#010X}, {:#010X}, {:#010X}}}", p.address, p.from, p.to))
                .collect(),
        );
        let env = table(
            "const char *const env[][2]",
            "env",
            (b.env.iter())
                .map(|(k, v)| format!("{{{}, {}}}", c_string(k), c_string(v)))
                .collect(),
        );
        text += &format!(
            "const struct {{\n    uint32_t version, gcm_window, mapper_base, max_fps, frame_vblanks, patch_count, env_count, unused;\n    const char *title;\n    const uint32_t (*patches)[3];\n    const char *const (*env)[2];\n}} aph_game_boot = {{\n    {BOOT_VERSION}, {:#X}, {:#X}, {}, {}, {}, {}, 0,\n    {},\n    {patches},\n    {env},\n}};\n",
            b.gcm_window.unwrap_or(0),
            b.mapper_base.unwrap_or(0),
            b.max_fps.unwrap_or(0),
            b.frame_vblanks.unwrap_or(1),
            b.patches.len(),
            b.env.len(),
            c_string(&self.title),
        );
        text
    }

    /// Refuses a [[boot.patch]] that isn't in the executable's data, or whose `from` isn't what
    /// is there.
    pub fn check_patches(&self, elf: &[u8]) -> Result<()> {
        if self.boot.patches.is_empty() {
            return Ok(());
        }
        let data = crate::spu::data_segments(elf);
        let code: Vec<_> = crate::spu::segments(elf)
            .into_iter()
            .filter(|s| !data.contains(s))
            .collect();
        for p in &self.boot.patches {
            let at = |e: String| Err(format!("boot.patch {:#X}: {e}", p.address));
            let is = match crate::spu::read(
                elf,
                if p.in_code { &code } else { &data },
                p.address.into(),
                4,
            ) {
                Some(word) => u32::from_be_bytes([word[0], word[1], word[2], word[3]]),
                None if p.in_code => return at("not in a code segment of the executable".into()),
                None if crate::spu::is_bss(elf, p.address.into(), 4) => 0,
                None => return at("not in a data segment of the executable".into()),
            };
            if is != p.from {
                return at(format!(
                    "the executable has {is:#010X}, not {:#010X}",
                    p.from
                ));
            }
            if p.in_code
                && let Err(e) = Self::check_number(elf, &code, &data, p.address)
            {
                return at(e);
            }
        }
        Ok(())
    }

    /// Whether the word at `at`, in one of the segments `code`, is a number and no instruction.
    fn check_number(
        elf: &[u8],
        code: &[(u64, u64, u64)],
        data: &[(u64, u64, u64)],
        at: u32,
    ) -> Result<()> {
        let bytes = |&(_, off, size): &(u64, u64, u64)| &elf[off as usize..(off + size) as usize];
        let holds = |s: &&(u64, u64, u64)| (s.0..s.0 + s.2).contains(&at.into());
        let Some(s) = code.iter().find(holds) else {
            return Err("not in a code segment of the executable".into());
        };
        // The data holds every function descriptor, so also the address of each function that is
        // called through one.
        let entry = |a: u32| {
            let a = a.to_be_bytes();
            (data.iter()).any(|s| bytes(s).as_chunks().0.contains(&a))
        };
        crate::code_number::check(bytes(s), s.0 as u32, at, entry)
    }

    /// Refuses an executable with another SHA-256 than game.toml's.
    pub fn check_digest(&self, digest: &str) -> Result<()> {
        if digest == self.elf_sha256 {
            return Ok(());
        }
        Err(format!(
            "This executable's SHA-256 is {digest}, not the {} of {} {}: another version, whose \
             addresses differ",
            self.elf_sha256, self.title_id, self.version
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ca1a1a293d211095fc834eaaa10cd5fa9248b0e0328919fdeadeed1675c52c3f";
    const HEAD: &str = "title = \"T\"\ntitle_id = \"BCUS00000\"\nversion = \"1.00\"\nelf_sha256 = \"ca1a1a293d211095fc834eaaa10cd5fa9248b0e0328919fdeadeed1675c52c3f\"\n";

    fn error(more: &str) -> String {
        Game::parse(&format!("{HEAD}{more}")).unwrap_err()
    }

    #[test]
    fn nexus_is_described() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../nexus");
        let g = Game::load(&dir).unwrap();
        assert_eq!(g.profile(), "BCUS99245-1.00");
        assert_eq!(g.spu.jobs.len(), 6);
        assert_eq!(g.lua.unwrap().setjmp, 0x00A0_84CC);
        assert_eq!((g.boot.max_fps, g.boot.frame_vblanks), (Some(60), Some(2)));
    }

    #[test]
    fn tools_of_destruction_and_quest_for_booty_are_described() {
        for (name, profile) in [("tod", "BCUS98127-1.00"), ("qfb", "BCES00301-1.00")] {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../..")
                .join(name);
            let g = Game::load(&dir).unwrap();
            assert_eq!(g.profile(), profile);
            assert!(g.spu.wws_jobs && g.spu.jobs.is_empty());
            assert_eq!(g.spu.policy[0].image, Some(2));
            assert_eq!(g.spu.raw[0].varies, Some([0x6D50, 0x50]));
        }
    }

    #[test]
    fn the_engine_gets_its_constants() {
        let g = Game::parse(&format!("{HEAD}[boot]\ngcm_window = 0x10\n")).unwrap();
        assert!(g.boot_c().ends_with(
            "aph_game_boot = {\n    1, 0x10, 0x0, 0, 1, 0, 0, 0,\n    \"T\",\n    0,\n    0,\n};\n"
        ));
        let g = Game::parse(&format!(
            "{HEAD}[boot]\nenv = {{ A = \"0\", B_C = \"x\" }}\n"
        ))
        .unwrap();
        let c = g.boot_c();
        assert!(c.contains("env[][2] = {\n    {\"A\", \"0\"},\n    {\"B_C\", \"x\"},\n};"));
        assert!(c.ends_with("1, 0x0, 0x0, 0, 1, 0, 2, 0,\n    \"T\",\n    0,\n    env,\n};\n"));
    }

    #[test]
    fn the_frame_limit_reaches_the_engine() {
        let g = Game::parse(&format!("{HEAD}[boot]\nmax_fps = 60\nframe_vblanks = 2\n")).unwrap();
        assert!(g.boot_c().contains("1, 0x0, 0x0, 60, 2, 0, 0, 0,"));
        assert!(error("[boot]\nmax_fps = 0").contains("max_fps"));
        assert!(error("[boot]\nframe_vblanks = 0").contains("frame_vblanks"));
    }

    #[test]
    fn c_strings_are_escaped() {
        assert_eq!(c_string("R&C: a\"b\\?"), "\"R&C: a\\042b\\134\\077\"");
        assert_eq!(c_string("é1"), "\"\\303\\2511\"");
        assert!(error("[boot]\nmapper_base = 0").contains("mapper_base"));
        assert!(error("[boot]\nenv = { A = \"\\u0000\" }").contains("NUL"));
    }

    fn patches(table: &[(u32, u32, u32)]) -> String {
        (table.iter())
            .map(|(a, f, t)| format!("[[boot.patch]]\naddress = {a}\nfrom = {f}\nto = {t}\n"))
            .collect()
    }

    #[test]
    fn patches_reach_the_engine() {
        let g = Game::parse(&format!(
            "{HEAD}{}",
            patches(&[(0x104, 1, 2), (0x108, 3, 4)])
        ))
        .unwrap();
        let c = g.boot_c();
        assert!(c.contains("patches[][3] = {\n    {0x00000104, 0x00000001, 0x00000002},\n    {0x00000108, 0x00000003, 0x00000004},\n};"));
        assert!(c.ends_with("1, 0x0, 0x0, 0, 1, 2, 0, 0,\n    \"T\",\n    patches,\n    0,\n};\n"));
    }

    #[test]
    fn patch_mistakes_are_named() {
        let mistake = |t: &[(u32, u32, u32)]| error(&patches(t));
        assert!(mistake(&[(0x102, 1, 2)]).contains("aligned"));
        assert!(mistake(&[(0x104, 1, 1)]).contains("the same"));
        assert!(
            mistake(&[(0x104, 1, 2), (0x108, 1, 2), (0x104, 1, 3)]).contains("0x104: overlaps")
        );
        assert!(error("[[boot.patch]]\naddress = 4\nto = 1").contains("from"));
    }

    /// Code at 0x1000 and data at 0x2000, 16 bytes each in the file and 32 in memory.
    fn elf() -> Vec<u8> {
        let mut d = vec![0u8; 0xD0];
        d[0x20..0x28].copy_from_slice(&0x40u64.to_be_bytes());
        d[0x36..0x38].copy_from_slice(&0x38u16.to_be_bytes());
        d[0x38..0x3A].copy_from_slice(&2u16.to_be_bytes());
        for (at, flags, off, vaddr) in [(0x40, 5u32, 0xB0u64, 0x1000u64), (0x78, 6, 0xC0, 0x2000)] {
            d[at..at + 4].copy_from_slice(&1u32.to_be_bytes());
            d[at + 4..at + 8].copy_from_slice(&flags.to_be_bytes());
            d[at + 8..at + 16].copy_from_slice(&off.to_be_bytes());
            d[at + 16..at + 24].copy_from_slice(&vaddr.to_be_bytes());
            d[at + 32..at + 40].copy_from_slice(&16u64.to_be_bytes());
            d[at + 40..at + 48].copy_from_slice(&32u64.to_be_bytes());
            d[off as usize + 4..off as usize + 8].copy_from_slice(&7u32.to_be_bytes());
        }
        d
    }

    #[test]
    fn patches_are_checked_against_the_executable() {
        let check = |address, from| {
            let g = Game::parse(&format!("{HEAD}{}", patches(&[(address, from, 9)]))).unwrap();
            g.check_patches(&elf())
        };
        check(0x2004, 7).unwrap();
        assert!(check(0x2004, 8).unwrap_err().contains("has 0x00000007"));
        // Memory the file doesn't fill holds zeros.
        check(0x2010, 0).unwrap();
        assert!(check(0x2010, 7).unwrap_err().contains("has 0x00000000"));
        // Code, and nothing at all.
        for address in [0x1004, 0x3000] {
            assert!(check(address, 7).unwrap_err().contains("data segment"));
        }
        // A code segment's zeros, a word partly in the file, and one past the end.
        for address in [0x1010, 0x201E, 0x2020] {
            assert!(!crate::spu::is_bss(&elf(), address, 4), "{address:#X}");
        }
        assert!(crate::spu::is_bss(&elf(), 0x201C, 4));
        assert!(!crate::spu::is_bss(&elf(), 0x200E, 4));
        // A number between functions, when the profile says so.
        let in_code = |address| {
            let text = patches(&[(address, 7, 9)]) + "\nin_code = true\n";
            let g = Game::parse(&format!("{HEAD}{text}")).unwrap();
            g.check_patches(&elf())
        };
        assert!(in_code(0x1004).unwrap_err().contains("an instruction"));
        for address in [0x2004, 0x1010] {
            assert!(
                in_code(address)
                    .unwrap_err()
                    .contains("not in a code segment")
            );
        }
        Game::parse(HEAD).unwrap().check_patches(&[]).unwrap();
    }

    #[test]
    fn only_the_head_is_needed() {
        let g = Game::parse(HEAD).unwrap();
        assert!(g.lua.is_none() && g.code_end.is_none() && g.boot.gcm_window.is_none());
        assert!(g.spu.jobs.is_empty() && g.constants.is_empty());
    }

    #[test]
    fn another_executable_is_refused() {
        let g = Game::parse(HEAD).unwrap();
        g.check_digest(HASH).unwrap();
        let error = g.check_digest(&HASH.replace('9', "8")).unwrap_err();
        assert!(error.contains("another version"));
        assert!(g.check_digest(&HASH[..16]).is_err());
    }

    #[test]
    fn mistakes_are_named() {
        assert!(error("gcm_window = 1").contains("gcm_window"));
        assert!(error("[[spu.jobs]]\nfrom = 0x20\nto = 0x10").contains("below to"));
        assert!(error("[[spu.jobs]]\nfrom = 0x18\nto = 0x40").contains("aligned"));
        let block = "[[spu.block]]\nname = \"b\"\naddress = 0\nsize = 0x100\nbase = 0x3FFF0";
        assert!(error(block).contains("outside local store"));
        let raw = "[[spu.raw]]\nname = \"r\"\naddress = 0\nsize = 0x40\nbase = 0x60\nentry = ";
        assert!(error(&format!("{raw}0xA0")).contains("local store"));
        assert!(error(&format!("{raw}0x60\nvaries = [0x20, 0x24]")).contains("varies"));
        assert!(Game::parse(&format!("{HEAD}{raw}0x60\nvaries = [0x20, 0x20]")).is_ok());
        assert!(Game::parse(&format!("{HEAD}{raw}0x60\nentries = [0x64]")).is_ok());
        for bad in ["0x5C", "0xA0", "0x62"] {
            assert!(error(&format!("{raw}0x60\nentries = [{bad}]")).contains("entries"));
        }
        assert!(error("[spu]\nwws_entries = [0x4002]").contains("wws_entries"));
        assert!(error("[spu]\nwws_entries = [0x40000]").contains("wws_entries"));
        let module = |more: &str| error(&format!("[[spu.module]]\naddress = {more}"));
        assert!(module("0x18\nsize = 0x20").contains("aligned"));
        assert!(module("0x10\nsize = 0x22").contains("aligned"));
        assert!(module("0x10\nsize = 0x20\nbase = 0x3FFF0").contains("local store"));
        assert!(module("0x10\nsize = 0x20\nentries = [0x20]").contains("entry"));
        let (one, two) = (
            "0x10\nsize = 0x20",
            "\n[[spu.module]]\naddress = 0x20\nsize = 0x20",
        );
        assert!(module(&format!("{one}{two}")).contains("overlaps 0x10..0x30"));
        let jobs = "\n[[spu.jobs]]\nfrom = 0x20\nto = 0x100";
        assert!(module(&format!("{one}{jobs}")).contains("overlaps 0x20..0x100"));
        let g = Game::parse(&format!(
            "{HEAD}[[spu.module]]\naddress = {one}{}",
            two.replace("0x20\nsize", "0x30\nsize")
        ))
        .unwrap();
        assert_eq!((g.spu.modules.len(), g.spu.modules[0].base), (2, None));
        let policy = "[[spu.policy]]\nname = \"a b\"\naddress = 0\nsize = 16";
        assert!(error(policy).contains("a b"));
        assert!(Game::parse(&HEAD.replace("ca1a", "CA1A")).is_err());
        assert!(Game::parse(&HEAD.replace("ca1a", "")).is_err());
        assert!(Game::parse(&HEAD.replace("BCUS00000", "../x")).is_err());
        assert!(Game::parse(&HEAD.replace("1.00", "..")).is_err());
    }

    #[test]
    fn a_half_step_table_is_checked() {
        let count = "[frame_count]\nclock = 0x9000\ntick = 0x700\nhz = 60\n\
                     [[frame_count.reader]]\nload = 4\nkind = \"plain\"\n";
        let table = |count: &str, load: u32, steepest: u32| {
            Game::parse(&format!(
                "{HEAD}{count}[half_step]\nload = {load}\npull = 8\nmeasure = 12\nsteepest = {steepest}\npush = 16\nwind_up = 20\n"
            ))
        };
        assert!(table(count, 4, 40).unwrap().half_step.is_some());
        assert!(table("", 4, 40).is_err(), "no clock");
        assert!(table(count, 6, 40).is_err());
        assert!(table(count, 4, 0).is_err());
        let apart = |rest: &str| {
            Game::parse(&format!(
                "{HEAD}{count}[half_step]\nload = 4\npull = 8\n{rest}"
            ))
        };
        let both = "contact = 12\ngains = [16, 20]\n";
        assert!(matches!(
            apart(both).unwrap().half_step,
            Some(HalfSteps::Apart(t)) if t.gains == [16, 20]
        ));
        assert!(apart("contact = 12\ngains = []\n").is_err());
        assert!(apart("contact = 12\ngains = [17]\n").is_err());
        assert!(apart("contact = 12\n").is_err());
        assert!(apart(&format!("{both}measure = 24\nsteepest = 40\n")).is_err());
    }

    #[test]
    fn a_frame_count_table_is_checked() {
        let table = |readers: &str| {
            Game::parse(&format!(
                "{HEAD}[frame_count]\nclock = 0x9000\ntick = 0x700\n{readers}"
            ))
        };
        let reader =
            |load: u32, rest: &str| format!("[[frame_count.reader]]\nload = {load}\n{rest}\n");
        let good = reader(4, "kind = \"gate\"\nevery = 8") + &reader(8, "kind = \"plain\"");
        let hz = |hz: u32| table(&format!("hz = {hz}\n{good}"));
        assert_eq!(hz(30).unwrap().frame_count.unwrap().readers.len(), 2);
        assert!(hz(60).is_ok());
        assert!(hz(50).is_err());
        assert!(table(&good).is_err(), "no hz");
        for bad in [
            String::new(),
            reader(4, "kind = \"plain\"").repeat(2),
            reader(2, "kind = \"plain\""),
            reader(4, "kind = \"plain\"\nevery = 8"),
            reader(4, "kind = \"gate\"\nevery = 1"),
            reader(4, "kind = \"other\""),
        ] {
            assert!(table(&format!("hz = 60\n{bad}")).is_err(), "{bad}");
        }
    }
}
