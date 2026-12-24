//! `APH_LOAD_STATS=1` (Apple): `[load-stats]` lines with ms since the process started: the
//! renderer's init, the first event pump, every frame-clock pass that went 100 ms or more
//! without pumping window events (macOS shows the beach ball after ~2 s of that), presents
//! 100 ms or more apart, and (stubs.cpp) the main menu and each level change.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Whether `APH_LOAD_STATS=1` (read once).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_LOAD_STATS").is_ok_and(|v| v.starts_with('1')))
}

fn wall_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1e3
}

/// The process's start on the wall clock, in ms (the first call's time where it can't be read).
fn start_ms() -> f64 {
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: the buffer is a proc_bsdinfo of the size passed.
        let got = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        if got == size {
            #[allow(clippy::cast_precision_loss)]
            return info.pbi_start_tvsec as f64 * 1e3 + info.pbi_start_tvusec as f64 / 1e3;
        }
    }
    wall_ms()
}

/// Milliseconds since the process started.
pub fn since_start_ms() -> f64 {
    static START: OnceLock<f64> = OnceLock::new();
    let start = *START.get_or_init(start_ms);
    wall_ms() - start
}

/// Writes one `[load-stats]` line when they are on.
pub fn stat(what: std::fmt::Arguments) {
    if on() {
        super::sys::err(&format!(
            "[load-stats] {:8.0} ms: {what}\n",
            since_start_ms()
        ));
    }
}
