// Ported from android_companion_input.h in RACiT's Android app.
// Copyright (c) 2026 HighDrexler and the RACiT contributors, MIT License.
// Changes for Aphelion are GPL-3.0-or-later. See CREDITS.md.

//! The Android second screen's controller transactions.
//!
//! The second screen (NativeBridge.kt) asks for presses, holds and the quick
//! select ring. Each becomes a short, bounded transaction counted in guest
//! frames: [`CompanionInput::tick`] runs once per pad poll and says which
//! buttons and left stick position to merge into port 0. A transaction ends
//! on its own, and is dropped when the context it started in goes away (a
//! level change, a menu, a movie, the player grabbing the controller).
//!
//! Controller state only: nothing here reads or writes guest memory.
//!
//! [`bridge`] is the game's side (what the pad poll reads, the shared state, the stats);
//! `android` its JNI and C entry points on Android (was games/acit/game/android_companion.cpp).

#[cfg(target_os = "android")]
mod android;
pub mod bridge;

/// What the game was doing at one pad poll.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Context {
    /// Guest flips so far.
    pub frame: u32,
    /// Level loads so far.
    pub level_epoch: u32,
    pub now_us: u64,
    /// The current level, or -1.
    pub level: i32,
    /// The game is up and has presented a frame.
    pub ready: bool,
    /// A host screen (settings, the shader prepare) has the input.
    pub modal: bool,
    /// The controller is being used.
    pub physical: bool,
    /// A movie is playing.
    pub movie: bool,
}

/// What to merge into port 0 at one pad poll.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub mask: u32,
    /// 1 when `ax[0..2]` (the left stick) replaces the controller's.
    pub sticks: i32,
    pub ax: [u8; 4],
}

impl Default for Output {
    fn default() -> Self {
        Output {
            mask: 0,
            sticks: 0,
            ax: [128; 4],
        }
    }
}

/// Call results.
pub const OK: i32 = 0;
pub const NOT_READY: i32 = -1;
pub const BUSY: i32 = -2;
pub const CONTEXT: i32 = -3;
pub const INVALID: i32 = -4;
pub const STALLED: i32 = -5;

/// Transaction phases.
pub const IDLE: i32 = 0;
pub const PRESS: i32 = 1;
pub const OPENING: i32 = 2;
pub const SELECTING: i32 = 3;
pub const COMMITTING: i32 = 4;
pub const RELEASING: i32 = 5;
pub const CANCELLING: i32 = 6;

/// How the last transaction ended.
pub const NONE: i32 = 0;
pub const ACTIVE: i32 = 1;
pub const COMPLETE: i32 = 2;
pub const CANCELLED: i32 = 3;
pub const TIMEOUT: i32 = 4;
pub const CONTEXT_LOST: i32 = 5;
pub const PHYSICAL_TAKEOVER: i32 = 6;

/// The gameplay buttons the second screen may hold: the d-pad and R2.
pub const HOLDABLE: u32 = 0x02F0;
/// A tap still reaches the game for this many flips.
pub const HOLD_MIN_FLIPS: u32 = 4;
/// A finger left down lets go after this long.
pub const HOLD_MAX_US: u64 = 10_000_000;

const TRIANGLE: u32 = 0x1000;
const L1: u32 = 0x0400;
const R1: u32 = 0x0800;

/// The left stick for each quick select slot, clockwise from the top.
const AXES: [[u8; 2]; 8] = [
    [128, 0],
    [219, 37],
    [255, 128],
    [219, 219],
    [128, 255],
    [37, 219],
    [0, 128],
    [37, 37],
];

/// The levels Ratchet plays in, where the quick select exists (the evidenced
/// table in crates/engine discord.rs, guest table 0xDE1820). The rest are space and
/// Clank levels.
pub fn ratchet_level(level: i32) -> bool {
    matches!(level, 2 | 4 | 7 | 8 | 11 | 12 | 13 | 16 | 17 | 19 | 21)
}

/// The quick select slot a stick at (x, y) points at, x right and y down in
/// -1..1, or -1 in the dead zone. None for a point outside the square.
pub fn sector(x: f32, y: f32) -> Option<i32> {
    if !x.is_finite() || !y.is_finite() || !(-1.0..=1.0).contains(&x) || !(-1.0..=1.0).contains(&y)
    {
        return None;
    }
    if x * x + y * y < 0.0625 {
        return Some(-1);
    }
    let angle = f64::from(x).atan2(-f64::from(y));
    Some(((angle * 4.0 / std::f64::consts::PI + 0.5).floor() as i32 + 8) % 8)
}

/// The transaction state. One per game, behind the caller's lock.
#[derive(Clone, Debug, Default)]
pub struct CompanionInput {
    /// The context at the last tick.
    pub context: Context,
    pub enabled: bool,
    pub sampled: bool,
    emitted: bool,
    wheel: bool,
    commit: bool,
    automatic: bool,
    selection_emitted: bool,
    cleanup: bool,
    cleanup_pending: bool,
    page_released: bool,
    pub phase: i32,
    pub status: i32,
    direction: i32,
    pending_page: i32,
    page: i32,
    mask: u32,
    hold_frames: u32,
    pub generation: u32,
    pub start_frame: u32,
    phase_frame: u32,
    page_frame: u32,
    selection_frame: u32,
    page_released_frame: u32,
    frame_at: u64,
    started_at: u64,
    phase_at: u64,
    gesture_at: u64,
    /// Gameplay buttons with a finger down.
    held: u32,
    /// Gameplay buttons being sent.
    held_out: u32,
    held_frame: [u32; 16],
    held_at: [u64; 16],
}

impl CompanionInput {
    pub fn new() -> Self {
        Self::idle()
    }

    /// A new idle state, usable in a `static`.
    pub const fn idle() -> Self {
        Self {
            context: Context {
                frame: 0,
                level_epoch: 0,
                now_us: 0,
                level: 0,
                ready: false,
                modal: false,
                physical: false,
                movie: false,
            },
            enabled: false,
            sampled: false,
            emitted: false,
            wheel: false,
            commit: false,
            automatic: false,
            selection_emitted: false,
            cleanup: false,
            cleanup_pending: false,
            page_released: false,
            phase: IDLE,
            status: NONE,
            direction: -1,
            pending_page: 0,
            page: 0,
            mask: 0,
            hold_frames: 0,
            generation: 0,
            start_frame: 0,
            phase_frame: 0,
            page_frame: 0,
            selection_frame: 0,
            page_released_frame: 0,
            frame_at: 0,
            started_at: 0,
            phase_at: 0,
            gesture_at: 0,
            held: 0,
            held_out: 0,
            held_frame: [0; 16],
            held_at: [0; 16],
        }
    }

    /// The last tick is recent and the game has flipped recently.
    pub fn fresh(&self, now: u64) -> bool {
        self.sampled
            && now >= self.context.now_us
            && now - self.context.now_us <= 500_000
            && now >= self.frame_at
            && now - self.frame_at <= 750_000
    }

    /// Whether a new transaction may start now.
    pub fn gate(&self, now: u64, needs_ratchet: bool) -> i32 {
        if !self.enabled || !self.sampled || !self.context.ready {
            return NOT_READY;
        }
        if !self.fresh(now) {
            return STALLED;
        }
        let c = &self.context;
        if c.modal || c.physical || c.movie || (needs_ratchet && !ratchet_level(c.level)) {
            return CONTEXT;
        }
        OK
    }

    /// Whether the second screen may equip a weapon now. The controller may be
    /// held: tapping with a thumb on the stick is the normal way to use it.
    pub fn equip_gate(&self, now: u64) -> i32 {
        if !self.enabled || !self.sampled || !self.context.ready {
            return NOT_READY;
        }
        if !self.fresh(now) {
            return STALLED;
        }
        let c = &self.context;
        if c.modal || c.movie || !ratchet_level(c.level) {
            return CONTEXT;
        }
        OK
    }

    /// Ends the transaction with `result`.
    pub fn finish(&mut self, result: i32) {
        self.phase = IDLE;
        self.status = result;
        self.emitted = false;
        self.wheel = false;
        self.commit = false;
        self.automatic = false;
        self.selection_emitted = false;
        self.cleanup = false;
        self.cleanup_pending = false;
        self.page_released = false;
        self.mask = 0;
        self.direction = -1;
        self.pending_page = 0;
        self.page = 0;
    }

    fn drop_holds(&mut self) {
        self.held = 0;
        self.held_out = 0;
    }

    /// A gameplay button down or up. Up is always taken. Down needs live
    /// gameplay frames and no host or movie screen, but not a still controller.
    pub fn hold(&mut self, buttons: u32, down: bool, now: u64) -> i32 {
        if buttons == 0 || buttons & !HOLDABLE != 0 {
            return INVALID;
        }
        if !down {
            self.held &= !buttons;
            return OK;
        }
        if !self.enabled || !self.sampled || !self.context.ready {
            return NOT_READY;
        }
        if !self.fresh(now) {
            return STALLED;
        }
        if self.context.modal || self.context.movie {
            return CONTEXT;
        }
        for b in 0..16 {
            if buttons >> b & 1 != 0 {
                // A new press. A re-press while its tap is still going continues it.
                if self.held_out >> b & 1 == 0 {
                    self.held_frame[b] = self.context.frame;
                }
                self.held_at[b] = now;
            }
        }
        self.held |= buttons;
        self.held_out |= buttons;
        OK
    }

    fn tick_holds(&mut self, c: &Context, changed: bool) -> u32 {
        if self.held_out == 0 {
            return 0;
        }
        if !self.enabled || !c.ready || c.modal || c.movie || changed || !self.fresh(c.now_us) {
            self.drop_holds();
            return 0;
        }
        for b in 0..16 {
            let bit = 1u32 << b;
            if self.held_out & bit == 0 {
                continue;
            }
            if self.held & bit != 0 {
                if c.now_us.wrapping_sub(self.held_at[b]) > HOLD_MAX_US {
                    self.held &= !bit;
                    self.held_out &= !bit;
                }
            } else if c.frame.wrapping_sub(self.held_frame[b]) >= HOLD_MIN_FLIPS {
                self.held_out &= !bit;
            }
        }
        self.held_out
    }

    /// The second screen shown or hidden.
    pub fn set_active(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.drop_holds();
        }
        if !on && !self.cleanup {
            if self.wheel
                && self.emitted
                && self.phase != RELEASING
                && !self.context.modal
                && !self.context.physical
            {
                // Discard the requested selection. Only a neutral close may
                // survive suspension: it can't replay a direction or page.
                self.commit = false;
                self.automatic = true;
                self.direction = -1;
                self.pending_page = 0;
                self.page = 0;
                self.phase = CANCELLING;
                self.cleanup = true;
                self.cleanup_pending = true;
                self.selection_emitted = false;
            } else {
                self.finish(CANCELLED);
            }
        }
    }

    fn start(&mut self, next_phase: i32, now: u64, is_wheel: bool) {
        self.phase = next_phase;
        self.status = ACTIVE;
        self.wheel = is_wheel;
        self.emitted = false;
        self.commit = false;
        self.automatic = false;
        self.selection_emitted = false;
        self.cleanup = false;
        self.cleanup_pending = false;
        self.page_released = false;
        self.generation = self.generation.wrapping_add(1);
        self.started_at = now;
        self.gesture_at = now;
        self.phase_at = now;
        self.start_frame = self.context.frame;
        self.phase_frame = self.context.frame;
        self.direction = -1;
        self.pending_page = 0;
        self.page = 0;
    }

    /// Press `buttons` for `frames` flips (1 to 30).
    pub fn press(&mut self, buttons: u32, frames: u32, now: u64) -> i32 {
        if buttons == 0 || buttons & !0xFFFF != 0 || !(1..=30).contains(&frames) {
            return INVALID;
        }
        let allowed = self.gate(now, false);
        if allowed != OK {
            return allowed;
        }
        if self.phase != IDLE {
            return BUSY;
        }
        self.start(PRESS, now, false);
        self.mask = buttons;
        self.hold_frames = frames;
        OK
    }

    /// Opens the quick select ring, for a drag.
    pub fn begin(&mut self, now: u64) -> i32 {
        let allowed = self.gate(now, true);
        if allowed != OK {
            return allowed;
        }
        if self.phase != IDLE {
            return BUSY;
        }
        self.start(OPENING, now, true);
        OK
    }

    /// Points the ring at slot `sector` (0 to 7), or the middle (-1).
    pub fn update_direction(&mut self, sector: i32, now: u64) -> i32 {
        if !(-1..=7).contains(&sector) {
            return INVALID;
        }
        if !self.wheel || (self.phase != OPENING && self.phase != SELECTING) {
            return CONTEXT;
        }
        if self.direction != sector {
            self.selection_emitted = false;
        }
        self.direction = sector;
        self.gesture_at = now;
        OK
    }

    /// The drag let go: equip the slot pointed at when `accept`, else close.
    pub fn end(&mut self, accept: bool, now: u64) -> i32 {
        if !self.wheel || (self.phase != OPENING && self.phase != SELECTING) {
            return CONTEXT;
        }
        self.gesture_at = now;
        self.automatic = true;
        if accept && self.direction >= 0 {
            self.commit = true;
        } else if !self.emitted {
            self.finish(CANCELLED);
        } else {
            self.commit = false;
            self.phase = CANCELLING;
            self.phase_frame = self.context.frame;
            self.phase_at = now;
            self.pending_page = 0;
            self.page = 0;
        }
        OK
    }

    /// Stops the transaction, closing the ring neutrally if it's open.
    pub fn cancel(&mut self, now: u64) {
        if self.wheel && (self.phase == CANCELLING || self.phase == RELEASING) {
            self.commit = false;
            return;
        }
        if self.wheel
            && (self.phase == OPENING || self.phase == SELECTING)
            && self.enabled
            && self.fresh(now)
            && !self.context.modal
            && !self.context.physical
        {
            self.end(false, now);
        } else {
            self.finish(CANCELLED);
        }
    }

    /// Turns the ring a page back (-1, L1) or on (1, R1).
    pub fn change_page(&mut self, step: i32, now: u64) -> i32 {
        if step != -1 && step != 1 {
            return INVALID;
        }
        if !self.wheel || self.commit || (self.phase != OPENING && self.phase != SELECTING) {
            return CONTEXT;
        }
        if self.pending_page != 0
            || self.page != 0
            || (self.page_released && self.context.frame.wrapping_sub(self.page_released_frame) < 2)
        {
            return BUSY;
        }
        self.pending_page = step;
        self.selection_emitted = false;
        self.gesture_at = now;
        OK
    }

    /// Equips quick select slot `slot` (0 to 7, clockwise from the top) in one go.
    pub fn select(&mut self, slot: i32, now: u64) -> i32 {
        if !(0..=7).contains(&slot) {
            return INVALID;
        }
        let result = self.begin(now);
        if result != OK {
            return result;
        }
        self.direction = slot;
        self.commit = true;
        self.automatic = true;
        OK
    }

    fn transition(&mut self, next: i32, c: &Context) {
        self.phase = next;
        self.phase_frame = c.frame;
        self.phase_at = c.now_us;
    }

    /// One pad poll: the buttons and stick to merge into port 0.
    pub fn tick(&mut self, c: &Context) -> Output {
        let changed = self.sampled
            && (c.level != self.context.level || c.level_epoch != self.context.level_epoch);
        let mut out = self.tick_transaction(c);
        out.mask |= self.tick_holds(c, changed);
        out
    }

    fn tick_transaction(&mut self, c: &Context) -> Output {
        let mut out = Output::default();
        let changed = self.sampled
            && (c.level != self.context.level || c.level_epoch != self.context.level_epoch);
        if !self.sampled || c.frame != self.context.frame {
            self.frame_at = c.now_us;
        }
        self.context = *c;
        self.sampled = true;
        if self.phase == IDLE {
            return out;
        }
        if (!self.enabled && !self.cleanup)
            || !c.ready
            || c.modal
            || c.movie
            || changed
            || (self.wheel && !ratchet_level(c.level))
        {
            self.finish(CONTEXT_LOST);
            return out;
        }
        if c.physical {
            self.finish(PHYSICAL_TAKEOVER);
            return out;
        }
        if self.cleanup_pending {
            self.phase_frame = c.frame;
            self.phase_at = c.now_us;
            self.cleanup_pending = false;
        }
        if self.cleanup && c.now_us.wrapping_sub(self.phase_at) > 750_000 {
            self.finish(CANCELLED);
            return out;
        }
        if !self.cleanup
            && (!self.fresh(c.now_us)
                || c.now_us.wrapping_sub(self.started_at) > 15_000_000
                || (!self.automatic
                    && self.wheel
                    && c.now_us.wrapping_sub(self.gesture_at) > 750_000))
        {
            self.finish(TIMEOUT);
            return out;
        }
        if !self.emitted {
            self.emitted = true;
            self.start_frame = c.frame;
            self.phase_frame = c.frame;
            self.phase_at = c.now_us;
        }
        if !self.cleanup && c.frame.wrapping_sub(self.start_frame) > 600 {
            self.finish(TIMEOUT);
            return out;
        }
        let elapsed = c.frame.wrapping_sub(self.phase_frame);
        if self.phase == PRESS && elapsed >= self.hold_frames {
            self.transition(RELEASING, c);
        } else if self.phase == OPENING
            && elapsed >= 12
            && c.now_us.wrapping_sub(self.phase_at) >= 150_000
        {
            // v97's controller adapter takes a TRIANGLE hold as the ring after
            // 150 ms. Stay neutral until 12 guest flips and that minimum: an
            // input guard, not an observed guest ring-open flag.
            self.transition(SELECTING, c);
        } else if (self.phase == SELECTING
            && self.commit
            && self.direction >= 0
            && elapsed >= 4
            && self.page == 0
            && self.pending_page == 0
            && self.selection_emitted
            && c.frame.wrapping_sub(self.selection_frame) >= 2)
            || (self.phase == CANCELLING && elapsed >= 2)
        {
            self.transition(RELEASING, c);
        } else if self.phase == RELEASING && elapsed >= 2 {
            self.finish(if self.commit || !self.wheel {
                COMPLETE
            } else {
                CANCELLED
            });
            return out;
        }
        if self.phase == PRESS {
            out.mask = self.mask;
        }
        if self.wheel {
            out.sticks = 1; // the left stick only, never the camera's
            if self.phase != RELEASING {
                out.mask = TRIANGLE;
            }
            if self.phase == SELECTING {
                if self.pending_page != 0 {
                    self.page = self.pending_page;
                    self.pending_page = 0;
                    self.page_frame = c.frame;
                }
                if self.page != 0 && c.frame.wrapping_sub(self.page_frame) >= 2 {
                    self.page = 0;
                    self.page_released = true;
                    self.page_released_frame = c.frame;
                }
                if self.page != 0 {
                    out.mask |= if self.page < 0 { L1 } else { R1 };
                }
                if self.direction >= 0 {
                    let [x, y] = AXES[self.direction as usize];
                    out.ax[0] = x;
                    out.ax[1] = y;
                }
                if self.direction >= 0
                    && self.page == 0
                    && self.pending_page == 0
                    && !self.selection_emitted
                {
                    self.selection_frame = c.frame;
                    self.selection_emitted = true;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(frame: u32, now_us: u64) -> Context {
        Context {
            frame,
            level_epoch: 1,
            now_us,
            level: 4,
            ready: true,
            ..Context::default()
        }
    }

    fn ready() -> (CompanionInput, u32, u64) {
        let mut s = CompanionInput::new();
        s.set_active(true);
        s.tick(&ctx(1, 1_000));
        (s, 1, 1_000)
    }

    #[test]
    fn press_holds_then_releases() {
        let (mut s, mut f, mut t) = ready();
        assert_eq!(s.press(0x4000, 3, t), OK);
        assert_eq!(s.press(0x4000, 3, t), BUSY);
        let mut masks = vec![];
        for _ in 0..8 {
            f += 1;
            t += 16_667;
            masks.push(s.tick(&ctx(f, t)).mask);
        }
        assert_eq!(masks, [0x4000, 0x4000, 0x4000, 0, 0, 0, 0, 0]);
        assert_eq!((s.phase, s.status), (IDLE, COMPLETE));
    }

    #[test]
    fn quick_select_points_then_lets_go() {
        let (mut s, mut f, mut t) = ready();
        assert_eq!(s.select(2, t), OK);
        let mut seen = vec![];
        for _ in 0..40 {
            f += 1;
            t += 16_667;
            let o = s.tick(&ctx(f, t));
            seen.push((o.mask, o.ax[0], o.ax[1]));
            if s.phase == IDLE {
                break;
            }
        }
        assert_eq!(s.status, COMPLETE);
        assert!(seen.contains(&(TRIANGLE, 255, 128)));
        assert_eq!(seen.first(), Some(&(TRIANGLE, 128, 128)));
    }

    #[test]
    fn ring_needs_a_ratchet_level() {
        let mut s = CompanionInput::new();
        s.set_active(true);
        s.tick(&Context {
            level: 3,
            ..ctx(1, 1_000)
        });
        assert_eq!(s.begin(1_000), CONTEXT);
        assert_eq!(s.press(1, 1, 1_000), OK);
    }

    #[test]
    fn controller_takes_over() {
        let (mut s, f, t) = ready();
        assert_eq!(s.press(1, 10, t), OK);
        s.tick(&Context {
            physical: true,
            ..ctx(f + 1, t + 16_667)
        });
        assert_eq!((s.phase, s.status), (IDLE, PHYSICAL_TAKEOVER));
    }

    #[test]
    fn a_tap_lasts_four_flips() {
        let (mut s, mut f, mut t) = ready();
        assert_eq!(s.hold(0x0010, true, t), OK);
        assert_eq!(s.hold(0x0010, false, t), OK);
        let mut masks = vec![];
        for _ in 0..6 {
            f += 1;
            t += 16_667;
            masks.push(s.tick(&ctx(f, t)).mask);
        }
        assert_eq!(masks, [0x10, 0x10, 0x10, 0, 0, 0]);
        assert_eq!(s.hold(0x1000, true, t), INVALID);
    }

    #[test]
    fn stale_context_stalls() {
        let (mut s, _, t) = ready();
        assert_eq!(s.press(1, 1, t + 600_000), STALLED);
    }

    #[test]
    fn sectors_go_clockwise_from_the_top() {
        assert_eq!(sector(0.0, -1.0), Some(0));
        assert_eq!(sector(1.0, 0.0), Some(2));
        assert_eq!(sector(0.0, 1.0), Some(4));
        assert_eq!(sector(-1.0, 0.0), Some(6));
        assert_eq!(sector(0.1, 0.1), Some(-1));
        assert_eq!(sector(2.0, 0.0), None);
        assert_eq!(sector(f32::NAN, 0.0), None);
    }
}
