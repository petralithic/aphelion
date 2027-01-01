//! Photo mode, the game's side. Perihelion's `photo` has the panel, the free camera and the
//! pictures; here is what only this game can do:
//!
//! - **Camera.** The camera manager's finish (func_004E60E4) copies the active camera's lens to
//!   mgr + 0x2940 and builds the projection, then its rows (right, up, forward, position) to
//!   mgr + 0x28D0 and builds the view. patch-lift #35 calls [`acit_photo_lens`] and
//!   [`acit_photo_view`] just before each build, so the game's cameras run on underneath and
//!   everything after (culling, sound) follows the free camera.
//! - **Time.** The time scale the scripts' `set_time_scale` writes.
//! - **HUD.** The game's own hide and show, as its menus use them, and the elements and the
//!   objective banner those leave up.
//! - **Hero.** Ratchet's object and everything attached to it, with the game's own hide.
//!
//! Whatever photo mode changed is put back when it closes, unless the game has changed it
//! since. Where these are on the disc was worked out by RACiT (MIT, see CREDITS.md); update
//! 1.20's places are in versions/BCUS98124-1.20-host-bindings.tsv. Each per-frame call is an
//! atomic load while photo mode is closed.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use guest_addr::Version;
use perihelion_runtime::photo::{self, Basis, Scene};

use super::{
    Saved, call, clock, env_not0, levels, log, low32, mem, movies, profile, push_frame, switch,
};
use crate::discord;
use crate::ppu_native::Ctx;

/// Where the disc keeps what this needs; [`Places::of`] moves them to the running version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Places {
    /// Pool words: the word they point at, less an offset, points at the thing itself.
    time: u32,
    mobys: u32,
    banner: u32,
    /// The player playing (r3 0), and that player's HUD block.
    f_player: u32,
    f_hud_block: u32,
    f_hud_hide: u32,
    f_hud_show: u32,
    /// An object's component (r4 its kind), and an object hidden or shown (r4 attached parts
    /// too, r5 1).
    f_component: u32,
    f_moby_hide: u32,
    f_moby_show: u32,
}

const DISC: Places = Places {
    time: 0x00D2_D6C8,
    mobys: 0x00D2_F65C,
    banner: 0x00D2_D704,
    f_player: 0x0016_ACA4,
    f_hud_block: 0x0016_9E3C,
    f_hud_hide: 0x001E_2AAC,
    f_hud_show: 0x001E_2C60,
    f_component: 0x0052_6838,
    f_moby_hide: 0x0052_37B4,
    f_moby_show: 0x0052_3AD8,
};

impl Places {
    /// `None` for a version whose places aren't known.
    fn of(v: Version) -> Option<Self> {
        if v == Version::Eu100 {
            return None; // its pool words are not in guest-addr's map
        }
        let a = |x| v.addr(x);
        Some(Self {
            time: a(DISC.time),
            mobys: a(DISC.mobys),
            banner: a(DISC.banner),
            f_player: a(DISC.f_player),
            f_hud_block: a(DISC.f_hud_block),
            f_hud_hide: a(DISC.f_hud_hide),
            f_hud_show: a(DISC.f_hud_show),
            f_component: a(DISC.f_component),
            f_moby_hide: a(DISC.f_moby_hide),
            f_moby_show: a(DISC.f_moby_show),
        })
    }
}

fn places() -> Option<&'static Places> {
    static P: OnceLock<Option<Places>> = OnceLock::new();
    P.get_or_init(|| Places::of(profile::addrs().version))
        .as_ref()
}

/// Settings > Gameplay "Photo mode" (`APH_PHOTO_MODE`), and off in a release that hides it
/// (`HIDDEN_IN_RELEASE`): then it adds no menu row and never tells the runtime it is there.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    switch(&ON, || {
        !aphelion_settings::hidden("APH_PHOTO_MODE") && env_not0("APH_PHOTO_MODE")
    })
}

const fn is_ptr(a: u32) -> bool {
    a >= 0x1_0000 && a < 0x4000_0000 && a.is_multiple_of(4)
}

fn ptr(a: u32) -> Option<u32> {
    is_ptr(a).then_some(a)
}

/// The word at `ea`, when it is a pointer.
fn load(ea: u32) -> Option<u32> {
    ptr(mem::r32(ea))
}

// ---------------------------------------------------------------------------------------------
// The camera

/// The game clock's ticks since the camera hooks last ran, and the level load they ran in: photo
/// mode needs them. Ticks, not time: the game can stand still under the menu for as long as the
/// player likes.
static CAMERA_TICKS: AtomicU32 = AtomicU32::new(CAMERA_LIVE + 1);
static CAMERA_LOAD: AtomicU32 = AtomicU32::new(0);
/// The most ticks a running camera goes without: it runs every frame.
const CAMERA_LIVE: u32 = 60;

/// The camera manager the hooks last ran for.
static CAMERA_MGR: AtomicU32 = AtomicU32::new(0);

/// Where the running camera is, for the log. Asked from a thread of its own: a value from between
/// two frames does no harm there.
pub fn camera_at() -> Option<[f32; 3]> {
    let mgr = CAMERA_MGR.load(Ordering::Relaxed);
    let there = mgr != 0
        && CAMERA_LOAD.load(Ordering::Relaxed)
            == levels::g_acit_level_changes.load(Ordering::Relaxed);
    let pos = camera_frame(load(there.then_some(mgr)? + 0x2960)?).pos;
    pos.iter().all(|v| v.is_finite()).then_some(pos)
}

/// The game's clock stands still, as in its pause menu.
pub fn paused() -> bool {
    clock::address().is_some_and(|c| mem::r32(c) == Facts::PAUSED)
}

/// Which way the running camera looks, on the main thread: its forward, and right on the screen.
pub fn camera_now() -> Option<([f32; 3], [f32; 3])> {
    let mgr = CAMERA_MGR.load(Ordering::Relaxed);
    if mgr == 0 || !camera_live() || photo::is_open() {
        return None;
    }
    Some(on_screen(&camera_frame(load(mgr + 0x2960)?)))
}

/// A frame's forward and screen right. Its side row, up x forward, points left on the screen: a
/// ride with the stick held right goes against it.
fn on_screen(b: &Basis) -> ([f32; 3], [f32; 3]) {
    (b.forward, b.right.map(|x| -x))
}

/// The camera hooks run in this level.
fn camera_live() -> bool {
    CAMERA_TICKS.load(Ordering::Relaxed) <= CAMERA_LIVE
        && CAMERA_LOAD.load(Ordering::Relaxed)
            == levels::g_acit_level_changes.load(Ordering::Relaxed)
}
/// The field of view the photo camera wants with the frame [`acit_photo_lens`] took.
static VIEW: Mutex<Option<Basis>> = Mutex::new(None);

const FOV: u32 = 0x2940;
const ROWS: u32 = 0x28D0;

fn vec3(ea: u32) -> [f32; 3] {
    [mem::rf(ea), mem::rf(ea + 4), mem::rf(ea + 8)]
}

fn put_vec3(ea: u32, v: [f32; 3]) {
    for (i, x) in (0u32..).zip(v) {
        mem::wf(ea + 4 * i, x);
    }
}

/// The active camera's frame: its rows at + 0x40, 0x50 and 0x60 and position at + 0x70, which
/// the manager copies after it builds the projection.
fn camera_frame(cam: u32) -> Basis {
    Basis {
        right: vec3(cam + 0x40),
        up: vec3(cam + 0x50),
        forward: vec3(cam + 0x60),
        pos: vec3(cam + 0x70),
    }
}

/// patch-lift #35, before the projection is built from mgr + 0x2940: the photo camera's field
/// of view.
#[unsafe(no_mangle)]
pub extern "C" fn acit_photo_lens(mgr: u32) {
    CAMERA_LOAD.store(
        levels::g_acit_level_changes.load(Ordering::Relaxed),
        Ordering::Relaxed,
    );
    CAMERA_TICKS.store(0, Ordering::Relaxed);
    CAMERA_MGR.store(mgr, Ordering::Relaxed);
    if !photo::is_open() {
        return;
    }
    let taken = load(mgr + 0x2960)
        .and_then(|cam| photo::view(&camera_frame(cam), mem::rf(mgr + FOV)))
        .map(|(b, fov)| {
            mem::wf(mgr + FOV, fov);
            b
        });
    *VIEW.lock().unwrap_or_else(PoisonError::into_inner) = taken;
}

/// patch-lift #35, before the view is built from the rows at mgr + 0x28D0: the photo camera's.
#[unsafe(no_mangle)]
pub extern "C" fn acit_photo_view(mgr: u32) {
    if !photo::is_open() {
        return;
    }
    let taken = VIEW.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(b) = taken {
        for (i, v) in (0u32..).zip([b.right, b.up, b.forward, b.pos]) {
            put_vec3(mgr + ROWS + 0x10 * i, v);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The world

/// A function of the game's from the main thread's wait: r3 to r5 in, r3 out, every register
/// put back.
fn guest(ctx: &mut Ctx, f: u32, args: [u32; 3]) -> u32 {
    let saved = Saved::of(ctx);
    push_frame(ctx, 0x1400);
    for (r, a) in (3..).zip(args) {
        ctx.gpr[r] = u64::from(a);
    }
    call(ctx, f);
    let out = low32(ctx.gpr[3]);
    saved.restore(ctx);
    out
}

/// A word the game keeps, changed and put back only while it still holds what photo mode put
/// there.
#[derive(Clone, Copy, Debug)]
struct Swapped {
    ea: u32,
    was: u32,
    ours: u32,
}

impl Swapped {
    fn put(ea: u32, v: u32) -> Self {
        let was = mem::r32(ea);
        mem::w32(ea, v);
        Self { ea, was, ours: v }
    }

    fn back(self) {
        if mem::r32(self.ea) == self.ours {
            mem::w32(self.ea, self.was);
        }
    }
}

/// The time scale's address, once the game has set it up.
fn time_ea(p: &Places) -> Option<u32> {
    Some(load(load(p.time)? - 0x7F18)? + 0xA0)
}

/// `scale` times the game's own time scale. A value the game writes while photo mode is open
/// becomes the one it goes back to.
fn set_time(held: &mut Option<Swapped>, ea: u32, scale: f32) {
    let now = mem::r32(ea);
    let was = match held {
        Some(h) if h.ea == ea && now == h.ours => h.was,
        _ => now,
    };
    let ours = (f32::from_bits(was) * scale).to_bits();
    if now != ours {
        mem::w32(ea, ours);
    }
    *held = Some(Swapped { ea, was, ours });
}

/// Handle to object, as the game's own lookup does it: 0x180 bytes each from the table's base,
/// indexed by the handle's low half, valid while the object holds the same handle.
fn moby(p: &Places, handle: u32) -> Option<u32> {
    let table = load(load(p.mobys)? - 0x7FFC)?;
    let (base, i) = (load(table)?, handle & 0xFFFF);
    if i > mem::r32(table + 0x18) {
        return None;
    }
    let m = base + i * 0x180;
    (mem::r32(m + 0x44) == handle).then_some(m)
}

fn moby_hidden(m: u32) -> bool {
    mem::r32(m + 0x68) & 2 != 0
}

/// Hides Ratchet and what is attached to him (his weapon, Clank), each on its own, and returns
/// the handles of those that were showing: a part the game keeps hidden stays hidden after.
fn hide_hero(ctx: &mut Ctx, p: &Places) -> Vec<u32> {
    let Some(hero) = ptr(guest(ctx, p.f_player, [0; 3]))
        .and_then(|pl| load(pl + 0x14))
        .filter(|&m| moby(p, mem::r32(m + 0x44)) == Some(m))
    else {
        return Vec::new();
    };
    let mut parts = vec![mem::r32(hero + 0x44)];
    let list = load(hero + 0x40)
        .and_then(|owner| ptr(guest(ctx, p.f_component, [owner, 0xFB, 0])))
        .and_then(|c| Some((load(c)?, mem::r32(c + 4).min(64))));
    if let Some((list, n)) = list {
        parts.extend((0..n).map(|i| mem::r32(list + i * 0x30 + 0x10)));
    }
    parts.retain(|&h| {
        let Some(m) = moby(p, h).filter(|&m| !moby_hidden(m)) else {
            return false;
        };
        guest(ctx, p.f_moby_hide, [m, 0, 1]);
        true
    });
    parts
}

fn show_hero(ctx: &mut Ctx, p: &Places, parts: &[u32]) {
    for &h in parts {
        if let Some(m) = moby(p, h).filter(|&m| moby_hidden(m)) {
            guest(ctx, p.f_moby_show, [m, 0, 1]);
        }
    }
}

/// The HUD proper in the player's HUD block.
const HUD: u32 = 0x1_5850;
/// The block's elements the HUD's own hide leaves up; the game stops one by clearing the words
/// at + 0x3C and + 0x5C.
const HUD_ELEMENTS: [u32; 11] = [
    0, 0xFB8, 0x259C, 0x1_7BF0, 0x1_FE40, 0x2_16B0, 0x2_2208, 0x2_2744, 0x3_EA00, 0x4_4238,
    0x4_4568,
];

/// What hiding the HUD changed.
#[derive(Debug, Default)]
struct HudOff {
    /// The HUD proper, and whether photo mode hid it.
    hud: u32,
    hid: bool,
    words: Vec<Swapped>,
    /// The objective banner's switch, when it was on.
    banner: Option<(u32, u8)>,
}

/// The HUD's hide and show follow its nine parts unchecked, so all must be there.
fn hud_state(hud: u32) -> Option<u8> {
    (0..9)
        .all(|i| load(hud + 4 * i).is_some())
        .then(|| mem::byte(hud + 0xA5))
}

/// Turns the HUD off; `None` when the level has none yet.
fn hud_off(ctx: &mut Ctx, p: &Places) -> Option<HudOff> {
    let player = ptr(guest(ctx, p.f_player, [0; 3]))?;
    let block = ptr(guest(ctx, p.f_hud_block, [player, 0, 0]))?;
    let mut off = HudOff::default();
    for e in HUD_ELEMENTS.map(|o| block + o) {
        let (a, b) = (mem::r32(e + 0x3C), mem::r32(e + 0x5C));
        // Anything else isn't an element's state.
        if (a, b) != (0, 0) && a <= 8 && b <= 1 {
            off.words.push(Swapped::put(e + 0x3C, 0));
            off.words.push(Swapped::put(e + 0x5C, 0));
        }
    }
    if let Some(ea) = load(p.banner).and_then(|a| load(a - 0x7FF4)) {
        let was = mem::byte(ea);
        if was != 0 {
            mem::set_byte(ea, 0);
            off.banner = Some((ea, was));
        }
    }
    off.hud = block + HUD;
    keep_hud_off(ctx, p, &mut off);
    Some(off)
}

/// Hides the HUD proper whenever it is showing (0): it may come up only after photo mode opened,
/// or again while the world runs.
fn keep_hud_off(ctx: &mut Ctx, p: &Places, off: &mut HudOff) {
    if hud_state(off.hud) == Some(0) {
        guest(ctx, p.f_hud_hide, [off.hud, 0, 0]);
        off.hid = true;
    }
}

fn hud_back(ctx: &mut Ctx, p: &Places, off: HudOff) {
    for w in off.words {
        w.back();
    }
    if let Some((ea, was)) = off.banner
        && mem::byte(ea) == 0
    {
        mem::set_byte(ea, was);
    }
    // 1 is hidden; 3, hidden and locked, is the game's own doing since.
    if off.hid && hud_state(off.hud) == Some(1) {
        guest(ctx, p.f_hud_show, [off.hud, 0, 0]);
    }
}

/// What photo mode has changed in the world, by the level load it was in.
#[derive(Default)]
struct Changed {
    level: u32,
    time: Option<Swapped>,
    hud: Option<HudOff>,
    hero: Option<Vec<u32>>,
}

static CHANGED: Mutex<Option<Changed>> = Mutex::new(None);

/// What decides whether photo mode can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Facts {
    /// The level the game says it is in: 0 between levels, [`discord::MAIN_MENU`] in the menu.
    level: u32,
    /// The clock's paused mode, which steps the world by nothing.
    paused: bool,
    movie: bool,
    /// The camera hooks run ([`camera_live`]).
    camera: bool,
}

impl Facts {
    /// Clock_Tick (1.20's func_0066AD24) steps by 0 when the clock's first word is this.
    const PAUSED: u32 = 2;

    /// From the game's memory. `clock` is the game clock's address.
    fn read(
        v: Version,
        read: impl Fn(u32) -> u32,
        clock: Option<u32>,
        movie: bool,
        camera: bool,
    ) -> Self {
        Self {
            paused: clock.is_some_and(|c| read(c) == Self::PAUSED),
            level: discord::level_in(v, read),
            movie,
            camera,
        }
    }

    /// Why photo mode can't open, or stay open.
    fn refusal(self, open: bool) -> Option<&'static str> {
        if self.movie {
            Some("a movie is playing")
        } else if self.level == 0 || self.level as usize == discord::MAIN_MENU {
            Some("not in a level")
        } else if self.paused && !open {
            Some("the game is paused")
        } else if !self.camera {
            Some("the level is loading")
        } else {
            None
        }
    }
}

/// A movie has played a frame in the last half second.
fn movie_playing(now: u64) -> bool {
    static MOVIE: Mutex<(u32, u64)> = Mutex::new((0, 0));
    let frames = movies::g_acit_movie_frames.load(Ordering::Relaxed);
    let mut m = MOVIE.lock().unwrap_or_else(PoisonError::into_inner);
    if m.0 != frames {
        *m = (frames, now);
    }
    m.1 != 0 && now.saturating_sub(m.1) < 500_000
}

/// Why photo mode can't be open this frame. A change of answer is logged with what it came from.
fn refusal() -> Option<&'static str> {
    static LAST: Mutex<Option<Option<&'static str>>> = Mutex::new(None);
    if places().is_none() {
        return Some("this version of the game doesn't have it yet");
    }
    let f = Facts::read(
        profile::addrs().version,
        mem::r32,
        clock::address(),
        movie_playing(super::misc::qpc_us()),
        camera_live(),
    );
    let why = f.refusal(photo::is_open());
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if last.replace(why) != Some(why) {
        log!("[photo] {}: {f:?}", why.unwrap_or("can open"));
    }
    why
}

/// Each tick of the game clock, which goes on in the pause menu where [`tick`]'s wait does not:
/// whether photo mode may be open.
pub fn clock_tick() {
    if on() {
        // Not past the limit by more than a tick, so it never wraps.
        if CAMERA_TICKS.load(Ordering::Relaxed) <= CAMERA_LIVE {
            CAMERA_TICKS.fetch_add(1, Ordering::Relaxed);
        }
        photo::allow(refusal());
    }
}

/// Why the menu's row can't open photo mode now. Asked of the game's memory afresh: the game may
/// stand still under the menu, and then what it last said is old.
pub fn menu_refusal() -> Option<&'static str> {
    photo::allow(refusal());
    photo::refusal()
}

/// Once a frame on the main game thread, at its wait.
pub fn tick(ctx: &mut Ctx) {
    if !on() {
        return;
    }
    let Some(p) = places() else { return };
    let scene = photo::scene();
    let level = levels::g_acit_level_changes.load(Ordering::Relaxed);
    let mut g = CHANGED.lock().unwrap_or_else(PoisonError::into_inner);
    match scene {
        Some(s) => hold(ctx, p, g.get_or_insert_default(), level, s),
        None => {
            if let Some(c) = g.take() {
                put_back(ctx, p, c, level);
            }
        }
    }
}

/// The world as `s` wants it.
fn hold(ctx: &mut Ctx, p: &Places, c: &mut Changed, level: u32, s: Scene) {
    if c.level != level {
        // Another level: what was changed in the old one went with it.
        c.hud = None;
        c.hero = None;
        c.level = level;
    }
    if let Some(ea) = time_ea(p) {
        set_time(&mut c.time, ea, s.time);
    }
    match (s.hud, c.hud.take()) {
        (true, Some(off)) => hud_back(ctx, p, off),
        (false, None) => c.hud = hud_off(ctx, p),
        (false, Some(mut off)) => {
            keep_hud_off(ctx, p, &mut off);
            c.hud = Some(off);
        }
        (true, None) => {}
    }
    match (s.hero, c.hero.take()) {
        (true, Some(parts)) => show_hero(ctx, p, &parts),
        (false, None) => c.hero = Some(hide_hero(ctx, p)),
        (_, h) => c.hero = h,
    }
}

fn put_back(ctx: &mut Ctx, p: &Places, c: Changed, level: u32) {
    if let Some(t) = c.time {
        t.back();
    }
    if c.level == level {
        if let Some(parts) = c.hero {
            show_hero(ctx, p, &parts);
        }
        if let Some(off) = c.hud {
            hud_back(ctx, p, off);
        }
    }
    log!("[photo] the world is the game's again");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the game was seen to do it: on the hoverboots with the stick held right he goes against
    /// the camera's side row, and the camera must turn right (positive) to come round behind him.
    #[test]
    fn the_hoverboot_camera_turns_the_way_he_rides() {
        use crate::boots_help::{Ride, follow};
        let (forward, right) = on_screen(&Basis {
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            forward: [0.0, 0.0, 1.0],
            pos: [0.0; 3],
        });
        let mut ride = Ride::default();
        for i in 0..60 {
            let at = i as f32 / 6.0;
            ride.step([-at, 0.0, at], 1.0 / 60.0);
        }
        assert!(follow(&ride, forward, right, 1.0 / 60.0) > 0.0);
    }

    #[test]
    fn update_1_20_has_every_place() {
        let u = Places::of(Version::Usa120).unwrap();
        assert_eq!(Places::of(Version::Usa100), Some(DISC));
        assert_eq!(
            u,
            Places {
                time: 0x00D2_D4B0,
                mobys: 0x00D2_F444,
                banner: 0x00D2_D4EC,
                f_player: 0x0016_ACA8,
                f_hud_block: 0x0016_9E40,
                f_hud_hide: 0x001E_2AB0,
                f_hud_show: 0x001E_2C64,
                f_component: 0x0052_70D8,
                f_moby_hide: 0x0052_4054,
                f_moby_show: 0x0052_4378,
            }
        );
        assert_eq!(Places::of(Version::Eu100), None);
    }

    /// Memory with the level word (1.00's EF7C90, 1.20's EF7E90) and the clock's mode.
    fn facts(v: Version, level: u32, mode: u32, camera: bool) -> Facts {
        const CLOCK: u32 = 0x00F7_0F00;
        let word = match v {
            Version::Usa120 => 0x00EF_7E90,
            _ => 0x00EF_7C90,
        };
        let read = |ea| match ea {
            CLOCK => mode,
            _ if ea == word => level,
            _ => 0,
        };
        Facts::read(v, read, Some(CLOCK), false, camera)
    }

    /// The first check asked for the level's Lua state, which desktop only notes with the cheat
    /// menu or the Lua test file on: it said "not in a level" to every player.
    #[test]
    fn it_opens_in_play_with_no_lua_state_noted() {
        assert_eq!(crate::acit::lua::main_state(), 0);
        for v in [Version::Usa100, Version::Usa120] {
            for level in 1..22 {
                assert_eq!(facts(v, level, 0, true).refusal(false), None);
            }
        }
    }

    #[test]
    fn it_stays_shut_outside_play_and_says_why() {
        let v = Version::Usa120;
        let why = |f: Facts| f.refusal(false);
        let play = facts(v, 2, 0, true);
        assert_eq!(why(facts(v, 22, 0, true)), Some("not in a level"));
        assert_eq!(why(facts(v, 0, 0, true)), Some("not in a level"));
        assert_eq!(why(facts(v, 2, 0, false)), Some("the level is loading"));
        assert_eq!(
            why(Facts {
                movie: true,
                ..play
            }),
            Some("a movie is playing")
        );
        let paused = facts(v, 2, Facts::PAUSED, true);
        assert_eq!(why(paused), Some("the game is paused"));
        assert_eq!(paused.refusal(true), None, "a pause doesn't close it");
        // The pause menu's camera may stop: it is still a pause, not a load.
        let still = facts(v, 2, Facts::PAUSED, false);
        assert_eq!(why(still), Some("the game is paused"));
        // The clock hasn't ticked yet: not paused.
        let no_clock = Facts::read(v, |_| Facts::PAUSED, None, false, true);
        assert!(!no_clock.paused);
    }

    /// Held under the menu, the game ticks nothing: however long that lasts, the camera counts as
    /// running. A second's age used to refuse photo mode, or close it on the first frame back.
    #[test]
    fn a_camera_goes_stale_by_ticks_and_loads_not_by_time() {
        CAMERA_LOAD.store(
            levels::g_acit_level_changes.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );
        CAMERA_TICKS.store(1, Ordering::Relaxed);
        assert!(camera_live());
        std::thread::sleep(std::time::Duration::from_millis(1100));
        assert!(camera_live());
        CAMERA_TICKS.store(CAMERA_LIVE + 1, Ordering::Relaxed);
        assert!(!camera_live(), "ticks without a camera: a load");
        CAMERA_TICKS.store(0, Ordering::Relaxed);
        CAMERA_LOAD.fetch_add(1, Ordering::Relaxed);
        assert!(!camera_live(), "another level's camera");
    }

    #[test]
    fn pointers_are_checked() {
        assert!(is_ptr(0x00DE_5440));
        assert!(!is_ptr(0) && !is_ptr(0xFFFF_FFFC) && !is_ptr(0x00DE_5442));
    }
}
