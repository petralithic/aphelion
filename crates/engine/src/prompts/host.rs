//! The game as the prompts see it ([`Live`]), and the prompts thread.

use super::{Host, Pad, Prompts, draw, icons::ICONS};
use crate::acit::levels::g_acit_level_changes;
use perihelion_runtime::libs::input::pad;
use std::ffi::{c_int, c_uchar};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[allow(non_upper_case_globals)]
unsafe extern "C" {
    static vm_base: *mut u8;
    /// cellGcmSys: an RSX offset as a guest address.
    fn cellGcmResolveLocated(local: c_int, offset: u32) -> u32;
    /// The touch controls' button pictures.
    fn rsx_host_ui_touch_icon(icon: c_int, rgba: *const c_uchar, w: c_int, h: c_int);
}

#[cfg(target_os = "android")]
unsafe extern "C" {
    /// main.cpp: this thread on the small cores, at low priority.
    fn acit_background_thread(name: *const std::ffi::c_char);
}

/// The running game.
#[derive(Clone, Copy)]
pub struct Live {
    base: *mut u8,
}

impl Live {
    /// The game's guest memory, as it is now.
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: a pointer-sized global the runtime sets before the game starts.
        Self {
            base: unsafe { std::ptr::read_volatile(&raw const vm_base) },
        }
    }
}

impl Default for Live {
    fn default() -> Self {
        Self::new()
    }
}

/// Linux and Android: `VirtualQuery` is the runtime shim's, which reads `/proc/self/maps` from
/// the top on every call while holding the kernel's mmap lock, so a page is readable when the
/// kernel can copy a byte out of it and a scan reads the maps once ([`crate::guest_probe`]).
#[cfg(any(target_os = "linux", target_os = "android"))]
mod probe {
    use crate::guest_probe;
    use perihelion_runtime::ppu::arena;

    pub fn readable(base: *mut u8, ea: u32, n: u32) -> bool {
        guest_probe::readable(base, ea, n)
    }
    pub fn readable_end(base: *mut u8, ea: u32) -> u32 {
        guest_probe::readable_end(base, ea)
    }
    pub fn stretches(base: *mut u8, f: &mut dyn FnMut(u32, u32, u32)) {
        for (s, e) in guest_probe::scan_ranges(base, 0x10000, 0x4000_0000) {
            // Not freed since the maps were read.
            if e - s < 96 || !guest_probe::page_readable(base, u64::from(s)) {
                continue;
            }
            // Memory the lifted code maps a second time (Android) is backed by a read too: only
            // what was written, or a scan costs up to 1 GB.
            let written = |a: u64, b: u64| {
                if b - a >= 96 {
                    f(a as u32, b as u32, e);
                }
            };
            if !arena::data_runs(u64::from(s), u64::from(e), &mut { written }) {
                f(s, e, e);
            }
        }
    }
    pub fn regions(base: *mut u8, f: &mut dyn FnMut(u32, u32)) {
        for (s, e) in guest_probe::scan_ranges(base, 0x10000, 0x4000_0000) {
            f(s, e);
        }
    }
}

/// macOS and Windows: the runtime's committed-page cache (one bit per 64 KB guest page, set
/// once the page is seen committed; guest memory is never decommitted while the game runs), and
/// `VirtualQuery` for a page it doesn't know yet. With a `VirtualQuery` for every check the
/// thread spent ~45% of a core in it, holding the address-space lock the render thread's
/// write-watch poll needs too, and frames missed their slot; a known page is two bit tests.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
mod probe {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// `MEMORY_BASIC_INFORMATION` (the runtime's shim has Win32's field offsets).
    #[repr(C)]
    struct Mbi {
        base: *mut c_void,
        alloc_base: *mut c_void,
        alloc_protect: u32,
        region_size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }
    const MEM_COMMIT: u32 = 0x1000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_GUARD: u32 = 0x100;

    #[allow(
        clashing_extern_declarations,
        reason = "ramdump.rs declares it with its own Mbi of the same layout"
    )]
    unsafe extern "system" {
        fn VirtualQuery(p: *const c_void, mbi: *mut Mbi, len: usize) -> usize;
    }
    unsafe extern "C" {
        static g_vm_page_bitmap: [u8; 8192];
    }

    fn bitmap(pg: u64) -> &'static AtomicU8 {
        // SAFETY: the bitmap is 8 KiB, one bit per 64 KiB page of the 4 GiB space, and other
        // threads set bits in it atomically.
        unsafe {
            AtomicU8::from_ptr(
                (&raw const g_vm_page_bitmap)
                    .cast::<u8>()
                    .cast_mut()
                    .add((pg >> 3) as usize),
            )
        }
    }
    fn known(pg: u64) -> bool {
        bitmap(pg).load(Ordering::Relaxed) >> (pg & 7) & 1 != 0
    }

    /// The region that holds `p`: (end as a guest address, committed and readable); None
    /// when the query fails.
    fn query(base: *mut u8, a: u64) -> Option<(u64, bool)> {
        let mut mbi = std::mem::MaybeUninit::<Mbi>::zeroed();
        // SAFETY: a query of an address in the guest reservation into a local.
        if unsafe {
            VirtualQuery(
                base.wrapping_add(a as usize).cast(),
                mbi.as_mut_ptr(),
                size_of::<Mbi>(),
            )
        } == 0
        {
            return None;
        }
        // SAFETY: zeroed, then filled by the query.
        let m = unsafe { mbi.assume_init() };
        let end = (m.base as u64 + m.region_size as u64).wrapping_sub(base as u64);
        Some((
            end,
            m.state == MEM_COMMIT && m.protect & (PAGE_NOACCESS | PAGE_GUARD) == 0,
        ))
    }

    /// Remember guest page `pg` if all of it is committed and readable.
    fn remember(base: *mut u8, pg: u64) {
        if let Some((end, true)) = query(base, pg << 16)
            && end >= (pg + 1) << 16
        {
            bitmap(pg).fetch_or(1 << (pg & 7), Ordering::Relaxed);
        }
    }

    pub fn readable(base: *mut u8, ea: u32, n: u32) -> bool {
        if n == 0 {
            return true;
        }
        let end = u64::from(ea) + u64::from(n);
        if end > 1 << 32 {
            return false;
        }
        for pg in u64::from(ea) >> 16..=(end - 1) >> 16 {
            if known(pg) {
                continue;
            }
            let (lo, hi) = (u64::from(ea).max(pg << 16), end.min((pg + 1) << 16));
            let mut a = lo;
            while a < hi {
                match query(base, a) {
                    Some((e, true)) => a = e,
                    _ => return false,
                }
            }
            remember(base, pg);
        }
        true
    }

    /// One query per region, not one per address (the scans' per-16-byte checks took the
    /// address-space lock ~100,000 times a scan and the game froze up to 9 s); known pages are
    /// stepped over whole.
    pub fn readable_end(base: *mut u8, ea: u32) -> u32 {
        let mut a = u64::from(ea);
        loop {
            let pg = a >> 16;
            if known(pg) {
                a = (pg + 1) << 16;
            } else {
                match query(base, a) {
                    Some((e, true)) => a = e,
                    _ => return if a == u64::from(ea) { 0 } else { a as u32 },
                }
                remember(base, pg);
            }
            if a >= 1 << 32 {
                return u32::MAX;
            }
            if a - u64::from(ea) >= 0x20000 {
                return a as u32; // far enough for every caller
            }
        }
    }

    pub fn regions(base: *mut u8, f: &mut dyn FnMut(u32, u32)) {
        let mut a = 0x10000u32;
        while a < 0x4000_0000 {
            let Some((end, ok)) = query(base, u64::from(a)) else {
                break;
            };
            let end = if end > 0x4000_0000 || end <= u64::from(a) {
                0x4000_0000
            } else {
                end as u32
            };
            if ok {
                f(a, end);
            }
            a = end;
        }
    }

    /// Calls `run(s, e)` for each stretch of `[a, end)` that may hold anything but zeros. The
    /// whole guest arena is mapped and backed on first touch, so reading it all made the OS
    /// back about 1 GB of zero pages the game never touched; macOS's mincore says which pages
    /// were never touched (neither resident nor swapped out; iOS too), and those are skipped. Windows
    /// commits on demand already: the whole range is one stretch.
    #[cfg(target_vendor = "apple")]
    fn touched_runs(base: *mut u8, a: u32, end: u32, run: &mut dyn FnMut(u32, u32)) {
        const BATCH: u64 = 1024;
        let pg = crate::guest_probe::host_page();
        let held = libc::MINCORE_INCORE | 0x20 /* MINCORE_PAGED_OUT */;
        let mut vec = [0 as libc::c_char; BATCH as usize];
        let (mut s, mut open) = (0u32, false);
        let mut x = u64::from(a) & !(pg - 1);
        while x < u64::from(end) {
            let n = (u64::from(end) - x).div_ceil(pg).min(BATCH);
            // SAFETY: the range is inside the guest reservation; `vec` holds `n` entries.
            if unsafe {
                libc::mincore(
                    base.wrapping_add(x as usize).cast(),
                    (n * pg) as usize,
                    vec.as_mut_ptr(),
                )
            } != 0
            {
                // Can't tell: read it all.
                run(if open { s } else { (x as u32).max(a) }, end);
                return;
            }
            for v in &vec[..n as usize] {
                let t = i32::from(*v) & held != 0;
                if t && !open {
                    (open, s) = (true, (x as u32).max(a));
                } else if !t && open {
                    open = false;
                    run(s, x as u32);
                }
                x += pg;
            }
        }
        if open {
            run(s, end);
        }
    }
    #[cfg(not(target_vendor = "apple"))]
    fn touched_runs(_: *mut u8, a: u32, end: u32, run: &mut dyn FnMut(u32, u32)) {
        run(a, end);
    }

    pub fn stretches(base: *mut u8, f: &mut dyn FnMut(u32, u32, u32)) {
        regions(base, &mut |a, end| {
            if end - a >= 96 {
                touched_runs(base, a, end, &mut |s, e| f(s, e, end));
            }
        });
    }
}

impl Host for Live {
    fn base(&self) -> *mut u8 {
        self.base
    }
    fn readable(&self, ea: u32, n: u32) -> bool {
        probe::readable(self.base, ea, n)
    }
    fn readable_end(&self, ea: u32) -> u32 {
        probe::readable_end(self.base, ea)
    }
    fn resolve(&self, local: i32, offset: u32) -> u32 {
        // SAFETY: a pure lookup in the RSX address map.
        unsafe { cellGcmResolveLocated(local, offset) }
    }
    fn stretches(&self, f: &mut dyn FnMut(u32, u32, u32)) {
        probe::stretches(self.base, f);
    }
    fn regions(&self, f: &mut dyn FnMut(u32, u32)) {
        probe::regions(self.base, f);
    }
    fn pad_input_for(&self, btn: u32) -> i32 {
        u16::try_from(btn).map_or(-1, pad::input_for)
    }
    fn binding(&self, name: &str) -> Option<String> {
        std::env::var(format!("APH_BIND_{name}")).ok()
    }
}

fn env_is(name: &str, v: &str) -> bool {
    std::env::var(name).is_ok_and(|e| e.starts_with(v))
}

fn env_dir(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|d| !d.is_empty())
}

/// Keyboard prompts or controller glyphs. APH_PROMPT_INPUT_FILE=<file> (tests): "pad" or
/// "keyboard" in it overrides cellPad's choice, read again once a second, so a headless run
/// (whose scripted pad never counts as a controller) can switch both ways.
struct InputFile {
    file: Option<String>,
    forced: Option<bool>,
}

impl InputFile {
    fn new() -> Self {
        let mut me = Self {
            file: env_dir("APH_PROMPT_INPUT_FILE"),
            forced: None,
        };
        me.read();
        me
    }
    fn read(&mut self) {
        let Some(file) = &self.file else { return };
        let buf = std::fs::read(file).unwrap_or_default();
        let buf = &buf[..buf.len().min(15)];
        let now = if buf.starts_with(b"pad") {
            Some(false)
        } else if buf.starts_with(b"keyboard") {
            Some(true)
        } else {
            None
        };
        if now != self.forced {
            eprintln!(
                "[prompts] input forced: {}",
                now.map_or("no", |k| if k { "keyboard" } else { "pad" })
            );
        }
        self.forced = now;
    }
    fn keyboard(&mut self, reread: bool) -> bool {
        if reread {
            self.read();
        }
        self.forced.unwrap_or_else(pad::keyboard_prompts)
    }
}

/// Fonts load at boot and with a level's own assets: scan a few times after boot and after
/// each level load, never during play (a rescan once a minute froze the game for up to 9 s in
/// step with it). The layout is followed every 50 ms: the quick select ring's page prompts
/// change as it opens.
fn thread() {
    const SCAN_AT: [u32; 5] = [5, 10, 20, 40, 60];
    #[cfg(target_os = "android")]
    // SAFETY: names this thread; main.cpp moves it to the small cores.
    unsafe {
        acit_background_thread(c"button prompts".as_ptr());
    }
    let host = Live::new();
    let mut p = Prompts::new(
        env_is("APH_PROMPT_CHECK", "1"),
        env_is("APH_PROMPT_DIAG", "1"),
        env_dir("APH_PROMPT_DUMP"),
        env_dir("APH_BADGE_DUMP"),
    );
    // APH_PROMPT_LAYOUT=<0|1|2>: a layout; APH_PROMPT_QS=1: the quick select state on (tests:
    // scripted input bypasses cellPad's check).
    let force_layout = std::env::var("APH_PROMPT_LAYOUT")
        .ok()
        .filter(|e| !e.is_empty())
        .map(|e| atoi(&e))
        .filter(|&l| l >= 0);
    let force_qs = env_is("APH_PROMPT_QS", "1");
    let mut input = InputFile::new();
    let level = || g_acit_level_changes.load(Ordering::Relaxed);
    let (mut t, mut next, mut ms, mut levels) = (0u32, 0usize, 0u32, level());
    loop {
        if levels != level() {
            levels = level();
            (t, next) = (0, 0);
            p.level_changed(levels);
        }
        if ms >= 1000 {
            ms = 0;
            t += 1;
            if next < SCAN_AT.len() && t == SCAN_AT[next] {
                p.scan(&host);
                next += 1;
            }
        }
        let keyboard = input.keyboard(ms == 0);
        let pad = Pad {
            keyboard,
            family: pad::family(),
            layout: pad::layout(),
            shoulder_swap: pad::shoulder_swap(),
            quickselect: pad::quickselect(),
            hoverboots: pad::hoverboots(),
        };
        p.tick(&host, &pad, force_layout, force_qs, ms == 0);
        std::thread::sleep(Duration::from_millis(50));
        ms += 50;
    }
}

/// C's `atoi`: leading digits after an optional sign; 0 for none.
fn atoi(s: &str) -> i32 {
    let s = s.trim_start();
    let (neg, digits) = s
        .strip_prefix('-')
        .map_or((false, s.strip_prefix('+').unwrap_or(s)), |d| (true, d));
    let v = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i32, |v, d| {
            v.wrapping_mul(10).wrapping_add(i32::from(d - b'0'))
        });
    if neg { -v } else { v }
}

/// The touch controls' buttons drawn with the PlayStation pictures the prompts use (the touch
/// controls' `TC_ICON_*` order): cross, circle, square, triangle, L1, L2, R1, R2, L3, R3, START,
/// SELECT.
fn touch_icons() {
    const TOUCH: [usize; 12] = [47, 48, 49, 50, 55, 63, 56, 64, 53, 54, 52, 51];
    for (i, &id) in TOUCH.iter().enumerate() {
        let px = draw::icon_pixels(id);
        // SAFETY: `px` holds the picture's w * h RGBA pixels; the host copies them.
        unsafe {
            rsx_host_ui_touch_icon(
                i as c_int,
                px.as_ptr(),
                c_int::from(ICONS[id].w),
                c_int::from(ICONS[id].h),
            )
        };
    }
}

/// Starts the button prompts (at boot, [`crate::acit::start`]): the touch controls' pictures,
/// then the thread. APH_PROMPT_SWAP=0 turns the prompts off.
pub fn start() {
    touch_icons();
    if env_is("APH_PROMPT_SWAP", "0") {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("button prompts".into())
        .spawn(thread);
}
