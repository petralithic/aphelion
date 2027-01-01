//! Code mods: the mods built into this game (the engine's `mod-*` features) that the launcher
//! turned on, started before the game's first instruction, and the hooks they put on
//! recompiled game functions. The API is the `aphelion-mod-api` crate; docs/MODDING.md says how
//! to write one.
//!
//! The launcher lists them in `APH_CODE_MODS`, highest priority first, as `id|name|dir` (the
//! mod's folder id, mod.json's `"code"`, its folder), `;`-separated. `APH_CODE_MODS_OFF=1`,
//! the launcher's safe mode, starts none.
//!
//! Hooks. On Windows x86-64 every lifted function is built with
//! `-fpatchable-function-entry=16,14` (game/CMakeLists.txt): 14 bytes of nop before its entry
//! and a 2-byte nop at it, 16-aligned from the first pad byte. A hook turns them into
//!
//! ```text
//!     pad+0   dq   target            (8-aligned: retargeted by one atomic store)
//!     pad+8   jmp  [rip-14]          (FF 25 F2 FF FF FF)
//!     entry   jmp  short pad+8       (EB F8)
//! ```
//!
//! and the code after the entry's 2 bytes is the game's own function, which the innermost hook
//! calls as its original. The newest hook is the target, handed the previous one as its
//! original. Other builds have no pads, so nothing there is hookable.

use super::{lua, mem, profile};
use crate::ppu_native::Ctx;
use aphelion_mod_api::{Func, HookError, Host, Mod, Original, Weapon, level};
use guest_addr::Version;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Every mod this build has.
const BUILT_IN: &[Mod] = &[
    #[cfg(feature = "mod-lua-errors")]
    aphelion_mod_lua_errors::MOD,
    #[cfg(feature = "mod-level-gift")]
    aphelion_mod_level_gift::MOD,
];

/// Whether this build's lifted code keeps guest registers in locals (Perihelion's
/// `ppu::locals`, arm64 builds). A caller then leaves in the context only the registers the
/// function it calls reads, so a hook on it could see an old value in any other.
const REGISTER_LOCALS: bool = cfg!(target_arch = "aarch64");

/// The functions whose callers always leave every register in the context: the lift takes the
/// same list, one for each version of the game.
const fn hookable(v: Version) -> &'static str {
    match v {
        Version::Usa100 => {
            include_str!("../../../../games/acit/versions/BCUS98124-1.00-mod-hookable.txt")
        }
        Version::Usa120 => {
            include_str!("../../../../games/acit/versions/BCUS98124-1.20-mod-hookable.txt")
        }
        Version::Eu100 => {
            include_str!("../../../../games/acit/versions/BCES00511-1.00-mod-hookable.txt")
        }
    }
}

fn listed(v: Version, addr: u32) -> bool {
    hookable(v)
        .lines()
        .filter_map(|l| l.split_once(' '))
        .any(|(a, _)| a.len() == 8 && u32::from_str_radix(a, 16) == Ok(addr))
}

type FrameCb = Arc<dyn Fn(u32) + Send + Sync>;
/// Told the old and the new: a level, a weapon.
type ChangeCb = Arc<dyn Fn(u32, u32) + Send + Sync>;

/// What a mod asked of the game, for [`tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    Bolts(u32),
    Heal,
}

impl Ask {
    fn script(self) -> String {
        match self {
            // More than anyone can hold, and still exact in a Lua number.
            Self::Bolts(n) => format!("hero_add_bolts(get_hero(), {})", n.min(9_999_999)),
            Self::Heal => "hero_heal(get_hero())".into(),
        }
    }
}

struct Hook {
    owner: usize,
    f: Func,
}

/// One hooked function: its entry and its hooks, innermost first.
struct Site {
    entry: usize,
    chain: Vec<Hook>,
}

#[derive(Default)]
struct State {
    /// Started mods' ids, load order (lowest priority first).
    mods: Vec<String>,
    sites: HashMap<u32, Site>,
    frame: Vec<(usize, FrameCb)>,
    level: Vec<(usize, ChangeCb)>,
    weapon: Vec<(usize, ChangeCb)>,
    asks: Vec<(usize, Ask)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static FRAME: AtomicU32 = AtomicU32::new(0);
static LEVEL: AtomicU32 = AtomicU32::new(u32::MAX);
/// The weapon in hand a frame ago, `u32::MAX` outside a level.
static WEAPON: AtomicU32 = AtomicU32::new(u32::MAX);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(g.get_or_insert_with(State::default))
}

fn glog(line: &str) {
    eprintln!("[mods] {line}");
}

/// One started mod, as it sees the game.
struct ModHost {
    index: usize,
    id: String,
    dir: PathBuf,
    version: String,
}

impl Host for ModHost {
    fn game_version(&self) -> &str {
        &self.version
    }

    fn log(&self, line: &str) {
        eprintln!("[mod {}] {}", self.id, line.trim_end_matches(['\r', '\n']));
    }

    fn mod_dir(&self) -> &Path {
        &self.dir
    }

    fn mod_id(&self) -> &str {
        &self.id
    }

    fn setting(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn hook(&self, addr: u32, f: Func, original: &'static Original) -> Result<(), HookError> {
        let entry = crate::bridge::lifted(addr).ok_or(HookError::NoFunction)? as usize;
        with(|s| {
            let site = match s.sites.entry(addr) {
                std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                std::collections::hash_map::Entry::Vacant(v) => {
                    if REGISTER_LOCALS && !listed(super::profile::addrs().version, addr) {
                        glog(&format!(
                            "{}: refused to hook 0x{addr:08X}: it is not listed in \
                             versions/{}-mod-hookable.txt, so its callers may leave old register \
                             values for a hook to read. Add {addr:08X} there and rebuild.",
                            self.id,
                            super::profile::addrs().version.profile()
                        ));
                        return Err(HookError::NotHookable);
                    }
                    if !patch::has_pad(entry) {
                        glog(&format!(
                            "{}: 0x{addr:08X} has no hook pad -- not hookable in this build",
                            self.id
                        ));
                        return Err(HookError::NotHookable);
                    }
                    v.insert(Site {
                        entry,
                        chain: Vec::new(),
                    })
                }
            };
            if site.chain.iter().any(|h| h.f as usize == f as usize) {
                return Err(HookError::AlreadyHooked);
            }
            let prev = site
                .chain
                .last()
                .map_or_else(|| patch::body(entry), |h| h.f);
            // Before the site goes live: the hook may run at once.
            original.set(prev);
            site.chain.push(Hook {
                owner: self.index,
                f,
            });
            patch::write(entry, Some(f));
            glog(&format!(
                "{} hooks 0x{addr:08X}{}",
                self.id,
                if site.chain.len() > 1 {
                    " (chained)"
                } else {
                    ""
                }
            ));
            Ok(())
        })
    }

    fn unhook(&self, addr: u32, f: Func) -> Result<(), HookError> {
        with(|s| unhook(s, self.index, &self.id, addr, f))
    }

    fn find_function(&self, addr: u32) -> Option<Func> {
        let entry = crate::bridge::lifted(addr)? as usize;
        Some(if patch::has_pad(entry) || patch::is_ours(entry) {
            patch::body(entry)
        } else {
            // SAFETY: a lifted function's own address.
            unsafe { std::mem::transmute::<usize, Func>(entry) }
        })
    }

    fn guest_base(&self) -> *mut u8 {
        super::mem::arena()
    }

    fn guest_valid(&self, addr: u32, len: u32) -> bool {
        patch::mapped(super::mem::arena(), addr, len)
    }

    fn on_frame(&self, cb: Box<dyn Fn(u32) + Send + Sync>) {
        with(|s| s.frame.push((self.index, Arc::from(cb))));
    }

    fn on_level(&self, cb: Box<dyn Fn(u32, u32) + Send + Sync>) {
        with(|s| s.level.push((self.index, Arc::from(cb))));
    }

    fn current_level(&self) -> u32 {
        crate::discord::current_level()
    }

    fn weapon_in_hand(&self) -> Option<u32> {
        in_hand(self.current_level())
    }

    fn weapon(&self, id: u32) -> Option<Weapon> {
        if !in_level(self.current_level()) || id >= WEAPONS {
            return None;
        }
        let e = profile::addrs().player + 0x10 + id * 0x18;
        (mem::byte(e + 0x15) != 0 && mem::r32(e) == id).then(|| Weapon {
            level: u32::from(mem::byte(e + 0x16)) + 1,
            experience: mem::rf(e + 4),
            ammo: mem::rf(e + 8),
        })
    }

    fn on_weapon(&self, cb: Box<dyn Fn(u32, u32) + Send + Sync>) {
        with(|s| s.weapon.push((self.index, Arc::from(cb))));
    }

    fn add_bolts(&self, n: u32) {
        with(|s| s.asks.push((self.index, Ask::Bolts(n))));
    }

    fn heal(&self) {
        with(|s| s.asks.push((self.index, Ask::Heal)));
    }
}

/// The player record's inventory has this many entries (see `cheat_menu`).
const WEAPONS: u32 = 0x17;

const fn in_level(lv: u32) -> bool {
    lv != level::LOADING && lv != level::MENUS
}

fn in_hand(lv: u32) -> Option<u32> {
    let id = in_level(lv).then(|| mem::r32(profile::addrs().weapon_id))?;
    (id < WEAPONS).then_some(id)
}

/// The main game thread at its per-frame wait: what the mods asked for, by the game's own
/// scripts. Between levels it waits for the next one's.
pub fn tick(ctx: &mut Ctx) {
    let Some(l) = lua::level_state() else { return };
    let asks = {
        let Ok(mut g) = STATE.try_lock() else { return };
        let Some(s) = g.as_mut() else { return };
        std::mem::take(&mut s.asks)
    };
    for (_, ask) in asks {
        lua::run(ctx, l, &ask.script(), true);
    }
}

/// Removes one hook; only the outermost of a chain can go (the one above it would still call
/// it as its original).
fn unhook(s: &mut State, owner: usize, id: &str, addr: u32, f: Func) -> Result<(), HookError> {
    let site = s.sites.get_mut(&addr).ok_or(HookError::NoFunction)?;
    let i = site
        .chain
        .iter()
        .position(|h| h.f as usize == f as usize && h.owner == owner)
        .ok_or(HookError::NoFunction)?;
    if i + 1 != site.chain.len() {
        glog(&format!(
            "{id}: unhook of 0x{addr:08X} refused -- another mod's hook wraps it"
        ));
        return Err(HookError::NotHookable);
    }
    site.chain.pop();
    match site.chain.last() {
        Some(h) => patch::write(site.entry, Some(h.f)),
        None => {
            patch::write(site.entry, None);
            s.sites.remove(&addr);
        }
    }
    Ok(())
}

/// Takes a mod that failed to start out again: its hooks (newest first; nothing has wrapped
/// them during its own start) and callbacks.
fn drop_mod(s: &mut State, owner: usize, id: &str) {
    loop {
        let found = s.sites.iter().find_map(|(&a, site)| {
            site.chain
                .last()
                .filter(|h| h.owner == owner)
                .map(|h| (a, h.f))
        });
        let Some((a, f)) = found else { break };
        let _ = unhook(s, owner, id, a, f);
    }
    s.frame.retain(|(o, _)| *o != owner);
    s.level.retain(|(o, _)| *o != owner);
    s.weapon.retain(|(o, _)| *o != owner);
    s.asks.retain(|(o, _)| *o != owner);
}

/// `id|name|dir` entries, highest priority first.
fn parse(list: &str) -> Vec<(String, String, PathBuf)> {
    list.split(';')
        .filter_map(|item| {
            let mut p = item.splitn(3, '|');
            let (id, name, dir) = (p.next()?, p.next()?, p.next().unwrap_or("."));
            (!id.is_empty() && !name.is_empty())
                .then(|| (id.to_string(), name.to_string(), PathBuf::from(dir)))
        })
        .collect()
}

/// The boot: after the game's image is in memory, before the first instruction.
#[unsafe(no_mangle)]
pub extern "C" fn acit_mods_load() {
    let Ok(list) = std::env::var("APH_CODE_MODS") else {
        return;
    };
    if super::env_not0("APH_CODE_MODS_OFF") {
        glog("safe mode: code mods not loaded");
        return;
    }
    let version = std::env::var("APH_GAME_VERSION").unwrap_or_else(|_| "?".into());
    // Highest priority first in the list; start the other way round.
    for (id, name, dir) in parse(&list).into_iter().rev() {
        let Some(m) = BUILT_IN.iter().find(|m| m.name == name) else {
            glog(&format!(
                "{id}: this game wasn't built with the code mod \"{name}\" -- not loaded"
            ));
            continue;
        };
        let index = with(|s| {
            s.mods.push(id.clone());
            s.mods.len() - 1
        });
        let host: &'static ModHost = Box::leak(Box::new(ModHost {
            index,
            id: id.clone(),
            dir,
            version: version.clone(),
        }));
        glog(&format!("{id}: starting {name}"));
        // Panics never cross into the game: a panicking start is a failed one.
        let r =
            std::panic::catch_unwind(|| (m.init)(host)).unwrap_or_else(|_| Err("panicked".into()));
        if let Err(e) = r {
            glog(&format!("{id}: start failed ({e}) -- taken out"));
            with(|s| {
                drop_mod(s, index, &id);
                s.mods[index].clear();
            });
        }
    }
    let n = with(|s| s.mods.iter().filter(|m| !m.is_empty()).count());
    if n > 0 {
        glog(&format!("{n} code mod(s) loaded"));
    }
}

/// The weapon to remember after a frame, and whether it's a change to tell of. `last` is the one
/// before, `u32::MAX` for none yet. Arriving in a level with a weapon is no change, and the wrench
/// or empty hands between two weapons don't hide one.
fn next_weapon(last: u32, in_level: bool, now: Option<u32>) -> (u32, bool) {
    match now {
        _ if !in_level => (u32::MAX, false),
        None => (last, false),
        Some(id) => (id, last != u32::MAX && last != id),
    }
}

/// The main thread at its frame end: frame, level and weapon events.
pub fn frame() {
    // Copies, so a callback may add callbacks.
    let (on_frame, on_level, on_weapon): (Vec<FrameCb>, Vec<ChangeCb>, Vec<ChangeCb>) = {
        let Ok(g) = STATE.try_lock() else { return };
        let Some(s) = g.as_ref() else { return };
        (
            s.frame.iter().map(|(_, c)| c.clone()).collect(),
            s.level.iter().map(|(_, c)| c.clone()).collect(),
            s.weapon.iter().map(|(_, c)| c.clone()).collect(),
        )
    };
    if on_frame.is_empty() && on_level.is_empty() && on_weapon.is_empty() {
        return;
    }
    let frame = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
    for cb in &on_frame {
        cb(frame);
    }
    if !on_level.is_empty() {
        let lv = crate::discord::current_level();
        let old = LEVEL.swap(lv, Ordering::Relaxed);
        // The first frame is a start, not a change.
        if old != u32::MAX && old != lv {
            for cb in &on_level {
                cb(old, lv);
            }
        }
    }
    if !on_weapon.is_empty() {
        let lv = crate::discord::current_level();
        let was = WEAPON.load(Ordering::Relaxed);
        let (last, changed) = next_weapon(was, in_level(lv), in_hand(lv));
        WEAPON.store(last, Ordering::Relaxed);
        if changed {
            for cb in &on_weapon {
                cb(was, last);
            }
        }
    }
}

/// The crash report: which code mods were in, and the hooks they held.
fn crash_note() -> String {
    let Ok(g) = STATE.try_lock() else {
        return String::new();
    };
    let Some(s) = g.as_ref() else {
        return String::new();
    };
    if s.mods.iter().all(String::is_empty) {
        return String::new();
    }
    let mut out = String::from("\n[CRASH] code mods:");
    for (i, id) in s.mods.iter().enumerate().filter(|(_, m)| !m.is_empty()) {
        let _ = write!(out, " {id}");
        let mut addrs: Vec<u32> = s
            .sites
            .iter()
            .filter(|(_, site)| site.chain.iter().any(|h| h.owner == i))
            .map(|(&a, _)| a)
            .collect();
        addrs.sort_unstable();
        for (k, a) in addrs.iter().enumerate() {
            let _ = write!(out, "{}0x{a:08X}", if k == 0 { " (hooks " } else { "," });
        }
        if !addrs.is_empty() {
            out.push(')');
        }
    }
    out
}

/// main.cpp's crash handler: [`crash_note`] into `buf` (NUL-terminated); returns its length.
///
/// # Safety
/// `buf` holds `cap` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_mods_crash_note(buf: *mut u8, cap: i32) -> i32 {
    let Ok(cap) = usize::try_from(cap) else {
        return 0;
    };
    if buf.is_null() || cap == 0 {
        return 0;
    }
    let note = crash_note();
    let n = note.len().min(cap - 1);
    // SAFETY: the caller's promise; n < cap.
    unsafe {
        std::ptr::copy_nonoverlapping(note.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    i32::try_from(n).unwrap_or(0)
}

/// The hook pad and guest memory checks, per platform.
mod patch {
    use aphelion_mod_api::Func;

    const JMP: [u8; 6] = [0xFF, 0x25, 0xF2, 0xFF, 0xFF, 0xFF];

    fn bytes(entry: usize) -> [u8; 16] {
        // SAFETY: only called for a lifted function's entry, which on builds with pads has
        // 14 readable code bytes before it; on others the bytes before a function are still
        // code or padding of the same text section.
        unsafe { ((entry - 14) as *const [u8; 16]).read_unaligned() }
    }

    /// The untouched 16-byte pad: 14 nops, then `66 90` at the entry.
    pub fn has_pad(entry: usize) -> bool {
        cfg!(all(windows, target_arch = "x86_64")) && {
            let b = bytes(entry);
            b[..14].iter().all(|&x| x == 0x90) && b[14..] == [0x66, 0x90]
        }
    }

    /// A pad this file patched.
    pub fn is_ours(entry: usize) -> bool {
        cfg!(all(windows, target_arch = "x86_64")) && {
            let b = bytes(entry);
            b[8..14] == JMP && b[14..] == [0xEB, 0xF8]
        }
    }

    /// The game's own code: past the entry's 2-byte nop.
    pub fn body(entry: usize) -> Func {
        // SAFETY: on a padded function the code after the entry's 2 bytes is its body.
        unsafe { std::mem::transmute::<usize, Func>(entry + 2) }
    }

    /// Points the site at `target`, or (`None`) puts the original nops back.
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub fn write(entry: usize, target: Option<Func>) {
        use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
        use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let pad = (entry - 14) as *mut u8;
        let mut old = 0;
        // SAFETY: the 16 bytes are the function's own pad (checked by has_pad/is_ours before
        // any site is made); every store is aligned so a thread entering sees old or new.
        unsafe {
            VirtualProtect(pad.cast(), 16, PAGE_EXECUTE_READWRITE, &raw mut old);
            if let Some(t) = target {
                if is_ours(entry) {
                    // Retarget a live chain atomically.
                    pad.cast::<usize>().write_volatile(t as usize);
                } else {
                    pad.cast::<usize>().write_volatile(t as usize);
                    std::ptr::copy_nonoverlapping(JMP.as_ptr(), pad.add(8), 6);
                    // EB F8: the last write, one aligned store.
                    (entry as *mut u16).write_volatile(0xF8EB);
                }
            } else {
                // 66 90 first: nothing enters the pad after this.
                (entry as *mut u16).write_volatile(0x9066);
                std::ptr::write_bytes(pad, 0x90, 14);
            }
            VirtualProtect(pad.cast(), 16, old, &raw mut old);
            FlushInstructionCache(GetCurrentProcess(), pad.cast(), 16);
        }
    }

    #[cfg(not(all(windows, target_arch = "x86_64")))]
    pub const fn write(_entry: usize, _target: Option<Func>) {}

    /// Whether `[addr, addr + len)` of guest memory is committed and readable.
    #[cfg(windows)]
    pub fn mapped(base: *mut u8, addr: u32, len: u32) -> bool {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
        };
        if base.is_null() || len == 0 {
            return false;
        }
        let (mut a, end) = (u64::from(addr), u64::from(addr) + u64::from(len));
        if end > 1 << 32 {
            return false;
        }
        while a < end {
            // SAFETY: a query only.
            let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            let p = base.wrapping_add(a as usize);
            // SAFETY: `mbi` is the size given.
            if unsafe { VirtualQuery(p.cast(), &raw mut mbi, size_of_val(&mbi)) } == 0
                || mbi.State != MEM_COMMIT
                || mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
            {
                return false;
            }
            a = (mbi.BaseAddress as u64 + mbi.RegionSize as u64) - base as u64;
        }
        true
    }

    /// Whether `[addr, addr + len)` of guest memory is mapped (msync fails on unmapped pages).
    #[cfg(not(windows))]
    pub fn mapped(base: *mut u8, addr: u32, len: u32) -> bool {
        if base.is_null() || len == 0 || u64::from(addr) + u64::from(len) > 1 << 32 {
            return false;
        }
        // SAFETY: a query only.
        let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
        let start = base as usize + addr as usize;
        let first = start & !(page - 1);
        let end = start + len as usize;
        // SAFETY: msync only checks the range's mapping with MS_ASYNC on anonymous memory.
        unsafe { libc::msync(first as *mut libc::c_void, end - first, libc::MS_ASYNC) == 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list() {
        assert_eq!(
            parse("a|lua_errors|C:/m/a;b|x;|y|z;c"),
            vec![
                ("a".into(), "lua_errors".into(), PathBuf::from("C:/m/a")),
                ("b".into(), "x".into(), PathBuf::from(".")),
            ]
        );
    }

    #[test]
    fn the_wrench_between_two_weapons_hides_no_change() {
        let none = u32::MAX;
        assert_eq!(next_weapon(none, true, None), (none, false));
        assert_eq!(next_weapon(none, true, Some(3)), (3, false));
        assert_eq!(next_weapon(3, true, None), (3, false));
        assert_eq!(next_weapon(3, true, Some(3)), (3, false));
        assert_eq!(next_weapon(3, true, Some(5)), (5, true));
        assert_eq!(next_weapon(5, false, Some(5)), (none, false));
    }

    #[test]
    fn asks_are_the_game_s_own_scripts() {
        assert_eq!(Ask::Bolts(500).script(), "hero_add_bolts(get_hero(), 500)");
        assert_eq!(
            Ask::Bolts(u32::MAX).script(),
            "hero_add_bolts(get_hero(), 9999999)"
        );
        assert!(!in_level(level::LOADING) && !in_level(level::MENUS) && in_level(1));
    }

    /// A mod whose start failed gets nothing it asked for.
    #[test]
    fn a_mod_taken_out_asks_for_nothing() {
        let mut s = State {
            asks: vec![(0, Ask::Heal), (1, Ask::Bolts(1)), (0, Ask::Bolts(2))],
            weapon: vec![(1, Arc::new(|_, _| {}))],
            ..State::default()
        };
        drop_mod(&mut s, 0, "a");
        assert_eq!((s.asks.len(), s.weapon.len()), (1, 1));
        drop_mod(&mut s, 1, "b");
        assert!(s.asks.is_empty() && s.weapon.is_empty());
    }

    #[test]
    fn no_pads_here() {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            let f = list as *const () as usize;
            assert!(!patch::has_pad(f) && !patch::is_ours(f));
        }
    }

    #[test]
    fn only_the_version_s_functions_are_listed() {
        for (v, throw, level) in [
            (Version::Usa100, 0x0050_A83C, 0x0029_A4F4),
            (Version::Usa120, 0x0050_B0DC, 0x0029_A57C),
            (Version::Eu100, 0x0050_AE64, 0x0029_A6D4),
        ] {
            assert!(listed(v, throw) && listed(v, level));
            assert!(!listed(v, 0x0056_FF78) && !listed(v, 0));
        }
        assert!(!listed(Version::Usa120, 0x0029_A4F4));
    }
}
