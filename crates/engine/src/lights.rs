//! The game's light list, read once a frame into Rust: the start of every remaster lighting feature, raster or ray traced.
//!
//! A Crack in Time keeps its dynamic lights in one pool on the PPU side (update 1.20; the
//! functions around 005DC564 to 005E2214). The pool's header is at
//! `[[toc - 0x50F4] - 0x7FF0]`: its word 0 is the address of an array of 512 records of 128
//! bytes, and the 64 bytes at +0x40 are an allocation bitmap, eight big-endian doublewords in
//! which bit `k` of doubleword `i` (bit 0 the lowest) marks record `64 i + k` in use
//! (func_005DD4CC allocates, func_005E17CC frees). func_005E0C30 makes a point light at a
//! position with a colour and two radii; the script call `scene_set_light` and the moby code
//! reach it through func_002EB05C. Its record, as far as it is known (offsets in bytes, all
//! big-endian):
//!
//! | Offset | Field |
//! | --- | --- |
//! | 0x00 | kind: 0xFF free; 0 a point light (func_005E0C30); 1 a spot light (func_005E08E0) |
//! | 0x04 | flags (u16, the creator's 9th argument) |
//! | 0x06 | generation (u16): a handle is `generation << 16 \| record` |
//! | 0x14 | fade distance (70 on Zolar Forest's point lights, 100 on its spots) |
//! | 0x18 | 1.0 at creation (a scale) |
//! | 0x20 | outer radius |
//! | 0x24 | inner radius (where the falloff starts) |
//! | 0x28, 0x2C | spot lights: the cone's outer and inner half-angles in radians (0.785 and 0.524 in Zolar Forest), their cosines cached at 0x30 to 0x38 |
//! | 0x40 | position (x, y, z, w) |
//! | 0x50 | spot lights: the direction (x, y, z, w), normalized by the creator |
//! | 0x60 | colour (r, g, b, a), linear and HDR (components above 1) |
//! | 0x70 | bounding sphere (centre x, y, z, radius) |
//!
//! The rest of the record (0x08 to 0x13, 0x1C, 0x30 to 0x3F, and 0x50 on point lights) is filled by the
//! per-frame pass and the other creators and is kept raw in [`Light::raw`] until it is mapped.
//!
//! Reading is off unless something needs it, so the Classic look costs nothing: `APH_LIGHTS`
//! (the debug log below) or a remaster effect that asks for the list. `APH_LIGHTS=1` logs a
//! summary line a second (`[lights]`), `all` adds a line per light when the set changes, and
//! `raw` also prints each record's 128 bytes.

use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Records in the pool.
pub const MAX: usize = 512;
/// Bytes a record.
pub const RECORD: usize = 128;
/// The TOC offset of the light system's data pointer.
pub const TOC_OFFSET: u32 = 0x50F4;
/// Where the light system's data holds the pool header's address.
pub const HEADER_OFFSET: u32 = 0x7FF0;
/// The allocation bitmap's offset in the header.
pub const BITMAP: u32 = 0x40;

/// One light, as the game keeps it this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    /// The record's index in the pool.
    pub slot: u16,
    /// `generation << 16 | slot`: what the game hands out for it.
    pub handle: u32,
    pub kind: u8,
    /// Byte 0x01: the light's index in this frame's light table (func_005DEEC0 assigns it; 0xFF
    /// for none). The views' lists hold these indices.
    pub frame_index: u8,
    pub flags: u16,
    pub position: [f32; 4],
    pub colour: [f32; 4],
    pub inner_radius: f32,
    pub outer_radius: f32,
    pub fade: f32,
    pub scale: f32,
    pub sphere: [f32; 4],
    /// Spot lights: the direction.
    pub direction: [f32; 4],
    /// Spot lights: the outer and inner half-angles in radians.
    pub cone: [f32; 2],
    /// The whole record, big-endian as in guest memory.
    pub raw: [u8; RECORD],
}

/// A frame's lights.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    /// The main thread's frame count since the first read.
    pub frame: u64,
    pub lights: Vec<Light>,
    /// The main view's light list as func_005DEEC0 left it this frame: one u16 per light that
    /// reaches the view, in its order ([`read_view`]); its length is how many lights the view
    /// draws with. In Zolar Forest the entries are always 0, 1, 2 and so on, so they index the
    /// view's own per-light entries rather than the pool (mapping them back is still to do).
    /// `None` when it couldn't be read.
    pub visible: Option<Vec<u16>>,
    /// Spot lights given a shadow view this frame (func_005DD1C0, at most 16).
    pub shadow_views: Option<u32>,
    /// The sun's direction (towards the sun, world space, unit) and a second fixed direction
    /// the lit materials get (a fill or rim light), as the last lit draw had them
    /// ([`crate::sunprobe::sun`]). `None` before one has drawn.
    pub sun: Option<[f32; 3]>,
    pub second: Option<[f32; 3]>,
    /// The main view's list header, raw, for `APH_LIGHTS=raw`.
    pub view_raw: Vec<u8>,
}

impl Frame {
    /// The main view's lights as pool slots: each entry of [`Frame::visible`] is a frame-table
    /// index, matched to the light whose byte 0x01 holds it. `None` when the list wasn't read;
    /// an entry no light claims is left out.
    #[must_use]
    pub fn visible_slots(&self) -> Option<Vec<u16>> {
        let v = self.visible.as_ref()?;
        Some(
            v.iter()
                .filter_map(|&e| {
                    self.lights
                        .iter()
                        .find(|l| u16::from(l.frame_index) == e)
                        .map(|l| l.slot)
                })
                .collect(),
        )
    }
}

/// The views: the TOC offset of the view module's data pointer, where that data holds the view
/// table's address, and the table's first view (func_0052C9F0: view `i` is the word at
/// `table + 0x1C + 4i`; func_004E05F0 passes each to func_005DEEC0). View 0 is the main one.
pub const VIEW_TOC_OFFSET: u32 = 0x52A8;
pub const VIEW_OFFSET: u32 = 0x7FEC;
pub const VIEW_TABLE: u32 = 0x1C;
/// In the list: the count (u32), and the u16 entries from here.
pub const VIEW_COUNT: u32 = 0x20;
pub const VIEW_SLOTS: u32 = 0x28;
/// Where the light system's data holds the shadow-view block's address, and the count in it
/// (0x700-byte views; func_005DEEC0 asks func_005DD1C0 for one only for spot lights).
pub const SHADOW_OFFSET: u32 = 0x7F6C;
pub const SHADOW_COUNT: u32 = 0x7040;

fn be32(r: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([r[at], r[at + 1], r[at + 2], r[at + 3]])
}

fn bef(r: &[u8], at: usize) -> f32 {
    f32::from_bits(be32(r, at))
}

fn vec4(r: &[u8], at: usize) -> [f32; 4] {
    [bef(r, at), bef(r, at + 4), bef(r, at + 8), bef(r, at + 12)]
}

/// The records the bitmap marks in use, in order.
pub fn slots(bitmap: &[u8; 64]) -> impl Iterator<Item = u16> + '_ {
    (0..8).flat_map(move |i| {
        let mut w = u64::from_be_bytes(bitmap[i * 8..i * 8 + 8].try_into().unwrap());
        std::iter::from_fn(move || {
            (w != 0).then(|| {
                let k = w.trailing_zeros();
                w &= w - 1;
                (i * 64 + k as usize) as u16
            })
        })
    })
}

/// Record `slot` decoded; `None` for a free one (kind 0xFF).
#[must_use]
pub fn decode(slot: u16, r: &[u8; RECORD]) -> Option<Light> {
    let kind = r[0];
    (kind != 0xFF).then(|| Light {
        slot,
        handle: u32::from(u16::from_be_bytes([r[6], r[7]])) << 16 | u32::from(slot),
        kind,
        frame_index: r[1],
        flags: u16::from_be_bytes([r[4], r[5]]),
        position: vec4(r, 0x40),
        colour: vec4(r, 0x60),
        inner_radius: bef(r, 0x24),
        outer_radius: bef(r, 0x20),
        fade: bef(r, 0x14),
        scale: bef(r, 0x18),
        sphere: vec4(r, 0x70),
        direction: vec4(r, 0x50),
        cone: [bef(r, 0x28), bef(r, 0x2C)],
        raw: *r,
    })
}

/// Reads guest memory: `n` bytes at `ea` into `out`. False when it can't.
pub trait Guest {
    fn read(&self, ea: u32, out: &mut [u8]) -> bool;
    fn word(&self, ea: u32) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(ea, &mut b).then(|| u32::from_be_bytes(b))
    }
}

/// A plausible guest data address: not null, and the whole range below 4 GB.
const fn plausible(ea: u32, n: u32) -> bool {
    ea >= 0x1_0000 && (ea as u64) + (n as u64) <= 1 << 32
}

/// This frame's lights, from the game's TOC (r2). Empty before the light system exists.
pub fn read(g: &impl Guest, toc: u32, frame: u64) -> Frame {
    let mut out = Frame {
        frame,
        ..Frame::default()
    };
    if let Some((v, raw)) = read_view(g, toc) {
        out.visible = Some(v);
        out.view_raw = raw;
    }
    let Some(data) = g.word(toc.wrapping_sub(TOC_OFFSET)) else {
        return out;
    };
    if !plausible(data.wrapping_sub(HEADER_OFFSET), 4) {
        return out;
    }
    let Some(header) = g.word(data.wrapping_sub(HEADER_OFFSET)) else {
        return out;
    };
    if !plausible(header, BITMAP + 64) {
        return out;
    }
    let Some(base) = g.word(header) else {
        return out;
    };
    if !plausible(base, (MAX * RECORD) as u32) {
        return out;
    }
    out.shadow_views = g
        .word(data.wrapping_sub(SHADOW_OFFSET))
        .filter(|s| plausible(*s, SHADOW_COUNT + 4))
        .and_then(|s| g.word(s + SHADOW_COUNT))
        .filter(|n| *n <= 16);
    let mut bitmap = [0u8; 64];
    if !g.read(header + BITMAP, &mut bitmap) {
        return out;
    }
    let mut rec = [0u8; RECORD];
    for s in slots(&bitmap) {
        if g.read(base + u32::from(s) * RECORD as u32, &mut rec) {
            out.lights.extend(decode(s, &rec));
        }
    }
    out
}

/// The main view's light list: its entries, and its first 0x80 bytes raw. `None` unless the
/// count is at most [`MAX`] and every entry is below it.
pub fn read_view(g: &impl Guest, toc: u32) -> Option<(Vec<u16>, Vec<u8>)> {
    let data = g.word(toc.wrapping_sub(VIEW_TOC_OFFSET))?;
    if !plausible(data.wrapping_sub(VIEW_OFFSET), 4) {
        return None;
    }
    let table = g.word(data.wrapping_sub(VIEW_OFFSET))?;
    if !plausible(table, VIEW_TABLE + 4) {
        return None;
    }
    let view = g.word(table + VIEW_TABLE)?;
    if !plausible(view, VIEW_SLOTS + 2 * MAX as u32) {
        return None;
    }
    let n = g.word(view + VIEW_COUNT)?;
    if n as usize > MAX {
        return None;
    }
    let mut b = vec![0u8; 2 * n as usize];
    if !g.read(view + VIEW_SLOTS, &mut b) {
        return None;
    }
    let slots: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| u16::from_be_bytes([p[0], p[1]]))
        .collect();
    if slots.iter().any(|s| *s as usize >= MAX) {
        return None;
    }
    let mut raw = vec![0u8; 0x80];
    let _ = g.read(view, &mut raw);
    Some((slots, raw))
}

/// What reads the list each frame: the debug log's level (0 off, 1 summary, 2 every light, 3
/// raw records).
fn log_level() -> u8 {
    static L: OnceLock<u8> = OnceLock::new();
    *L.get_or_init(
        || match std::env::var("APH_LIGHTS").unwrap_or_default().trim() {
            "" | "0" => 0,
            "all" => 2,
            "raw" => 3,
            _ => 1,
        },
    )
}

/// Whether anything wants the list this frame.
#[must_use]
pub fn wanted() -> bool {
    log_level() > 0
}

static FRAMES: AtomicU64 = AtomicU64::new(0);

/// The latest frame's lights, for the remaster effects (a copy).
#[must_use]
pub fn latest() -> Frame {
    LATEST.lock().map(|f| f.clone()).unwrap_or_default()
}

static LATEST: Mutex<Frame> = Mutex::new(Frame {
    frame: 0,
    lights: Vec::new(),
    visible: None,
    shadow_views: None,
    sun: None,
    second: None,
    view_raw: Vec::new(),
});

/// The live game's memory.
struct Live;

#[cfg(unix)]
use crate::bridge::aph_vm_host;
use crate::bridge::aph_vm_read;

impl Guest for Live {
    fn read(&self, ea: u32, out: &mut [u8]) -> bool {
        let n = out.len() as u32;
        if !plausible(ea, n) {
            return false;
        }
        // The game reads this memory itself every frame once the light system exists; the
        // probe only guards the first frames, when the pointers can still be stale.
        #[cfg(unix)]
        {
            // SAFETY: a plain address computation in the runtime.
            let vb = unsafe { aph_vm_host(0) };
            if !crate::guest_probe::readable(vb, ea, n) {
                return false;
            }
        }
        // SAFETY: the range is inside the 4 GB guest window and readable.
        unsafe { aph_vm_read(ea, out.as_mut_ptr(), n) };
        true
    }
}

/// One line per light.
#[must_use]
pub fn describe(l: &Light) -> String {
    let p = l.position;
    let c = l.colour;
    let s = l.sphere;
    format!(
        "#{} handle {:08X} kind {} flags {:04X} pos ({:.2}, {:.2}, {:.2}) colour ({:.3}, {:.3}, {:.3}, {:.3}) radius {:.2}..{:.2} fade {:.2} scale {:.2} sphere ({:.2}, {:.2}, {:.2}; {:.2})",
        l.slot,
        l.handle,
        l.kind,
        l.flags,
        p[0],
        p[1],
        p[2],
        c[0],
        c[1],
        c[2],
        c[3],
        l.inner_radius,
        l.outer_radius,
        l.fade,
        l.scale,
        s[0],
        s[1],
        s[2],
        s[3]
    ) + &if l.kind == 1 {
        let d = l.direction;
        format!(
            " dir ({:.3}, {:.3}, {:.3}) cone {:.3} {:.3}",
            d[0], d[1], d[2], l.cone[0], l.cone[1]
        )
    } else {
        String::new()
    }
}

/// The summary line: the count by kind and the colour and radius ranges.
#[must_use]
pub fn summary(f: &Frame) -> String {
    let mut kinds = std::collections::BTreeMap::<u8, usize>::new();
    for l in &f.lights {
        *kinds.entry(l.kind).or_default() += 1;
    }
    let kinds: Vec<String> = kinds
        .iter()
        .map(|(k, n)| format!("kind {k}: {n}"))
        .collect();
    let max_r = f
        .lights
        .iter()
        .map(|l| l.outer_radius)
        .fold(0.0f32, f32::max);
    format!(
        "frame {}: {} lights ({}), largest radius {max_r:.2}; main view {}; shadow views {}; sun {}",
        f.frame,
        f.lights.len(),
        if kinds.is_empty() {
            "none".to_string()
        } else {
            kinds.join(", ")
        },
        f.visible_slots().map_or_else(
            || "unread".to_string(),
            |v| format!(
                "{} (slots {})",
                v.len(),
                v.iter()
                    .take(12)
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        ),
        f.shadow_views
            .map_or_else(|| "unread".to_string(), |n| n.to_string()),
        f.sun.map_or_else(
            || "unseen".to_string(),
            |s| format!("({:.4}, {:.4}, {:.4})", s[0], s[1], s[2])
        )
    )
}

/// The main thread's frame end ([`crate::remaster::aph_remaster_frame`]): reads the list when
/// something wants it, and logs it at `APH_LIGHTS`.
pub fn frame_end(toc: u32) {
    if !wanted() {
        return;
    }
    let n = FRAMES.fetch_add(1, Ordering::Relaxed);
    let mut f = read(&Live, toc, n);
    if let Some((sun, second)) = crate::sunprobe::sun() {
        f.sun = Some(sun);
        f.second = Some(second);
    }
    log(&f);
    if let Ok(mut l) = LATEST.lock() {
        *l = f;
    }
}

fn log(f: &Frame) {
    struct State {
        last: Option<Instant>,
        handles: Vec<u32>,
    }
    static S: Mutex<State> = Mutex::new(State {
        last: None,
        handles: Vec::new(),
    });
    let level = log_level();
    let Ok(mut s) = S.lock() else { return };
    let now = Instant::now();
    if s.last.is_some_and(|t| now - t < Duration::from_secs(1)) {
        return;
    }
    s.last = Some(now);
    let mut e = std::io::stderr().lock();
    let _ = writeln!(e, "[lights] {}", summary(f));
    if level >= 3 && !f.view_raw.is_empty() {
        let hex: String = f.view_raw.iter().map(|b| format!("{b:02x}")).collect();
        let _ = writeln!(e, "[lights]   view raw {hex}");
    }
    let handles: Vec<u32> = f.lights.iter().map(|l| l.handle).collect();
    if level >= 2 && handles != s.handles {
        for l in f.lights.iter().take(64) {
            let _ = writeln!(e, "[lights]   {}", describe(l));
            if level >= 3 {
                let hex: String = l.raw.iter().map(|b| format!("{b:02x}")).collect();
                let _ = writeln!(e, "[lights]     raw {hex}");
            }
        }
    }
    s.handles = handles;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Guest memory as a sparse map of words.
    #[derive(Default)]
    struct Mem(HashMap<u32, u8>);
    impl Mem {
        fn put(&mut self, ea: u32, b: &[u8]) {
            for (i, v) in b.iter().enumerate() {
                self.0.insert(ea + i as u32, *v);
            }
        }
        fn put32(&mut self, ea: u32, w: u32) {
            self.put(ea, &w.to_be_bytes());
        }
    }
    impl Guest for Mem {
        fn read(&self, ea: u32, out: &mut [u8]) -> bool {
            for (i, o) in out.iter_mut().enumerate() {
                *o = self.0.get(&(ea + i as u32)).copied().unwrap_or(0);
            }
            true
        }
    }

    /// A point light as func_005E0C30 writes it.
    fn record(
        generation: u16,
        pos: [f32; 3],
        colour: [f32; 4],
        inner: f32,
        outer: f32,
    ) -> [u8; 128] {
        let mut r = [0u8; 128];
        r[1] = 0xFF;
        r[4..6].copy_from_slice(&0x12u16.to_be_bytes());
        r[6..8].copy_from_slice(&generation.to_be_bytes());
        r[0x14..0x18].copy_from_slice(&(2.0 * outer).to_be_bytes());
        r[0x18..0x1C].copy_from_slice(&1.0f32.to_be_bytes());
        r[0x20..0x24].copy_from_slice(&outer.to_be_bytes());
        r[0x24..0x28].copy_from_slice(&inner.to_be_bytes());
        for (i, v) in pos.iter().chain(&[1.0]).enumerate() {
            r[0x40 + 4 * i..0x44 + 4 * i].copy_from_slice(&v.to_be_bytes());
        }
        for (i, v) in colour.iter().enumerate() {
            r[0x60 + 4 * i..0x64 + 4 * i].copy_from_slice(&v.to_be_bytes());
        }
        for (i, v) in pos.iter().chain(&[outer]).enumerate() {
            r[0x70 + 4 * i..0x74 + 4 * i].copy_from_slice(&v.to_be_bytes());
        }
        r
    }

    #[test]
    fn the_bitmap_lists_used_records_lowest_bit_first() {
        let mut b = [0u8; 64];
        b[0..8].copy_from_slice(&0b1011u64.to_be_bytes());
        b[56..64].copy_from_slice(&(1u64 << 63).to_be_bytes());
        assert_eq!(slots(&b).collect::<Vec<_>>(), vec![0, 1, 3, 511]);
        assert_eq!(slots(&[0u8; 64]).count(), 0);
        assert_eq!(slots(&[0xFF; 64]).count(), 512);
    }

    #[test]
    fn a_point_light_decodes_and_a_free_record_does_not() {
        let r = record(7, [1.0, 2.0, 3.0], [0.5, 0.25, 1.0, 1.0], 2.0, 8.0);
        let l = decode(5, &r).unwrap();
        assert_eq!(l.handle, 7 << 16 | 5);
        assert_eq!((l.kind, l.flags), (0, 0x12));
        assert_eq!(l.position, [1.0, 2.0, 3.0, 1.0]);
        assert_eq!(l.colour, [0.5, 0.25, 1.0, 1.0]);
        assert_eq!(
            (l.inner_radius, l.outer_radius, l.fade, l.scale),
            (2.0, 8.0, 16.0, 1.0)
        );
        assert_eq!(l.sphere, [1.0, 2.0, 3.0, 8.0]);
        let mut free = r;
        free[0] = 0xFF;
        assert!(decode(5, &free).is_none());
        // A spot light (func_005E08E0): kind 1, the direction at 0x50.
        let mut spot = r;
        spot[0] = 1;
        spot[0x50..0x54].copy_from_slice(&(-1.0f32).to_be_bytes());
        let s = decode(6, &spot).unwrap();
        assert_eq!(s.direction[0], -1.0);
        assert!(describe(&s).contains("dir (-1.000, 0.000, 0.000)"));
        assert!(!describe(&l).contains("dir"));
    }

    #[test]
    fn the_pool_is_found_through_the_toc() {
        let (toc, data, header, base) = (
            0x00D3_47B0u32,
            0x0100_8000u32,
            0x0140_0000u32,
            0x0200_0000u32,
        );
        let mut m = Mem::default();
        m.put32(toc - TOC_OFFSET, data);
        m.put32(data - HEADER_OFFSET, header);
        m.put32(header, base);
        let mut bitmap = [0u8; 64];
        bitmap[0..8].copy_from_slice(&0b101u64.to_be_bytes());
        m.put(header + BITMAP, &bitmap);
        m.put(base, &record(1, [0.0; 3], [1.0; 4], 1.0, 4.0));
        m.put(
            base + 2 * RECORD as u32,
            &record(3, [9.0, 8.0, 7.0], [1.0, 0.5, 0.0, 1.0], 3.0, 12.0),
        );
        let f = read(&m, toc, 42);
        assert_eq!(f.frame, 42);
        assert_eq!(
            f.lights.iter().map(|l| l.handle).collect::<Vec<_>>(),
            vec![1 << 16, 3 << 16 | 2]
        );
        assert!(summary(&f).contains("2 lights (kind 0: 2), largest radius 12.00"));
        assert!(describe(&f.lights[1]).contains("pos (9.00, 8.00, 7.00)"));
        assert_eq!(f.visible, None);
        // The main view's list: two slots.
        let (vdata, table, view) = (0x0300_8000u32, 0x0308_0000u32, 0x0310_0000u32);
        m.put32(toc - VIEW_TOC_OFFSET, vdata);
        m.put32(vdata - VIEW_OFFSET, table);
        m.put32(table + VIEW_TABLE, view);
        m.put32(view + VIEW_COUNT, 2);
        m.put(view + VIEW_SLOTS, &[0, 2, 0, 0]);
        assert_eq!(read(&m, toc, 43).visible, Some(vec![2, 0]));
        // Entries are frame-table indices: record 2 holds index 0, record 0 index 2.
        m.put(base + 1, &[2]);
        m.put(base + 2 * RECORD as u32 + 1, &[0]);
        let f = read(&m, toc, 44);
        assert_eq!(f.visible_slots(), Some(vec![0, 2]));
        assert!(summary(&f).contains("main view 2 (slots 0 2)"));
        // A count past the pool, or a slot outside it, is not a list.
        m.put32(view + VIEW_COUNT, 9999);
        assert_eq!(read_view(&m, toc), None);
        m.put32(view + VIEW_COUNT, 1);
        m.put(view + VIEW_SLOTS, &[0x02, 0x00]);
        assert_eq!(read_view(&m, toc), None);
        // Before the light system exists the TOC word is 0: nothing, and no stray reads.
        assert!(read(&Mem::default(), toc, 0).lights.is_empty());
    }
}
