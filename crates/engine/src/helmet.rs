//! Hide Ratchet's helmet (`APH_SHOW_HELMET`, default `"1"` On).
//!
//! When off, strips helmet and headgear bits from Ratchet's 64-bit moby part mask (`moby + 0x118`)
//! and ensures Ratchet's own head and ears draw underneath.
//!
//! ## How part masks work (from `acit::disc_fixes::acit_u120_part_masks`, `func_004C46FC` / `func_004C4D9C`)
//!
//! Comparing the `full = true` (normal armor) and `full = false` (Captain Ratchet, skin 7, which
//! keeps body armor while replacing armor headgear) branches in `acit_u120_part_masks` cleanly
//! separates Insomniac's headgear bits from body-armor bits for all five armor styles:
//!
//! - **Style 0 (Default flight suit)**: full `0x2AC`, reduced `0x2A8` -> headgear `0x0000_0004`
//!   (bit 2: aviator cap/goggles). Head/ears (`0x2` or `0x200_0000`) and head base (`0x1`) are on.
//! - **Style 1 (Holoflux Armor)**: full `0x3A8`, reduced `0x2A8` -> headgear `0x0000_0100`
//!   (bit 8). Head/ears and head base are on.
//! - **Style 2 (Ectoflux Armor)**: full `0x121A8`, reduced `0x20A8` -> headgear `0x0001_0100`
//!   (bits 8, 16). Head/ears and head base are on.
//! - **Style 3 (Thermaflux Armor)**: full `0x1321A8` (head test off in 1.20), reduced `0x220A8`
//!   (head test on) -> headgear `0x0011_0100` (bits 8, 16, 20), and `0x2`/`0x200_0000` must be
//!   restored so Ratchet's head and ears draw underneath.
//! - **Style 4 (Hyperflux Armor)**: full `0x12321A8` (head test and bit 0 off), reduced `0x2220A8`
//!   (head test and bit 0 on) -> headgear `0x0101_0100` (bits 8, 16, 24), and both
//!   `0x2`/`0x200_0000` and `0x1` must be restored.
//! - **Skin 1 (`1 << 61` + full armor)**: applies the same armor headgear strip while keeping
//!   bit 61 intact.
//! - **Skin 7 (Captain Ratchet, QFB bonus)**: `sk = (1 << 37) | (1 << 2)` + reduced armor.
//!   Clearing bits 37 and 2 removes the captain's hat while leaving head/ears and body armor.
//! - **Skin 4 (Bancho Ratchet)**: `(1 << 59) | head | 1`. Already draws Ratchet's head/ears;
//!   bit 59 is the Bancho outfit (left intact until verified in a capture).
//! - **Skins 2 (`1 << 63`), 3 (`1 << 60`), 5 (`1 << 62`), 6 (`1 << 31`)**: single-bit whole-body
//!   replacement submeshes (`direct = true`). Never cleared here so Ratchet is never made
//!   invisible; hiding headgear on those requires mesh/submesh inspection.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Instant;

/// Base head/face mesh bit (omitted by full Hyperflux armor style 4).
pub const HEAD_BASE: u64 = 1 << 0;
/// Standard in-play head/ears bit (`hw != 0`).
pub const HEAD_STANDARD: u64 = 1 << 1;
/// Alternate head/ears bit (`hw == 0` via `func_0061D018`, used in head-swap/cutscene states).
pub const HEAD_ALT: u64 = 1 << 25;
/// Either head/ears variant bit.
pub const HEAD_BITS: u64 = HEAD_STANDARD | HEAD_ALT;

/// Style 0 (default flight suit) headgear bit (`0x2AC ^ 0x2A8`).
pub const HELMET_STYLE_0: u64 = 0x0000_0004;
/// Style 1 (Holoflux Armor) headgear bit (`0x3A8 ^ 0x2A8`).
pub const HELMET_STYLE_1: u64 = 0x0000_0100;
/// Style 2 (Ectoflux Armor) headgear bits (`0x121A8 ^ 0x20A8`).
pub const HELMET_STYLE_2: u64 = 0x0001_0100;
/// Style 3 (Thermaflux Armor) full-helmet bits (`0x1321A8 ^ 0x220A8`).
pub const HELMET_STYLE_3: u64 = 0x0011_0100;
/// Style 4 (Hyperflux Armor) full-helmet bits (`0x12321A8 ^ 0x2220A8`).
pub const HELMET_STYLE_4: u64 = 0x0101_0100;
/// Skin 7 (Captain Ratchet) hat + cap bits (`0x0000_0020_0000_0004`).
pub const SKIN_7_HAT: u64 = (1 << 37) | (1 << 2);

/// Parses `APH_SHOW_HELMET`. Unset or empty defaults to `true` (show helmet, matching the game).
#[must_use]
pub fn parse_show_helmet(setting: Option<&str>) -> bool {
    let Some(raw) = setting.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    !matches!(
        raw.to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no"
    )
}

/// Armor headgear bits (`full ^ reduced`) for armor style `0..=4`.
#[must_use]
pub const fn armor_helmet_bits(armor_style: u32) -> u64 {
    match armor_style {
        0 => HELMET_STYLE_0,
        1 => HELMET_STYLE_1,
        2 => HELMET_STYLE_2,
        3 => HELMET_STYLE_3,
        4 => HELMET_STYLE_4,
        _ => HELMET_STYLE_0,
    }
}

/// Transforms a 64-bit hero part mask (`moby + 0x118`) to hide helmet/headgear while keeping
/// Ratchet's head and ears drawn underneath.
///
/// Single-bit whole-model skins (`skin` in `2, 3, 5, 6`) and Bancho Ratchet (`4`, which already
/// draws Ratchet's head) are returned unchanged.
#[must_use]
pub const fn strip_helmet_mask(mask: u64, skin: u32, armor_style: u32, use_alt_head: bool) -> u64 {
    if mask == 0 {
        return 0;
    }
    let head_bit = if use_alt_head {
        HEAD_ALT
    } else {
        HEAD_STANDARD
    };
    match skin {
        // Default Ratchet (0) and additive armor overlay skin (1).
        0 | 1 => {
            let mut m = mask & !armor_helmet_bits(armor_style);
            m |= HEAD_BASE;
            if m & HEAD_BITS == 0 {
                m |= head_bit;
            }
            m
        }
        // Captain Ratchet (Quest for Booty bonus): remove pirate hat + cap and any armor headgear.
        7 => {
            let mut m = mask & !(SKIN_7_HAT | armor_helmet_bits(armor_style));
            m |= HEAD_BASE;
            if m & HEAD_BITS == 0 {
                m |= head_bit;
            }
            m
        }
        // Whole-body replacement skins (2, 3, 5, 6) and Bancho Ratchet (4): keep untouched.
        _ => mask,
    }
}

/// `0` = uninitialized, `1` = hide helmet, `2` = show helmet.
static SHOW_HELMET: AtomicU8 = AtomicU8::new(0);

/// Returns whether Ratchet's helmet should be shown (`true` by default).
#[must_use]
pub fn show_helmet() -> bool {
    match SHOW_HELMET.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let show = parse_show_helmet(std::env::var("APH_SHOW_HELMET").ok().as_deref());
            let code = if show { 2 } else { 1 };
            let _ = SHOW_HELMET.compare_exchange(0, code, Ordering::Relaxed, Ordering::Relaxed);
            SHOW_HELMET.load(Ordering::Relaxed) != 1
        }
    }
}

/// Updates the show-helmet setting at runtime.
pub fn set_show_helmet(show: bool) {
    SHOW_HELMET.store(if show { 2 } else { 1 }, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
struct VersionLayout {
    name_ea: u32,
    mobys_ea: u32,
    /// Ratchet's own component vtable target (`hero_health.rs`: excludes Clank).
    ratchet_component_fn: u32,
    player_ea: u32,
}

const V100: VersionLayout = VersionLayout {
    name_ea: 0x00AB_6960,
    mobys_ea: 0x00C9_FECC,
    ratchet_component_fn: 0x0016_D2D4,
    player_ea: 0x00E2_48E0,
};

const V120: VersionLayout = VersionLayout {
    name_ea: 0x00AB_65E8,
    mobys_ea: 0x00C9_FE18,
    ratchet_component_fn: 0x0016_D2D8,
    player_ea: 0x00E2_4A60,
};

const MOBY_SIZE: u32 = 0x180;
const MOBY_OBJECT: u32 = 0x40;
const MOBY_INDEX: u32 = 0x44;
const MOBY_PART_MASK: u32 = 0x118;
const TABLE_LAST: u32 = 0x18;
const VTABLE_COMPONENT: u32 = 0x4C;
const HERO_SAVE: u32 = 0x1908;
const PLAYER_INV_OFF: u32 = 0x10;
/// `hero_get_armor` reads `hero + 0x5BC`, where `hero = player + 0x10` (`docs/save-format.md`).
const PLAYER_ARMOR_OFF: u32 = PLAYER_INV_OFF + 0x5BC;
const PLAYER_SKIN_OFF: u32 = 0x5F0;
const MAX_MOBYS: u32 = 0x4000;

struct LiveState {
    layout: Option<Option<VersionLayout>>,
    hint: Option<u32>,
    searched: Option<Instant>,
    /// Last stripped `(moby_index, original_mask, written_mask)` so toggling Show helmet back on
    /// restores the exact mask without waiting for the game to rebuild it.
    applied: Option<(u32, u64, u64)>,
}

static LIVE: Mutex<LiveState> = Mutex::new(LiveState {
    layout: None,
    hint: None,
    searched: None,
    applied: None,
});

fn valid_ea(ea: u32, len: u32) -> bool {
    ea >= 0x0001_0000 && ea <= 0x4000_0000 - len && ea.is_multiple_of(len.min(4))
}

unsafe fn read_be32(base: *const u8, ea: u32) -> u32 {
    if base.is_null() || !valid_ea(ea, 4) {
        return 0;
    }
    // SAFETY: caller guarantees `base` is the 4 GiB guest arena and `ea` is in `[0x10000, 0x40000000)`.
    let ptr = unsafe { base.add(ea as usize) };
    let mut b = [0u8; 4];
    // SAFETY: 4 bytes inside committed guest memory.
    unsafe { std::ptr::copy_nonoverlapping(ptr, b.as_mut_ptr(), 4) };
    u32::from_be_bytes(b)
}

unsafe fn read_be64(base: *const u8, ea: u32) -> u64 {
    if base.is_null() || !valid_ea(ea, 8) {
        return 0;
    }
    // SAFETY: caller guarantees `base` is the 4 GiB guest arena and `ea` is in `[0x10000, 0x40000000)`.
    let ptr = unsafe { base.add(ea as usize) };
    let mut b = [0u8; 8];
    // SAFETY: 8 bytes inside committed guest memory.
    unsafe { std::ptr::copy_nonoverlapping(ptr, b.as_mut_ptr(), 8) };
    u64::from_be_bytes(b)
}

unsafe fn write_be64(base: *mut u8, ea: u32, value: u64) {
    if base.is_null() || !valid_ea(ea, 8) {
        return;
    }
    let b = value.to_be_bytes();
    // SAFETY: caller guarantees `base` is the writable 4 GiB guest arena on the main PPU thread.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), base.add(ea as usize), 8) };
}

unsafe fn detect_layout(base: *const u8) -> Option<VersionLayout> {
    // SAFETY: reads the executable's fixed string table in the guest arena.
    let v = guest_addr::Version::detect(|a| unsafe { read_be32(base, a) })?;
    Some(match v {
        guest_addr::Version::Usa100 => V100,
        guest_addr::Version::Usa120 => V120,
        guest_addr::Version::Eu100 => VersionLayout {
            name_ea: v.addr(V100.name_ea),
            mobys_ea: v.addr(V100.mobys_ea),
            ratchet_component_fn: v.addr(V100.ratchet_component_fn),
            player_ea: v.addr(V100.player_ea),
        },
    })
}

unsafe fn ratchet_moby_at(
    base: *const u8,
    l: &VersionLayout,
    table_base: u32,
    index: u32,
) -> Option<u32> {
    let moby = table_base.checked_add(index.checked_mul(MOBY_SIZE)?)?;
    // SAFETY: validated guest arena reads.
    if unsafe { read_be32(base, moby + MOBY_INDEX) } & 0xFFFF != index {
        return None;
    }
    // SAFETY: validated guest arena reads.
    let obj = unsafe { read_be32(base, moby + MOBY_OBJECT) };
    if obj == 0 {
        return None;
    }
    // SAFETY: validated guest arena reads.
    let vtable = unsafe { read_be32(base, obj) };
    let slot = unsafe { read_be32(base, vtable.checked_add(VTABLE_COMPONENT)?) };
    if slot == 0 {
        return None;
    }
    // SAFETY: validated guest arena reads.
    let comp_fn = unsafe { read_be32(base, slot) };
    let save_ptr = unsafe { read_be32(base, obj.checked_add(HERO_SAVE)?) };
    (comp_fn == l.ratchet_component_fn && save_ptr == l.player_ea + PLAYER_INV_OFF).then_some(moby)
}

unsafe fn find_ratchet_moby(
    base: *const u8,
    l: &VersionLayout,
    hint: Option<u32>,
    search: bool,
) -> Option<(u32, u32)> {
    // SAFETY: validated guest arena reads.
    let t = unsafe { read_be32(base, l.mobys_ea) };
    let table_base = unsafe { read_be32(base, t) };
    let last = unsafe { read_be32(base, t.checked_add(TABLE_LAST)?) };
    if t == 0 || table_base == 0 || (last as i32) < 0 {
        return None;
    }
    let last = last.min(MAX_MOBYS);
    if let Some(i) = hint.filter(|&i| i <= last)
        // SAFETY: validated guest arena reads.
        && let Some(moby) = unsafe { ratchet_moby_at(base, l, table_base, i) }
    {
        return Some((i, moby));
    }
    if !search {
        return None;
    }
    for i in 0..=last {
        // SAFETY: validated guest arena reads.
        if let Some(moby) = unsafe { ratchet_moby_at(base, l, table_base, i) } {
            return Some((i, moby));
        }
    }
    None
}

/// Applies the current `APH_SHOW_HELMET` setting to a 64-bit part mask during mask construction
/// (used by `acit::disc_fixes::acit_u120_part_masks` and future `func_001709B8` / `func_004C4D9C` hooks).
pub fn aph_helmet_mask(mask: u64, skin: u32, armor_style: u32, use_alt_head: i32) -> u64 {
    if show_helmet() {
        mask
    } else {
        strip_helmet_mask(mask, skin, armor_style, use_alt_head != 0)
    }
}

/// Applies `APH_SHOW_HELMET` to Ratchet's live moby (`moby + 0x118`) once per frame on the main
/// PPU thread (`acit::aph_wait_begin`), covering both 1.00 and 1.20.
///
/// # Safety
/// `vm_base` must be null or point to the writable 4 GiB guest address space, called from the
/// main PPU thread.
pub unsafe fn aph_helmet_apply(vm_base: *mut u8, armor_look: u32) {
    if vm_base.is_null() {
        return;
    }
    let show = show_helmet();
    let Ok(mut st) = LIVE.lock() else {
        return;
    };
    if show && st.applied.is_none() {
        return;
    }
    // SAFETY: `vm_base` is the guest arena.
    let Some(l) = *st
        .layout
        .get_or_insert_with(|| unsafe { detect_layout(vm_base) })
    else {
        return;
    };
    let now = Instant::now();
    let search = st
        .searched
        .is_none_or(|t| now.duration_since(t).as_millis() >= 500);
    // SAFETY: `vm_base` is the guest arena.
    let found = unsafe { find_ratchet_moby(vm_base, &l, st.hint, search) };
    let Some((idx, moby)) = found else {
        if search {
            st.searched = Some(now);
        }
        return;
    };
    st.hint = Some(idx);

    // SAFETY: `moby` is Ratchet's live moby entry inside the guest arena.
    let cur = unsafe { read_be64(vm_base, moby + MOBY_PART_MASK) };
    if show {
        if let Some((old_idx, orig, written)) = st.applied.take()
            && old_idx == idx
            && cur == written
        {
            // SAFETY: main PPU thread owns Ratchet's moby part mask.
            unsafe { write_be64(vm_base, moby + MOBY_PART_MASK, orig) };
        }
        return;
    }

    // SAFETY: player record offsets confirmed for 1.00 and 1.20.
    let skin = unsafe { read_be32(vm_base, l.player_ea + PLAYER_SKIN_OFF) };
    let worn_armor = unsafe { read_be32(vm_base, l.player_ea + PLAYER_ARMOR_OFF) };
    let style = if (1..=4).contains(&armor_look) {
        armor_look
    } else {
        worn_armor
    };
    let stripped = strip_helmet_mask(cur, skin, style, cur & HEAD_ALT != 0);
    if stripped != cur {
        st.applied = Some((idx, cur, stripped));
        // SAFETY: main PPU thread owns Ratchet's moby part mask.
        unsafe { write_be64(vm_base, moby + MOBY_PART_MASK, stripped) };
    }
}

/// Updates `APH_SHOW_HELMET` at runtime (1 = show helmet, 0 = hide helmet).
#[unsafe(no_mangle)]
pub extern "C" fn aph_helmet_set_show(show: i32) {
    set_show_helmet(show != 0);
}

/// Returns 1 when Ratchet's helmet is shown, 0 when hidden.
#[unsafe(no_mangle)]
pub extern "C" fn aph_helmet_shown() -> i32 {
    i32::from(show_helmet())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_show_helmet_default_on() {
        assert!(parse_show_helmet(None));
        assert!(parse_show_helmet(Some("")));
        assert!(parse_show_helmet(Some("1")));
        assert!(parse_show_helmet(Some("on")));
        assert!(!parse_show_helmet(Some("0")));
        assert!(!parse_show_helmet(Some("off")));
        assert!(!parse_show_helmet(Some("false")));
    }

    #[test]
    fn strips_every_armor_style_helmet_and_restores_head_and_ears() {
        // Exact masks from acit::disc_fixes::acit_u120_part_masks (skin = 0, full = true, hw != 0 -> bit 1).
        let base_0 = 0x2AC | HEAD_STANDARD | HEAD_BASE | 0x40;
        assert_eq!(
            strip_helmet_mask(base_0, 0, 0, false),
            0x2A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );

        let holoflux = 0x3A8 | HEAD_STANDARD | HEAD_BASE | 0x40;
        assert_eq!(
            strip_helmet_mask(holoflux, 0, 1, false),
            0x2A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );

        let ectoflux = 0x121A8 | HEAD_STANDARD | HEAD_BASE | 0x40;
        assert_eq!(
            strip_helmet_mask(ectoflux, 0, 2, false),
            0x20A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );

        // Thermaflux (style 3) omits head test in 1.20 -> must restore HEAD_STANDARD / HEAD_ALT.
        let thermaflux = 0x1321A8 | HEAD_BASE | 0x40;
        assert_eq!(
            strip_helmet_mask(thermaflux, 0, 3, false),
            0x220A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );
        assert_eq!(
            strip_helmet_mask(thermaflux, 0, 3, true),
            0x220A8 | HEAD_ALT | HEAD_BASE | 0x40
        );

        // Hyperflux (style 4) omits both head test and HEAD_BASE (bit 0) -> must restore both.
        let hyperflux = 0x12321A8 | 0x40;
        assert_eq!(
            strip_helmet_mask(hyperflux, 0, 4, false),
            0x2220A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );
    }

    #[test]
    fn handles_skins_safely() {
        // Skin 1 (bit 61 + armor): keeps bit 61, strips armor helmet.
        let skin1_hyper = (1u64 << 61) | 0x12321A8 | 0x40;
        assert_eq!(
            strip_helmet_mask(skin1_hyper, 1, 4, false),
            (1u64 << 61) | 0x2220A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );

        // Skin 7 (Captain Ratchet): strips pirate hat (bit 37) and cap (bit 2), keeps reduced armor + head.
        let captain = 0x0000_0020_0000_0004 | 0x220A8 | HEAD_STANDARD | HEAD_BASE | 0x40;
        assert_eq!(
            strip_helmet_mask(captain, 7, 3, false),
            0x220A8 | HEAD_STANDARD | HEAD_BASE | 0x40
        );

        // Single-bit whole-body skins (2, 3, 5, 6) and Bancho Ratchet (4) stay intact (never invisible).
        assert_eq!(strip_helmet_mask(1 << 63, 2, 0, false), 1 << 63);
        assert_eq!(strip_helmet_mask(1 << 60, 3, 0, false), 1 << 60);
        let bancho = (1u64 << 59) | HEAD_STANDARD | HEAD_BASE;
        assert_eq!(strip_helmet_mask(bancho, 4, 0, false), bancho);
        assert_eq!(strip_helmet_mask(1 << 62, 5, 0, false), 1 << 62);
        assert_eq!(strip_helmet_mask(1 << 31, 6, 0, false), 1 << 31);
    }
}
