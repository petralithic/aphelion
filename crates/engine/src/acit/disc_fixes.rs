//! Update 1.20's fixes in the disc (BCUS98124 1.00) build. Only the disc lift calls these
//! (patch-lift); 1.20 has them natively, and every address here is a disc address.

use std::sync::OnceLock;

use super::{Saved, call, env_set, log, low32, mem, push_frame, switch};
use crate::ppu_native::Ctx;

/// A part bit: none for 64 and up.
const fn bit64(b: u32) -> u64 {
    if b & 64 != 0 { 0 } else { 1 << (b & 63) }
}

/// The hero's part mask as 1.20 builds it, before the helmet look: from the armor style, the
/// skin and the head test (func_0061D018). 1.20 changed skin 7 (bit 2 added to its skin bits,
/// reduced armor parts, all with the head test) and dropped armor style 3's head test.
pub const fn hero_mask(style: u32, skin: u32, head: bool) -> u64 {
    let head_bits: u64 = if head { 0x200_0000 } else { 2 };
    let (sk, full) = match skin {
        1 => (0x2000_0000_0000_0000, true),
        2 => return 0x8000_0000_0000_0000,
        3 => return 0x1000_0000_0000_0000,
        4 => return 0x0800_0000_0000_0000 | head_bits | 1,
        5 => return 0x4000_0000_0000_0000,
        6 => return 0x8000_0000,
        7 => (0x0000_0020_0000_0004, false),
        _ => (0, true),
    };
    let (mut m, test, one) = match style.cast_signed() {
        2 => (sk | if full { 0x121A8 } else { 0x20A8 }, true, true),
        3 => (sk | if full { 0x13_21A8 } else { 0x2_20A8 }, !full, true),
        4 => (sk | if full { 0x123_21A8 } else { 0x22_20A8 }, !full, !full),
        1 => (sk | if full { 0x3A8 } else { 0x2A8 }, true, true),
        _ => (sk | if full { 0x2AC } else { 0x2A8 }, true, true),
    };
    if test {
        m |= head_bits;
    }
    if one {
        m |= 1;
    }
    m | 0x40 // +0x170 (the style) is the same in both versions: left as written
}

/// Update 1.20's hero part masks. func_004C46FC builds the 64-bit part masks (+0x118) of the
/// hero's model and of the companion model func_00330774 returns, from the appearance globals
/// func_004C3C44 unpacked (r2 - 0x5500 -> -0x7FFC): +0xF4 armor style, +0xF8 skin, +0xFC group
/// and its three row choices at +0xD0 + group * 0xC. Besides [`hero_mask`], 1.20 changed group 1
/// (row 3's columns give 0x200/0x400/0x800; the disc swapped the last two) and groups 0 and 2
/// (row 2's columns 1 and 2 swap, and an unset row adds no part). patch-lift calls this where
/// the mask paths meet (loc_004C4C68).
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_u120_part_masks(ctx: *mut Ctx) {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &*ctx };
    let toc = low32(ctx.gpr[2]);
    let tb = mem::r32(toc.wrapping_sub(0x5500));
    let g = mem::r32(tb.wrapping_sub(0x7FFC));
    let h = mem::r32(low32(ctx.gpr[27]) + 0x14);
    let (style, skin, group) = (mem::r32(g + 0xF4), mem::r32(g + 0xF8), mem::r32(g + 0xFC));
    let rows = g + 0xD0 + group * 0xC;
    // func_0061D018: 1 when the word at (r2 - 0x5088 -> -0x8000) + 4 is 0
    let head = mem::r32(mem::r32(mem::r32(toc.wrapping_sub(0x5088)).wrapping_sub(0x8000)) + 4) == 0;
    let mut m =
        crate::helmet::aph_helmet_mask(hero_mask(style, skin, head), skin, style, i32::from(head));
    mem::w64(h + 0x118, m);
    let (r0, r1, r2) = (mem::r32(rows), mem::r32(rows + 4), mem::r32(rows + 8));
    match group {
        1 => {
            m |= 0x100 << 32;
            m |= match r2 {
                0 => 0x200 << 32,
                1 => 0x400 << 32,
                2 => 0x800 << 32,
                _ => 0,
            };
            m |= bit64(44 + (r1 + 2) % 3);
            mem::w64(h + 0x118, m);
        }
        0 | 2 => {
            // func_00330774(group): the model the group's choices go on
            let mb = mem::r32(toc.wrapping_sub(0x6F60));
            let idx = mem::r32(mem::r32(mb.wrapping_sub(0x8000)) + group * 4 + 4);
            let mt = mem::r32(mb.wrapping_sub(0x7FFC));
            if idx >= mem::r32(mt + 0x18) {
                return;
            }
            let p = mem::r32(mt) + idx * 0x180;
            let t = mem::r32(mem::r32(p + 0x54) + 0x94);
            let tt = mem::r32(tb.wrapping_sub(0x7FCC));
            let (a0, a1, a2) = (
                mem::r32(tt + group * 12),
                mem::r32(tt + group * 12 + 4),
                mem::r32(tt + group * 12 + 8),
            );
            let none = mem::r32(tt + 0x24 + group * 4);
            let mut pm = bit64(u32::from(mem::r8(t + a0 + r0))) | 1;
            pm |= match r1 {
                0 => bit64(u32::from(mem::r8(t + a1))),
                1 => bit64(u32::from(mem::r8(t + a1 + 2))),
                2 => bit64(u32::from(mem::r8(t + a1 + 1))),
                _ => 0,
            };
            if r2 != none {
                pm |= bit64(u32::from(mem::r8(t + a2 + r2)));
            }
            mem::w64(p + 0x118, pm);
        }
        _ => {}
    }
}

/// The level heap budget the level loader (func_0032C7A4) extends the pool to past a level's
/// image: 0x740000 on the disc for every level; 1.20 raised it to 0x820000, and 0x8A0000 on the
/// five space sectors. The current level is the read func_00299EB4 makes through the TOC.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_u120_level_budget(ctx: *mut Ctx) -> u32 {
    // SAFETY: as the caller promises.
    let toc = low32(unsafe { (*ctx).gpr[2] });
    let t = mem::r32(toc.wrapping_sub(0x72C8));
    level_budget(mem::r32(mem::r32(t.wrapping_sub(0x7FFC))))
}

pub const fn level_budget(level: u32) -> u32 {
    match level {
        3 | 6 | 10 | 15 | 18 => 0x8A_0000,
        _ => 0x82_0000,
    }
}

/// Update 1.20's space-mission bits resync. Five bits at G+0x13D94 (func_002252A4 ORs one in) are
/// set on the disc only by a level-script command, so a save that finished those missions without
/// the script setting a bit could never complete the mask. 1.20's func_0047B7E8 re-derives two
/// from saved mission flags through the game's named-flag lookup (func_00245AB4):
/// ss4_mission_convoy_completed -> bit 8; ss1_mission_radioactive_space_completed and
/// ss1_mission_tow_complete -> bit 1. Called at the disc function's return; the flag names (not
/// in the disc executable) sit below the guest stack pointer during the calls, and every register
/// is put back after them. APH_U120_BITS_LOG=1 logs each run.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_u120_space_bits(ctx: *mut Ctx) {
    const LR: u64 = 0x0047_B828;
    // SAFETY: as the caller promises.
    let ctx = unsafe { &mut *ctx };
    let saved = Saved::of(ctx);
    let nsp = push_frame(ctx, 0x400);
    let data = nsp + 0x100;
    let flag = |ctx: &mut Ctx, name: &str| {
        let mut b = name.as_bytes().to_vec();
        b.push(0);
        mem::put(data, &b);
        ctx.gpr[1] = u64::from(nsp);
        ctx.gpr[2] = saved.gpr(2);
        ctx.gpr[3] = u64::from(data);
        ctx.gpr[4] = 0;
        ctx.lr = LR;
        call(ctx, 0x0024_5AB4);
        ctx.gpr[3] & 0xFF != 0
    };
    let set_bit = |ctx: &mut Ctx, bit: u32| {
        ctx.gpr[1] = u64::from(nsp);
        ctx.gpr[2] = saved.gpr(2);
        ctx.gpr[3] = u64::from(bit);
        ctx.lr = LR;
        call(ctx, 0x0022_52A4);
    };
    let convoy = flag(ctx, "ss4_mission_convoy_completed");
    if convoy {
        set_bit(ctx, 8);
    }
    let radio = flag(ctx, "ss1_mission_radioactive_space_completed");
    let tow = radio && flag(ctx, "ss1_mission_tow_complete");
    if radio && tow {
        set_bit(ctx, 1);
    }
    static LOG: OnceLock<bool> = OnceLock::new();
    if switch(&LOG, || env_set("APH_U120_BITS_LOG")) {
        let g = mem::r32(mem::r32(low32(saved.gpr(2)).wrapping_sub(0x7300)).wrapping_sub(0x7FD4));
        log!(
            "[u120-bits] convoy {} radioactive {} tow {} -> mask 0x{:02X}",
            i32::from(convoy),
            i32::from(radio),
            i32::from(tow),
            mem::r8(g + 0x13D94)
        );
    }
    saved.restore(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hero_masks_as_120() {
        // Base armor, no skin, head test passes.
        assert_eq!(hero_mask(0, 0, true), 0x2AC | 0x200_0000 | 1 | 0x40);
        // Style 3, full: no head test.
        assert_eq!(hero_mask(3, 0, true), 0x13_21A8 | 1 | 0x40);
        // Skin 7: reduced parts with the head test.
        assert_eq!(
            hero_mask(4, 7, false),
            0x0000_0020_0000_0004 | 0x22_20A8 | 2 | 1 | 0x40
        );
        assert_eq!(hero_mask(2, 6, true), 0x8000_0000);
        assert_eq!(bit64(64), 0);
        assert_eq!(bit64(44), 1 << 44);
    }

    #[test]
    fn budgets() {
        assert_eq!(level_budget(3), 0x8A_0000);
        assert_eq!(level_budget(2), 0x82_0000);
    }
}
