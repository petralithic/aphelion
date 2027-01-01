//! Shared pieces of the frame-profile tools, for other crates (aph-route reads the game's
//! per-thread CPU through [`threads`]).

pub mod runlog;
#[cfg(target_os = "macos")]
pub mod threads;
