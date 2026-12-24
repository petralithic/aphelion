//! Quit Game and Restart Game in the game's own pause menu and main menu (menu_prepare adds the
//! rows; their movies call fscommand("AphQuitGame") and so on), and our pages in its Options
//! ([`crate::option_pages`]).
//!
//! The pause menu's FSCommand dispatcher (func_004A27F8 on the disc, func_004A2DF4 on 1.20) and
//! the main menu's command handler (func_004C9608, 1.20 func_004C9D88: LoadGame, DeleteGame,
//! StartGame, ChangeOption) ask here first; any other command goes on to the game. The quit is
//! confirmed in the Settings menu, which opens on Quit Game: a second press there quits as the
//! window's close button does, Back returns to the game's menu.

use std::io::Write as _;

use super::low32;
use crate::menu::{self, Pick};
use crate::ppu_native::Ctx;

unsafe extern "C" {
    fn rsx_host_ui_confirm_quit();
    fn rsx_host_ui_confirm_restart();
}

/// The text at guest address `ea`, up to 63 bytes; empty for a null address.
fn text(ea: u32) -> String {
    if ea == 0 {
        return String::new();
    }
    let bytes = (0..63).map(|i| super::mem::r8(ea.wrapping_add(i)));
    let bytes: Vec<u8> = bytes.take_while(|&b| b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The command at guest address `ea`, its argument at `arg`: true when it was a row Aphelion
/// added, after asking the host menu to confirm, so the hook skips the game's handler. `menu`
/// names the menu for the log.
pub fn command(ea: u32, arg: u32, menu: &str) -> bool {
    if ea == 0 || u64::from(ea) + menu::MAX_COMMAND as u64 > 1 << 32 {
        return false;
    }
    let mut bytes = [0u8; menu::MAX_COMMAND];
    for (i, b) in (0u32..).zip(bytes.iter_mut()) {
        *b = super::mem::r8(ea + i);
    }
    // Only the names of the two commands our pages use are worth reading the argument for.
    if bytes.starts_with(b"AphSet\0") || bytes.starts_with(b"ChangeOption\0") {
        return crate::option_pages::command(&text(ea), &text(arg));
    }
    let Some(asked) = menu::pick(&bytes) else {
        return false;
    };
    let row = match asked {
        Pick::Quit => "Quit Game",
        Pick::Restart => "Restart Game",
    };
    let _ = writeln!(std::io::stderr(), "[acit] {row} picked {menu}");
    // SAFETY: plain calls into the host menu, which only stores the request atomically.
    unsafe {
        match asked {
            Pick::Quit => rsx_host_ui_confirm_quit(),
            Pick::Restart => rsx_host_ui_confirm_restart(),
        }
    }
    true
}

/// The pause menu's dispatcher, r5 the command. 1 (and r3 = 1, the dispatcher's "handled")
/// when handled.
///
/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_menu_fscommand(ctx: *mut Ctx) -> i32 {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &mut *ctx };
    if !command(low32(ctx.gpr[5]), low32(ctx.gpr[6]), "in the game's menu") {
        return 0;
    }
    ctx.gpr[3] = 1;
    1
}

/// The main menu's handler, r4 the command, nothing returned.
///
/// # Safety
/// As [`aph_menu_fscommand`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_mainmenu_fscommand(ctx: *mut Ctx) -> i32 {
    // SAFETY: as the caller promises.
    let ctx = unsafe { &*ctx };
    i32::from(command(
        low32(ctx.gpr[4]),
        low32(ctx.gpr[5]),
        "on the main menu",
    ))
}
