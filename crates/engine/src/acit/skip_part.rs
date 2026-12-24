//! "Skip to the next part" in the Settings menu: past a stretch the player doesn't want to play,
//! to the level's next checkpoint, through the game's own progression. docs/skip-section.md.
//!
//! The level scripts of Krell Canyon and of Great Clock B and D keep the developers' whole
//! `go(n)`: it completes the objectives up to checkpoint `n`, sets every story flag the skipped
//! part would have, saves there and brings the hero back in it. The level's scripts note each
//! checkpoint reached (`SAVE.<LEVEL>_SAVE_ID`), so the next one is known.
//!
//! Great Clock C has a whole `go(n)` too, but not a safe one: every jump into Clank's subconscious
//! (checkpoint 4 on) drops him past the floor, over and over, and the game saves there. Seen on a
//! level reset to a first visit, 2026-12-22.
//!
//! On Molonoth it is the hoverboot part alone (`BOOTS`): from the training to the timed trial, and
//! from the trial to its end, both as the level's own scripts go on from there. The trial can also
//! be made easier instead ([`easy_trial`]).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use super::{log, lua};
use crate::discord;
use crate::ppu_native::Ctx;
use perihelion_runtime::host_ui::game_menu;
use perihelion_runtime::libs::input::pad;

/// A level it works on: its id, the save table's name in its scripts, and the first and the last
/// checkpoint to go to. Past those are the developers' own starts and the way back.
struct Part {
    level: u32,
    table: &'static str,
    first: u32,
    last: u32,
}

const PARTS: [Part; 3] = [part(5, "GCB", 16), part(11, "KRL", 13), part(14, "GCD", 10)];

const fn part(level: u32, table: &'static str, last: u32) -> Part {
    Part {
        level,
        table,
        first: 2,
        last,
    }
}

impl Part {
    /// What the level runs: nothing in a cutscene, with the hero down, or past the last one.
    fn chunk(&self) -> String {
        let (t, first, last) = (self.table, self.first, self.last);
        let id = if t == "KRL" { "KRELL" } else { t };
        format!(
            "local h = get_hero() \
             if {t}_SAVE_TABLE == nil or is_hidden(h) or not is_alive(h) then return end \
             local n = math.max((tonumber(SAVE.{id}_SAVE_ID) or 0) + 1, {first}) \
             if n <= {last} then health_set_invulnerability(h, false) go(n) end"
        )
    }
}

/// Molonoth, and what the skip runs there. In the trial: the game's own end of it, then the hero
/// where its last cutscene starts, which completes the level. In the training before it: the scene
/// that starts the trial.
const MOLONOTH: u32 = 7;
const BOOTS: &str = "local h = get_hero() \
    if is_hidden(h) or not is_alive(h) or SAVE.molonoth_completed then return end \
    if bTimeTrialOn then if not bTimeTrialDone then EndTrial() end warp(h, VOL_TRAIN_CINEMA, false, false) \
    elseif (tonumber(SAVE.MF_SAVE_ID) or 0) >= 12 then SAVE.MF_bChaseFlaresDone = true queue_scene('scene_azimuth_chase') end";

/// The trial without its clock, and with [`FLARES`] of its 23 flares to find: the clock's event
/// goes, and the rest count as found. It starts over with none found after a fall, so it is
/// looked at again and again.
const FLARES: u32 = 10;
fn easy_chunk() -> String {
    format!(
        "if bTimeTrialOn and not bTimeTrialDone and nFlaresRecovered < #trial_flares - {FLARES} then \
         unset_event(time_trial_event) nFlaresRecovered = #trial_flares - {FLARES} \
         hud_start_count_timer(#trial_flares, 5999) hud_set_tag(MOL_TXT_GPLAY_FLARES) \
         hud_set_count(nFlaresRecovered) end"
    )
}

/// `APH_EASY_BOOTS`: 1 always, 0 never, else where the screen is the controller.
fn easy_boots(set: Option<&str>, touch: bool) -> bool {
    match set {
        Some("1") => true,
        Some("0") => false,
        _ => touch,
    }
}

/// Every half second on Molonoth, with the hero on the boots: the easier trial.
pub fn easy_trial(ctx: &mut Ctx) {
    static ON: OnceLock<bool> = OnceLock::new();
    static FRAMES: AtomicU32 = AtomicU32::new(0);
    if discord::current_level() != MOLONOTH || !pad::hoverboots() {
        return;
    }
    let on = *ON.get_or_init(|| {
        let touch = cfg!(target_os = "android") && std::env::var("APH_TOUCH").as_deref() != Ok("0");
        easy_boots(std::env::var("APH_EASY_BOOTS").ok().as_deref(), touch)
    });
    if on
        && FRAMES.fetch_add(1, Ordering::Relaxed).is_multiple_of(30)
        && let Some(l) = lua::level_state()
    {
        lua::run(ctx, l, &easy_chunk(), true);
    }
}

/// What the skip runs on this level, and its name for the log.
fn here() -> Option<(&'static str, String)> {
    let level = discord::current_level();
    if level == MOLONOTH {
        return Some(("MF", BOOTS.to_owned()));
    }
    PARTS
        .iter()
        .find(|p| p.level == level)
        .map(|p| (p.table, p.chunk()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Ask {
    #[default]
    No,
    /// Pressed once: a second press soon after means it.
    Once(Instant),
    /// Waits for the menu to close.
    Yes,
}

static ASK: Mutex<Ask> = Mutex::new(Ask::No);
/// [`Ask::Yes`], for [`tick`] every frame.
static WAITS: AtomicBool = AtomicBool::new(false);

const AGAIN: Duration = Duration::from_secs(5);

fn press(ask: Ask, works_here: bool, now: Instant) -> (Ask, &'static str) {
    match ask {
        _ if !works_here => (Ask::No, "Not on this level"),
        Ask::Once(t) if now.duration_since(t) < AGAIN => (Ask::Yes, "Close the menu"),
        Ask::Yes => (Ask::Yes, "Close the menu"),
        _ => (Ask::Once(now), "Press again"),
    }
}

/// The menu's row was pressed: what it says.
pub fn pressed() -> &'static str {
    let mut ask = ASK.lock().unwrap_or_else(PoisonError::into_inner);
    let (next, say) = press(*ask, here().is_some(), Instant::now());
    *ask = next;
    WAITS.store(next == Ask::Yes, Ordering::Relaxed);
    say
}

/// The main game thread at its per-frame wait: skips, once the menu is closed.
pub fn tick(ctx: &mut Ctx) {
    if !WAITS.load(Ordering::Relaxed) {
        return;
    }
    if game_menu::up() {
        return;
    }
    let here = here();
    if let Some((table, chunk)) = here {
        let Some(l) = lua::level_state() else { return };
        let status = lua::run(ctx, l, &chunk, true);
        log!("[skip] {table}: on to the next part, status {status}");
    }
    // Skipped, or on another level by now.
    *ASK.lock().unwrap_or_else(PoisonError::into_inner) = Ask::No;
    WAITS.store(false, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_takes_two_presses_and_the_right_level() {
        let t = Instant::now();
        let (once, say) = press(Ask::No, true, t);
        assert_eq!((once, say), (Ask::Once(t), "Press again"));
        assert_eq!(press(once, true, t + Duration::from_secs(1)).0, Ask::Yes);
        let late = t + AGAIN;
        assert_eq!(press(once, true, late).0, Ask::Once(late), "asked again");
        assert_eq!(press(once, false, t), (Ask::No, "Not on this level"));
    }

    #[test]
    fn the_boots_trial_is_easier_on_a_touch_screen() {
        assert!(easy_boots(None, true) && !easy_boots(None, false));
        assert!(easy_boots(Some("touch"), true) && !easy_boots(Some("touch"), false));
        assert!(easy_boots(Some("1"), false) && !easy_boots(Some("0"), true));
        // Nothing to do until the trial starts over: the count is only ever raised once.
        assert!(easy_chunk().contains("nFlaresRecovered < #trial_flares - 10 then"));
        assert!(easy_chunk().len() < 1000 && BOOTS.len() < 1000);
        assert!(BOOTS.find("is_alive").unwrap() < BOOTS.find("EndTrial()").unwrap());
        assert_eq!(
            discord::LEVELS[MOLONOTH as usize].name,
            Some("Molonoth Fields")
        );
    }

    #[test]
    fn the_chunk_checks_before_it_goes() {
        for p in &PARTS {
            let c = p.chunk();
            assert!(c.len() < 1000 && c.find("is_alive").unwrap() < c.find("go(n)").unwrap());
            assert!(c.contains(&format!("n <= {}", p.last)));
            assert!(discord::LEVELS[p.level as usize].name.is_some());
        }
        assert!(PARTS[1].chunk().contains("SAVE.KRELL_SAVE_ID"));
        assert!(PARTS.iter().all(|p| p.table != "GCC"), "not safe there");
    }
}
