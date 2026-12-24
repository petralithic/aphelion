//! Level changes: the count other parts rescan on, APH_START_LEVEL (a test hook), skipping
//! Clank's levels (Settings: Clank levels = Skip), and the level fixes (APH_LEVEL_FIXES).

use std::ffi::c_int;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use super::{env_not0, host_options, log, lua, mem, profile, switch};
use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn ds_player_stop_lines(all: c_int);
}

/// Level loads so far (the button prompts rescan after each).
#[unsafe(no_mangle)]
pub static g_acit_level_changes: AtomicU32 = AtomicU32::new(0);

/// Great Clock A..D and the level each exits to (its set_level in the level's main.lua).
const CLANK: [(u32, u32); 4] = [(1, 2), (5, 6), (9, 10), (14, 15)];

/// The level a load into `level` goes to with Clank's levels skipped, and the Clank level to
/// mark done first. A..D go to where they exit; no level outside the Great Clock reads their
/// completion flags or missions (all 21 levels' Lua, 2026-10-18), so a skip can't stall the
/// story. great_clock_e (20) is never skipped: the final boss, the ending and the credits.
///
/// The level change itself (func_0029A4F4) turns a trip to space sector 2, 3 or 4 back into
/// Great Clock B, C or D while that level's record lacks bit 0x2, which finishing it sets: so
/// the skip marks it done before the change reads it, as finishing would (the mark is saved),
/// on the skip and on the trip there. A has no turn-back.
pub fn clank_skip(level: u32) -> (u32, Option<u32>) {
    for (i, (from, to)) in CLANK.into_iter().enumerate() {
        if level == from {
            return (to, (i > 0).then_some(from));
        }
        if i > 0 && level == to {
            return (level, Some(from));
        }
    }
    (level, None)
}

/// Marks Clank level `clank` done (flags +0xCB8 of its record, one per level id 0x6C8 bytes
/// apart in the player record), so level `next` loads.
fn mark_done(clank: u32, next: u32) {
    let ea = profile::addrs().player + 0xCB8 + clank * 0x6C8;
    let f = mem::r32(ea);
    if f & 2 != 0 {
        return;
    }
    mem::w32(ea, f | 2);
    log!(
        "[acit] Clank level {clank} marked done, so level {next} loads (Settings: Clank levels = Skip)"
    );
}

/// C's strtol(s, 0, 0) on a whole value: decimal, 0x hex or 0 octal; 0 when it isn't one.
fn strtol0(s: &str) -> i64 {
    let s = s.trim_start();
    let (neg, s) = s
        .strip_prefix('-')
        .map_or((false, s.strip_prefix('+').unwrap_or(s)), |r| (true, r));
    let (radix, digits) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (16, h)
    } else if s.len() > 1 && s.starts_with('0') {
        (8, &s[1..])
    } else {
        (10, s)
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix))
        .unwrap_or(digits.len());
    let v = i64::from_str_radix(&digits[..end], radix).unwrap_or(0);
    if neg { -v } else { v }
}

/// func_0029A4F4's entry (the level change): returns the level to load.
#[unsafe(no_mangle)]
pub extern "C" fn acit_level_change(level: u32) -> u32 {
    g_acit_level_changes.fetch_add(1, Ordering::Relaxed);
    #[cfg(target_vendor = "apple")]
    {
        use crate::boot::load_stats::{on, since_start_ms};
        if on() {
            log!(
                "[load-stats] {:8.0} ms: level change to {level}",
                since_start_ms()
            );
        }
    }
    // SAFETY: a runtime call: the game's voices end with the level.
    unsafe { ds_player_stop_lines(1) };
    // APH_START_LEVEL=<id> (dev testing): the first change to a real level (1..0x15) after boot
    // goes to the given id instead (ids from the name table at 0xDE1820: 1 great_clock_a,
    // 2 zolar_forest, 3 space_sector_1, ...).
    static WANT: OnceLock<i64> = OnceLock::new();
    static DONE: AtomicBool = AtomicBool::new(false);
    let want = *WANT.get_or_init(|| std::env::var("APH_START_LEVEL").map_or(0, |v| strtol0(&v)));
    if want > 0 && (1..=0x15).contains(&level) && !DONE.swap(true, Ordering::Relaxed) {
        log!("[acit] level change {level} -> {want} (APH_START_LEVEL)");
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        return want as u32;
    }
    if host_options().skip_clank == 0 {
        return level;
    }
    let (to, mark) = clank_skip(level);
    if to != level {
        log!("[acit] Clank level {level} skipped -> {to} (Settings: Clank levels = Skip)");
    }
    if let Some(c) = mark {
        mark_done(c, to);
    }
    to
}

// ---- level fixes ------------------------------------------------------------------------------
//
// APH_LEVEL_FIXES (default on; 0 plays every level as the game wrote it): Lua run on the level's
// own scripts.
//
// Vorselon's ship (level 4), third visit, after the 40 Zoni (gameplay_third_visit.lua): the visit
// starts only when its main loop sees Ratchet in hangar_is_view_thru_catalyst (the staircase at
// the back of the hangar) and the camera turned back toward the hangar door in the same frame.
// Nothing on screen asks for that (walking the hangar did nothing,
// 2026-11-07). Here both checks also answer yes while Ratchet is on the landing pad by the
// Aphelion or in the hangar mouth, so the fight starts as he arrives. Everything after the
// trigger is the game's own.
//
// Each level script has its own globals, so the chunk runs on the Lua thread of a script call
// (the scripts' own environment) and at the main thread's per-frame wait (the level's main
// thread, seen at a script call in this level). Tried once a second per path, on level 4 only;
// a death or reload re-runs the scripts and the next try puts it back (__acit_v3fix). The chunk
// ends in an assert, so status 2 means it was applied.

const FIX_VORSELON3: &str = "if __acit_v3fix == nil and current_visit == 3 and hangar_is_view_thru_catalyst ~= nil and \
hangar_is_view_thru_target ~= nil and visit_2_enemy_spawn_vol_1 ~= nil then \
__acit_v3fix = true \
local inside0, view0 = is_inside, is_view_thru_volume \
local function arriving() return inside0(get_hero(), visit_2_enemy_spawn_vol_1) or \
inside0(get_hero(), hangar_is_view_thru_target) end \
is_inside = function(a, b, ...) \
if b == hangar_is_view_thru_catalyst and arriving() then return true end \
return inside0(a, b, ...) end \
is_view_thru_volume = function(v, ...) \
if v == hangar_is_view_thru_target and arriving() then return true end \
return view0(v, ...) end \
assert(false, \"Aphelion level fix: Vorselon's ship visit 3 starts at the landing pad or the hangar mouth\") \
end";

/// The level's main Lua thread seen at a script call, and the level count it was seen at.
static FIX_MAIN: Mutex<(u32, u32)> = Mutex::new((0, u32::MAX));

/// At a script call (`at_wait` false, `l` the calling thread) or the main thread's wait.
pub fn level_fix(ctx: &mut Ctx, l: u32, at_wait: bool) {
    static ON: OnceLock<bool> = OnceLock::new();
    if !switch(&ON, || env_not0("APH_LEVEL_FIXES")) || crate::discord::current_level() != 4 {
        return;
    }
    let changes = g_acit_level_changes.load(Ordering::Relaxed);
    let l = {
        let mut m = FIX_MAIN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if at_wait {
            if m.1 != changes || m.0 == 0 {
                return; // not seen in this level
            }
            m.0
        } else {
            if l == 0 || l >= 0x4000_0000 {
                return;
            }
            if let Some(main) = lua::main_of(l) {
                *m = (main, changes);
            }
            l
        }
    };
    static NEXT: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
    let next = &NEXT[usize::from(at_wait)];
    let now = super::misc::qpc_us();
    if now < next.load(Ordering::Relaxed) {
        return;
    }
    next.store(now + 1_000_000, Ordering::Relaxed);
    if lua::run(ctx, l, FIX_VORSELON3, true) == 2 {
        static N: AtomicU32 = AtomicU32::new(0);
        if N.fetch_add(1, Ordering::Relaxed) < 8 {
            log!(
                "[level-fix] Vorselon's ship, third visit: the hangar fight starts at the landing pad or the hangar mouth ({}; APH_LEVEL_FIXES=0 for the original trigger)",
                if at_wait {
                    "main thread"
                } else {
                    "script thread"
                }
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clank_levels_skip_to_their_exits() {
        assert_eq!(clank_skip(1), (2, None)); // A has no turn-back
        assert_eq!(clank_skip(5), (6, Some(5)));
        assert_eq!(clank_skip(14), (15, Some(14)));
        assert_eq!(clank_skip(10), (10, Some(9))); // the trip there
        assert_eq!(clank_skip(2), (2, None));
        assert_eq!(clank_skip(20), (20, None)); // never the final level
    }

    #[test]
    fn start_level_parses_as_strtol() {
        assert_eq!(strtol0("2"), 2);
        assert_eq!(strtol0("0x15"), 21);
        assert_eq!(strtol0("010"), 8);
        assert_eq!(strtol0("zolar"), 0);
        assert_eq!(strtol0("9abc"), 9);
    }
}
