//! The code mod API: what a mod sees of the game.
//!
//! A code mod is a Rust crate built into the game through one of the engine's Cargo features
//! (`mod-<name>`), never a library loaded at run time. It exports one [`Mod`] value; the engine
//! lists every mod it was built with and starts the ones the launcher turned on (mod.json
//! `"code": "<name>"`), lowest priority first, once the game is in memory and before its first
//! instruction runs. See docs/MODDING.md.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

/// One 128-bit vector register.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vr(pub [u8; 16]);

/// The guest (PS3 PPU) register file, as the recompiled game holds it.
///
/// Only the game creates these: a hook is handed the calling game thread's own. Arguments are in `gpr[3..=10]` (and
/// `fpr[1..=13]`), the result goes in `gpr[3]` (or `fpr[1]`), `gpr[1]` is the guest stack and
/// `gpr[2]` the TOC. More fields that belong to the game follow: never copy or create one.
#[repr(C)]
#[derive(Debug)]
pub struct Ppu {
    pub gpr: [u64; 32],
    pub fpr: [f64; 32],
    pub vr: [Vr; 32],
    pub cr: u32,
    pub lr: u64,
    pub ctr: u64,
    pub xer: u32,
    pub fpscr: u32,
    pub vscr: u32,
    pub cia: u64,
}

/// A recompiled game function: one guest function, called with its thread's registers.
pub type Func = unsafe extern "C" fn(*mut Ppu);

/// Where a hook keeps what it passes the call on to: the next hook in the chain, or the game's
/// own function. The game fills it before the hook goes live.
pub struct Original(AtomicUsize);

impl Original {
    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicUsize::new(0))
    }

    /// Set by the game when it puts the hook in.
    pub fn set(&self, f: Func) {
        self.0.store(f as usize, Ordering::Release);
    }

    #[must_use]
    pub fn get(&self) -> Option<Func> {
        match self.0.load(Ordering::Acquire) {
            0 => None,
            // SAFETY: only `set` stores a non-zero value, and it stores a `Func`.
            p => Some(unsafe { std::mem::transmute::<usize, Func>(p) }),
        }
    }

    /// Runs the function's normal behaviour on `ctx`.
    ///
    /// # Safety
    /// `ctx` is the registers the hook was handed.
    pub unsafe fn call(&self, ctx: *mut Ppu) {
        if let Some(f) = self.get() {
            // SAFETY: the caller's promise; `f` is the game's or a hook's code.
            unsafe { f(ctx) }
        }
    }
}

impl Default for Original {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a hook was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookError {
    /// No guest function starts at that address.
    NoFunction,
    /// The function has no hook pad in this build (only Windows x86-64 builds have them), or
    /// another mod's hook wraps the one being removed.
    NotHookable,
    /// This function already hooks it.
    AlreadyHooked,
}

/// Level ids that aren't places to play.
pub mod level {
    pub const LOADING: u32 = 0;
    pub const MENUS: u32 = 22;
}

/// A weapon the player owns.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Weapon {
    /// From 1, as the game shows it.
    pub level: u32,
    pub experience: f32,
    pub ammo: f32,
}

/// The game, as one mod sees it. The engine hands each mod its own, for the whole run.
pub trait Host: Sync {
    /// The game's version, e.g. "1.0.0".
    fn game_version(&self) -> &str;
    /// A line in the game's log, after the mod's id.
    fn log(&self, line: &str);
    /// The mod's own folder.
    fn mod_dir(&self) -> &Path;
    /// The mod's id (its folder's name).
    fn mod_id(&self) -> &str;
    /// A game setting: settings.txt, then mod.json "settings" of the enabled mods.
    fn setting(&self, name: &str) -> Option<String>;

    /// Makes every call of the guest function at `guest_addr` call `f` instead. `original`
    /// is filled, before the hook goes live, with what to call for the function's normal
    /// behaviour (the next hook in the chain, or the game's own code).
    ///
    /// Calls the recompiler folded into their caller skip the hook: the functions listed in
    /// the version's `versions/*-mod-hookable.txt` are never folded, so every call is seen. On arm64 builds only those
    /// can be hooked: any other is refused, since its callers may leave registers it doesn't
    /// read out of the context.
    ///
    /// # Errors
    /// [`HookError`] says why the hook wasn't put in.
    fn hook(&self, guest_addr: u32, f: Func, original: &'static Original) -> Result<(), HookError>;
    /// Removes a hook this mod put in. Only the outermost hook of a chain can go.
    ///
    /// # Errors
    /// [`HookError::NoFunction`] if it wasn't there, [`HookError::NotHookable`] if another
    /// mod's hook wraps it.
    fn unhook(&self, guest_addr: u32, f: Func) -> Result<(), HookError>;
    /// The game's own code of a guest function (no hooks). Calling it runs that function on
    /// the registers it is given: save what you need first.
    fn find_function(&self, guest_addr: u32) -> Option<Func>;

    /// Host address of guest address 0. PS3 memory is big-endian: use the `read`/`write`
    /// helpers.
    fn guest_base(&self) -> *mut u8;
    /// Whether `[addr, addr + len)` is mapped memory (touching anything else crashes).
    fn guest_valid(&self, addr: u32, len: u32) -> bool;

    /// Calls `cb(frame)` once per frame, on the game's main thread at its frame end. Read and
    /// write memory there; don't call game functions.
    fn on_frame(&self, cb: Box<dyn Fn(u32) + Send + Sync>);
    /// Calls `cb(old, new)` (at a frame end) when the current level changes. Level ids are the
    /// game's own: 0 loading, 22 the menus.
    fn on_level(&self, cb: Box<dyn Fn(u32, u32) + Send + Sync>);
    /// The current level.
    fn current_level(&self) -> u32;

    /// The id of the weapon in the player's hand; `None` outside a level.
    fn weapon_in_hand(&self) -> Option<u32>;
    /// Weapon `id`, if the player owns it; `None` outside a level.
    fn weapon(&self, id: u32) -> Option<Weapon>;
    /// Calls `cb(old, new)` (at a frame end) when another weapon is in the player's hand. The wrench or
    /// empty hands in between are left out: `old` is the last weapon.
    fn on_weapon(&self, cb: Box<dyn Fn(u32, u32) + Send + Sync>);
    /// Gives the player bolts, the game's own way: the counter shows it. Can be called from
    /// anywhere; it's done when the game is next between two frames of a level.
    fn add_bolts(&self, n: u32);
    /// Gives the player full health. When, as for [`add_bolts`](Self::add_bolts).
    fn heal(&self);
}

impl dyn Host {
    fn at(&self, addr: u32) -> *mut u8 {
        self.guest_base().wrapping_add(addr as usize)
    }

    /// A big-endian `N`-byte value at `addr`.
    ///
    /// # Safety
    /// `[addr, addr + N)` must be mapped ([`Host::guest_valid`], or an address the game gave).
    #[must_use]
    pub unsafe fn read<const N: usize>(&self, addr: u32) -> [u8; N] {
        // SAFETY: the caller's promise; guest memory has no alignment.
        unsafe { self.at(addr).cast::<[u8; N]>().read_unaligned() }
    }

    /// # Safety
    /// As [`read`](Self::read).
    #[must_use]
    pub unsafe fn read8(&self, addr: u32) -> u8 {
        // SAFETY: the caller's promise.
        unsafe { self.read::<1>(addr)[0] }
    }

    /// # Safety
    /// As [`read`](Self::read).
    #[must_use]
    pub unsafe fn read16(&self, addr: u32) -> u16 {
        // SAFETY: the caller's promise.
        u16::from_be_bytes(unsafe { self.read(addr) })
    }

    /// # Safety
    /// As [`read`](Self::read).
    #[must_use]
    pub unsafe fn read32(&self, addr: u32) -> u32 {
        // SAFETY: the caller's promise.
        u32::from_be_bytes(unsafe { self.read(addr) })
    }

    /// # Safety
    /// As [`read`](Self::read).
    #[must_use]
    pub unsafe fn read_f32(&self, addr: u32) -> f32 {
        // SAFETY: the caller's promise.
        f32::from_bits(unsafe { self.read32(addr) })
    }

    /// Writes `bytes` at `addr` as they are (big-endian is the caller's).
    ///
    /// # Safety
    /// As [`read`](Self::read), and the game must not need the old value.
    pub unsafe fn write<const N: usize>(&self, addr: u32, bytes: [u8; N]) {
        // SAFETY: the caller's promise.
        unsafe { self.at(addr).cast::<[u8; N]>().write_unaligned(bytes) }
    }

    /// # Safety
    /// As [`write`](Self::write).
    pub unsafe fn write8(&self, addr: u32, v: u8) {
        // SAFETY: the caller's promise.
        unsafe { self.write(addr, [v]) }
    }

    /// # Safety
    /// As [`write`](Self::write).
    pub unsafe fn write16(&self, addr: u32, v: u16) {
        // SAFETY: the caller's promise.
        unsafe { self.write(addr, v.to_be_bytes()) }
    }

    /// # Safety
    /// As [`write`](Self::write).
    pub unsafe fn write32(&self, addr: u32, v: u32) {
        // SAFETY: the caller's promise.
        unsafe { self.write(addr, v.to_be_bytes()) }
    }

    /// # Safety
    /// As [`write`](Self::write).
    pub unsafe fn write_f32(&self, addr: u32, v: f32) {
        // SAFETY: the caller's promise.
        unsafe { self.write32(addr, v.to_bits()) }
    }
}

/// A mod built into the game.
pub struct Mod {
    /// The name mod.json's `"code"` uses for it.
    pub name: &'static str,
    /// Runs once on the main thread before the game's first instruction. `Err` takes the mod
    /// out again (its hooks and callbacks first) and the game goes on.
    pub init: fn(&'static dyn Host) -> Result<(), String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    // The game's ppu_context (perihelion ppu_recomp.h) starts like this.
    #[test]
    fn layout() {
        assert_eq!(offset_of!(Ppu, fpr), 256);
        assert_eq!(offset_of!(Ppu, vr), 512);
        assert_eq!(offset_of!(Ppu, cr), 1024);
        assert_eq!(offset_of!(Ppu, lr), 1032);
        assert_eq!(offset_of!(Ppu, ctr), 1040);
        assert_eq!(offset_of!(Ppu, vscr), 1056);
        assert_eq!(offset_of!(Ppu, cia), 1064);
    }
}
