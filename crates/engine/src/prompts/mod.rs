//! Button prompts that name the buttons the player presses (was games/acit/game/button_prompts.cpp,
//! desktop_prompts.h, hud_keycaps.h and controller_icons.h).
//!
//! With a DualSense (or another pad in the swapped layout, cellPad.c pad_swap) the port swaps
//! R1<->R2 and L1<->L2: R2 fires, L2 aims. The game's text still says "R1 to fire". Its strings
//! carry each button as a private-use character (E001 circle, E002 square, E003 cross, E004
//! triangle, E005 select, E006 start, E007 L1, E008 L2, E009 L3, E00A left stick, E00B R1, E00C
//! R2, E00D R3, E00E right stick, E00F-E014 d-pad, E015-E01A radar icons), which the fonts draw
//! as pictures: each font.dat (IGHW, glyph records of 16 bytes: code point, x, y, page, ...,
//! width and height bytes at +10 and +11) has the four shoulder buttons side by side on one
//! texture row (87x52 each: L1 x 0x3C, L2 x 0x97, R1 x 0xF2, R2 x 0x14D, y 0x74).
//!
//! So instead of editing every string, the fonts' L1/L2 and R1/R2 records trade their pictures
//! (everything but the code point) while a swapped layout is active. A thread finds the records
//! in guest memory (a few scans while the game starts and loads levels) and keeps them in step
//! with the layout; a record's own x says which picture it holds, so nothing is remembered and
//! a rescan can't swap twice. "Bumpers and triggers: swapped" trades both pairs on top.
//!
//! The HUD's own pictures are not text: the Kinetic Tether's "R2 + [square]" (183x52 DXT5), the
//! face buttons' 52x52 pictures and the quick select ring's "L1"/"R1" badges (48x44), listed in
//! the HUD's texture table (32-byte entries: RSX offset, format at +6, width and height at +0x18,
//! pitch at +0x1E). They are redrawn in guest memory: the tether's key as the font's R1, the
//! badges' "1" as the font's "2", and with keyboard prompts or a non-PlayStation pad every
//! button picture as a keycap or that controller's own picture ([`draw`]). The game's blocks are
//! kept to put back. APH_PROMPT_SWAP=0 turns it all off; APH_PROMPT_LAYOUT=<n> forces a layout
//! and APH_PROMPT_QS=1 the quick select state (tests).

mod badge;
mod draw;
mod dxt;
mod host;
mod hud;
#[rustfmt::skip]
#[allow(clippy::all, clippy::pedantic, clippy::nursery)]
mod icons;
mod scan;
#[cfg(test)]
mod tests;

use crate::prompt_map::{PadContext, ShoulderPrompts, SwapConfig};
use crate::tether_prompt::{TetherArt, TetherLatch, classify_tether_art};
use draw::{KEY, Rect, Style};
pub use host::{Live, start};
use icons::ICON_FOR;

/// What the prompts need from the game: guest memory and how to read it safely, the RSX
/// address map and cellPad.c's answers.
pub trait Host {
    /// Guest address 0 in this process (`vm_base`).
    fn base(&self) -> *mut u8;
    /// Whether guest `[ea, ea + n)` is committed and readable.
    fn readable(&self, ea: u32, n: u32) -> bool;
    /// Where the readable memory that holds `ea` ends (0: none); it may stop looking 128 KB on.
    fn readable_end(&self, ea: u32) -> u32;
    /// `cellGcmResolveLocated`: an RSX offset (`local` 1 for video memory) as a guest address.
    fn resolve(&self, local: i32, offset: u32) -> u32;
    /// Each stretch `[s, e)` of guest 0x10000..0x40000000 that may hold anything but zeros, with
    /// the end of the readable range it is in (past `e` that range reads as zeros).
    fn stretches(&self, f: &mut dyn FnMut(u32, u32, u32));
    /// The committed, readable ranges of guest 0x10000..0x40000000 (diagnostics and checks).
    fn regions(&self, f: &mut dyn FnMut(u32, u32));
    /// cellPad.c: the SDL input that presses the game's button `btn` now (-2: not read yet).
    fn pad_input_for(&self, btn: u32) -> i32;
    /// The `APH_BIND_<name>` setting.
    fn binding(&self, name: &str) -> Option<String>;
}

/// cellPad.c's state, read once a tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pad {
    /// The prompts show keys.
    pub keyboard: bool,
    /// 0 PlayStation (or none), 1 Xbox-style, 2 Switch, 3 PlayStation remapped.
    pub family: i32,
    /// 0 PS3 layout, 1 PS pad swapped, 2 other pad swapped.
    pub layout: i32,
    /// Bumpers and triggers swapped.
    pub shoulder_swap: bool,
    /// The quick select ring is open (TRIANGLE held).
    pub quickselect: bool,
    /// Ratchet is on hoverboots.
    pub hoverboots: bool,
}

const L1X: u16 = 0x3C;
const L2X: u16 = 0x97;
const R1X: u16 = 0xF2;
const R2X: u16 = 0x14D;
const ROW_Y: u16 = 0x74;

const KEY_W: i32 = 87;
const KEY_H: i32 = 52;
const KEY_COLS: usize = 22;
const HUD_W: i32 = 183;
const HUD_PITCH: u32 = 736;
const HUD_ROWS: usize = (KEY_H as usize).div_ceil(4);
const KEY_BYTES: usize = HUD_ROWS * KEY_COLS * 16;
const HUD_BYTES: usize = HUD_ROWS * HUD_PITCH as usize;

const BADGE_W: i32 = 48;
const BADGE_H: i32 = 44;
const BADGE_PITCH: u32 = 192;
const BADGE_BYTES: usize = 11 * BADGE_PITCH as usize;

const FACE_W: i32 = 52;
const FACE_COLS: usize = 13;
const FACE_PITCH: u32 = 208;
const FACE_BYTES: usize = 13 * FACE_PITCH as usize;

/// E001 + key: the game's `CELL_PAD_CTRL_*` bit.
const GLYPH_BUTTON: [u32; 20] = [
    1 << 13,
    1 << 15,
    1 << 14,
    1 << 12,
    1 << 0,
    1 << 3,
    1 << 10,
    1 << 8,
    1 << 1,
    0,
    1 << 11,
    1 << 9,
    1 << 2,
    0,
    1 << 4,
    1 << 6,
    1 << 7,
    1 << 5,
    0,
    0,
];

// ---- guest memory --------------------------------------------------------------------------

/// Guest memory at `base`. Other threads write it while the prompts read it, so every access
/// is a copy through a raw pointer, never a Rust reference into it.
#[derive(Clone, Copy)]
struct Vm(*mut u8);

impl Vm {
    fn read(self, ea: u32, out: &mut [u8]) {
        // SAFETY: the callers checked `[ea, ea + out.len())` readable.
        unsafe {
            std::ptr::copy_nonoverlapping(self.0.add(ea as usize), out.as_mut_ptr(), out.len())
        }
    }
    fn vec(self, ea: u32, n: usize) -> Vec<u8> {
        let mut v = vec![0; n];
        self.read(ea, &mut v);
        v
    }
    fn write(self, ea: u32, b: &[u8]) {
        // SAFETY: as `read`; guest memory is writable where it is readable.
        unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), self.0.add(ea as usize), b.len()) }
    }
    fn b8(self, ea: u32) -> u8 {
        // SAFETY: as `read`.
        unsafe { self.0.add(ea as usize).read() }
    }
    fn be16(self, ea: u32) -> u16 {
        u16::from(self.b8(ea)) << 8 | u16::from(self.b8(ea + 1))
    }
    fn be32(self, ea: u32) -> u32 {
        u32::from(self.be16(ea)) << 16 | u32::from(self.be16(ea + 2))
    }
    fn eq(self, ea: u32, b: &[u8]) -> bool {
        self.vec(ea, b.len()) == b
    }
}

/// The E007 record of a font at `ea`: the four shoulder records (E007 at +0, E008 +16, E00B
/// +64, E00C +80) are there, in either state. 0 not a font, else 1 + (L1/L2 traded) + 2 *
/// (R1/R2 traded).
fn font_state(vm: Vm, ea: u32) -> i32 {
    let code = |k: u32| vm.be16(ea + k);
    if code(0) != 0xE007 || code(16) != 0xE008 || code(64) != 0xE00B || code(80) != 0xE00C {
        return 0;
    }
    for k in [0, 16, 64, 80] {
        if vm.be16(ea + k + 4) != ROW_Y || vm.b8(ea + k + 10) != 0x57 || vm.b8(ea + k + 11) != 0x34
        {
            return 0;
        }
    }
    let (l1, l2, r1, r2) = (
        vm.be16(ea + 2),
        vm.be16(ea + 18),
        vm.be16(ea + 66),
        vm.be16(ea + 82),
    );
    let ls = match (l1, l2) {
        (L1X, L2X) => 0,
        (L2X, L1X) => 1,
        _ => return 0,
    };
    let rs = match (r1, r2) {
        (R1X, R2X) => 0,
        (R2X, R1X) => 1,
        _ => return 0,
    };
    1 + ls + 2 * rs
}

fn swap_records(vm: Vm, a: u32, b: u32) {
    let (x, y) = (vm.vec(a + 2, 14), vm.vec(b + 2, 14));
    vm.write(a + 2, &y);
    vm.write(b + 2, &x);
}

/// A font page: guest address, pitch, size and mip levels.
#[derive(Clone, Copy, Debug)]
struct Page {
    ea: u32,
    pitch: u32,
    w: i32,
    h: i32,
    levels: i32,
}

/// Whether an IGHW texture header (section 0x5200) is at `a`.
fn is_header(vm: Vm, a: u32) -> bool {
    vm.be32(a) == 0x4947_4857 && vm.be32(a + 0x20) == 0x5200
}

/// The IGHW texture header the game loads after the font records at `rec`: the first within
/// 64 KB, 256-aligned on, while memory stays readable.
fn find_header(h: &impl Host, rec: u32) -> Option<u32> {
    let vm = Vm(h.base());
    let a0 = (rec.wrapping_add(255)) & !255;
    let re = h.readable_end(a0);
    let mut a = a0;
    while a < rec.wrapping_add(0x10000) {
        if a + 0x30 > re {
            return None;
        }
        if is_header(vm, a) {
            return Some(a);
        }
        a += 16;
    }
    None
}

/// Page `page` of the IGHW texture header at `a` (32-byte entries, RSX local offset at +0, mip
/// levels at +5, format at +6, width at +0x18), if it is a DXT5 page that holds the shoulder
/// row.
fn page_in(h: &impl Host, a: u32, page: u16) -> Option<Page> {
    let vm = Vm(h.base());
    let n = vm.be32(a + 0x28) & 0xFFFF;
    let e = a
        .wrapping_add(vm.be32(a + 0x24))
        .wrapping_add(32 * u32::from(page));
    if u32::from(page) >= n || !h.readable(e, 32) {
        return None;
    }
    let (w, hh) = (i32::from(vm.be16(e + 0x18)), i32::from(vm.be16(e + 0x1A)));
    if vm.b8(e + 6) != 0x88 || w < i32::from(R2X) + KEY_W || hh < i32::from(ROW_Y) + KEY_H {
        return None;
    }
    let ea = h.resolve(1, vm.be32(e));
    let pitch = w as u32 / 4 * 16;
    if ea == 0 || !h.readable(ea, pitch * (hh / 4) as u32) {
        return None;
    }
    let levels = i32::from(vm.b8(e + 5)).max(1);
    Some(Page {
        ea,
        pitch,
        w,
        h: hh,
        levels,
    })
}

// ---- glyphs drawn over --------------------------------------------------------------------

/// The glyph in one of its page's smaller mip levels: text drawn small (the hint and prompt
/// boxes) samples those, not level 0.
#[derive(Clone, Copy, Debug)]
struct Mip {
    ea: u32,
    pitch: u32,
    bx: i32,
    by: i32,
    cols: i32,
    rows: i32,
}

/// A button glyph drawn over: the game's blocks (level 0 and the smaller levels, one after
/// another) and the drawn ones, and what the drawn ones show.
struct Glyph {
    rec: u32,
    page: u32,
    pitch: u32,
    r: Rect,
    original: Box<[u8; 8192]>,
    keys: Box<[u8; 8192]>,
    mips: Vec<Mip>,
    morig: Box<[u8; 4096]>,
    mkeys: Box<[u8; 4096]>,
    label: String,
    style: Style,
}

/// The DXT blocks of glyph place `r` in a page at `page`, `pitch` bytes a row of blocks.
fn read_blocks(vm: Vm, page: u32, pitch: u32, r: Rect, out: &mut [u8]) {
    let n = (r.cols * 16) as usize;
    for row in 0..r.rows {
        let at = page + (r.by + row) as u32 * pitch + r.bx as u32 * 16;
        vm.read(at, &mut out[row as usize * n..][..n]);
    }
}

impl Glyph {
    fn blocks_read(&self, vm: Vm, out: &mut [u8]) {
        read_blocks(vm, self.page, self.pitch, self.r, out);
    }
    fn blocks_write(&self, vm: Vm, src: &[u8]) {
        for row in 0..self.r.rows {
            let at = self.page + (self.r.by + row) as u32 * self.pitch + self.r.bx as u32 * 16;
            let n = (self.r.cols * 16) as usize;
            vm.write(at, &src[row as usize * n..][..n]);
        }
    }
    fn mips_write(&self, vm: Vm, src: &[u8]) {
        let mut o = 0;
        for d in &self.mips {
            for r in 0..d.rows {
                let n = (d.cols * 16) as usize;
                vm.write(
                    d.ea + (d.by + r) as u32 * d.pitch + d.bx as u32 * 16,
                    &src[o..o + n],
                );
                o += n;
            }
        }
    }
    fn bytes(&self) -> usize {
        self.r.bytes()
    }
}

/// The keycap (level 0, `g.keys`) filtered down into each smaller level of `page`: each texel
/// takes the key's average over the texels it covers, blended with the page's own by how much
/// of it the glyph covers. `fresh`: the smaller levels' blocks are saved as the originals.
fn make_mips(h: &impl Host, g: &mut Glyph, page: &Page, fresh: bool) {
    let (page_ea, width, height, levels) = (page.ea, page.w, page.h, page.levels);
    let vm = Vm(h.base());
    g.mips.clear();
    if g.r.w > 256 || g.r.h > 256 {
        return;
    }
    let (gx, gy, gw, gh) = (g.r.x, g.r.y, g.r.w, g.r.h);
    let mut key0 = vec![[0u8; 4]; (gw * gh) as usize];
    for y in 0..gh {
        for x in 0..gw {
            let (px_, py_) = (gx + x, gy + y);
            let at = (((py_ / 4 - g.r.by) * g.r.cols + (px_ / 4 - g.r.bx)) * 16) as usize;
            key0[(y * gw + x) as usize] =
                dxt::decode5(&g.keys[at..at + 16])[((py_ & 3) * 4 + (px_ & 3)) as usize];
        }
    }
    let (mut off, mut used) = (0u32, 0usize);
    for n in 0..levels {
        if g.mips.len() >= 7 {
            break;
        }
        let (lw, lh) = (1.max(width >> n), 1.max(height >> n));
        let (bw, bh) = ((lw as u32).div_ceil(4), (lh as u32).div_ceil(4));
        let lp = bw * 16;
        let lea = page_ea + off;
        off += bw * bh * 16;
        if n == 0 {
            continue;
        }
        let s = 1 << n;
        let (x0, y0, x1, y1) = (
            gx >> n,
            gy >> n,
            (gx + gw + s - 1) >> n,
            (gy + gh + s - 1) >> n,
        );
        if x1 - x0 < 2 || y1 - y0 < 2 {
            break;
        }
        let d = Mip {
            ea: lea,
            pitch: lp,
            bx: x0 / 4,
            by: y0 / 4,
            cols: (x1 + 3) / 4 - x0 / 4,
            rows: (y1 + 3) / 4 - y0 / 4,
        };
        let bytes = (d.cols * d.rows * 16) as usize;
        if used + bytes > 4096 || !h.readable(lea + d.by as u32 * lp, d.rows as u32 * lp) {
            break;
        }
        for r in 0..d.rows {
            for c in 0..d.cols {
                let mut blk = [0u8; 16];
                vm.read(
                    lea + (d.by + r) as u32 * lp + (d.bx + c) as u32 * 16,
                    &mut blk,
                );
                let o = used + ((r * d.cols + c) * 16) as usize;
                if fresh {
                    g.morig[o..o + 16].copy_from_slice(&blk);
                }
                let mut px = dxt::decode5(&blk);
                for (i, p) in px.iter_mut().enumerate() {
                    let i = i as i32;
                    let (tx, ty) = ((d.bx + c) * 4 + (i & 3), (d.by + r) * 4 + (i >> 2));
                    let (mut acc, mut cnt) = ([0i64; 4], 0i32);
                    for sy in ty * s..(ty + 1) * s {
                        for sx in tx * s..(tx + 1) * s {
                            if sx < gx || sy < gy || sx >= gx + gw || sy >= gy + gh {
                                continue;
                            }
                            let q = key0[((sy - gy) * gw + (sx - gx)) as usize];
                            for k in 0..4 {
                                acc[k] += i64::from(q[k]);
                            }
                            cnt += 1;
                        }
                    }
                    if cnt == 0 {
                        continue;
                    }
                    let cov = cnt as f32 / (s * s) as f32;
                    for k in 0..4 {
                        let v = f32::from(p[k]);
                        p[k] = (v + (acc[k] as f32 / cnt as f32 - v) * cov + 0.5) as u8;
                    }
                }
                g.mkeys[o..o + 16].copy_from_slice(&dxt::encode5(&px));
            }
        }
        g.mips.push(d);
        used += bytes;
    }
}

// ---- labels --------------------------------------------------------------------------------

/// The `APH_BIND_<name>` setting's first key as a short label; `fallback` when unset.
fn binding_label(h: &impl Host, name: &str, fallback: &str) -> String {
    let custom = if name.is_empty() {
        None
    } else {
        h.binding(name)
    };
    let Some(custom) = custom.filter(|c| !c.is_empty()) else {
        return draw::label(fallback);
    };
    let c = custom.as_bytes();
    let starts = |p: &str| custom.starts_with(p);
    let alias = [
        ("Mouse1", "LMB"),
        ("Mouse2", "MMB"),
        ("Mouse3", "RMB"),
        ("Mouse4", "M4"),
        ("Mouse5", "M5"),
        ("Space", "SPC"),
        ("Return", "ENT"),
        ("Left Ctrl", "CTRL"),
        ("Left Shift", "SHIFT"),
    ];
    if let Some((_, l)) = alias.iter().find(|(p, _)| starts(p)) {
        return (*l).into();
    }
    // The comma key: "Comma", or (saved before that) "," as itself.
    if (starts("Comma") && matches!(c.get(5), None | Some(b',')))
        || (c[0] == b',' && matches!(c.get(1), None | Some(b',')))
    {
        return ",".into();
    }
    // The first key's SDL name, shortened to five characters that have a letter.
    const SHORTER: [(&str, &str); 19] = [
        ("Escape", "ESC"),
        ("Backspace", "BKSP"),
        ("Delete", "DEL"),
        ("Insert", "INS"),
        ("Page Up", "PGUP"),
        ("PageUp", "PGUP"),
        ("Page Down", "PGDN"),
        ("PageDown", "PGDN"),
        ("CapsLock", "CAPS"),
        ("Caps Lock", "CAPS"),
        ("Right Ctrl", "RCTRL"),
        ("Right Shift", "RSHFT"),
        ("Left Alt", "ALT"),
        ("Right Alt", "RALT"),
        ("Left GUI", "CMD"),
        ("Right GUI", "RCMD"),
        ("Keypad Enter", "KPENT"),
        ("WheelUp", "WHUP"),
        ("WheelDown", "WHDN"),
    ];
    let first: String = custom.chars().take_while(|&ch| ch != ',').collect();
    let first = {
        let mut n = first.len().min(47);
        while !first.is_char_boundary(n) {
            n -= 1;
        }
        first[..n].to_string()
    };
    let use_ = SHORTER.iter().find(|(n, _)| *n == first).map_or_else(
        || {
            first
                .strip_prefix("Keypad ")
                .map_or_else(|| first.clone(), |rest| format!("KP{rest}"))
        },
        |(_, l)| (*l).to_string(),
    );
    let label: String = use_
        .bytes()
        .map(|b| b.to_ascii_uppercase())
        .filter(|&b| draw::has_letter(b))
        .take(5)
        .map(char::from)
        .collect();
    if label.is_empty() {
        draw::label(fallback)
    } else {
        label
    }
}

/// The key bound to button glyph E001 + `key` (0..19), as a short label.
fn desktop_label(h: &impl Host, key: usize) -> String {
    const LABELS: [&str; 20] = [
        "E", "F", "SPC", "Q", "TAB", "ESC", "CTRL", "RMB", "SHIFT", "WASD", "LMB", "RSHFT", "B",
        "IJKL", "UP", "DOWN", "LEFT", "RIGHT", "", "ARROW",
    ];
    const BINDINGS: [&str; 20] = [
        "CIRCLE", "SQUARE", "CROSS", "TRIANGLE", "SELECT", "START", "L1", "L2", "L3", "LS_UP",
        "R1", "R2", "R3", "RS_UP", "UP", "DOWN", "LEFT", "RIGHT", "", "",
    ];
    binding_label(h, BINDINGS[key], LABELS[key])
}

/// SDL input `input` as `family`'s picture or name.
fn controller_input_label(input: i32, family: i32) -> Option<(String, Style)> {
    if !(0..=25).contains(&input) {
        return None;
    }
    if (1..=3).contains(&family) {
        let id = ICON_FOR[(family - 1) as usize][input as usize];
        if id >= 0 {
            return Some((draw::icon_label(id as usize), KEY));
        }
    }
    // Names for the inputs without a picture (and for a family without pictures).
    let name = crate::pad_names::input_name(family, input)?;
    Some((draw::label(name), KEY))
}

/// Glyph E001 + `key` as the controller's picture or name; None leaves the game's own picture
/// (before the first poll, the grenade).
fn controller_label(h: &impl Host, pad: &Pad, key: usize, family: i32) -> Option<(String, Style)> {
    // The stick and whole d-pad pictures (E00A left stick, E00E right stick, E014 d-pad).
    match key {
        9 => return controller_input_label(23, family),
        13 => return controller_input_label(24, family),
        19 => return controller_input_label(25, family),
        _ => {}
    }
    let btn = GLYPH_BUTTON.get(key).copied().unwrap_or(0);
    if btn == 0 {
        return None;
    }
    let mut input = h.pad_input_for(btn);
    if input == -2 {
        return None;
    }
    // Quick select and hoverboots suppress the game's L2 in cellPad.c while Fire on R2 is on:
    // keep showing the physical aim/strafe button on pads that aren't remapped.
    if input < 0
        && btn == 1 << 8
        && (pad.quickselect || pad.hoverboots)
        && (family == 1 || family == 2)
    {
        input = if pad.shoulder_swap { 9 } else { 21 };
    }
    if input < 0 {
        return Some(("NONE".into(), KEY));
    }
    controller_input_label(input, family)
}

// ---- state ---------------------------------------------------------------------------------

/// The '2' glyph of the in-game letter font (for the ring badges); `page` 0 when not found.
#[derive(Clone, Copy, Debug, Default)]
struct Two {
    page: u32,
    pw: i32,
    ph: i32,
    fmt: u8,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// The tether picture ("R2 + square"): its table entry and address; the R2 and R1 versions.
#[derive(Default)]
struct Hud {
    entry: u32,
    ea: u32,
    orig: Vec<u8>,
    mine: Vec<u8>,
    have: bool,
}

/// A quick select badge; `orig` and `mine` the "1" and "2" versions.
#[derive(Default)]
struct Badge {
    entry: u32,
    ea: u32,
    orig: Vec<u8>,
    mine: Vec<u8>,
    have: bool,
    is_right: bool,
}

/// A HUD face-button picture and its keycap.
#[derive(Default)]
struct Face {
    entry: u32,
    ea: u32,
    orig: Vec<u8>,
    mine: Vec<u8>,
    have: bool,
    label: String,
    style: Option<Style>,
    key: usize,
}

/// The tether picture with keys; `before` as the game (or the R1 swap) left it.
#[derive(Default)]
struct HudKeys {
    ea: u32,
    before: Vec<u8>,
    keys: Vec<u8>,
    have: bool,
    labels: String,
}

/// A ring badge with its key.
#[derive(Default)]
struct BadgeKeys {
    ea: u32,
    before: Vec<u8>,
    keys: Vec<u8>,
    have: bool,
    key: usize,
    label: String,
}

/// Everything the prompts thread keeps.
pub struct Prompts {
    fonts: Vec<u32>,
    /// Each font's IGHW texture header (`find_header`), 0 for none; checked before each use.
    heads: Vec<u32>,
    /// The button-glyph record tables (E001..E004 in a row) the last scan found.
    tables: Vec<u32>,
    /// The glyph blocks as memory has them now (`desktop_prompts`).
    present: Vec<u8>,
    glyphs: Vec<Glyph>,
    mode: i32,
    family: i32,
    hud: Hud,
    two: Two,
    lf_calls: u32,
    badges: [Badge; 2],
    faces: [Face; 8],
    nface: usize,
    hudkb: HudKeys,
    badgekb: [BadgeKeys; 2],
    latch: TetherLatch,
    check_tick: u32,
    last_hud: u32,
    last_layout: u32,
    last_shoulders: u32,
    unprepared: u32,
    check: bool,
    diag: bool,
    dump: Option<String>,
    badge_dump: Option<String>,
}

impl Default for Prompts {
    fn default() -> Self {
        Self::new(false, false, None, None)
    }
}

impl Prompts {
    /// `check` APH_PROMPT_CHECK=1, `diag` APH_PROMPT_DIAG=1, the dump folders APH_PROMPT_DUMP
    /// and APH_BADGE_DUMP.
    #[must_use]
    pub fn new(check: bool, diag: bool, dump: Option<String>, badge_dump: Option<String>) -> Self {
        Self {
            fonts: Vec::new(),
            heads: Vec::new(),
            tables: Vec::new(),
            present: Vec::new(),
            glyphs: Vec::new(),
            mode: 0,
            family: 0,
            hud: Hud::default(),
            two: Two::default(),
            lf_calls: 0,
            badges: Default::default(),
            faces: Default::default(),
            nface: 0,
            hudkb: HudKeys::default(),
            badgekb: Default::default(),
            latch: TetherLatch::new(),
            check_tick: 0,
            last_hud: u32::MAX,
            last_layout: u32::MAX,
            last_shoulders: u32::MAX,
            unprepared: 0,
            check,
            diag,
            dump,
            badge_dump,
        }
    }

    /// Glyph E001 + `key` as the HUD pictures draw it in the mode now.
    fn label_for(&self, h: &impl Host, pad: &Pad, key: usize) -> (String, Style) {
        if self.mode == 2
            && let Some(l) = controller_label(h, pad, key, self.family)
        {
            return l;
        }
        (desktop_label(h, key), KEY)
    }

    // ---- the font glyphs ----

    /// Font `i`'s texture header: the one found before while it still is one, else looked for
    /// again.
    fn header(&self, h: &impl Host, i: usize) -> Option<u32> {
        match self.heads.get(i) {
            Some(&a) if a != 0 && h.readable(a, 0x30) && is_header(Vm(h.base()), a) => Some(a),
            _ => find_header(h, self.fonts[i]),
        }
    }

    /// Keeps each font's texture header found: once per font while it stays in place, instead
    /// of a search of up to 64 KB for every glyph of every font at each step.
    fn refresh_heads(&mut self, h: &impl Host) {
        self.heads.resize(self.fonts.len(), 0);
        for i in 0..self.fonts.len() {
            self.heads[i] = self.header(h, i).unwrap_or(0);
        }
    }

    /// The fonts' textures: page `page` of font `i`'s texture header. DXT5 pages that hold the
    /// shoulder row.
    fn font_page_at(&self, h: &impl Host, i: usize, page: u16) -> Option<Page> {
        page_in(h, self.header(h, i)?, page)
    }

    /// The page of the first font's E00B record.
    fn font_page(&self, h: &impl Host) -> Option<Page> {
        let &font = self.fonts.first()?;
        self.font_page_at(h, 0, Vm(h.base()).be16(font + 70))
    }

    /// Mode 0: the game's own pictures, 1: keycaps, 2: the controller's (`family`).
    fn desktop_prompts(&mut self, h: &impl Host, pad: &Pad, mode: i32, family: i32) {
        let vm = Vm(h.base());
        let keyboard = mode != 0;
        // Smaller levels share blocks between neighbouring glyphs, and each glyph's blocks were
        // saved with its predecessors' keys in them: keys go in front to back, the originals
        // back to front.
        let nfont = self.fonts.len();
        for ff in 0..nfont {
            for kk in 0..20usize {
                let font = if keyboard { ff } else { nfont - 1 - ff };
                let key = if keyboard { kk } else { 19 - kk };
                let (mut want, mut wst, mut draw) = (String::new(), KEY, mode != 0);
                if mode == 1 {
                    want = desktop_label(h, key);
                } else if mode == 2 {
                    match controller_label(h, pad, key, family) {
                        Some((l, s)) => (want, wst) = (l, s),
                        None => draw = false,
                    }
                }
                if key == 18 {
                    continue;
                }
                let rec = self.fonts[font] - 6 * 16 + key as u32 * 16;
                if !h.readable(rec, 16) || u32::from(vm.be16(rec)) != 0xE001 + key as u32 {
                    continue;
                }
                let Some(page) = self.font_page_at(h, font, vm.be16(rec + 6)) else {
                    continue;
                };
                let (x, y) = (i32::from(vm.be16(rec + 2)), i32::from(vm.be16(rec + 4)));
                let (w, gh) = (i32::from(vm.b8(rec + 10)), i32::from(vm.b8(rec + 11)));
                if w < 12 || gh < 12 || x + w > page.w || y + gh > page.h {
                    continue;
                }
                let r = Rect::new(x, y, w, gh);
                let found = self.glyphs.iter().position(|g| {
                    g.rec == rec && g.page == page.ea && g.pitch == page.pitch && g.r == r
                });
                let gi = if let Some(i) = found {
                    i
                } else {
                    if !draw || self.glyphs.len() == 16 * 20 {
                        continue;
                    }
                    if r.bytes() > 8192
                        || !h.readable(
                            page.ea + r.by as u32 * page.pitch + r.bx as u32 * 16,
                            (r.rows - 1) as u32 * page.pitch + r.cols as u32 * 16,
                        )
                    {
                        continue;
                    }
                    let mut original = Box::new([0; 8192]);
                    read_blocks(vm, page.ea, page.pitch, r, &mut original[..]);
                    let mut g = Glyph {
                        rec,
                        page: page.ea,
                        pitch: page.pitch,
                        r,
                        original,
                        keys: Box::new([0; 8192]),
                        mips: Vec::new(),
                        morig: Box::new([0; 4096]),
                        mkeys: Box::new([0; 4096]),
                        label: String::new(),
                        style: KEY,
                    };
                    Self::make(h, &mut g, &want, wst, &page, true);
                    eprintln!(
                        "[prompts] desktop glyph E{:03X}: {} ({} smaller levels of {})",
                        key + 1,
                        draw::label_text(&want),
                        g.mips.len(),
                        page.levels
                    );
                    self.glyphs.push(g);
                    self.glyphs.len() - 1
                };
                let g = &mut self.glyphs[gi];
                let bytes = g.bytes();
                self.present.resize(bytes, 0);
                let present = &mut self.present[..bytes];
                g.blocks_read(vm, present);
                let showing_keys = *present == g.keys[..bytes];
                let showing_orig = *present == g.original[..bytes];
                if draw && (g.label != want || g.style != wst) {
                    // Another label now (a controller in place of the keyboard, a remap): the
                    // game's picture back first, then the new one made from it. The smaller
                    // levels keep the originals saved when the glyph was found.
                    if showing_keys {
                        g.blocks_write(vm, &g.original[..]);
                        g.mips_write(vm, &g.morig[..]);
                    } else if !showing_orig {
                        continue; // neither: the memory is something else now
                    }
                    Self::make(h, g, &want, wst, &page, false);
                    eprintln!(
                        "[prompts] desktop glyph E{:03X}: now {}",
                        key + 1,
                        draw::label_text(&want)
                    );
                    g.blocks_write(vm, &g.keys[..]);
                    g.mips_write(vm, &g.mkeys[..]);
                    continue;
                }
                if if draw { showing_orig } else { showing_keys } {
                    let (b, m) = if draw {
                        (&g.keys[..], &g.mkeys[..])
                    } else {
                        (&g.original[..], &g.morig[..])
                    };
                    g.blocks_write(vm, b);
                    g.mips_write(vm, m);
                }
            }
        }
    }

    /// Glyph `g`'s keycap from its saved original; `fresh`: the smaller levels' originals are
    /// saved too (kept from the first time otherwise).
    fn make(h: &impl Host, g: &mut Glyph, label: &str, st: Style, page: &Page, fresh: bool) {
        let n = g.bytes();
        g.keys[..n].copy_from_slice(&g.original[..n]);
        g.label = draw::label(label);
        g.style = st;
        draw::make(&g.r, &mut g.keys[..n], label, st);
        make_mips(h, g, page, fresh);
    }

    /// Pixel (x, y) of glyph E001 + `key` of the first font as the game drew it.
    fn glyph_pixel(&self, h: &impl Host, key: usize, x: i32, y: i32) -> Option<[u8; 4]> {
        let vm = Vm(h.base());
        let font = *self.fonts.first()?;
        let rec = font - 6 * 16 + key as u32 * 16;
        if !h.readable(rec, 16) || u32::from(vm.be16(rec)) != 0xE001 + key as u32 {
            return None;
        }
        let (gx, gy) = (i32::from(vm.be16(rec + 2)), i32::from(vm.be16(rec + 4)));
        if x >= i32::from(vm.b8(rec + 10)) || y >= i32::from(vm.b8(rec + 11)) {
            return None;
        }
        if let Some(g) = self.glyphs.iter().find(|g| g.rec == rec) {
            let (px_, py_) = (g.r.x + x, g.r.y + y);
            let at = (((py_ / 4 - g.r.by) * g.r.cols + (px_ / 4 - g.r.bx)) * 16) as usize;
            return Some(
                dxt::decode5(&g.original[at..at + 16])[((py_ & 3) * 4 + (px_ & 3)) as usize],
            );
        }
        let page = self.font_page_at(h, 0, vm.be16(rec + 6))?;
        Some(page_pixel(vm, &page, gx + x, gy + y))
    }

    /// A pixel of the font page as the game drew it: keyed glyphs give their saved blocks.
    fn font_art_pixel(&self, vm: Vm, page: &Page, x: i32, y: i32) -> [u8; 4] {
        let (bx, by) = (x / 4, y / 4);
        if let Some(g) = self.glyphs.iter().find(|g| {
            g.page == page.ea
                && g.pitch == page.pitch
                && bx >= g.r.bx
                && by >= g.r.by
                && bx < g.r.bx + g.r.cols
                && by < g.r.by + g.r.rows
        }) {
            let at = (((by - g.r.by) * g.r.cols + (bx - g.r.bx)) * 16) as usize;
            return dxt::decode5(&g.original[at..at + 16])[((y & 3) * 4 + (x & 3)) as usize];
        }
        page_pixel(vm, page, x, y)
    }

    // ---- the tether picture's R1 ----

    /// The left key's error against the font's R2 and R1 art.
    fn tether_errors(&self, vm: Vm, page: &Page, snap: &[u8]) -> (i64, i64) {
        let (mut e2, mut e1) = (0i64, 0i64);
        for y in 0..KEY_H {
            for x in 0..KEY_W - 3 {
                let a2 = self.font_art_pixel(vm, page, i32::from(R2X) + x, i32::from(ROW_Y) + y);
                let a1 = self.font_art_pixel(vm, page, i32::from(R1X) + x, i32::from(ROW_Y) + y);
                let b = dxt::pixel5(snap, HUD_PITCH, x, y);
                for k in 0..4 {
                    e2 += i64::from((i32::from(a2[k]) - i32::from(b[k])).abs());
                    e1 += i64::from((i32::from(a1[k]) - i32::from(b[k])).abs());
                }
            }
        }
        (e2, e1)
    }

    /// Keeps the tether picture in step with the layout (`want`: the R1 drawn in).
    fn hud_sync(&mut self, h: &impl Host, want: bool) {
        let vm = Vm(h.base());
        if self.hud.ea == 0 || self.fonts.is_empty() {
            return;
        }
        if !h.readable(self.hud.entry, 32) || !h.readable(self.hud.ea, HUD_BYTES as u32) {
            self.hud.ea = 0;
            return;
        }
        let e = self.hud.entry;
        if i32::from(vm.be16(e + 0x18)) != HUD_W
            || i32::from(vm.be16(e + 0x1A)) != KEY_H
            || vm.b8(e + 6) != 0xA8
        {
            self.hud.ea = 0;
            return;
        }
        // Identify and redraw from one copy taken now; write only while the entry still points
        // here and the memory still holds that copy's blocks.
        let snap = vm.vec(self.hud.ea, HUD_BYTES);
        if self.latch.is_rejected(self.hud.ea, &snap) {
            self.hud.ea = 0;
            return;
        }
        let cur = hud_blocks(&snap);
        let mut is_mine = self.hud.have && cur == self.hud.mine;
        let mut is_orig = self.hud.have && cur == self.hud.orig;
        if !is_mine && !is_orig {
            let Some(page) = self.font_page(h) else {
                return;
            };
            let (e2, e1) = self.tether_errors(vm, &page, &snap);
            let pixels = i64::from(KEY_H * (KEY_W - 3));
            let art = classify_tether_art(e2, e1, 40 * pixels);
            if art == TetherArt::Unknown {
                eprintln!(
                    "[prompts] HUD picture at {:08X}: not the font's R2/R1 (diff {}/{}), left alone",
                    self.hud.ea,
                    e2 / pixels,
                    e1 / pixels
                );
                self.latch.reject(self.hud.ea, &snap);
                self.hud.ea = 0;
                return;
            }
            let original = art == TetherArt::OriginalR2;
            let other_x = i32::from(if original { R1X } else { R2X });
            let mut built = vec![0u8; KEY_BYTES];
            for r in 0..HUD_ROWS {
                for c in 0..KEY_COLS {
                    let mut px = [[0u8; 4]; 16];
                    for (i, p) in px.iter_mut().enumerate() {
                        let (x, y) = ((c * 4 + (i & 3)) as i32, (r * 4 + (i >> 2)) as i32);
                        *p = if x < KEY_W && y < KEY_H {
                            self.font_art_pixel(vm, &page, other_x + x, i32::from(ROW_Y) + y)
                        } else {
                            dxt::pixel5(&snap, HUD_PITCH, x, y)
                        };
                    }
                    built[(r * KEY_COLS + c) * 16..][..16].copy_from_slice(&dxt::encode5(&px));
                }
            }
            if original {
                (self.hud.orig, self.hud.mine) = (cur.clone(), built);
            } else {
                (self.hud.mine, self.hud.orig) = (cur.clone(), built);
            }
            self.hud.have = true;
            is_orig = original;
            is_mine = !original;
        }
        let put = if want && is_orig {
            self.hud.mine.clone()
        } else if !want && is_mine {
            self.hud.orig.clone()
        } else {
            return;
        };
        let now = hud_blocks(&vm.vec(self.hud.ea, HUD_BYTES));
        if h.resolve(0, vm.be32(self.hud.entry)) != self.hud.ea || now != cur {
            eprintln!(
                "[prompts] HUD picture at {:08X}: changed while the R1 key was made, left alone",
                self.hud.ea
            );
            self.hud.ea = 0;
            self.hud.have = false;
            return;
        }
        for r in 0..HUD_ROWS {
            vm.write(
                self.hud.ea + r as u32 * HUD_PITCH,
                &put[r * KEY_COLS * 16..][..KEY_COLS * 16],
            );
        }
        eprintln!(
            "[prompts] HUD picture \"R2 + square\" at {:08X}: {}",
            self.hud.ea,
            if want { "R1 drawn in" } else { "R2 put back" }
        );
    }

    // ---- the quick select badges' "2" ----

    /// The font whose records hold '1', '2', '3' from `p`: its '2' glyph and page (the tallest
    /// such glyph is kept: the badge digit is scaled down from it).
    fn letter_font(&mut self, h: &impl Host, p: u32) {
        let vm = Vm(h.base());
        self.lf_calls += 1;
        let two = p + 16;
        if vm.b8(two + 10) == 0 || vm.b8(two + 11) == 0 {
            return;
        }
        let page = u32::from(vm.be16(two + 6));
        let a0 = (p.wrapping_add(255)) & !255;
        let re = h.readable_end(a0);
        let mut a = a0;
        while a < p.wrapping_add(0x10000) {
            if a + 0x30 > re {
                return;
            }
            if vm.be32(a) == 0x4947_4857 && vm.be32(a + 0x20) == 0x5200 {
                let n = vm.be32(a + 0x28) & 0xFFFF;
                let e = a.wrapping_add(vm.be32(a + 0x24)).wrapping_add(32 * page);
                if page >= n || !h.readable(e, 32) {
                    return;
                }
                let g = Two {
                    page: vm.be32(e),
                    pw: i32::from(vm.be16(e + 0x18)),
                    ph: i32::from(vm.be16(e + 0x1A)),
                    fmt: vm.b8(e + 6) & 0x9F,
                    x: i32::from(vm.be16(two + 2)),
                    y: i32::from(vm.be16(two + 4)),
                    w: i32::from(vm.b8(two + 10)),
                    h: i32::from(vm.b8(two + 11)),
                };
                if (g.fmt != 0x86 && g.fmt != 0x88)
                    || g.x + g.w > g.pw
                    || g.y + g.h > g.ph
                    || g.h <= self.two.h
                {
                    return;
                }
                if h.resolve(1, g.page) == 0 {
                    return;
                }
                self.two = g;
                eprintln!(
                    "[prompts] font '2' for the ring badges: page {:08X} ({}x{} fmt {:02X}) at {},{} {}x{}",
                    g.page, g.pw, g.ph, g.fmt, g.x, g.y, g.w, g.h
                );
                return;
            }
            a += 16;
        }
    }

    /// The badge with its "1" as a "2" (and whether it is the R1 badge): None when it doesn't
    /// look like a two-character badge or the font's '2' is not known.
    fn badge_redraw(&self, h: &impl Host, tex: &[u8]) -> (Option<Vec<u8>>, Option<bool>) {
        let two = self.two;
        if two.page == 0 {
            return (None, None);
        }
        let pea = h.resolve(1, two.page);
        let bb = if two.fmt == 0x86 { 8u32 } else { 16 };
        let pbytes = two.ph as u32 / 4 * (two.pw as u32 / 4 * bb);
        if pea == 0 || !h.readable(pea, pbytes) {
            return (None, None);
        }
        let pg = Vm(h.base()).vec(pea, pbytes as usize);
        badge::redraw(&two, &pg, tex)
    }

    fn badge_dump(&self, ea: u32, orig: &[u8], mine: Option<&[u8]>) {
        let Some(dir) = &self.badge_dump else { return };
        let (w, hh) = (BADGE_W as usize, BADGE_H as usize);
        let mut a = vec![0u8; w * hh * 4];
        let mut b = vec![0u8; w * hh * 4];
        dxt::to_rgba(orig, BADGE_PITCH, w / 4, hh / 4, &mut a);
        dxt::to_rgba(mine.unwrap_or(orig), BADGE_PITCH, w / 4, hh / 4, &mut b);
        dump_ppm(
            &format!("{dir}/badge_{ea:08X}.ppm"),
            &a,
            &b,
            BADGE_W,
            BADGE_H,
        );
    }

    fn badge_sync(&mut self, h: &impl Host, want_l: bool, want_r: bool) {
        let vm = Vm(h.base());
        for i in 0..2 {
            let (entry, ea) = (self.badges[i].entry, self.badges[i].ea);
            if ea == 0 {
                continue;
            }
            if !h.readable(entry, 32) || !h.readable(ea, BADGE_BYTES as u32) {
                (self.badges[i].ea, self.badges[i].have) = (0, false);
                continue;
            }
            if i32::from(vm.be16(entry + 0x18)) != BADGE_W
                || i32::from(vm.be16(entry + 0x1A)) != BADGE_H
                || vm.b8(entry + 6) != 0xA8
            {
                (self.badges[i].ea, self.badges[i].have) = (0, false);
                continue;
            }
            let tex = vm.vec(ea, BADGE_BYTES);
            let b = &self.badges[i];
            let is_mine = b.have && tex == b.mine;
            let mut is_orig = b.have && tex == b.orig;
            if !is_mine && !is_orig {
                let (made, right) = self.badge_redraw(h, &tex);
                let b = &mut self.badges[i];
                if made.is_none() && b.orig == tex {
                    continue; // still can't be made (tried again each step, said once)
                }
                if let Some(r) = right {
                    b.is_right = r;
                }
                b.orig.clone_from(&tex);
                eprintln!(
                    "[prompts] quick select {} badge at {:08X}: \"2\" {}",
                    if b.is_right { "R1" } else { "L1" },
                    ea,
                    if made.is_some() {
                        "made"
                    } else {
                        "NOT made (no two-character badge or no font '2')"
                    }
                );
                let orig = b.orig.clone();
                self.badge_dump(ea, &orig, made.as_deref());
                let b = &mut self.badges[i];
                let Some(m) = made else {
                    b.have = false;
                    continue;
                };
                b.mine = m;
                b.have = true;
                is_orig = true;
            }
            let b = &self.badges[i];
            let want = if b.is_right { want_r } else { want_l };
            let put = if want && is_orig {
                &b.mine
            } else if !want && is_mine {
                &b.orig
            } else {
                continue;
            };
            vm.write(ea, put);
            eprintln!(
                "[prompts] quick select {} badge at {:08X}: {}",
                if b.is_right { "R1" } else { "L1" },
                ea,
                if want { "\"2\" drawn in" } else { "put back" }
            );
        }
    }
}

/// Pixel (x, y) of a DXT5 font page.
fn page_pixel(vm: Vm, page: &Page, x: i32, y: i32) -> [u8; 4] {
    let mut b = [0u8; 16];
    vm.read(
        page.ea + (y / 4) as u32 * page.pitch + (x / 4) as u32 * 16,
        &mut b,
    );
    dxt::decode5(&b)[((y & 3) * 4 + (x & 3)) as usize]
}

/// The tether picture's key columns.
fn hud_blocks(tex: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; KEY_BYTES];
    for r in 0..HUD_ROWS {
        out[r * KEY_COLS * 16..][..KEY_COLS * 16]
            .copy_from_slice(&tex[r * HUD_PITCH as usize..][..KEY_COLS * 16]);
    }
    out
}

/// Two RGBA pictures side by side at 4x over grey, as PPM (APH_PROMPT_DUMP, APH_BADGE_DUMP).
fn dump_ppm(path: &str, a: &[u8], b: &[u8], w: i32, h: i32) {
    let s = 4;
    let (ww, hh) = ((2 * w + 1) * s, h * s);
    let mut out = format!("P6\n{ww} {hh}\n255\n").into_bytes();
    for y in 0..hh {
        for x in 0..ww {
            let k = x >= (w + 1) * s;
            let (xx, yy) = (if k { x - (w + 1) * s } else { x } / s, y / s);
            let mut c = [40u8; 3];
            if xx < w {
                let q = &(if k { b } else { a })[(4 * (yy * w + xx)) as usize..][..4];
                for i in 0..3 {
                    c[i] = ((u32::from(q[i]) * u32::from(q[3])
                        + u32::from(c[i]) * (255 - u32::from(q[3])))
                        / 255) as u8;
                }
            }
            out.extend_from_slice(&c);
        }
    }
    let _ = std::fs::write(path, out);
}
