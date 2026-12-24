//! The Android build's sampling profiler, for devices that can't stay on a USB cable while
//! they are played (simpleperf needs one). APH_PROFILE=1 (launcher > Diagnostics >
//! Performance profile) turns it on for a run.
//!
//! Every thread of the game gets a timer on its own CPU-time clock: each 2 ms a thread spends
//! running, SIGPROF interrupts it and the handler records where it was ([`ring`]). Every 30 s
//! the samples of that window become a report in `<files>/profile.txt` ([`report`]): the last
//! three windows, newest first, then the run's slowest one. Exported functions (the lifted
//! guest code, the runtime's) are named; anything else is listed as libmain.so+offset, for
//! symbolizing on the build PC with the unstripped library of the same build.
//!
//! Off by default (v113-android.36): in the .35 profile at the worst spot the
//! profiler thread was 6.8% of the game's CPU time, 97.6% of that in the linker's symbol
//! search behind dladdr (now cached), besides the 500 signals per second of CPU time it sends
//! every busy thread.

//!
//! It also keeps the names of the game's host threads ([`labels`]), and on Android puts the
//! busiest ones into a performance hint session (ADPF) told each frame's length.

#[cfg(target_os = "android")]
mod android;
pub mod labels;
pub mod report;
pub mod ring;

#[cfg(target_os = "android")]
pub use android::{acit_hint_tick, acit_main_tid, acit_perf_thread, acit_profiler_start};
