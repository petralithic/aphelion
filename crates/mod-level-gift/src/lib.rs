//! An example code mod that names no address: 500 bolts and full health at every new level, and
//! a line in the log when another weapon is in hand. It works on every platform. Built into the
//! game with the engine's `mod-level-gift` feature; turned on by a mod folder whose mod.json has
//! `"code": "level_gift"` (`games/acit/examples/mods/level_gift`).

use aphelion_mod_api::{Host, Mod, level};

const BOLTS: u32 = 500;

pub const MOD: Mod = Mod {
    name: "level_gift",
    init,
};

#[allow(
    clippy::unnecessary_wraps,
    reason = "what a mod's start looks like: this one can't fail"
)]
fn init(host: &'static dyn Host) -> Result<(), String> {
    host.on_level(Box::new(|_, new| {
        if new != level::LOADING && new != level::MENUS {
            host.add_bolts(BOLTS);
            host.heal();
        }
    }));
    host.on_weapon(Box::new(|_, new| {
        if let Some(w) = host.weapon(new) {
            host.log(&format!(
                "weapon {new}, level {}, {} rounds",
                w.level, w.ammo
            ));
        }
    }));
    Ok(())
}
