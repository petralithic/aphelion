//! A Crack in Time's hooks: what the patched lift (rust/acit-lift patch-lift and the 1.20
//! recipe) calls at the places it changes, and the game-specific start-up the boot runs (was
//! games/acit/game/stubs.cpp).
//!
//! The hooks take the calling thread's `ppu_context` as [`Ctx`] and reach guest memory through
//! the runtime's accessors ([`mem`]). The disc (BCUS98124 1.00) and update 1.20 lifts differ in
//! where things are: [`profile`] tells them apart from the lift's own function table and gives
//! each its addresses, so one engine library serves both lifts.

pub mod auto_save;
pub mod bonuses;
pub mod camera;
pub mod cheat_menu;
pub mod clock;
pub mod cutscene;
pub mod disc_fixes;
pub mod front_end;
pub mod levels;
pub mod lua;
pub mod mem;
pub mod menus;
pub mod misc;
pub mod mods;
pub mod movies;
pub mod options;
pub mod photo;
pub mod profile;
pub mod skins;
pub mod skip_part;
pub mod sound;
pub mod start;
pub mod waits;

use std::sync::OnceLock;

use crate::bridge;
use crate::ppu_native::Ctx;

/// A line on stderr, the game's log. A failed write is dropped, never a panic.
macro_rules! log {
    ($($t:tt)*) => {{
        let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("{}\n", format_args!($($t)*)));
    }};
}
pub(crate) use log;

/// A switch read from the environment once, on first use.
pub(crate) fn switch(cell: &OnceLock<bool>, read: impl FnOnce() -> bool) -> bool {
    *cell.get_or_init(read)
}

/// `name` is set and starts with `1`.
pub(crate) fn env_is1(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v.as_encoded_bytes().first() == Some(&b'1'))
}

/// `name` is unset or doesn't start with `0` (a switch that defaults on).
pub(crate) fn env_not0(name: &str) -> bool {
    std::env::var_os(name).is_none_or(|v| v.as_encoded_bytes().first() != Some(&b'0'))
}

/// `name` is set at all.
pub(crate) fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

/// The registers a call into guest code from a hook changes, kept to be put back.
#[derive(Clone)]
pub struct Saved {
    gpr: [u64; 32],
    fpr: [f64; 32],
    vr: [[u8; 16]; 32],
    cr: u32,
    lr: u64,
    ctr: u64,
    xer: u32,
    fpscr: u32,
    vscr: u32,
}

impl Saved {
    pub fn of(ctx: &Ctx) -> Self {
        Self {
            gpr: ctx.gpr,
            fpr: ctx.fpr,
            vr: ctx.vr,
            cr: ctx.cr,
            lr: ctx.lr,
            ctr: ctx.ctr,
            xer: ctx.xer,
            fpscr: ctx.fpscr,
            vscr: ctx.vscr,
        }
    }

    pub fn restore(&self, ctx: &mut Ctx) {
        ctx.gpr = self.gpr;
        ctx.fpr = self.fpr;
        ctx.vr = self.vr;
        ctx.cr = self.cr;
        ctx.lr = self.lr;
        ctx.ctr = self.ctr;
        ctx.xer = self.xer;
        ctx.fpscr = self.fpscr;
        ctx.vscr = self.vscr;
    }

    pub const fn gpr(&self, r: usize) -> u64 {
        self.gpr[r]
    }

    pub const fn lr(&self) -> u64 {
        self.lr
    }
}

/// Calls the lifted function at guest address `addr` on `ctx` as a lifted caller does (the
/// call, then the transfers it left). False when the lift has no function there, which
/// [`profile`] makes the exception: the address is the running lift's own.
pub fn call(ctx: &mut Ctx, addr: u32) -> bool {
    let Some(f) = bridge::lifted(addr) else {
        log!("[acit] no lifted function at 0x{addr:08X}: the hook skips it");
        return false;
    };
    // SAFETY: `ctx` is the calling thread's own context and `f` a function of its lift.
    unsafe { bridge::call_lifted(f, std::ptr::from_mut(ctx)) };
    true
}

unsafe extern "C" {
    fn ps3_indirect_call(ctx: *mut crate::menu_keycaps::PpuContext);
    fn ppu_tramp_drain(ctx: *mut std::ffi::c_void);
}

/// Calls through CTR (a vtable entry, a callback) as a lifted caller does, then the transfers
/// it left.
pub fn call_ctr(ctx: &mut Ctx) {
    let p = std::ptr::from_mut(ctx);
    // SAFETY: `ctx` is the calling thread's own context with CTR and r2 set by the caller.
    unsafe {
        ps3_indirect_call(p.cast());
        ppu_tramp_drain(p.cast());
    }
}

/// Scratch memory below the guest stack pointer for strings and values a call reads, with a
/// new frame under it; [`Scratch::leave`] puts every register back.
pub struct Scratch {
    pub saved: Saved,
    buf: u32,
    used: u32,
}

impl Scratch {
    /// Bytes of scratch; the hooks use at most 0x110 (`acit_front_end_menu`'s names and values).
    const SIZE: u32 = 0x200;

    /// [`Self::SIZE`] bytes of scratch under the stack pointer and a frame 0x400 under it.
    pub fn enter(ctx: &mut Ctx) -> Self {
        let saved = Saved::of(ctx);
        let sp = low32(ctx.gpr[1]);
        let buf = sp.wrapping_sub(Self::SIZE) & !15;
        push_frame(ctx, 0x400);
        Self {
            saved,
            buf,
            used: 0,
        }
    }

    /// A C string in the scratch; returns its address.
    pub fn str(&mut self, s: &str) -> u32 {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        let at = self.alloc(u32::try_from(b.len()).unwrap_or(0));
        mem::put(at, &b);
        at
    }

    /// `n` bytes of scratch, 16-aligned steps; returns their address.
    pub fn alloc(&mut self, n: u32) -> u32 {
        let at = self.buf + self.used;
        self.used = (self.used + n + 15) & !15;
        debug_assert!(self.used <= Self::SIZE, "runs into the caller's frame");
        at
    }

    pub fn leave(&self, ctx: &mut Ctx) {
        self.saved.restore(ctx);
    }
}

/// A new guest stack frame `below` bytes under the current stack pointer, 16-aligned, with
/// its back chain set; returns its address. The space between it and the old pointer is
/// scratch for strings and values the call reads.
pub fn push_frame(ctx: &mut Ctx, below: u32) -> u32 {
    let sp = low32(ctx.gpr[1]);
    let nsp = sp.wrapping_sub(below) & !15;
    mem::w32(nsp, 0);
    mem::w32(nsp + 4, sp);
    ctx.gpr[1] = u64::from(nsp);
    nsp
}

/// The low word of a register, as the guest's 32-bit addresses and values use it.
#[allow(clippy::cast_possible_truncation)]
pub const fn low32(v: u64) -> u32 {
    v as u32
}

/// `%g` as C's printf writes it (six significant digits), for the Lua traces.
pub fn fmt_g(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if !v.is_finite() {
        return if v.is_nan() {
            "nan".into()
        } else if v > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    let e = format!("{v:.5e}");
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: String| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    };
    if (-4..6).contains(&exp) {
        let decimals = usize::try_from(5 - exp).unwrap_or(0);
        trim(format!("{v:.decimals$}"))
    } else {
        let m = trim(mant.to_string());
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{m}e{sign}{:02}", exp.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_g;

    #[test]
    fn fmt_g_is_printfs() {
        // printf("%g") on the same values.
        for (v, s) in [
            (1.0, "1"),
            (0.5, "0.5"),
            (100.0, "100"),
            (123_456.0, "123456"),
            (1_234_567.0, "1.23457e+06"),
            (0.0001, "0.0001"),
            (0.000_012_5, "1.25e-05"),
            (-2.25, "-2.25"),
            (1.234_567_89, "1.23457"),
            (0.0, "0"),
        ] {
            assert_eq!(fmt_g(v), s, "{v}");
        }
    }
}

unsafe extern "C" {
    fn rsx_host_ui_options(o: *mut perihelion_runtime::host_options::HostOptions);
    fn rsx_host_ui_set_armor_look(look: std::ffi::c_int);
}

/// The host menu's current settings.
pub fn host_options() -> perihelion_runtime::host_options::HostOptions {
    let mut o = perihelion_runtime::host_options::HostOptions::default();
    // SAFETY: the menu copies its settings into `o` under its own lock.
    unsafe { rsx_host_ui_options(&raw mut o) };
    o
}

/// Sets the armor look in the host menu (and settings.txt).
pub fn set_armor_look(look: std::ffi::c_int) {
    // SAFETY: a plain call into the host menu.
    unsafe { rsx_host_ui_set_armor_look(look) }
}
