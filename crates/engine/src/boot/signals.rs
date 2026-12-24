//! Ctrl-C and `kill` (SIGINT, SIGTERM) quit the game the way the menu's Quit Game does: the frame
//! clock sees [`requested`], lets a save in progress finish and exits with 0. A second signal
//! while that quit waits leaves at once with 130.
//!
//! main.cpp installed nothing, so SDL's own handlers took these signals and turned them into a
//! window-close event. An offscreen game never pumps window events, so it ignored Ctrl-C and
//! `kill` for good, and a windowed one quit only at its next event pump. SDL installs its
//! handlers only where the disposition is still the default, so these, installed at boot, win.

use std::sync::atomic::{AtomicBool, Ordering};

/// Set by the handler; read by the frame clock. Relaxed: a lone flag, no data published with it.
static QUIT: AtomicBool = AtomicBool::new(false);

/// Whether SIGINT or SIGTERM asked the game to quit.
pub fn requested() -> bool {
    QUIT.load(Ordering::Relaxed)
}

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    // Async-signal-safe: an atomic swap, then `_exit` on the second signal.
    if QUIT.swap(true, Ordering::Relaxed) {
        // SAFETY: _exit is async-signal-safe.
        unsafe { libc::_exit(130) };
    }
}

/// Installs the handlers; at boot, before SDL starts.
pub fn install() {
    #[cfg(unix)]
    for sig in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: a sigaction with a handler that only touches an atomic and calls _exit.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
            sa.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&raw mut sa.sa_mask);
            libc::sigaction(sig, &raw const sa, std::ptr::null_mut());
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn sigterm_requests_the_quit() {
        super::install();
        assert!(!super::requested());
        // SAFETY: raises a signal whose handler was installed above (once: a second would exit).
        unsafe { libc::raise(libc::SIGTERM) };
        assert!(super::requested());
    }
}
