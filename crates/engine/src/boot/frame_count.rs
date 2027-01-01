//! A count that runs at the console's frame rate (60 or 30 a second), for a game's code that reads
//! its frame counter as time: the loads its game.toml names in `[frame_count]` (acit-lift's
//! frame_count.rs patches them).
//! `APH_GAME_PATCHES=0` or, for these alone, `APH_FRAME_COUNT=0` gives them the game's own counter.
//!
//! Never more than one count a frame: the console's counter has no more either, so below its rate
//! the game counts frames as it did there. Above it the count keeps to that rate.
//!
//! The games' clock has its frame counter at +0xD0 and the last frame's step at +0x44: held
//! between the shortest and the longest step, and not slowed by slow motion.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

/// How much of a count may be missing when it goes by: frames at the console's own rate are never
/// all equally long, and one a little short must still count, or its turn is lost for good.
const EARLY: f64 = 0.25;
/// How many counts a slow frame can leave for the frames after it: one, so that a short frame and
/// the long one that makes up for it still give two. More would come as a burst after a hitch.
const OWED: f64 = 1.0;

/// The count, moved on once a frame.
#[derive(Debug, Default, Clone, Copy)]
pub struct Count {
    /// The game's own counter at the last frame.
    last: Option<u32>,
    pub now: u32,
    /// Whether `now` moved at the last frame: 0 or 1.
    pub passed: u32,
    /// Counts due but not whole yet; below 0 (never under -EARLY) after one that went by early.
    rest: f64,
}

impl Count {
    pub const NEW: Self = Self {
        last: None,
        now: 0,
        passed: 0,
        rest: 0.0,
    };

    /// A frame began: the game's counter is `counter`, the last frame's step was `step` seconds,
    /// and the count runs at `hz` a second.
    pub fn tick(&mut self, counter: u32, step: f32, hz: u32) {
        match self.last {
            // Paused: nothing is due, or a gate would pass on every frame of the pause.
            Some(last) if last == counter => self.passed = 0,
            Some(last) if last < counter => {
                // Not a clamp: a step that isn't a number counts as none.
                let step = if step > 0.0 { step.min(1.0) } else { 0.0 };
                self.rest += f64::from(step) * f64::from(hz);
                self.passed = u32::from(self.rest >= 1.0 - EARLY);
                self.rest -= f64::from(self.passed);
                self.rest = self.rest.min(OWED);
                self.now = self.now.wrapping_add(self.passed);
            }
            // The first frame, or set back by the game (a level's start): follow it.
            _ => (self.now, self.passed, self.rest) = (counter, 1, 0.0),
        }
        self.last = Some(counter);
    }
}

/// Whether a gate's turn came at the last frame, in which `passed` counts went by. The game asks
/// `a == b`, where `a - b` is how many counts ago the last turn was, so the turn is due when that
/// is one of those that went by: never twice for one count, and never stepped over. When `a - b`
/// can be below 0 (the game tests a remainder other than 0), `every` is how many counts lie
/// between turns; otherwise it is 0.
pub fn gate(a: u32, b: u32, passed: u32, every: u32) -> bool {
    let since = a.wrapping_sub(b);
    if every == 0 {
        since < passed
    } else {
        i64::from(since.cast_signed()).rem_euclid(i64::from(every)) < i64::from(passed)
    }
}

static COUNT: Mutex<Count> = Mutex::new(Count::NEW);
/// The game clock's address once it has ticked, and the count: `now` above `passed`.
static CLOCK: AtomicU32 = AtomicU32::new(0);
static SHOWN: AtomicU64 = AtomicU64::new(0);

/// The big-endian word at `address`.
///
/// # Safety
/// `address` is in the guest space.
unsafe fn word(address: u32) -> u32 {
    // SAFETY: the caller's contract.
    let bytes = unsafe {
        (super::guest_vm::base().add(address as usize))
            .cast::<[u8; 4]>()
            .read()
    };
    u32::from_be_bytes(bytes)
}

/// The function that ticks the clock at `clk` begins; `clock` is the game clock's address, and
/// `hz` the count's rate.
///
/// # Safety
/// `clk` is the clock the guest is about to tick.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_frame_tick(clk: u32, clock: u32, hz: u32) {
    static ON: OnceLock<bool> = OnceLock::new();
    let on = || {
        ["APH_GAME_PATCHES", "APH_FRAME_COUNT"]
            .iter()
            .all(|name| !std::env::var(name).is_ok_and(|v| v == "0"))
    };
    if clk != clock || !*ON.get_or_init(on) {
        return;
    }
    // SAFETY: the guest's own clock.
    let (counter, step) = unsafe { (word(clk + 0xD0), f32::from_bits(word(clk + 0x44))) };
    let mut count = COUNT.lock().unwrap_or_else(PoisonError::into_inner);
    count.tick(counter, step, hz);
    SHOWN.store(
        u64::from(count.now) << 32 | u64::from(count.passed),
        Ordering::Relaxed,
    );
    CLOCK.store(clk, Ordering::Release);
}

fn is_clock(clk: u32) -> bool {
    clk != 0 && CLOCK.load(Ordering::Acquire) == clk
}

/// The count when `clk` is the game clock, otherwise the load at `clk` + 0xD0 it replaces.
///
/// # Safety
/// The guest was about to read that word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_frame_count(clk: u32) -> u32 {
    if is_clock(clk) {
        #[allow(clippy::cast_possible_truncation, reason = "the upper half")]
        return (SHOWN.load(Ordering::Relaxed) >> 32) as u32;
    }
    // SAFETY: the caller's contract.
    unsafe { word(clk.wrapping_add(0xD0)) }
}

/// The game's test `a == b` on a count read from `clk`: see [`gate`].
#[unsafe(no_mangle)]
pub extern "C" fn aph_frame_gate(clk: u32, a: u32, b: u32, every: u32) -> i32 {
    if !is_clock(clk) {
        return i32::from(a == b);
    }
    #[allow(clippy::cast_possible_truncation, reason = "the lower half")]
    let passed = SHOWN.load(Ordering::Relaxed) as u32;
    i32::from(gate(a, b, passed, every))
}

#[cfg(test)]
mod tests {
    use super::{Count, OWED, gate};

    const RATES: [u32; 10] = [15, 20, 30, 45, 60, 75, 81, 130, 400, 1000];

    /// A minute at `fps` after the first frame, counted at `hz`: `each` gets the count every frame.
    fn minute(fps: u32, hz: u32, mut each: impl FnMut(&Count)) -> Count {
        let mut c = Count::NEW;
        c.tick(500, 0.0, hz);
        #[allow(clippy::cast_precision_loss)]
        for i in 1..=fps * 60 {
            c.tick(500 + i, 1.0 / fps as f32, hz);
            each(&c);
        }
        c
    }

    /// Turns of "every `n`th count of `count + k` has remainder `r`", asked as the game does:
    /// with a mask or a remainder against `r`, or against the multiple of `n` below it.
    fn asked(c: &Count, n: u32, k: u32, r: u32) -> [bool; 2] {
        let s = c.now + k;
        let every = if r == 0 { 0 } else { n };
        [
            gate(s % n, r, c.passed, every),
            gate(s, s / n * n + r, c.passed, every),
        ]
    }

    #[test]
    fn the_count_runs_at_its_rate_and_below_it_once_a_frame() {
        for hz in [30, 60] {
            for fps in RATES {
                let c = minute(fps, hz, |c| assert!(c.passed <= 1));
                let due = 500 + hz.min(fps) * 60;
                assert!(c.now.abs_diff(due) <= 1, "{fps} fps: {}", c.now);
            }
            // At the console's rate it is the game's own count, frame by frame.
            minute(hz, hz, |c| assert_eq!(c.passed, 1));
        }
    }

    #[test]
    fn uneven_frames_at_the_consoles_rate_all_count() {
        for hz in [30, 60] {
            let mut c = Count::NEW;
            c.tick(500, 0.0, hz);
            // Each frame begins up to a tenth of a frame early or late, the time itself runs true.
            let (mut late, mut seed) = (0.0, 1_u32);
            for i in 1..=hz * 60 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let next = f64::from(seed >> 16) / 65536.0 * 0.2 - 0.1;
                #[allow(clippy::cast_possible_truncation)]
                c.tick(500 + i, ((1.0 + next - late) / f64::from(hz)) as f32, hz);
                late = next;
                assert_eq!(c.passed, 1, "{hz} Hz, frame {i}");
            }
        }
    }

    #[test]
    fn very_uneven_frames_lose_no_time() {
        for hz in [30, 60] {
            let mut c = Count::NEW;
            c.tick(500, 0.0, hz);
            // Up to 0.4 of a frame early or late: a short frame waits and the long one owes two.
            let (mut late, mut seed) = (0.0, 1_u32);
            for i in 1..=hz * 60 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let next = f64::from(seed >> 16) / 65536.0 * 0.8 - 0.4;
                #[allow(clippy::cast_possible_truncation)]
                c.tick(500 + i, ((1.0 + next - late) / f64::from(hz)) as f32, hz);
                late = next;
                assert!(c.passed <= 1);
                assert!(
                    c.now.abs_diff(500 + i) <= 1,
                    "{hz} Hz, frame {i}: {}",
                    c.now
                );
            }
        }
    }

    #[test]
    fn a_gate_passes_once_for_each_turn_and_misses_none() {
        // 20 and 15 fps are below both rates: one count a frame, as the game's own.
        for (hz, fps) in [30, 60]
            .into_iter()
            .flat_map(|hz| RATES.map(|fps| (hz, fps)))
        {
            for n in [2, 4, 6, 7, 8, 12, 15, 16, 20, 30, 60] {
                for (k, r) in [(0, 0), (37, 0), (0, 1), (37, n - 1)] {
                    let mut passes = [0, 0];
                    minute(fps, hz, |c| {
                        // The turns that really went by since the last frame.
                        let first = c.now + 1 - c.passed;
                        let due = (first..=c.now).any(|v| (v + k) % n == r);
                        for (p, asked) in passes.iter_mut().zip(asked(c, n, k, r)) {
                            assert_eq!(asked, due, "{hz} Hz, {fps} fps, every {n}, remainder {r}");
                            *p += u32::from(asked);
                        }
                    });
                    let most = hz.min(fps) * 60 / n;
                    for p in passes {
                        assert!(
                            p.abs_diff(most) <= 1,
                            "{fps} fps, every {n}: {p}, not {most}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn slow_frames_after_fast_ones_leave_one_count_at_most() {
        for hz in [30, 60] {
            for slow in [0.04, 0.08, 0.153, 1.0] {
                let mut c = minute(130, hz, |_| ());
                let mut counter = 500 + 130 * 60;
                let mut frame = |c: &mut Count, step| {
                    counter += 1;
                    c.tick(counter, step, hz);
                    assert!(c.passed <= 1);
                };
                let before = c.now;
                for _ in 0..200 {
                    frame(&mut c, slow);
                    assert_eq!(c.passed, 1);
                }
                assert_eq!(c.now, before + 200);
                // Fast again: the plain rate and the one count owed, no burst for the lost time.
                let before = c.now;
                for i in 1..=130 * 60 {
                    frame(&mut c, 1.0 / 130.0);
                    let due = i * hz / 130;
                    assert!((c.now - before).abs_diff(due) <= 2, "{hz} Hz, {slow}: {i}");
                }
            }
        }
    }

    #[test]
    fn a_pause_stops_the_count_and_the_gates() {
        let mut c = minute(130, 60, |_| ());
        let now = c.now;
        for _ in 0..1000 {
            c.tick(500 + 130 * 60, 1.0 / 130.0, 60);
            assert_eq!((c.now, c.passed), (now, 0));
            assert!((0..8).all(|k| !asked(&c, 8, k, 0)[0] && !asked(&c, 8, k, 1)[1]));
        }
    }

    #[test]
    fn a_level_start_sets_the_count_back_without_a_rest() {
        let mut c = minute(400, 60, |_| ());
        c.tick(500 + 400 * 60 + 1, 0.01, 60);
        assert!(c.rest > 0.1);
        c.tick(3, 0.01, 60);
        assert_eq!((c.now, c.passed, c.rest), (3, 1, 0.0));
        c.tick(4, 1.0 / 60.0, 60);
        assert_eq!((c.now, c.passed), (4, 1));
    }

    #[test]
    fn a_broken_step_adds_nothing_wild() {
        let mut c = Count::NEW;
        c.tick(1, 0.0, 60);
        for (i, step) in (2..).zip([f32::NAN, -5.0, f32::NEG_INFINITY]) {
            c.tick(i, step, 60);
        }
        assert_eq!(c.now, 1);
        c.tick(9, f32::INFINITY, 60);
        assert_eq!((c.passed, c.rest), (1, OWED));
    }
}
