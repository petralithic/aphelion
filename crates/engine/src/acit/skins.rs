//! Armor looks in the game's own Extras > Skins menu (APH_ARMOR_LOOK in settings.txt;
//! patch-lift #16 and #17): Ratchet wears the chosen armor's look (1 Holoflux, 2 Ectoflux,
//! 3 Thermaflux, 4 Hyperflux) whichever armor he has. Only his part mask (func_001709B4) asks:
//! the damage he takes is the worn armor's, and the save, the vendor and the menus keep the real
//! level. 0 is the armor worn. A skin still replaces both, as in the game.
//!
//! The Skins menu's list (func_004A3DB4) is the game's skin table as six Flash arrays (skinNames
//! .. skinValues) plus skinSelected, the entry marked equipped. After the game's own entries come
//! four more: the armors' names from the game's armor table in the game's language (table
//! `[pool-0x7F18]` + 0x320 + armor * 0x14, name tag at +4), the armor pictures of the
//! inventory's item view (menu images 71, 79, 81, 80), free and unlocked, values 101..104.
//! EquipSkin with one of those sets the look and equips "None" ([`acit_equip_skin`]): the
//! game's own skin slot (player +0x5F0, in the save) never holds a value the game doesn't know.
//! Equipping a real skin or None clears the look. The look is Aphelion's setting, the same for
//! every save.

use std::sync::atomic::{AtomicU32, Ordering};

use super::{Saved, call, host_options, log, low32, mem, profile, push_frame, set_armor_look};
use crate::ppu_native::Ctx;

/// The game's own entries in the list being built.
static ROWS: AtomicU32 = AtomicU32::new(0);

fn look_now() -> i32 {
    let l = host_options().armor_look;
    if (1..=4).contains(&l) { l } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_armor_look(armor: u32) -> u32 {
    match look_now() {
        0 => armor,
        l => l.cast_unsigned(),
    }
}

/// At loc_004A4DB4, after the list's loop: r23 the game's entries, r30 the menu's pool,
/// sp+0x80 skinSelected (undefined or a number), set just after.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_skin_armor_selected(ctx: *mut Ctx) {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &*ctx };
    let rows = low32(ctx.gpr[23]);
    // Relaxed: the main game thread builds the list and runs both hooks.
    ROWS.store(rows, Ordering::Relaxed);
    let look = look_now();
    if look == 0 {
        return;
    }
    let g = mem::r32(low32(ctx.gpr[30]).wrapping_sub(0x7FD8)); // the player record
    if g == 0 || mem::r32(g + 0x5F0) != 0 {
        return; // a skin is worn: it shows, and the list marks it
    }
    let sel = f64::from(rows + look.cast_unsigned() - 1);
    let sp = low32(ctx.gpr[1]);
    mem::w32(sp + 0x80, 3); // a number
    mem::w64(sp + 0x88, sel.to_bits());
}

/// The armor pictures, Holoflux .. Hyperflux.
const PICTURE: [u32; 4] = [71, 79, 81, 80];

/// After the list's last array: r27 the movie, r30 the menu's pool. The entries sit below the
/// guest stack pointer during the calls, and every register is put back after them.
///
/// # Safety
/// As [`acit_skin_armor_selected`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_skin_armor_rows(ctx: *mut Ctx) {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &mut *ctx };
    let (pool, movie, first) = (
        low32(ctx.gpr[30]),
        low32(ctx.gpr[27]),
        ROWS.load(Ordering::Relaxed),
    );
    if movie == 0 || first > 64 {
        return;
    }
    let a = profile::addrs();
    let saved = Saved::of(ctx);
    let nsp = push_frame(ctx, 0x400);
    let data = nsp + 0x100;

    let table = mem::r32(pool.wrapping_sub(0x7F18));
    let mut name = [0u32; 4];
    for (i, n) in (0u32..).zip(name.iter_mut()) {
        let mut tag = if table != 0 {
            mem::r32(table + 0x320 + (i + 1) * 0x14 + 4)
        } else {
            0
        };
        if tag == 0 {
            tag = 0xBA + i; // "Holoflux Armor" .. "Hyperflux Armor"
        }
        ctx.gpr[1] = u64::from(nsp);
        ctx.gpr[3] = u64::from(tag);
        ctx.gpr[4] = 0;
        ctx.lr = u64::from(a.skin_lr);
        call(ctx, a.f_text);
        let t = low32(ctx.gpr[3]);
        *n = if t != 0 {
            mem::r32(t + 8)
        } else {
            mem::r32(pool.wrapping_sub(0x7F14))
        };
    }
    // skinNames, skinDescs, skinGB, skinUnlocked, skinImages, skinValues
    for (k, var) in (0u32..).zip(a.skin_vars) {
        let arr = data + k * 0x40;
        for (i, nm) in (0u32..).zip(name) {
            let v = arr + i * 16; // GFx value: +0 type, +8 the value
            for o in (0..16).step_by(4) {
                mem::w32(v + o, 0);
            }
            match k {
                0 | 1 => {
                    mem::w32(v, 4); // a string
                    mem::w32(v + 8, nm);
                }
                3 => {
                    mem::w32(v, 2); // true
                    mem::w8(v + 8, 1);
                }
                _ => {
                    let num = match k {
                        4 => f64::from(PICTURE[i as usize]),
                        5 => f64::from(101 + i),
                        _ => 0.0,
                    };
                    mem::w32(v, 3); // a number
                    mem::w64(v + 8, num.to_bits());
                }
            }
        }
        ctx.gpr[1] = u64::from(nsp);
        ctx.gpr[3] = u64::from(movie);
        ctx.gpr[4] = u64::from(mem::r32(pool.wrapping_sub(var)));
        ctx.gpr[5] = u64::from(first);
        ctx.gpr[6] = u64::from(arr);
        ctx.gpr[7] = 4;
        ctx.gpr[8] = 1;
        ctx.lr = u64::from(a.skin_lr);
        call(ctx, a.f_flash_array);
    }
    saved.restore(ctx);
}

/// EquipSkin's value (func_004A27F8): the game then equips it if it is unlocked.
#[unsafe(no_mangle)]
pub extern "C" fn acit_equip_skin(skin: u32) -> u32 {
    if (101..=104).contains(&skin) {
        let look = skin - 100;
        set_armor_look(look.cast_signed());
        log!("[acit] Skins menu: armor look {look}");
        return 0; // "None", always unlocked: with no skin the look shows
    }
    if skin < 8 && look_now() != 0 {
        set_armor_look(0);
        log!("[acit] Skins menu: skin {skin}, armor look off");
    }
    skin
}
