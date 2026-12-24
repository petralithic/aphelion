//! Shared pieces of the frame-profile tools, for other crates (aph-route reads the game's
//! per-thread CPU through [`threads`]).

#[cfg(target_os = "macos")]
pub mod threads;
