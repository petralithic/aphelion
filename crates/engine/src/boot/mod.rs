//! The game's entry and boot (was games/acit/game/main.cpp).
//!
//! `entry` has each platform's process entry (the `game-entry` feature), and [`start`] the boot
//! it runs: the platform launches ([`android`], [`windows`], [`linux_settings`]), the guest space
//! ([`guest_vm`]), the VFS root ([`vfs`]), then the guest's entry. [`frame_clock`] is the RSX's
//! vblank, the FIFO walker and the presents; [`game`] where the game's own code comes in; [`restart`] is Restart Game; [`stall`] the stall
//! watch's dumps; [`peek`] the dev memory peek.

pub mod android;
// Without them all our Rust in the game runs on what the first 64-bit processors had, and nothing says so.
#[cfg(all(
    feature = "game-entry",
    target_arch = "x86_64",
    any(windows, target_os = "linux"),
    not(all(target_feature = "sse4.2", target_feature = "popcnt")),
))]
compile_error!(
    "the game for x86-64 wants RUSTFLAGS=-Ctarget-cpu=x86-64-v3 (x86-64-v2 with cpu-compat)"
);
#[cfg(all(
    feature = "game-entry",
    not(feature = "cpu-compat"),
    target_arch = "x86_64",
    any(windows, target_os = "linux"),
    not(all(
        target_feature = "avx2",
        target_feature = "fma",
        target_feature = "movbe"
    ))
))]
compile_error!(
    "the game for x86-64 wants RUSTFLAGS=-Ctarget-cpu=x86-64-v3 (or the cpu-compat feature)"
);

#[cfg(feature = "game-entry")]
pub mod entry;
pub mod frame_clock;
pub mod frame_count;
pub mod game;
pub mod guest_vm;
pub mod half_step;
pub mod half_step_apart;
pub mod linux_settings;
#[cfg(target_vendor = "apple")]
pub mod load_stats;
#[cfg(windows)]
mod memlog;
pub mod patch;
pub mod peek;
pub mod restart;
pub mod signals;
pub mod stall;
pub mod start;
mod suits;
pub mod sys;
pub mod vfs;
mod walker_park;
pub mod wind_up;
pub mod windows;
