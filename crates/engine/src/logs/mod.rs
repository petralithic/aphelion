//! What a log says beside the frame times, so that a log on its own explains how a run went
//! (docs/logs.md; `read-log` in crates/frame-profile reads it back).
//!
//! - `[about]` at the start: the device, the system, the settings that are not at their default.
//! - More of each `[perf]` line, every 10 s: the level, what was going on, where, the frame limit
//!   and the picture's size ([`place`]).
//! - `[place]` when the level changes.
//! - `[heat]` every 10 s: temperature, power, clocks, memory and the busiest threads ([`heat`]).
//!
//! One thread looks once a second. The frame clock only puts together what it found, so no file
//! is read between two frames.

pub mod about;
pub mod heat;
pub mod place;

use crate::boot::sys::elog;
use std::ffi::{CString, c_char};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

const LOOK: Duration = Duration::from_secs(1);
/// Looks between two `[heat]` lines.
const HEAT_LOOKS: u32 = 10;

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The looks since the last `[perf]` line.
static TALLY: Mutex<place::Tally> = Mutex::new(place::Tally::NEW);

/// The `[perf]` line's fields, on the thread that presents.
extern "C" fn perf_extra() -> *const c_char {
    static TEXT: Mutex<Option<CString>> = Mutex::new(None);
    let tally = std::mem::replace(&mut *lock(&TALLY), place::Tally::NEW);
    let (fps, why) = crate::limit::now();
    let text = format!(
        "{} limit={} why=\"{}\" render={}",
        tally.fields(),
        crate::limit::rate(fps),
        why.text(),
        place::render()
    );
    // The text stays until the next call, which is the next [perf] line.
    lock(&TEXT)
        .insert(CString::new(text).unwrap_or_default())
        .as_ptr()
}

fn looks() {
    let mut heat = heat::Watch::new();
    let mut at = (0, Instant::now());
    let mut looks = 0u32;
    loop {
        std::thread::sleep(LOOK);
        let seen = place::see();
        if let Some(s) = &seen
            && s.level != 0
            && s.level != at.0
        {
            elog!("{}", place::changed(s.level, at.0, at.1.elapsed()));
            at = (s.level, Instant::now());
        }
        lock(&TALLY).add(seen);
        heat.look();
        looks += 1;
        if looks == 5 {
            elog!("{}", about::screen());
        }
        if looks.is_multiple_of(HEAT_LOOKS) {
            elog!("{}", heat.line());
        }
    }
}

/// Once the settings are read and before the renderer starts.
pub fn start() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for line in about::lines() {
            elog!("{line}");
        }
        // SAFETY: `perf_extra` returns a string that stays until its next call.
        unsafe { crate::boot::sys::rsx_host_ui_set_perf_extra(Some(perf_extra)) };
        let _ = std::thread::Builder::new()
            .name("log looks".into())
            .spawn(looks);
    });
}
