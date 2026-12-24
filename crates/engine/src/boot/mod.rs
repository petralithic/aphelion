//! The game's entry and boot (was games/acit/game/main.cpp).
//!
//! `entry` has each platform's process entry (the `game-entry` feature), and [`start`] the boot
//! it runs: the platform launches ([`android`], [`windows`], [`linux_settings`]), the guest space
//! ([`guest_vm`]), the VFS root ([`vfs`]), then the guest's entry. [`frame_clock`] is the RSX's
//! vblank, the FIFO walker and the presents; [`restart`] is Restart Game; [`stall`] the stall
//! watch's dumps; [`peek`] the dev memory peek.

pub mod android;
#[cfg(feature = "game-entry")]
pub mod entry;
pub mod frame_clock;
pub mod guest_vm;
pub mod linux_settings;
#[cfg(target_vendor = "apple")]
pub mod load_stats;
#[cfg(windows)]
mod memlog;
pub mod peek;
pub mod restart;
pub mod signals;
pub mod stall;
pub mod start;
pub mod sys;
pub mod vfs;
pub mod windows;
