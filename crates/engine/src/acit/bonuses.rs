//! The game's owner bonuses (patch-lift #19; APH_BONUSES=0 leaves the game's own answers).
//!
//! On a PS3 the "NP DRM" thread (func_0029AFCC) looks for the pre-order licences and the other
//! two games installed and keeps the answers as bytes at 0x00E20D98; func_0029B1D8 then grants
//! each once per save ("granted" bytes at player +0xE0BC..+0xE0C1):
//! - +0 Discovery pack (the Insomniac Museum on the map): never set, the museum stays behind the
//!   40 Zoni and the Vorselon fight.
//! - +1 Power pack: more health (player +0x584 += `[[pool-0x7FBC]+4]`), the CryoMine Glove and
//!   the starting outfit's variant (+0xE0C9). Its own toggle, APH_POWER_PACK (default on). Off:
//!   not granted, and a save that has it loses the health and the outfit as it loads, and gets
//!   them back when it's turned on again (the outfit byte is set only with the grant, so it
//!   says whether the health is in). The glove stays.
//! - +2 Bolt pack: 5,000 bolts, the Bolt Magnetizer and the Box Basher.
//! - +3 Space pack: the Aphelion's hot rod skin and 5,000 bolts.
//! - +4 Tools of Destruction: a discount on five weapons at the vendor. Its own toggle,
//!   APH_TOD_DISCOUNT (default on). The discount reads the save's granted byte (+0xE0C0), so
//!   [`acit_bonus_grant`] sets or clears it in each save as it loads.
//! - +5 Quest for Booty: the Captain Ratchet skin.
//!
//! No drive here holds those, so the answer is yes for +1..+5. The models, art and text are on
//! the disc.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::{env_not0, log, mem, switch};

fn bonuses_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    switch(&ON, || env_not0("APH_BONUSES"))
}
fn tod_discount_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    switch(&ON, || env_not0("APH_TOD_DISCOUNT"))
}
fn power_pack_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    switch(&ON, || env_not0("APH_POWER_PACK"))
}

const fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

/// The ownership bytes, as the NP DRM thread leaves them.
#[unsafe(no_mangle)]
pub extern "C" fn acit_bonus_owned(flags: u32) {
    if flags == 0 || flags >= 0x4000_0000 {
        return;
    }
    let (bonuses, tod, power) = (bonuses_on(), tod_discount_on(), power_pack_on());
    if bonuses {
        for k in [2, 3, 5] {
            mem::set_byte(flags + k, 1);
        }
    }
    mem::set_byte(flags + 1, u8::from(power));
    mem::set_byte(flags + 4, u8::from(tod));
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        log!(
            "[acit] owner bonuses {} (Bolt and Space packs, Quest for Booty, Bancho Ratchet; not the Discovery pack's museum; APH_BONUSES); Power pack {} (APH_POWER_PACK); Tools of Destruction discount {} (APH_TOD_DISCOUNT)",
            on_off(bonuses),
            on_off(power),
            on_off(tod)
        );
    }
}

/// At the end of that grant, in the save just loaded: the ToD discount's byte and the Power
/// pack's health and outfit follow their toggles, and skin 4, Bancho Ratchet (the Koro Koro
/// contest skin, hidden until a code entry unlocks it), is unlocked.
#[unsafe(no_mangle)]
pub extern "C" fn acit_bonus_grant(player: u32, pool: u32) {
    if player == 0 || player >= 0x4000_0000 {
        return;
    }
    let granted = player + 0x10000 - 0x1F44; // +0xE0BC
    mem::set_byte(granted + 4, u8::from(tod_discount_on()));
    // Power pack: granted (+0xE0BD) and its outfit (+0xE0C9) in = health in.
    let outfit = player + 0x10000 - 0x1F37;
    let tab = if pool != 0 && pool < 0x4000_0000 {
        mem::r32(pool - 0x7FBC)
    } else {
        0
    };
    let bonus = if tab != 0 && tab < 0x4000_0000 {
        mem::r32(tab + 4)
    } else {
        0
    };
    let on = power_pack_on();
    if mem::byte(granted + 1) != 0 && bonus != 0 && bonus < 1000 {
        let health = player + 0x584;
        if !on && mem::byte(outfit) != 0 {
            mem::w32(health, mem::r32(health).wrapping_sub(bonus));
            mem::set_byte(outfit, 0);
            log!(
                "[acit] Power pack off: health bonus ({bonus}) and outfit taken back from this save"
            );
        } else if on && mem::byte(outfit) == 0 {
            mem::w32(health, mem::r32(health).wrapping_add(bonus));
            mem::set_byte(outfit, 1);
            log!("[acit] Power pack on again: health bonus ({bonus}) and outfit back in this save");
        }
    }
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) < 20 {
        log!(
            "[acit] save bonuses: ToD discount {}, Power pack {}, packs granted {}{}{}{}, QFB {}, health {}, bolts {}",
            on_off(tod_discount_on()),
            on_off(power_pack_on()),
            mem::byte(granted),
            mem::byte(granted + 1),
            mem::byte(granted + 2),
            mem::byte(granted + 3),
            mem::byte(granted + 5),
            mem::r32(player + 0x584),
            mem::r32(player + 0x588)
        );
    }
    let bancho = player + 0x5D0 + 4 * 4;
    if bonuses_on() && mem::r32(bancho) == 0 {
        mem::w32(bancho, 1);
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            log!("[acit] Bancho Ratchet skin unlocked");
        }
    }
}
