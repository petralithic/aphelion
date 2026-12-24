//! Kinetic Tether HUD prompt (`R2 + square` / `R1 + square`) latch & art-match state.
//!
//! Used by the button prompts ([`crate::prompts`]), which keep one [`TetherLatch`].
//!
//! # Why the tether prompt could latch off in our HUD code
//!
//! 1. **256-byte prefix rejection latch:** `s_hud_rejected` previously saved only the first
//!    256 bytes (16 DXT5 blocks = the top-left 64x4 pixels) of the 183x52 tether texture.
//!    Because the top edge of a rounded HUD prompt is transparent margin, a non-tether or
//!    mid-upload texture rejected at `ea` left `head[256]` matching the transparent margin
//!    of the real tether texture when it later arrived at the same `ea`, keeping it rejected
//!    forever. Hashing the full texture (`kHudRows * kHudPitch` = 9,568 bytes) clears the
//!    rejection immediately whenever any block changes.
//! 2. **Rejection carried across level changes:** `prompts_thread` reset its scan timer on
//!    `g_acit_level_changes` without clearing `s_hud_rejected` or stale `s_hud`/`s_hudkb`
//!    state. Entering Space / Vorselon's ship could therefore inherit a stale rejection.
//! 3. **`hud_sync()` only matched `kR2x`:** If `s_hud.have` was cleared while `R1` was
//!    already drawn into the texture, `hud_sync()` compared the `R1` pixels only against
//!    `kR2x`, logged "not the font's R2", and latched `s_hud_rejected` on the real tether
//!    prompt. [`classify_tether_art`] accepts both original `R2` and already-swapped `R1`.
//!
//! Note: the prompts only edit the texture's DXT5 pixels (R2 <-> R1 or keycaps)
//! and never controls whether the game's HUD draws the floating tether prompt sprite. If the
//! floating prompt widget itself disappears after an enemy interrupts a bridge pull on the
//! ship level, that visibility flag lives in the game's own tether/bridge state machine
//! (needs a local `APH_RAMDUMP`/`ramdiff` on a ship save to locate and reset).

/// Classification of the left shoulder-button region of the tether HUD picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum TetherArt {
    /// Matches neither the font's R2 nor R1 art.
    Unknown = 0,
    /// Original game art (`R2 + square`).
    OriginalR2 = 1,
    /// Already swapped to `R1 + square` (Rift Apart layout).
    SwappedR1 = 2,
}

/// 64-bit FNV-1a hash over the full HUD texture so a shared transparent top margin cannot
/// alias two different textures at the same guest address.
pub fn texture_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Decides whether the tether texture's shoulder key matches `R2`, `R1`, or neither.
pub fn classify_tether_art(err_r2: i64, err_r1: i64, max_err: i64) -> TetherArt {
    let ok_r2 = err_r2 <= max_err;
    let ok_r1 = err_r1 <= max_err;
    match (ok_r2, ok_r1) {
        (true, true) => {
            if err_r2 <= err_r1 {
                TetherArt::OriginalR2
            } else {
                TetherArt::SwappedR1
            }
        }
        (true, false) => TetherArt::OriginalR2,
        (false, true) => TetherArt::SwappedR1,
        (false, false) => TetherArt::Unknown,
    }
}

/// Rejection tracker for the tether HUD texture. Never latches across content changes,
/// address moves, or level transitions.
#[derive(Default, Debug)]
pub struct TetherLatch {
    rejected_ea: u32,
    rejected_hash: u64,
    level_gen: u32,
}

impl TetherLatch {
    pub const fn new() -> Self {
        Self {
            rejected_ea: 0,
            rejected_hash: 0,
            level_gen: 0,
        }
    }

    /// Records that `bytes` at guest address `ea` is not the tether picture.
    pub fn reject(&mut self, ea: u32, bytes: &[u8]) {
        if ea == 0 || bytes.is_empty() {
            return;
        }
        self.rejected_ea = ea;
        self.rejected_hash = texture_hash(bytes);
    }

    /// Returns `true` only while the exact same full-texture bytes still sit at `ea`.
    /// Automatically clears the rejection as soon as the bytes or address change.
    pub fn is_rejected(&mut self, ea: u32, bytes: &[u8]) -> bool {
        if ea == 0 || self.rejected_ea == 0 || bytes.is_empty() {
            return false;
        }
        if ea != self.rejected_ea {
            self.clear();
            return false;
        }
        if texture_hash(bytes) == self.rejected_hash {
            return true;
        }
        // Any byte changed (e.g. real tether texture uploaded into the same address): unlatch.
        self.clear();
        false
    }

    /// Clears any latched rejection when the game loads a new level (or reloads a zone).
    pub fn on_level_change(&mut self, level_gen: u32) -> bool {
        if level_gen != self.level_gen {
            self.level_gen = level_gen;
            self.clear();
            return true;
        }
        false
    }

    /// Explicitly clears any rejected entry.
    pub fn clear(&mut self) {
        self.rejected_ea = 0;
        self.rejected_hash = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_does_not_latch_when_body_changes_with_same_top_margin() {
        let mut latch = TetherLatch::new();
        let ea = 0x3012_0000;
        // 13 block rows * 736 bytes/row = 9568 bytes (183x52 DXT5 tether prompt).
        let mut mid_upload = vec![0u8; 13 * 736];
        // Both textures share identical transparent top 256 bytes (where the old latch looked).
        mid_upload[512] = 0x11;
        latch.reject(ea, &mid_upload);
        assert!(latch.is_rejected(ea, &mid_upload));

        // Now the real tether prompt art lands at the same address with the same top 256 bytes.
        let mut real_tether = vec![0u8; 13 * 736];
        real_tether[512] = 0xAA;
        real_tether[4096] = 0x55;
        assert!(
            !latch.is_rejected(ea, &real_tether),
            "a full-texture change must unlatch even when the first 256 bytes match"
        );
        // Once unlatched, even reverting does not stay falsely latched.
        assert!(!latch.is_rejected(ea, &mid_upload));
    }

    #[test]
    fn level_change_clears_rejected_latch() {
        let mut latch = TetherLatch::new();
        let ea = 0x3020_0000;
        let tex = vec![0x42u8; 13 * 736];
        latch.reject(ea, &tex);
        assert!(latch.is_rejected(ea, &tex));

        assert!(!latch.on_level_change(0), "same generation is a no-op");
        assert!(latch.is_rejected(ea, &tex));

        assert!(
            latch.on_level_change(1),
            "entering Space/ship level clears latch"
        );
        assert!(!latch.is_rejected(ea, &tex));
    }

    #[test]
    fn moved_texture_address_unlatches() {
        let mut latch = TetherLatch::new();
        let tex = vec![0x7Au8; 13 * 736];
        latch.reject(0x3010_0000, &tex);
        assert!(latch.is_rejected(0x3010_0000, &tex));
        assert!(
            !latch.is_rejected(0x3010_4000, &tex),
            "texture moved to a new address must be inspected again"
        );
    }

    #[test]
    fn r1_and_r2_both_accepted_without_rejecting() {
        let max_err = 40 * 52 * 84;
        assert_eq!(
            classify_tether_art(1200, max_err * 3, max_err),
            TetherArt::OriginalR2
        );
        assert_eq!(
            classify_tether_art(max_err * 3, 900, max_err),
            TetherArt::SwappedR1,
            "already-swapped R1 art must not be rejected when `have` resets"
        );
        assert_eq!(
            classify_tether_art(max_err + 1, max_err + 1, max_err),
            TetherArt::Unknown
        );
    }
}
