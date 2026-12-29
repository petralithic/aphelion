//! An example code mod: logs every Lua error the game raises and every level change. Built
//! into the game with the engine's `mod-lua-errors` feature; turned on by a mod folder whose
//! mod.json has `"code": "lua_errors"` (`games/acit/examples/mods/lua_errors`).

use aphelion_mod_api::{Host, Mod, Original, Ppu};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// `luaD_throw(lua_State* L, int errcode)` on update 1.20 (0x0050A83C on the USA disc).
const LUAD_THROW: u32 = 0x0050_B0DC;

static HOST: OnceLock<&'static dyn Host> = OnceLock::new();
static ORIGINAL: Original = Original::new();
static ERRORS: AtomicU64 = AtomicU64::new(0);

pub const MOD: Mod = Mod {
    name: "lua_errors",
    init,
};

/// `luaD_throw` never returns to its caller (it unwinds to the Lua error handler), so the line
/// is written before passing it on.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the low word of a 64-bit register"
)]
unsafe extern "C" fn luad_throw(ctx: *mut Ppu) {
    // SAFETY: the game hands a hook its thread's live registers.
    let (l, code) = unsafe { ((*ctx).gpr[3] as u32, (*ctx).gpr[4] as i32) };
    if let Some(host) = HOST.get() {
        let n = ERRORS.fetch_add(1, Ordering::Relaxed) + 1;
        host.log(&format!("Lua error #{n}: code {code}, state 0x{l:08X}"));
    }
    // SAFETY: the registers this hook was handed.
    unsafe { ORIGINAL.call(ctx) }
}

fn init(host: &'static dyn Host) -> Result<(), String> {
    let _ = HOST.set(host);
    host.log(&format!(
        "hello from {} (game {})",
        host.mod_dir().display(),
        host.game_version()
    ));
    host.hook(LUAD_THROW, luad_throw, &ORIGINAL)
        .map_err(|e| format!("luaD_throw: {e:?}"))?;
    host.on_level(Box::new(move |old, new| {
        host.log(&format!("level {old} -> {new}"));
    }));
    Ok(())
}
