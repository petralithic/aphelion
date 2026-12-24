//! Presents while the save screen or a message dialog waits on the player.
//!
//! The game may stop flipping then (its save thread waits too), so the frame clock
//! ([`crate::boot::frame_clock`]) keeps the last frame and the screen on the window at about
//! 30 Hz. Only once no flip has come for 100 ms: a game that goes on flipping already shows
//! the screen, and a present between its flips repeats a frame (the title screen stuttered
//! behind a dialog, its FPS counter at 64-72 with a jagged frame time).
//!
//! From RACiT c8a5ecc (HighDrexler/RACiT, MIT, Copyright (c) 2026 HighDrexler).

/// No flip for this long, and the clock presents by itself.
const QUIET_MS: u64 = 100;
/// Its presents' spacing: about 30 Hz.
const EVERY_MS: u64 = 33;
/// And while the world is held: the settings menu moves and scrolls, and nothing else draws.
const HELD_EVERY_MS: u64 = 16;

#[derive(Default)]
pub struct Clock {
    last_present: u64,
    flip_ms: u64,
    flips_seen: u32,
}

impl Clock {
    pub const fn new() -> Self {
        Self {
            last_present: 0,
            flip_ms: 0,
            flips_seen: 0,
        }
    }

    /// At `now_ms`, with `flips` guest flips so far: whether to present again now. `held`: the
    /// world stands still, so no flip is coming to wait for.
    pub const fn due(&mut self, now_ms: u64, flips: u32, held: bool) -> bool {
        let (quiet, every) = if held {
            (0, HELD_EVERY_MS)
        } else {
            (QUIET_MS, EVERY_MS)
        };
        if flips != self.flips_seen {
            self.flips_seen = flips;
            self.flip_ms = now_ms;
        }
        let due = now_ms.saturating_sub(self.flip_ms) >= quiet
            && now_ms.saturating_sub(self.last_present) >= every;
        if due {
            self.last_present = now_ms;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presents_only_when_the_game_stops_flipping() {
        let mut c = Clock::new();
        // The game flips every 16 ms: never.
        assert!(!(0..20).any(|i| c.due(1000 + i * 16, i as u32 + 1, false)));
        // It stops at the 20th flip (t = 1304): from 100 ms on, every 33 ms.
        assert!(!c.due(1350, 20, false));
        assert!(c.due(1404, 20, false));
        assert!(!c.due(1420, 20, false));
        assert!(c.due(1437, 20, false));
        // A flip again: quiet for 100 ms.
        assert!(!c.due(1440, 21, false));
        assert!(!c.due(1530, 21, false));
        assert!(c.due(1540, 21, false));
    }

    #[test]
    fn a_held_world_is_presented_at_once_and_smoothly() {
        let mut c = Clock::new();
        assert!(!c.due(1000, 7, false));
        assert!(c.due(1001, 7, true));
        assert!(!c.due(1010, 7, true));
        assert!(c.due(1017, 7, true));
    }
}
