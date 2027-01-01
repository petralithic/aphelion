//! A save every few minutes of play, beside the game's own at checkpoints.
//!
//! A phone can close the game at any moment (heat, a call, another app), and a long stretch
//! between two checkpoints is then lost: bolts, weapon levels, what was found. This asks for a
//! save with the command the levels' scripts use at a checkpoint, `request_auto_save`, so the
//! game's own rules decide whether and where it is written. It loads at the last checkpoint, as
//! any save of this game does.

use super::{log, lua};
use crate::logs::place::{self, Doing};
use crate::ppu_native::Ctx;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// How often the game is looked at.
const LOOK: Duration = Duration::from_secs(1);
/// A longer gap between two looks is a pause or a load, not play.
const GAP: Duration = Duration::from_secs(3);

/// `APH_AUTOSAVE_MIN`: minutes of play between saves, 0 for none.
fn every(v: Option<&str>) -> Option<Duration> {
    let minutes: u64 = v.and_then(|v| v.trim().parse().ok()).unwrap_or(3);
    (minutes > 0).then(|| Duration::from_secs(minutes.min(60) * 60))
}

/// Play since the last save.
#[derive(Debug)]
struct Played {
    last: Option<Instant>,
    time: Duration,
    level: u32,
}

impl Played {
    const NEW: Self = Self {
        last: None,
        time: Duration::ZERO,
        level: 0,
    };

    /// A look at the game at `now`, in `level`: `safe` when a save may start. Whether to ask.
    fn look(&mut self, now: Instant, level: u32, safe: bool, every: Duration) -> bool {
        let gap = self.last.map_or(Duration::ZERO, |l| now - l);
        self.last = Some(now);
        if level != self.level {
            self.level = level;
            self.time = Duration::ZERO;
        }
        if safe && gap <= GAP {
            self.time += gap;
        }
        let ask = safe && self.time >= every;
        if ask {
            self.time = Duration::ZERO;
        }
        ask
    }
}

/// Once a frame on the main game thread, at its wait, where a script command may run.
pub fn tick(ctx: &mut Ctx) {
    static EVERY: OnceLock<Option<Duration>> = OnceLock::new();
    static PLAYED: Mutex<Played> = Mutex::new(Played::NEW);
    let setting = || every(std::env::var("APH_AUTOSAVE_MIN").ok().as_deref());
    let Some(every) = *EVERY.get_or_init(setting) else {
        return;
    };
    let now = Instant::now();
    let mut p = PLAYED.lock().unwrap_or_else(PoisonError::into_inner);
    if p.last.is_some_and(|l| now - l < LOOK) {
        return;
    }
    let Some(seen) = place::see() else { return };
    let playing = matches!(seen.doing(), Doing::Play | Doing::Hoverboots | Doing::Space);
    let ask = p.look(
        now,
        seen.level,
        playing && !crate::hero_health::down(),
        every,
    );
    drop(p);
    if ask {
        let ok = lua::run(ctx, lua::main_state(), "request_auto_save()", true) == 0;
        log!(
            "[autosave] after {} min of play: {}",
            every.as_secs() / 60,
            if ok {
                "asked the game to save"
            } else {
                "the game did not take the command"
            }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN3: Duration = Duration::from_secs(180);

    /// `seconds` of looks, one a second; how many of them asked for a save.
    fn looks(p: &mut Played, at: &mut Instant, seconds: u32, level: u32, safe: bool) -> usize {
        (0..seconds)
            .filter(|_| {
                *at += LOOK;
                p.look(*at, level, safe, MIN3)
            })
            .count()
    }

    #[test]
    fn a_save_every_three_minutes_of_play() {
        let (mut p, mut at) = (Played::NEW, Instant::now());
        assert_eq!(looks(&mut p, &mut at, 181, 2, true), 1);
        assert_eq!(looks(&mut p, &mut at, 360, 2, true), 2);
    }

    #[test]
    fn menus_cutscenes_and_death_neither_count_nor_save() {
        let (mut p, mut at) = (Played::NEW, Instant::now());
        looks(&mut p, &mut at, 171, 2, true);
        assert_eq!(looks(&mut p, &mut at, 1000, 2, false), 0);
        assert_eq!(looks(&mut p, &mut at, 9, 2, true), 0);
        assert_eq!(looks(&mut p, &mut at, 1, 2, true), 1);
    }

    #[test]
    fn a_phone_asleep_is_not_play_and_a_new_level_starts_again() {
        let (mut p, mut at) = (Played::NEW, Instant::now());
        looks(&mut p, &mut at, 100, 2, true);
        at += Duration::from_secs(3600);
        assert!(!p.look(at, 2, true, MIN3));
        assert_eq!(looks(&mut p, &mut at, 100, 8, true), 0);
        assert_eq!(looks(&mut p, &mut at, 81, 8, true), 1);
    }

    #[test]
    fn the_setting() {
        assert_eq!(every(None), Some(MIN3));
        assert_eq!(every(Some("0")), None);
        assert_eq!(every(Some("10")), Some(Duration::from_secs(600)));
        assert_eq!(every(Some("x")), Some(MIN3));
    }
}
