//! Keyboard keycaps and pad button names in the menus (was games/acit/game/menu_keycaps.h).
//!
//! Two lifted menu functions call [`acit_publish_menu_keyboard`] before their movie's normal
//! frame update, outside Scaleform's ActionScript callbacks (patch-lift step 23, the 1.20
//! recipe's rows for 004C76D0 and 004AE1C8). Only while a prepared menu archive is in use
//! ([`crate::menu_archive`]): the original movies have no ActionScript that reads these fields.
//! Each call sets `_root.__rccit_<button>` to the label to draw and `_root.__rccit_mode` to
//! "keyboard" (drawn keycaps) or "controller" (the movies' own PS3 pictures), through the
//! movie's own SetVariable procedure.
//!
//! The keyboard or controller decision is cellPad's `keyboard_prompts`. An
//! Xbox-style, Switch or remapped PlayStation pad (`g_aph_pad_family`) gets its own button
//! names in the same keycaps, as the HUD and font glyphs get its pictures.

use perihelion_runtime::libs::input::pad;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// A continuation the lifted code leaves in the context (a tail call through the trampoline).
pub type Tramp = unsafe extern "C" fn(*mut PpuContext);

/// The lifted code's `ppu_context` (Perihelion `runtime/ppu/ppu_context.h`). An interim copy
/// until the runtime's own Rust context type lands; the offsets are checked below.
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct PpuContext {
    pub gpr: [u64; 32],
    pub fpr: [f64; 32],
    pub vr: [[u8; 16]; 32],
    pub cr: u32,
    pub lr: u64,
    pub ctr: u64,
    pub xer: u32,
    pub fpscr: u32,
    pub vscr: u32,
    pub cia: u64,
    pub thread_id: u64,
    pub tramp: Option<Tramp>,
    resv_pad0: [u8; 120],
    pub reserve_addr: u64,
    pub reserve_value: u64,
    pub reserve_valid: i32,
    pub vrsave: u32,
    resv_pad1: [u8; 128],
}

const _: () = {
    use std::mem::offset_of;
    assert!(offset_of!(PpuContext, fpr) == 256);
    assert!(offset_of!(PpuContext, vr) == 512);
    assert!(offset_of!(PpuContext, cr) == 1024);
    assert!(offset_of!(PpuContext, lr) == 1032);
    assert!(offset_of!(PpuContext, ctr) == 1040);
    assert!(offset_of!(PpuContext, xer) == 1048);
    assert!(offset_of!(PpuContext, vscr) == 1056);
    assert!(offset_of!(PpuContext, cia) == 1064);
    assert!(offset_of!(PpuContext, thread_id) == 1072);
    assert!(offset_of!(PpuContext, tramp) == 1080);
    assert!(offset_of!(PpuContext, reserve_addr) == 1208);
    assert!(offset_of!(PpuContext, reserve_valid) == 1224);
    assert!(offset_of!(PpuContext, vrsave) == 1228);
    assert!(size_of::<PpuContext>() == 1360);
};

unsafe extern "C" {
    static vm_base: *mut u8;
    fn vm_write32(a: u64, v: u32);
    /// The runtime: calls the guest function at `ctx.ctr`.
    fn ps3_indirect_call(ctx: *mut PpuContext);
}

/// A big-endian guest word, read so an unmapped page is `None` instead of a crash.
fn word(address: u32) -> Option<u32> {
    let mut raw = 0u32;
    // SAFETY: a checked read through the host kernel into a local.
    unsafe { perihelion_runtime::vm::vm_stack_read(address, &raw mut raw) }
        .then(|| u32::from_be(raw))
}

/// At most 15 bytes, as the movies' 16-byte label fields hold.
fn cap(mut s: String) -> String {
    let mut n = s.len().min(15);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
    s
}

/// The keycap for a keyboard binding's first key: short names for the long ones, the key
/// upper-cased otherwise. `value` is the binding (`APH_BIND_<name>`), comma-separated keys.
pub fn key_label(value: &str) -> String {
    const ALIASES: [(&str, &str); 13] = [
        ("Mouse1", "LMB"),
        ("Mouse2", "MMB"),
        ("Mouse3", "RMB"),
        ("Mouse4", "M4"),
        ("Mouse5", "M5"),
        ("Space", "SPC"),
        ("Return", "ENT"),
        ("Escape", "ESC"),
        ("Tab", "TAB"),
        ("Left Ctrl", "CTRL"),
        ("Right Ctrl", "CTRL"),
        ("Left Shift", "SHIFT"),
        ("Right Shift", "RSHFT"),
    ];
    // The comma key: "Comma", or (settings saved before that) "," on its own as the first
    // entry, since "," also separates the entries.
    let comma = |rest: &str| rest.is_empty() || rest.starts_with(',');
    if value.strip_prefix("Comma").is_some_and(comma) || value.strip_prefix(',').is_some_and(comma)
    {
        return ",".into();
    }
    let first = value.split(',').next().unwrap_or("");
    if let Some((_, label)) = ALIASES.iter().find(|(name, _)| *name == first) {
        return (*label).into();
    }
    cap(first.to_ascii_uppercase())
}

fn binding_label(binding: &str, fallback: &str) -> String {
    let value = std::env::var(format!("APH_BIND_{binding}"))
        .ok()
        .filter(|v| !v.is_empty());
    key_label(value.as_deref().unwrap_or(fallback))
}

/// The pad's name for what presses the game's button `btn` now (the names the prompts draw
/// when a family has no picture); empty while the pad's buttons aren't read yet, which leaves
/// the game's picture. Sticks have no bit.
fn pad_label(btn: u32, family: i32, right_stick: bool) -> String {
    if btn == 0 {
        return if right_stick { "RS" } else { "LS" }.into();
    }
    let input = u16::try_from(btn).map_or(-1, pad::input_for);
    if input == -2 {
        return String::new();
    }
    crate::pad_names::input_name(family, input)
        .unwrap_or("NONE")
        .into()
}

/// Sets the movie variable `name` to the string `text` through the movie's SetVariable
/// procedure (`procedure`, `toc`), in a frame below the caller's stack; the context comes back
/// as it was. True when the movie accepted it.
///
/// # Safety
/// `ctx` is the calling lifted function's live context; `movie`, `procedure` and `toc` are
/// the movie's, read from guest memory.
unsafe fn set_string(
    ctx: &mut PpuContext,
    movie: u32,
    procedure: u32,
    toc: u32,
    name: &str,
    text: &str,
) -> bool {
    let saved = *ctx;
    let sp = saved.gpr[1] as u32;
    let frame = sp.wrapping_sub(0x800) & !15;
    let (path, value, string) = (frame + 0x100, frame + 0x180, frame + 0x1c0);
    assert!(name.len() < 0x80 && text.len() <= crate::option_pages::LONGEST);
    // SAFETY: the frame is 2 KiB below the guest stack pointer, inside the thread's stack;
    // the name fits its 0x80 bytes with the NUL and the text the rest of the frame.
    unsafe {
        let base = std::ptr::read_volatile(&raw const vm_base);
        for (at, s) in [(path, name), (string, text)] {
            let dst = base.add(at as usize);
            std::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
            *dst.add(s.len()) = 0;
        }
        for i in (0..0x18).step_by(4) {
            vm_write32(u64::from(value + i), 0);
        }
        // The GFxValue string layout the front-end card hook uses.
        vm_write32(u64::from(value), 4);
        vm_write32(u64::from(value + 8), string);
        vm_write32(u64::from(frame), 0);
        vm_write32(u64::from(frame + 4), sp);
    }
    ctx.gpr[1] = u64::from(frame);
    ctx.gpr[2] = u64::from(toc);
    ctx.gpr[3] = u64::from(movie);
    ctx.gpr[4] = u64::from(path);
    ctx.gpr[5] = u64::from(value);
    // Sticky assignment, as in the front-end card hook.
    ctx.gpr[6] = 1;
    ctx.ctr = u64::from(procedure);
    ctx.lr = saved.lr;
    ctx.tramp = None;
    // SAFETY: a guest call on the caller's context; its continuations run here, before the
    // context is restored.
    unsafe {
        ps3_indirect_call(ctx);
        while let Some(next) = ctx.tramp.take() {
            next(ctx);
        }
    }
    let accepted = ctx.gpr[3] as u8 != 0;
    *ctx = saved;
    accepted
}

/// The movie variables, the keyboard binding each shows (with cellPad.c's default key) and the
/// game's `CELL_PAD_CTRL_*` bit for a pad's names.
const BINDINGS: [(&str, &str, &str, u32); 14] = [
    ("cross", "CROSS", "Space", 1 << 14),
    ("circle", "CIRCLE", "E", 1 << 13),
    ("square", "SQUARE", "F", 1 << 15),
    ("triangle", "TRIANGLE", "Q", 1 << 12),
    ("select", "SELECT", "Tab", 1 << 0),
    ("start", "START", "Escape", 1 << 3),
    ("l1", "L1", "Left Ctrl", 1 << 10),
    // cellPad.c's defaults: right click is L2 (PR #34).
    ("l2", "L2", "Mouse3", 1 << 8),
    ("r1", "R1", "Mouse1", 1 << 11),
    ("r2", "R2", "Right Shift", 1 << 9),
    ("l3", "L3", "Left Shift", 1 << 1),
    ("r3", "R3", "Mouse2", 1 << 2),
    ("lstick", "LS_UP", "WASD", 0),
    ("rstick", "RS_UP", "IJKL", 0),
];

/// `void acit_publish_menu_keyboard(ppu_context*, uint32_t movie_offset = 4)`: publishes the
/// labels to the movie at `*(r3 + movie_offset)`.
///
/// # Safety
/// `ctx` is the calling lifted function's live context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_publish_menu_keyboard(ctx: *mut PpuContext, movie_offset: u32) {
    static REPORTS: AtomicU32 = AtomicU32::new(0);
    static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static SEEN: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];

    if crate::menu_archive::ffi::acit_menu_archive_active() == 0 {
        return;
    }
    // SAFETY: the caller's context.
    let Some(ctx) = (unsafe { ctx.as_mut() }) else {
        return;
    };
    let owner = ctx.gpr[3] as u32;
    let Some(movie) = owner
        .checked_add(movie_offset)
        .filter(|_| owner != 0)
        .and_then(word)
        .filter(|&m| m != 0)
    else {
        return;
    };
    let report = REPORTS.fetch_add(1, Ordering::Relaxed) == 0;
    let (mut table, mut descriptor, mut procedure, mut toc) = (0, 0, 0, 0);
    let receiver = (|| {
        table = word(movie)?;
        descriptor = word(table.checked_add(0x30)?)?;
        procedure = word(descriptor)?;
        toc = word(descriptor.checked_add(4)?)?;
        Some(())
    })();
    if receiver.is_none() {
        if report {
            eprintln!(
                "[menu-keycaps] frame movie={movie:08X} table={table:08X} descriptor={descriptor:08X} procedure={procedure:08X}: receiver read failed"
            );
        }
        return;
    }
    let swap =
        std::env::var_os("APH_PROMPT_SWAP").is_none_or(|v| !v.as_encoded_bytes().starts_with(b"0"));
    let kb = swap && pad::keyboard_prompts();
    let family = if swap && !kb { pad::family() } else { 0 };
    let ps = swap && !kb && family == 0;
    let layout = if ps { pad::layout() } else { 0 };
    let shoulders = i32::from(ps && pad::shoulder_swap());
    // A PlayStation pad with Fire on R2 or bumpers and triggers swapped: keycaps only for the
    // shoulder buttons that moved, every other button keeps its native PS3 picture.
    let ps_swapped = ps && (layout != 0 || shoulders != 0);
    // "keyboard" is the movies' name for drawn keycaps (menu_keycaps.as): keys, a
    // non-PlayStation or remapped pad's names, or a PlayStation pad's moved shoulder buttons.
    let keyboard = kb || family != 0 || ps_swapped;

    let mut accepted = true;
    let mut mask = 0u32;
    let mut name = String::with_capacity(32);
    for (index, &(field, binding, fallback, btn)) in BINDINGS.iter().enumerate() {
        let label = if family != 0 {
            pad_label(btn, family, field == "rstick")
        } else if ps_swapped {
            let cfg = crate::prompt_map::SwapConfig {
                fire_on_r2: layout != 0,
                swap_shoulders: shoulders != 0,
            };
            if field == "start" {
                "START".into()
            } else {
                crate::prompt_map::Shoulder::from_bit(btn)
                    .and_then(|game| crate::prompt_map::ps_menu_label(game, cfg))
                    .unwrap_or_default()
                    .into()
            }
        } else {
            binding_label(binding, fallback)
        };
        name.clear();
        let _ = write!(name, "_root.__rccit_{field}");
        // SAFETY: the caller's context and the movie's receiver, read above.
        let ok = unsafe { set_string(ctx, movie, procedure, toc, &name, &cap(label)) };
        mask |= u32::from(ok) << index;
        accepted &= ok;
    }
    let mode = if accepted && keyboard {
        "keyboard"
    } else {
        "controller"
    };
    // SAFETY: as above.
    let mode_accepted =
        unsafe { set_string(ctx, movie, procedure, toc, "_root.__rccit_mode", mode) };
    crate::option_pages::publish(movie, |name, value| {
        // SAFETY: as above.
        unsafe { set_string(ctx, movie, procedure, toc, name, value) }
    });
    if report {
        eprintln!(
            "[menu-keycaps] frame movie={movie:08X} table={table:08X} descriptor={descriptor:08X} procedure={procedure:08X} toc={toc:08X} keyboard={} pad-family={family} fields={mask:04X} mode-accepted={}",
            i32::from(kb),
            i32::from(mode_accepted)
        );
    }
    // APH_PROMPT_CHECK=1 (tests): a line for each menu movie and each change of mode, so a
    // headless run can tell every menu it opened got the keys.
    if !*CHECK.get_or_init(|| {
        std::env::var_os("APH_PROMPT_CHECK").is_some_and(|v| v.as_encoded_bytes().starts_with(b"1"))
    }) {
        return;
    }
    let now = u64::from(movie) << 32
        | u64::from(mask) << 2
        | u64::from(mode_accepted) << 1
        | u64::from(accepted && keyboard);
    // This movie's last state, or a free slot.
    let slot = SEEN.iter().find(|s| {
        let v = s.load(Ordering::Relaxed);
        v >> 32 == u64::from(movie) || v == 0
    });
    if slot.is_none_or(|s| s.swap(now, Ordering::Relaxed) != now) {
        eprintln!(
            "[menu-check] movie={movie:08X} mode={mode} fields={mask:04X}/{:04X} mode-accepted={}",
            (1u32 << BINDINGS.len()) - 1,
            i32::from(mode_accepted)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_get_short_upper_case_labels() {
        assert_eq!(key_label("Space"), "SPC");
        assert_eq!(key_label("Mouse3,K"), "RMB");
        assert_eq!(key_label("Right Shift"), "RSHFT");
        assert_eq!(key_label("e"), "E");
        assert_eq!(key_label("Keypad Enter,Q"), "KEYPAD ENTER");
        assert_eq!(key_label("abcdefghijklmnopqrstuvwxyz"), "ABCDEFGHIJKLMNO");
        assert_eq!(key_label("Spaces"), "SPACES");
    }

    #[test]
    fn the_comma_key_reads_back_either_way() {
        assert_eq!(key_label("Comma"), ",");
        assert_eq!(key_label("Comma,A"), ",");
        assert_eq!(key_label(","), ",");
        assert_eq!(key_label(",,A"), ",");
        assert_eq!(key_label("Commas"), "COMMAS");
        assert_eq!(key_label(",A"), "");
    }
}
