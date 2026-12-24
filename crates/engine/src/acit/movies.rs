//! START skips a pre-rendered movie (APH_START_SKIPS_MOVIES, default on), from the card the host
//! shows for it: the player's START pauses the movie and offers to skip, and Skip cutscene gives
//! the START that gets here.
//!
//! Insomniac's movie layer keeps 32-byte slots: +0 the BINK*, +8 "stopped", +9 "loop".
//! func_006511BC updates a slot each frame and returns 1 while the movie plays, 0 once it has
//! ended, and its caller then stops and closes it. patch-lift routes that return value and every
//! BinkOpen (func_009A8798, from func_0065282C) through the two hooks here. A START press during
//! a one-shot movie makes the update report "ended", so the game's own end-of-movie path runs
//! as when the last frame plays. Looping movies (the title screen's backdrop) and the weapon
//! vendor's previews (HOW_*_FMV) are left alone: they are part of a menu, where START means
//! something already.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use super::{env_is1, env_not0, log, mem, switch};

use perihelion_runtime::{clock::guest_us, host_ui::cutscene, libs::input::pad};

/// Frames a one-shot movie has played (Discord shows "Watching a cutscene" while it moves).
#[unsafe(no_mangle)]
pub static g_acit_movie_frames: AtomicU32 = AtomicU32::new(0);

struct Movie {
    bink: u32,
    skippable: bool,
    name: String,
    /// When it opened, on the game's clock (ms).
    opened: u64,
}

impl Movie {
    /// Its frame number and the game's time since it opened: a movie in step has as many frames
    /// behind it as the time holds, pauses and all. (BINK: +8 frames, +0xC frame, +0x14 and
    /// +0x18 frames a second.)
    fn at(&self) -> String {
        let w = |o| mem::r32(self.bink + o);
        format!(
            "frame {} of {} at {}/{} fps, {} ms after it opened",
            w(0xC),
            w(8),
            w(0x14),
            w(0x18),
            guest_us() / 1000 - self.opened
        )
    }
}

struct Movies {
    recent: [Option<Movie>; 8],
    next: usize,
    /// Set when a BinkOpen fails, cleared when the update hook ends that empty slot: only a slot
    /// whose open failed is reported as ended, never one polled before its open returns.
    open_failed: bool,
}

impl Movies {
    fn find(&mut self, bink: u32) -> Option<&mut Movie> {
        self.recent
            .iter_mut()
            .flatten()
            .find(|r| r.bink != 0 && r.bink == bink)
    }
}

static MOVIES: Mutex<Movies> = Mutex::new(Movies {
    recent: [const { None }; 8],
    next: 0,
    open_failed: false,
});

fn movies() -> std::sync::MutexGuard<'static, Movies> {
    MOVIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn start_skips() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    switch(&ON, || env_not0("APH_START_SKIPS_MOVIES"))
}

/// The movie's file name in lower case, at most 47 bytes, and whether START may skip it.
pub fn classify(path: &str) -> (String, bool) {
    let base = path.rsplit('/').next().unwrap_or(path);
    let mut low = base.to_ascii_lowercase();
    if low.len() > 47 {
        let mut cut = 47;
        while !low.is_char_boundary(cut) {
            cut -= 1;
        }
        low.truncate(cut);
    }
    let skippable = !low.starts_with("how_") && !low.contains("title");
    (low, skippable)
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_bink_opened(bink: u32, path_ea: u32) {
    let path = mem::cstr_vm(path_ea, 159);
    let mut m = movies();
    if bink == 0 {
        // The game data lacks this movie (some installs keep only a few).
        m.open_failed = true;
        log!("[movie] open failed {path}: not in the game data");
        return;
    }
    m.open_failed = false; // a failed open's slot that was never polled must not end this movie
    let (name, skippable) = classify(&path);
    // A press from before the movie must not skip it.
    pad::clear_start_press();
    log!(
        "[movie] open {name} (bink 0x{bink:08X}){}",
        if skippable && start_skips() {
            " -- START skips"
        } else {
            ""
        }
    );
    let i = m.next & 7;
    m.next = m.next.wrapping_add(1);
    m.recent[i] = Some(Movie {
        bink,
        skippable,
        name,
        opened: guest_us() / 1000,
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_movie_update_hook(slot: u32, playing: u32) -> u32 {
    let bink = mem::r32(slot);
    let looping = mem::r8(slot + 9) != 0;
    if playing != 0 && bink != 0 && !looping {
        g_acit_movie_frames.fetch_add(1, Ordering::Relaxed);
        // Before the lock below: the menu may stay open for hours.
        super::clock::hold_point();
    }
    let mut m = movies();
    // A one-shot slot with no movie (BinkOpen failed) has nothing to play: report it ended so
    // the game's end-of-movie path runs, instead of waiting on it for good (a vendor preview
    // left the vendor stuck).
    if playing != 0 && m.open_failed && bink == 0 && !looping {
        static SAID: AtomicBool = AtomicBool::new(false);
        m.open_failed = false;
        if !SAID.swap(true, Ordering::Relaxed) {
            log!("[movie] slot 0x{slot:08X} has no movie: reported as ended");
        }
        return 0;
    }
    if playing == 0 {
        // Played to the end: say so (test drivers).
        if let Some(r) = m.find(bink) {
            if r.skippable {
                log!("[movie] ended {}: {}", r.name, r.at());
            }
            r.bink = 0;
        }
        return playing;
    }
    if bink == 0 || looping {
        return playing;
    }
    let Some(r) = m.find(bink) else {
        return playing;
    };
    if !r.skippable {
        return playing;
    }
    cutscene::playing(start_skips());
    if !start_skips() {
        return playing;
    }
    // APH_AUTOSKIP_MOVIES=1 (test drivers): every skippable movie ends on its first frame.
    static AUTO: OnceLock<bool> = OnceLock::new();
    if !switch(&AUTO, || env_is1("APH_AUTOSKIP_MOVIES")) && !pad::take_start_press() {
        return playing;
    }
    log!("[movie] START: skipping {}: {}", r.name, r.at());
    r.bink = 0;
    0
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn vendor_previews_and_the_title_are_not_skipped() {
        assert_eq!(
            classify("/dev_bdvd/PS3_GAME/USRDIR/movies/INTRO_01.bik"),
            ("intro_01.bik".into(), true)
        );
        assert!(!classify("movies/HOW_Buzz_FMV.bik").1);
        assert!(!classify("movies/Title_Loop.bik").1);
    }
}
