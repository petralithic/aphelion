//! Tells the host when a cutscene plays, so that START pauses it with a card (Resume, Skip
//! cutscene, Settings) instead of skipping it at once
//! ([`perihelion_runtime::host_ui::cutscene`]). Movies say so themselves ([`super::movies`]);
//! here are the ones the engine plays itself.
//!
//! The game's cutscene player is one record. +0 is its state (`u16`, 0 idle), +0x538 what it
//! plays, +0x5A1 whether it may be skipped.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use perihelion_runtime::host_ui::cutscene;

use super::{log, mem};

/// The record on the USA disc.
const PLAYER: u32 = 0x00DF_0190;
const KIND: u32 = 0x538;
const MAY_SKIP: u32 = 0x5A1;
/// What it plays: a scene in the level, a movie, a conversation.
const MOVIE: u32 = 2;

/// Whether the engine plays one now. Once a level is there.
pub fn now() -> bool {
    mem::r32(super::profile::addrs().version.addr(PLAYER)) >> 16 != 0
}

/// Each frame, on the main thread.
pub fn frame() {
    static AT: OnceLock<u32> = OnceLock::new();
    static SAID: AtomicU32 = AtomicU32::new(0);
    let at = *AT.get_or_init(|| super::profile::addrs().version.addr(PLAYER));
    let state = mem::r32(at) >> 16;
    let (kind, skip) = (mem::r32(at + KIND), mem::r8(at + MAY_SKIP) != 0);
    let now = if state == 0 {
        0
    } else {
        state << 16 | (kind & 0xFF) << 8 | u32::from(skip) << 1 | 1
    };
    if SAID.swap(now, Ordering::Relaxed) != now {
        log!("[cutscene] state {state} kind {kind} may be skipped {skip}");
    }
    if state != 0 && kind != MOVIE {
        cutscene::playing(skip);
    }
}
