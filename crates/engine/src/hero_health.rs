//! The hero, read from guest memory once a frame: his health for the hit effect
//! ([`crate::fx_params`]), where a drop is a hit, and whether he is on the hoverboots.
//!
//! The game's own getter is the Lua binding `hero_get_health` (1.00 `0x002326DC`, 1.20
//! `0x002326D4`). It looks the hero's moby up by handle (1.00 `0x004F940C`, 1.20
//! `0x004F9CAC`), takes the object at moby `+0x40` and asks it for component `0x51` through
//! `0x00526838` (1.20 `0x005270D8`), which calls the object's vtable slot `+0x4C`. The hero's
//! class answers `0x51` with the object `+0x17F0` (1.00 `0x001DEE4C`, 1.20 `0x001DEE50`; Ratchet's
//! own class, 1.00 `0x0016D2D4`, 1.20 `0x0016D2D8`, answers a few others and hands the rest to
//! it), and the getter reads the float there (the default when there's no component is the TOC's
//! constant, which a hit never needs).
//!
//! The walk here is the same without the Lua handle: the moby table (a pointer at 1.00
//! `0x00C9FECC`, 1.20 `0x00C9FE18`; base at `+0`, last index at `+0x18`, `0x180`-byte entries
//! that hold their handle at `+0x44`, a serial above the index in the low 16 bits) is searched for the moby whose object's component
//! slot is the hero's and whose save pointer (`+0x1908`, set by the hero's init at 1.00
//! `0x001E0C20`) is the player record `+0x10` (1.00 `0x00E248F0`, 1.20 `0x00E24A70`). The
//! index found is kept and checked each frame; a miss searches again, at most twice a second.
//! The version is told by where the binding's name sits (1.00 `0x00AB6960`, 1.20
//! `0x00AB65E8`). Addresses from the input executables, disassembled by hand.
//!
//! On the hoverboots is the Lua binding `is_hoverbooting` (1.20 `0x002801D4`, `0x0016B378`): the
//! hero's gadget 21, whose moby handle is one of the 8-byte entries at the object
//! `+0x2510 + 0x10` (1.20 `0x0046A438`), and bit 1 of the word its state (`+0x14`) has at `+0x68`,
//! set while the boots are off.

use crate::boots_help::{self, LOOK_WAIT, Pad, Ride, V3};
use guest_addr::Version;
use perihelion_runtime::libs::input::pad;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Instant;

/// Big-endian guest words.
pub trait Guest {
    /// The word at `ea`, or 0 where nothing can be read.
    fn r32(&self, ea: u32) -> u32;
}

/// One version's addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Where the binding's name, `hero_get_health`, sits.
    pub name: u32,
    /// The global holding the moby table's address.
    pub mobys: u32,
    /// The hero classes' component slots (vtable `+0x4C`'s code): the base class's, and
    /// Ratchet's, which hands `0x51` to it.
    pub component_fns: [u32; 2],
    /// The player record `+0x10`, which the hero's `+0x1908` points at.
    pub save: u32,
}

pub const V100: Layout = Layout {
    name: 0x00AB_6960,
    mobys: 0x00C9_FECC,
    component_fns: [0x001D_EE4C, 0x0016_D2D4],
    save: 0x00E2_48F0,
};
pub const V120: Layout = Layout {
    name: 0x00AB_65E8,
    mobys: 0x00C9_FE18,
    component_fns: [0x001D_EE50, 0x0016_D2D8],
    save: 0x00E2_4A70,
};

const MOBY_SIZE: u32 = 0x180;
const MOBY_OBJECT: u32 = 0x40;
const MOBY_INDEX: u32 = 0x44;
const TABLE_LAST: u32 = 0x18;
const VTABLE_COMPONENT: u32 = 0x4C;
const HERO_SAVE: u32 = 0x1908;
const HEALTH: u32 = 0x17F0;
/// The hero's gadgets' moby handles, the low word of each 8-byte entry by weapon id.
const GADGETS: u32 = 0x2510 + 0x10 + 4;
const HOVERBOOTS: u32 = 21;
const GADGET_STATE: u32 = 0x14;
const STATE_FLAGS: u32 = 0x68;
const FLAG_OFF: u32 = 2;
/// More mobys than any level has: a wild table is never walked far.
const MAX_MOBYS: u32 = 0x4000;

/// Which version is running (guest-addr tells them apart by the binding's name). Another disc
/// has the 1.00 layout at its own addresses.
pub fn layout(g: &impl Guest) -> Option<Layout> {
    Some(match guest_addr::Version::detect(|a| g.r32(a))? {
        Version::Usa100 => V100,
        Version::Usa120 => V120,
        v @ Version::Eu100 => Layout {
            name: v.addr(V100.name),
            mobys: v.addr(V100.mobys),
            component_fns: V100.component_fns.map(|a| v.addr(a)),
            save: v.addr(V100.save),
        },
    })
}

/// The hero's object if moby `index` is the hero.
fn hero_at(g: &impl Guest, l: &Layout, base: u32, index: u32) -> Option<u32> {
    let moby = base.checked_add(index.checked_mul(MOBY_SIZE)?)?;
    if g.r32(moby + MOBY_INDEX) & 0xFFFF != index {
        return None;
    }
    let obj = g.r32(moby + MOBY_OBJECT);
    if obj == 0 {
        return None;
    }
    // 0x00526838: the object's vtable, its component slot's descriptor, the code address.
    let slot = g.r32(g.r32(obj).checked_add(VTABLE_COMPONENT)?);
    let hero =
        slot != 0 && l.component_fns.contains(&g.r32(slot)) && g.r32(obj + HERO_SAVE) == l.save;
    hero.then_some(obj)
}

/// The moby table's base and last index.
fn table(g: &impl Guest, l: &Layout) -> Option<(u32, u32)> {
    let t = g.r32(l.mobys);
    let base = g.r32(t);
    let last = g.r32(t.checked_add(TABLE_LAST)?);
    (t != 0 && base != 0 && (last as i32) >= 0).then_some((base, last.min(MAX_MOBYS)))
}

/// The hero's moby index and object: `hint` first, then the whole table.
fn find(g: &impl Guest, l: &Layout, hint: Option<u32>, search: bool) -> Option<(u32, u32)> {
    let (base, last) = table(g, l)?;
    let at = |i: u32| hero_at(g, l, base, i).map(|obj| (i, obj));
    let hinted = hint.filter(|&i| i <= last).and_then(at);
    hinted.or_else(|| search.then(|| (0..=last).find_map(at))?)
}

fn health(g: &impl Guest, obj: u32) -> f32 {
    f32::from_bits(g.r32(obj + HEALTH))
}

/// Whether hero `obj` is on the hoverboots, as the game's own `is_hoverbooting` tells it.
pub fn hoverbooting(g: &impl Guest, l: &Layout, obj: u32) -> bool {
    let handle = g.r32(obj + GADGETS + HOVERBOOTS * 8);
    let index = handle & 0xFFFF;
    let Some((base, _)) = table(g, l).filter(|&(_, last)| handle != 0 && index <= last) else {
        return false;
    };
    let moby = base + index * MOBY_SIZE;
    if g.r32(moby + MOBY_INDEX) != handle {
        return false; // gone: the slot is another moby's
    }
    let state = g.r32(g.r32(moby + MOBY_OBJECT) + GADGET_STATE);
    state != 0 && g.r32(state + STATE_FLAGS) & FLAG_OFF == 0
}

/// Whether the health fell: anything under the last frame's by more than rounding, on the
/// same moby. A rise (pickups, a respawn) or a new hero isn't a hit.
fn dropped(last: Option<(u32, f32)>, now: Option<(u32, f32)>) -> bool {
    matches!((last, now), (Some((a, h0)), Some((b, h1))) if a == b && h1.is_finite() && h0.is_finite() && h1 < h0 - 1e-3)
}

/// The guest space (null before it's reserved).
struct Arena(*const u8);

impl Guest for Arena {
    fn r32(&self, ea: u32) -> u32 {
        // Main memory only: the arena is reserved whole, but nothing the walk wants is above.
        if self.0.is_null() || !ea.is_multiple_of(4) || !(0x1_0000..0x4000_0000).contains(&ea) {
            return 0;
        }
        // SAFETY: the space is mapped whole and readable; an aligned word inside it.
        // The game writes it concurrently, so the load is atomic.
        let w = unsafe {
            &*self
                .0
                .add(ea as usize)
                .cast::<std::sync::atomic::AtomicU32>()
        };
        u32::from_be(w.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// Where the hero was, so the table is searched only when he isn't there any more.
struct Walk {
    layout: Option<Option<Layout>>,
    index: Option<u32>,
    searched: Option<Instant>,
}

static WALK: Mutex<Walk> = Mutex::new(Walk {
    layout: None,
    index: None,
    searched: None,
});

impl Walk {
    /// The hero now: his moby index and object. A search at most twice a second.
    fn hero(&mut self, g: &impl Guest) -> Option<(Layout, u32, u32)> {
        // The executable's data is in place before the first frame; a miss means another game.
        let l = (*self.layout.get_or_insert_with(|| layout(g)))?;
        let now = Instant::now();
        let search = self
            .searched
            .is_none_or(|t| now.duration_since(t).as_millis() >= 500);
        let found = find(g, &l, self.index, search);
        if found.is_none() && search {
            self.searched = Some(now);
        }
        self.index = found.map(|(i, _)| i);
        found.map(|(i, obj)| (l, i, obj))
    }
}

fn hero() -> Option<(Arena, Layout, u32, u32)> {
    let g = Arena(crate::boot::guest_vm::base());
    if g.0.is_null() {
        return None;
    }
    let mut w = WALK.lock().unwrap_or_else(PoisonError::into_inner);
    let (l, i, obj) = w.hero(&g)?;
    Some((g, l, i, obj))
}

/// Once a frame on the main thread: whether the hero's health fell since the last frame.
pub fn hit_this_frame() -> bool {
    static LAST: Mutex<Option<(u32, f32)>> = Mutex::new(None);
    let now = hero().map(|(g, _, i, obj)| (i, health(&g, obj)));
    let last = std::mem::replace(
        &mut *LAST.lock().unwrap_or_else(PoisonError::into_inner),
        now,
    );
    dropped(last, now)
}

/// Whether Ratchet is there and out of health.
pub fn down() -> bool {
    hero().is_some_and(|(g, _, _, obj)| health(&g, obj) <= 0.0)
}

/// Once a frame on the main thread: tells the pad when Ratchet gets on and off the hoverboots.
/// L2 boosts them then, and so does the left touch stick pushed all the way.
pub fn hoverboots_frame() {
    let on = hero().is_some_and(|(g, l, _, obj)| hoverbooting(&g, &l, obj));
    if on != pad::hoverboots() {
        eprintln!("[cellPad] hoverboots {}", if on { "on" } else { "off" });
        pad::set_hoverboots(on);
    }
    boots_help(on);
}

/// Objects the boots ride at: ramps and pads (moby classes, the same in every version).
const PADS: [u32; 3] = [
    0x577, // the jump ramp
    0x5D2, // the wall pad
    0x5A0, // the spring pad
];
const OBJECT_CLASS: u32 = 4;
/// An object's place: its transform, and the position in that.
const OBJECT_AT: u32 = 0x14;
const AT_POS: u32 = 0x30;

fn place(g: &impl Guest, obj: u32) -> Option<V3> {
    let at = g.r32(obj + OBJECT_AT);
    (at != 0).then(|| std::array::from_fn(|i| f32::from_bits(g.r32(at + AT_POS + 4 * i as u32))))
}

/// Every ramp and pad in the level now.
fn pads(g: &impl Guest, l: &Layout) -> Vec<Pad> {
    let Some((base, last)) = table(g, l) else {
        return Vec::new();
    };
    (0..=last)
        .filter_map(|i| {
            let moby = base + i * MOBY_SIZE;
            let obj = g.r32(moby + MOBY_OBJECT);
            let live = obj != 0 && g.r32(moby + MOBY_INDEX) & 0xFFFF == i;
            (live && PADS.contains(&g.r32(obj + OBJECT_CLASS)))
                .then(|| place(g, obj))
                .flatten()
                .map(|pos| Pad { pos })
        })
        .collect()
}

/// `APH_BOOTS_CAM` and `APH_TOUCH_BOOTS_PULL`: whether the camera follows the boots, and
/// whether the touch stick leans toward pads.
fn boots_wants() -> (bool, bool) {
    static WANTS: OnceLock<(bool, bool)> = OnceLock::new();
    *WANTS.get_or_init(|| {
        let var = |k| std::env::var(k).ok();
        let touch = cfg!(target_os = "android") && var("APH_TOUCH").as_deref() != Some("0");
        let camera = match var("APH_BOOTS_CAM").as_deref() {
            Some("1") => true,
            Some("touch") => touch,
            _ => false,
        };
        (camera, var("APH_TOUCH_BOOTS_PULL").as_deref() != Some("0"))
    })
}

struct Help {
    ride: Ride,
    then: Option<Instant>,
    pads: Vec<Pad>,
    listed: Option<Instant>,
    looked: Option<Instant>,
}

/// The hero's pad: a ring of readings, the latest one's index, and in a reading the left stick's
/// push (0 to 1) and angle.
const INPUT: u32 = 0x6C;
const INPUT_NOW: u32 = 0x1198;
const INPUT_SIZE: u32 = 0x44;
const STICK_PUSH: u32 = 0x20;
const STICK_ANGLE: u32 = 0x28;

/// `APH_BOOTS_TRACE=1`: a line a frame on the boots, to measure what a push does. The time (ms),
/// where he is, his speed and its bearing from the camera, the way he faces from the camera, the
/// camera's own bearing (degrees), the stick's push and angle and the buttons the game read.
fn trace(g: &impl Guest, obj: u32, me: V3, ride: &Ride, (forward, right): (V3, V3)) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("APH_BOOTS_TRACE").as_deref() == Ok("1")) {
        return;
    }
    let ms = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |d| d.as_millis());
    let f = |a: u32| f32::from_bits(g.r32(a));
    let at = g.r32(obj + OBJECT_AT);
    let row = |r: u32| -> V3 { std::array::from_fn(|i| f(at + r * 16 + 4 * i as u32)) };
    let input = obj + INPUT + g.r32(obj + INPUT + INPUT_NOW).min(63) * INPUT_SIZE;
    let deg = |v: V3| boots_help::bearing(v, forward, right).to_degrees();
    let words: Vec<String> = (0..8)
        .map(|i| format!("{:x}", g.r32(input + 4 * i)))
        .collect();
    eprintln!(
        "[boots] {ms} at {:.2} {:.2} {:.2} speed {:.2} to {:.0} faces {:.0} {:.0} camera {:.0} stick {:.2} {:.2} pad {}",
        me[0],
        me[1],
        me[2],
        ride.speed[0].hypot(ride.speed[2]),
        deg(ride.speed),
        deg(row(0)),
        deg(row(2)),
        forward[0].atan2(forward[2]).to_degrees(),
        f(input + STICK_PUSH),
        f(input + STICK_ANGLE),
        words.join(" "),
    );
}

/// [`crate::boots_help`], once a frame: the camera's turn and the touch stick's pull.
fn boots_help(on: bool) {
    static HELP: Mutex<Option<Help>> = Mutex::new(None);
    let mut help = HELP.lock().unwrap_or_else(PoisonError::into_inner);
    let (camera, stick) = boots_wants();
    let here = (on && (camera || stick))
        .then(|| Some((hero()?, crate::acit::photo::camera_now()?)))
        .flatten()
        .and_then(|((g, l, _, obj), cam)| Some((place(&g, obj)?, g, l, obj, cam)));
    let Some((me, g, l, obj, (forward, right))) = here else {
        if help.take().is_some() {
            aphelion_touch::set_pull(None);
        }
        return;
    };
    let now = Instant::now();
    let h = help.get_or_insert_with(|| Help {
        ride: Ride::default(),
        then: None,
        pads: Vec::new(),
        listed: None,
        looked: None,
    });
    let dt = h
        .then
        .replace(now)
        .map_or(0.0, |t| now.duration_since(t).as_secs_f32());
    h.ride.step(me, dt);
    trace(&g, obj, me, &h.ride, (forward, right));
    if camera {
        let wait = (LOOK_WAIT * 1e9) as u64;
        let (rx, ry) = pad::right_stick();
        if rx.abs_diff(128).max(ry.abs_diff(128)) > 30 || aphelion_mouse::turned_within(wait) {
            h.looked = Some(now);
        }
        let waits = h
            .looked
            .is_some_and(|t| now.duration_since(t).as_secs_f32() < LOOK_WAIT);
        if !waits {
            aphelion_mouse::nudge(boots_help::follow(&h.ride, forward, right, dt));
        }
    }
    if stick {
        if h.listed
            .is_none_or(|t| now.duration_since(t).as_millis() >= 500)
        {
            h.pads = pads(&g, &l);
            h.listed = Some(now);
        }
        let pull = boots_help::pull(&h.ride, me, &h.pads, forward, right);
        aphelion_touch::set_pull(pull.map(|p| (p.bearing, p.strength)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// guest-addr (this module's version detection) must not bring its retarget tool's
    /// serde_json `preserve_order` into the engine: the engine's JSON keeps sorted keys.
    #[test]
    fn guest_addr_leaves_engine_json_sorted() {
        let v: serde_json::Value = serde_json::from_str(r#"{"b":1,"a":2}"#).unwrap();
        assert_eq!(v.to_string(), r#"{"a":2,"b":1}"#);
    }

    #[derive(Default)]
    struct Mem(HashMap<u32, u32>);

    impl Mem {
        fn w(&mut self, ea: u32, v: u32) {
            self.0.insert(ea, v);
        }
        fn s(&mut self, ea: u32, s: &[u8]) {
            for (k, c) in s.chunks(4).enumerate() {
                let mut w = [0u8; 4];
                w[..c.len()].copy_from_slice(c);
                self.w(ea + 4 * k as u32, u32::from_be_bytes(w));
            }
        }
    }

    impl Guest for Mem {
        fn r32(&self, ea: u32) -> u32 {
            self.0.get(&ea).copied().unwrap_or(0)
        }
    }

    /// A 1.20 world as the game lays it out: three mobys, the hero at index 2 (its vtable's
    /// slot +0x4C leads to the hero's component code), a decoy at 1 with another class's.
    fn world(health: f32) -> Mem {
        let l = V120;
        let mut m = Mem::default();
        m.s(l.name, b"hero_get_health\0");
        let (t, base) = (0x00F5_CF00, 0x0100_0000);
        m.w(l.mobys, t);
        m.w(t, base);
        m.w(t + TABLE_LAST, 2);
        let (hero_vt, other_vt) = (0x00C3_06C8, 0x00C3_7950);
        m.w(hero_vt + VTABLE_COMPONENT, 0x00D0_0000);
        m.w(0x00D0_0000, l.component_fns[1]);
        m.w(other_vt + VTABLE_COMPONENT, 0x00D0_0010);
        m.w(0x00D0_0010, 0x002D_ED9C);
        for (i, obj, vt) in [(1u32, 0x0200_0000u32, other_vt), (2, 0x0300_0000, hero_vt)] {
            let moby = base + i * MOBY_SIZE;
            m.w(moby + MOBY_INDEX, (i + 1) << 16 | i);
            m.w(moby + MOBY_OBJECT, obj);
            m.w(obj, vt);
            m.w(obj + HERO_SAVE, l.save);
            m.w(obj + HEALTH, 7.0f32.to_bits());
        }
        m.w(0x0300_0000 + HEALTH, health.to_bits());
        m.w(base + MOBY_INDEX, 9); // a free slot: its index doesn't match
        m
    }

    #[test]
    fn the_walk_finds_the_hero_by_his_component_slot_and_reads_his_health() {
        let m = world(4.0);
        let l = layout(&m).expect("1.20");
        assert_eq!(l, V120);
        assert_eq!(find(&m, &l, None, true), Some((2, 0x0300_0000)));
        assert_eq!(find(&m, &l, Some(2), false), Some((2, 0x0300_0000)));
        assert_eq!(health(&m, 0x0300_0000), 4.0);
        // The hint missing (the moby was freed) doesn't search unless asked.
        assert_eq!(find(&m, &l, Some(1), false), None);
        assert_eq!(find(&m, &l, Some(1), true), Some((2, 0x0300_0000)));
        assert_eq!(find(&m, &V100, None, true), None);
    }

    #[test]
    fn a_hero_without_the_save_pointer_is_not_the_hero() {
        let mut m = world(4.0);
        m.w(0x0300_0000 + HERO_SAVE, 0);
        assert_eq!(find(&m, &V120, None, true), None);
    }

    #[test]
    fn the_hoverboots_are_on_while_their_moby_lives_and_says_so() {
        let (hero, boots, state) = (0x0300_0000, 0x0310_0000, 0x0320_0000);
        let mut m = world(4.0);
        let on = |m: &Mem| hoverbooting(m, &V120, hero);
        assert!(!on(&m), "never taken out");
        // Moby 1 is the boots', by its handle.
        m.w(hero + GADGETS + 21 * 8, 2 << 16 | 1);
        m.w(0x0100_0000 + MOBY_SIZE + MOBY_OBJECT, boots);
        assert!(!on(&m), "no state yet");
        m.w(boots + GADGET_STATE, state);
        assert!(on(&m));
        m.w(state + STATE_FLAGS, 0b111);
        assert!(!on(&m));
        m.w(state + STATE_FLAGS, 0b101);
        assert!(on(&m));
        m.w(0x0100_0000 + MOBY_SIZE + MOBY_INDEX, 3 << 16 | 1);
        assert!(!on(&m), "the slot is another moby's now");
    }

    #[test]
    fn only_a_fall_on_the_same_moby_is_a_hit() {
        assert!(dropped(Some((2, 8.0)), Some((2, 7.0))));
        assert!(!dropped(Some((2, 7.0)), Some((2, 8.0))));
        assert!(!dropped(Some((2, 8.0)), Some((3, 1.0))));
        assert!(!dropped(None, Some((2, 1.0))));
        assert!(!dropped(Some((2, 8.0)), None));
        assert!(!dropped(Some((2, 8.0)), Some((2, 8.0 - 1e-4))));
    }

    /// A `ramdump` snapshot as guest memory.
    struct Snapshot(Vec<(u32, Vec<u8>)>);

    impl Guest for Snapshot {
        fn r32(&self, ea: u32) -> u32 {
            let i = self.0.partition_point(|(at, _)| *at <= ea);
            let Some((at, b)) = i.checked_sub(1).map(|i| &self.0[i]) else {
                return 0;
            };
            let o = (ea - at) as usize;
            b.get(o..o + 4)
                .map_or(0, |w| u32::from_be_bytes([w[0], w[1], w[2], w[3]]))
        }
    }

    /// `APH_HERO_DUMPS=FILE[=HEALTH],...`: `APH_RAMDUMP` snapshots of a running game; the
    /// walk finds the hero in each, with the health given (set through the game's own
    /// `enemy_set_health`, which writes component 0x51) where one is.
    #[test]
    #[ignore = "needs snapshots of the running game (APH_HERO_DUMPS)"]
    fn the_walk_reads_the_health_the_game_set_in_snapshots() {
        let spec = std::env::var("APH_HERO_DUMPS").expect("APH_HERO_DUMPS");
        for item in spec.split(',') {
            let (file, want) = item
                .split_once('=')
                .map_or((item, None), |(f, h)| (f, h.parse::<f32>().ok()));
            let mut recs = crate::ramdump::read(std::path::Path::new(file)).expect("snapshot");
            recs.sort_by_key(|(ea, _)| *ea);
            let m = Snapshot(recs);
            let l = layout(&m).expect("a known version");
            let got = find(&m, &l, None, true);
            eprintln!("{file}: {l:x?} hero {got:?}");
            let health = health(&m, got.expect("the hero").1);
            if let Some(w) = want {
                assert!((health - w).abs() < 1e-4, "{file}: {health} != {w}");
            }
        }
    }

    /// The wrench set to toggle (R2), as a player had it: on the hoverboots every second push of
    /// the touch stick stopped him instead of boosting. The real controls into the real toggles,
    /// as cellPad runs them.
    #[test]
    fn every_push_of_the_touch_stick_boosts_with_the_wrench_set_to_toggle() {
        use aphelion_touch::{Settings, Touch, TouchControls, pad};
        use perihelion_runtime::hold::{Shoulders, Toggles};
        const WRENCH: u32 = 0b0010;
        const CROSS: (f32, f32) = (0.885, 0.83);
        // The triggers are on top by default.
        const R2: (f32, f32) = (0.94, 0.10);
        const REST: (f32, f32) = (0.15, 0.72);
        const TOP: (f32, f32) = (0.15, 0.58);
        let mut controls = TouchControls::new(Settings::default());
        let mut toggles = Toggles::default();
        let mut now = 1000;
        // Whether the game reads R2 with these fingers down, one poll later.
        let mut r2 = |boots: bool, fingers: &[(i64, (f32, f32))]| {
            let touches: Vec<Touch> = fingers
                .iter()
                .map(|&(id, (x, y))| Touch {
                    id,
                    x,
                    y,
                    landed: None,
                })
                .collect();
            now += 16;
            controls.set_hoverboots(boots);
            let o = controls.apply_at(&touches, 16.0 / 9.0, Some(now));
            let mut s = Shoulders {
                buttons: o.buttons,
                held: o.held,
                ..Shoulders::default()
            };
            toggles.apply(WRENCH, true, &mut s);
            s.buttons & pad::R2 != 0
        };
        // Short and long pushes, short and long gaps, some with a jump or the R2 button as well.
        for push in 0..24i64 {
            let id = push * 10;
            assert!(!r2(true, &[(id, REST)]), "push {push}: at rest");
            for i in 0..2 + push % 5 {
                assert!(r2(true, &[(id, TOP)]), "push {push}, poll {i}");
                let other = [CROSS, R2][(push % 2) as usize];
                assert!(
                    r2(true, &[(id, TOP), (id + 1 + i, other)]),
                    "push {push}, {i}"
                );
            }
            for i in 0..1 + push % 4 {
                assert!(!r2(true, &[]), "let go after push {push}, poll {i}");
            }
        }
        // He gets off in the middle of a push: it stops, and nothing is left on.
        r2(true, &[(500, REST)]);
        assert!(r2(true, &[(500, TOP)]));
        assert!(!r2(false, &[(500, TOP)]) && !r2(false, &[]));
        // On foot the wrench still toggles.
        assert!(r2(false, &[(501, R2)]) && r2(false, &[]));
        assert!(!r2(false, &[(502, R2)]) && !r2(false, &[]));
    }
}
