//! Aspect ratio: the 3D view drawn in the picture's shape (Settings > Display > Aspect ratio,
//! `APH_ASPECT`; Perihelion's `rsx::present` owns the setting and draws the frame).
//!
//! The game builds its 3D projections for 16:9 from the horizontal field of view (P11 / P00 =
//! 1.770). Its frustum builders (1.00 `func_0060C448` and `func_0060C578`, 1.20 `func_0060CCE8`
//! and `func_0060CE18`) call [`aph_aspect_projection`] after storing one, and the projection is
//! rescaled to the shape Perihelion presents in ([`view`]): wider than 16:9 keeps the vertical
//! field of view and widens the view (Hor+), narrower keeps the horizontal one and adds height
//! (Vert+), so 16:10 loses nothing at the sides. At start it tells Perihelion so (`present::set_widens`), and
//! Perihelion draws its render targets that much wider or taller than the guest's 960x704 and
//! 1280x720 (`rsx_view_target_axes`): the picture has its own pixels in that shape and is not
//! stretched from 16:9 ones (`APH_ASPECT_TARGETS=0` keeps the old stretch). A change of the setting or the window's shape reshapes the targets while the game runs. `APH_ASPECT_WIDEN=0`
//! turns the widening off: the picture is then 16:9 with bars, as before.
//!
//! The game's `get_aspect` (1.00 `func_0052C608`, 1.20 `func_0052CEA8`) answers 4:3 or 16:9 from
//! the display's widescreen flag, and its callers size the 2D screen from it
//! (`func_004F4974(height * aspect, height)`): the screen the HUD is laid out on, its pixel
//! scale (screen + 0x10) and anchoring. [`aph_aspect_game`] answers the picture's shape instead,
//! so the HUD keeps its proportions and stays anchored to the edges the game anchors it to
//! (checked at 32:9: the weapon box at the top left, round icon). `APH_ASPECT_GAME=0` passes
//! the game's answer through. The front-end menus are Scaleform movies with a viewport of their
//! own, not this screen ([`aph_aspect_viewport`]).
//!
//! `APH_ASPECT_PROBE=1` scans guest memory for projections at three presents, and
//! `APH_ASPECT_PROBE=2` write-traps the main camera's projection and names the functions that
//! store to it (macOS): the tools that found the builders.

use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};

use perihelion_runtime::rsx::present;

/// The game's own widescreen shape.
pub const WIDE: f64 = 16.0 / 9.0;

/// The 16:9 rectangle (x, y, w, h) inside a `w` by `h` frame: the HUD's and the movies' area,
/// centred, with bars at the sides of a wider frame or above and below a taller one.
pub fn wide_rect(w: f64, h: f64) -> (f64, f64, f64, f64) {
    shape_rect(w, h, WIDE)
}

/// The largest rectangle (x, y, w, h) of `shape` (width / height) centred in a `w` by `h`
/// frame: the frame's full height with bars at the sides when the frame is wider, its full width
/// with bars above and below when it is taller. A shape that isn't positive and finite gives the
/// whole frame. The HUD's safe area and the cutscenes' frame both come from it.
pub fn shape_rect(w: f64, h: f64, shape: f64) -> (f64, f64, f64, f64) {
    if !(shape.is_finite() && shape > 0.0) {
        return (0.0, 0.0, w, h);
    }
    if w / h >= shape {
        let iw = h * shape;
        ((w - iw) * 0.5, 0.0, iw, h)
    } else {
        let ih = w / shape;
        (0.0, (h - ih) * 0.5, w, ih)
    }
}

/// How much wider (above 1) or taller (below 1) than 16:9 the picture is: `view` over 16:9, 1
/// for the game's own shape ([`view`]'s 0). The final pass gets it (`fx_params::FRAME`) to frame
/// cutscenes as the game composed them.
pub fn frame_factor(view: f64) -> f64 {
    if view.is_finite() && view > 0.0 {
        view / WIDE
    } else {
        1.0
    }
}

/// Half the width and half the height, in screen units (0 to 1 across the frame, centred on
/// 0.5), of the 16:9 part of a frame `k` times as wide as 16:9 ([`frame_factor`]). With Hor+
/// (or Vert+) that part shows exactly what the game's own 16:9 view showed, so bars outside it
/// give a cutscene the game's framing.
pub fn frame_half(k: f64) -> (f64, f64) {
    if !(k.is_finite() && k > 0.0) {
        return (0.5, 0.5);
    }
    if k >= 1.0 {
        (0.5 / k, 0.5)
    } else {
        (0.5, 0.5 * k)
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// Whether the 3D view follows the picture's shape (on unless `APH_ASPECT_WIDEN=0`).
fn widen() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env("APH_ASPECT_WIDEN").as_deref() != Some("0"))
}

/// The shape (width / height) to draw this frame's 3D view in, from Perihelion's last present,
/// or 0 for the game's own 16:9 (widening off, Stretch, 16:9, or no present yet).
pub fn view() -> f64 {
    if !widen() {
        return 0.0;
    }
    let r = present::view_aspect();
    if !(r.is_finite() && r > 0.0) || (r - WIDE).abs() < 1e-6 {
        0.0
    } else {
        r
    }
}

/// The game's `get_aspect` on its way out: `game` is its answer (4:3 or 16:9).
#[unsafe(no_mangle)]
pub extern "C" fn aph_aspect_game(game: f64) -> f64 {
    static ON: OnceLock<bool> = OnceLock::new();
    static SEEN: AtomicU32 = AtomicU32::new(0);
    let r = if *ON.get_or_init(|| env("APH_ASPECT_GAME").as_deref() != Some("0")) {
        view()
    } else {
        0.0
    };
    let out = if r > 0.0 { r } else { game };
    if SEEN.fetch_add(1, Ordering::Relaxed) < 8 {
        let _ = writeln!(
            std::io::stderr(),
            "[aspect] get_aspect {game:.5} -> {out:.5}"
        );
    }
    out
}

use crate::bridge::{aph_ppu_put, aph_vm_host, aph_vm_read, aph_vm_read32};

/// The shape the game builds its views in: P11 / P00 of the main camera's projection, 960 by
/// 704 pixels drawn as 16:9 (measured: 2.26958 / 1.28225 on 1.20).
pub const GAME_PROJ: f64 = 1.770;

/// What a projection built for 16:9 is rescaled by for a view `ratio` wide: (P00 divisor, P11
/// divisor). Wider than 16:9 divides P00 (Hor+, same vertical angle); narrower divides P11
/// (Vert+, same horizontal angle). Either way P11 / P00 grows or shrinks by ratio / (16/9).
pub fn widen_factors(ratio: f64) -> (f64, f64) {
    let k = ratio / WIDE;
    if k >= 1.0 { (k, 1.0) } else { (1.0, 1.0 / k) }
}

/// The camera's view extents, beside its projection: +0x18 and +0x1C are tan of half the
/// horizontal and vertical angles (0.77988 and 0.44061 on the main view, 1.77 apart), and +0x10
/// and +0x14 the wider angles the view culling (`func_004E45D4`) tests against. They are widened
/// with the projection (tan grows by the factor P00 or P11 shrinks by), so culling and anything
/// that rebuilds view rays from them match the wider view. Only extents still in the game's
/// shape are touched, so a second call on the same camera changes nothing.
fn widen_extents(cam: u32, d00: f64, d11: f64) {
    // SAFETY: guest reads through the runtime, on the PPU thread that built this camera.
    let rd = |o: u32| f32::from_bits(unsafe { aph_vm_read32(cam + o) });
    let (th, tv) = (rd(0x18), rd(0x1C));
    if !(th > 0.0 && tv > 0.0) || (f64::from(th / tv) - GAME_PROJ).abs() > 0.02 {
        return;
    }
    for (o, k) in [(0x10u32, d00), (0x14, d11), (0x18, d00), (0x1C, d11)] {
        let v = (f64::from(rd(o)) * k) as f32;
        let bytes = v.to_bits().to_be_bytes();
        // SAFETY: four bytes of our own local buffer into the camera the builder just wrote.
        unsafe { aph_ppu_put(cam + o, bytes.as_ptr(), 4) };
    }
}

/// The field of view setting (`APH_FOV`, percent of the game's own horizontal angle, 75 to
/// 150), handed over by the game at every present ([`aph_aspect_fov`]).
static FOV: AtomicI32 = AtomicI32::new(100);

/// The game's field of view setting, at each present ([`crate::boot::frame_clock`]). It applies to
/// the player's camera: while the game's follow camera hasn't run for a quarter second (a
/// cutscene, the effects' same test in `fx_params::tick`) the view eases back to the game's own
/// angle, so cutscenes keep their framing, and eases out to the setting again in play.
#[unsafe(no_mangle)]
pub extern "C" fn aph_aspect_fov(percent: i32) {
    struct Ease {
        takes: u64,
        took_at: std::time::Instant,
        last: std::time::Instant,
        cur: f64,
    }
    static EASE: std::sync::Mutex<Option<Ease>> = std::sync::Mutex::new(None);
    let want = percent.clamp(75, 150);
    let now = std::time::Instant::now();
    let takes = aphelion_mouse::camera_takes();
    let Ok(mut g) = EASE.lock() else {
        FOV.store(want, Ordering::Relaxed);
        return;
    };
    let e = g.get_or_insert(Ease {
        takes,
        took_at: now,
        last: now,
        cur: f64::from(want),
    });
    if takes != e.takes {
        e.takes = takes;
        e.took_at = now;
    }
    let dt = now.duration_since(e.last).as_secs_f64().min(0.1);
    e.last = now;
    let play = now.duration_since(e.took_at).as_millis() <= 250;
    e.cur = fov_eased(e.cur, if play { want } else { 100 }, dt);
    FOV.store(e.cur.round() as i32, Ordering::Relaxed);
}

/// One step of the field of view towards `target` percent over `dt` seconds: about 0.3 s to
/// settle, never past the target.
fn fov_eased(cur: f64, target: i32, dt: f64) -> f64 {
    let t = f64::from(target);
    cur + (t - cur) * (1.0 - (-dt / 0.06).exp())
}

/// The widest horizontal angle the setting may reach, in degrees.
const FOV_MAX_DEG: f64 = 160.0;

/// How much wider tan(half angle) grows for a 16:9 projection whose P00 is `p00` at `percent`
/// of its horizontal angle: the angle is scaled (capped at [`FOV_MAX_DEG`]), not its tangent, so
/// 150% of 76 degrees is 114 degrees. 1 at 100%.
pub fn fov_factor(p00: f64, percent: i32) -> f64 {
    if percent == 100 || p00.abs() < 1e-3 || !p00.is_finite() {
        return 1.0;
    }
    let half = (1.0 / p00.abs()).atan();
    let want = (half * f64::from(percent) / 100.0).min(FOV_MAX_DEG.to_radians() * 0.5);
    let k = want.tan() / half.tan();
    // A projection already wider than the cap is left as it is, never narrowed by widening.
    if percent > 100 { k.max(1.0) } else { k }
}

/// Called by the game's frustum builders after they store a camera's projection at `ea`
/// (camera + 0x140, row-major big-endian floats). A perspective projection of the game's shape
/// (P23 = 1, |P11 / P00| within 0.02 of 1.770) is rescaled to [`view`]'s shape by
/// [`widen_factors`], and widened or narrowed by the field of view setting ([`fov_factor`], the
/// same for both axes, so it keeps the shape). The off-centre terms are ratios of the same
/// extents and stay. Other projections (shadow maps, orthographic UI) are left.
#[unsafe(no_mangle)]
pub extern "C" fn aph_aspect_projection(ea: u32) {
    let r = view();
    let pct = FOV.load(Ordering::Relaxed);
    if r == 0.0 && pct == 100 {
        return;
    }
    // SAFETY: guest reads and guest stores through the runtime, on the PPU thread that just
    // wrote the matrix.
    let rd = |o: u32| f32::from_bits(unsafe { aph_vm_read32(ea + o) });
    let (p00, p11, p23) = (rd(0), rd(0x14), rd(0x2C));
    if p23 != 1.0
        || p00.abs() <= 1e-3
        || p00.is_nan()
        || ((f64::from(p11 / p00).abs()) - GAME_PROJ).abs() > 0.02
    {
        return;
    }
    let (w00, w11) = if r == 0.0 {
        (1.0, 1.0)
    } else {
        widen_factors(r)
    };
    let k = fov_factor(f64::from(p00), pct);
    let (d00, d11) = (w00 * k, w11 * k);
    let (n00, n11) = ((f64::from(p00) / d00) as f32, (f64::from(p11) / d11) as f32);
    for (o, v) in [(0u32, n00), (0x14, n11)] {
        let bytes = v.to_bits().to_be_bytes();
        // SAFETY: four bytes of our own local buffer into the matrix the builder just wrote.
        unsafe { aph_ppu_put(ea + o, bytes.as_ptr(), 4) };
    }
    widen_extents(ea.wrapping_sub(0x140), d00, d11);
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) < 6 {
        // The camera's first eight floats: the builder's frustum extents, which the game's
        // view culling (func_004E45D4) reads too. SAFETY: guest reads through the runtime.
        let cam = ea.wrapping_sub(0x140);
        let head: Vec<String> = (0..8)
            .map(|i| {
                format!(
                    "{:.5}",
                    f32::from_bits(unsafe { aph_vm_read32(cam + i * 4) })
                )
            })
            .collect();
        let _ = writeln!(
            std::io::stderr(),
            "[aspect] projection @{ea:08X}: P00 {p00:.5} -> {n00:.5}, P11 {p11:.5} -> {n11:.5} for {r:.4}, fov {pct}% (x{k:.4}); camera +0..0x1C [{}]",
            head.join(" ")
        );
    }
}

/// Whether `n` bytes at host address `p` can be read, without touching them: a pipe write
/// fails with EFAULT on an unreadable page instead of faulting.
#[cfg(unix)]
fn readable(p: *const u8, n: usize) -> bool {
    use std::sync::Mutex;
    static PIPE: Mutex<Option<[i32; 2]>> = Mutex::new(None);
    let Ok(mut g) = PIPE.lock() else { return false };
    if g.is_none() {
        let mut fds = [0i32; 2];
        // SAFETY: pipe() fills the two descriptors.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return false;
        }
        for fd in fds {
            // SAFETY: our own descriptors.
            unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
        }
        *g = Some(fds);
    }
    let [r, w] = g.unwrap();
    let mut off = 0;
    let mut sink = [0u8; 4096];
    while off < n {
        let k = (n - off).min(4096);
        // SAFETY: write only reads the range; an unmapped page returns EFAULT.
        let wrote = unsafe { libc::write(w, p.add(off).cast(), k) };
        if wrote <= 0 {
            return false;
        }
        // SAFETY: drain what was written into our own buffer.
        unsafe { libc::read(r, sink.as_mut_ptr().cast(), wrote as usize) };
        off += wrote as usize;
    }
    true
}

#[cfg(not(unix))]
fn readable(_p: *const u8, _n: usize) -> bool {
    false
}

/// `APH_ASPECT_PROBE=2`: who writes the main views' projections. The first probe found them in
/// the view structs at 0x00EFDE40 and 0x00EFE440 (1.20), written by vector stores whose offsets
/// sit in registers, so the writer can't be read off the lift. The page is write-protected; a
/// write faults, the handler notes the host PC and the guest address and opens the page, the
/// store retries, and a thread closes the page again every 200 µs. Each present logs the
/// writers seen (dladdr names the lifted function) that hit the watched ranges.
#[cfg(target_os = "macos")]
mod trap {
    use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};

    const RING: usize = 4096;
    static PCS: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];
    static EAS: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];
    static HEAD: AtomicUsize = AtomicUsize::new(0);
    /// The watched pages: the runtime's arena (`vm_base`) and the lifted code's fastmem view of
    /// the same memory, each with the host address of guest 0 in it.
    static PAGES: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
    static BASES: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
    const LEN: usize = 16384;
    static PREV_SEGV: AtomicPtr<libc::sigaction> = AtomicPtr::new(std::ptr::null_mut());
    static PREV_BUS: AtomicPtr<libc::sigaction> = AtomicPtr::new(std::ptr::null_mut());
    /// The watched guest ranges: `APH_ASPECT_TRAP_EA=HEX` watches the 0x34 bytes of a Scaleform
    /// viewport there; otherwise the two main views' projections (1.20).
    pub fn watch() -> &'static [(u32, u32)] {
        static W: std::sync::OnceLock<Vec<(u32, u32)>> = std::sync::OnceLock::new();
        W.get_or_init(|| {
            match std::env::var("APH_ASPECT_TRAP_EA")
                .ok()
                .and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok())
            {
                Some(ea) => vec![(ea, ea + 0x34)],
                None => vec![(0x00EF_DE40, 0x00EF_DE80), (0x00EF_E440, 0x00EF_E480)],
            }
        })
    }

    extern "C" fn on_fault(sig: i32, info: *mut libc::siginfo_t, uc: *mut libc::c_void) {
        // SAFETY: the kernel hands a valid siginfo for SIGSEGV/SIGBUS.
        let addr = unsafe { (*info).si_addr } as usize;
        let hit = (0..2).find(|&k| {
            let page = PAGES[k].load(Ordering::Acquire);
            page != 0 && addr >= page && addr < page + LEN
        });
        if let Some(k) = hit {
            let (page, len) = (PAGES[k].load(Ordering::Relaxed), LEN);
            // SAFETY: the kernel's ucontext for this signal; the PC of the faulting store.
            let ss = unsafe { &(*(*(uc as *mut libc::ucontext_t)).uc_mcontext).__ss };
            #[cfg(target_arch = "aarch64")]
            let pc = ss.__pc;
            #[cfg(target_arch = "x86_64")]
            let pc = ss.__rip;
            let ea = (addr - BASES[k].load(Ordering::Relaxed)) as u64;
            let i = HEAD.fetch_add(1, Ordering::Relaxed) % RING;
            PCS[i].store(pc, Ordering::Relaxed);
            EAS[i].store(ea, Ordering::Release);
            // SAFETY: our own watched page, opened so the store can retry.
            unsafe { libc::mprotect(page as *mut _, len, libc::PROT_READ | libc::PROT_WRITE) };
            return;
        }
        let prev = if sig == libc::SIGBUS {
            &PREV_BUS
        } else {
            &PREV_SEGV
        };
        let p = prev.load(Ordering::Acquire);
        // SAFETY: the handler we replaced, called the way the kernel would have.
        unsafe {
            if !p.is_null() && (*p).sa_flags & libc::SA_SIGINFO != 0 && (*p).sa_sigaction > 1 {
                let f: extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) =
                    std::mem::transmute((*p).sa_sigaction);
                f(sig, info, uc);
            } else if !p.is_null() && (*p).sa_sigaction > 1 {
                let f: extern "C" fn(i32) = std::mem::transmute((*p).sa_sigaction);
                f(sig);
            } else {
                libc::signal(sig, libc::SIG_DFL);
            }
        }
    }

    /// Arms the trap on the pages holding guest `ea` in each mapping: `hosts` are its host
    /// addresses there (0 for a mapping that doesn't exist).
    pub fn install(hosts: [usize; 2], ea: u32) {
        let len = LEN;
        let pages = hosts.map(|h| if h == 0 { 0 } else { h & !(len - 1) });
        for (sig, prev) in [(libc::SIGSEGV, &PREV_SEGV), (libc::SIGBUS, &PREV_BUS)] {
            // SAFETY: plain sigaction setup; the old action is kept for chaining.
            unsafe {
                let old: *mut libc::sigaction = Box::into_raw(Box::new(std::mem::zeroed()));
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = on_fault as *const () as usize;
                sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(sig, &sa, old);
                prev.store(old, Ordering::Release);
            }
        }
        for k in 0..2 {
            if hosts[k] != 0 {
                BASES[k].store(hosts[k] - ea as usize, Ordering::Relaxed);
                PAGES[k].store(pages[k], Ordering::Release);
            }
        }
        std::thread::Builder::new()
            .name("aspect-trap".into())
            .spawn(move || {
                loop {
                    for page in pages.into_iter().filter(|&p| p != 0) {
                        // SAFETY: re-closes our own watched page.
                        unsafe { libc::mprotect(page as *mut _, len, libc::PROT_READ) };
                    }
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
            })
            .ok();
    }

    /// The writers seen since the last call that hit a watched range: (pc, guest address).
    pub fn drain(seen: &mut usize) -> Vec<(u64, u32)> {
        let head = HEAD.load(Ordering::Acquire);
        let from = (*seen).max(head.saturating_sub(RING));
        let out = (from..head)
            .map(|i| {
                (
                    PCS[i % RING].load(Ordering::Relaxed),
                    EAS[i % RING].load(Ordering::Acquire) as u32,
                )
            })
            .filter(|(_, ea)| watch().iter().any(|(lo, hi)| (*lo..*hi).contains(ea)))
            .collect();
        *seen = head;
        out
    }

    /// Every fault on the watched pages so far, whatever it hit.
    pub fn faults() -> usize {
        HEAD.load(Ordering::Relaxed)
    }

    /// The symbol and offset for a host PC.
    pub fn name(pc: u64) -> String {
        // SAFETY: dladdr fills the struct for an address in a loaded image.
        unsafe {
            let mut info: libc::Dl_info = std::mem::zeroed();
            if libc::dladdr(pc as *const _, &mut info) != 0 && !info.dli_sname.is_null() {
                let s = std::ffi::CStr::from_ptr(info.dli_sname).to_string_lossy();
                return format!("{s}+0x{:X}", pc - info.dli_saddr as u64);
            }
        }
        format!("pc 0x{pc:X}")
    }
}

#[cfg(target_os = "macos")]
fn trap_present(n: u64) {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    type Writers = BTreeMap<String, (u64, u32)>;
    static SEEN: Mutex<(usize, Writers)> = Mutex::new((0, BTreeMap::new()));
    if n == 600 {
        // SAFETY: a host address in the guest arena; nothing is read through it here.
        let ea = trap::watch()[0].0;
        let arena = unsafe { aph_vm_host(ea) } as usize;
        // The lifted code's fastmem view (ppu_recomp.h PPU_FASTMEM_BASE): guest ea at 2^45 + ea.
        let view = 0x2000_0000_0000usize + ea as usize;
        // SAFETY: probing only; not read through.
        let view = if readable(view as *const u8, 4) {
            view
        } else {
            0
        };
        trap::install([arena, view], ea);
        let _ = writeln!(
            std::io::stderr(),
            "[aspect-trap] watching {:08X?} (fastmem view {})",
            trap::watch(),
            if view != 0 { "too" } else { "not mapped" }
        );
        return;
    }
    if n < 600 {
        return;
    }
    let Ok(mut g) = SEEN.lock() else { return };
    let (ref mut seen, ref mut by) = *g;
    for (pc, ea) in trap::drain(seen) {
        let e = by.entry(trap::name(pc)).or_insert((0, ea));
        e.0 += 1;
    }
    if n.is_multiple_of(1800) {
        let mut out = std::io::stderr().lock();
        let _ = writeln!(
            out,
            "[aspect-trap] present {n}: {} faults on the watched pages",
            trap::faults()
        );
        for (name, (count, ea)) in by.iter() {
            let _ = writeln!(
                out,
                "[aspect-trap] present {n}: {name} wrote {count} times (e.g. {ea:08X})"
            );
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn trap_present(_n: u64) {}

fn f32_be(b: &[u8], i: usize) -> f32 {
    f32::from_bits(u32::from_be_bytes(b[i..i + 4].try_into().unwrap()))
}

/// A perspective projection at byte `i` of `b`: P00 and P11 (at +0x14) in the range a camera
/// uses, their ratio a screen shape (4:3 to 4:1) and the other entries of the first two rows 0.
fn projection_at(b: &[u8], i: usize) -> Option<(f32, f32)> {
    let p00 = f32_be(b, i);
    if !(0.05..20.0).contains(&p00.abs()) {
        return None;
    }
    let p11 = f32_be(b, i + 0x14);
    if !(0.05..20.0).contains(&p11.abs()) {
        return None;
    }
    let ratio = (p11 / p00).abs();
    if !(1.3..4.1).contains(&ratio) {
        return None;
    }
    for z in [4, 8, 0xC, 0x10, 0x18, 0x1C] {
        if f32_be(b, i + z) != 0.0 {
            return None;
        }
    }
    // A perspective matrix has a w term of +-1 in its third row or column.
    let w = [f32_be(b, i + 0x2C), f32_be(b, i + 0x38)];
    w.iter().any(|v| v.abs() == 1.0).then_some((p00, p11))
}

/// Called by Scaleform's `SetViewport` (1.00 `func_007651C8`, 1.20 `func_00764FB8`) after it
/// copies the new viewport into the movie (`movie` + 0x34: buffer width and height, then left,
/// top, width, height, big-endian) and before it lays the stage out from it. The menus, the
/// loading screen and the notices are Scaleform movies drawn into the 16:9 frame, which the
/// present then stretches to the picture's shape; a viewport covering the whole frame is
/// narrowed to the middle columns (rows, for a picture narrower than 16:9) that come out 16:9 on
/// screen, so the movie keeps its proportions with the picture's sides beside it.
/// `APH_ASPECT_UI=0` leaves the viewport as the game set it.
#[unsafe(no_mangle)]
pub extern "C" fn aph_aspect_viewport(movie: u32) {
    glyph_raster_scale(movie);
    static ON: OnceLock<bool> = OnceLock::new();
    if !*ON.get_or_init(|| env("APH_ASPECT_UI").as_deref() != Some("0")) {
        return;
    }
    let r = view();
    if r == 0.0 {
        return;
    }
    let at = movie.wrapping_add(0x34);
    // SAFETY: guest reads through the runtime, on the PPU thread inside SetViewport.
    let rd = |k: u32| unsafe { aph_vm_read32(at + k * 4) };
    let (bw, bh) = (rd(0), rd(1));
    if bw == 0
        || bh == 0
        || [rd(2), rd(3), rd(4), rd(5)] != [0, 0, bw, bh]
        || (f64::from(bw) / f64::from(bh) - WIDE).abs() > 0.01
    {
        return;
    }
    let Some((slot, start, size)) = narrowed(bw, bh, r) else {
        return;
    };
    for (k, v) in [(slot, start), (slot + 2, size)] {
        let bytes = v.to_be_bytes();
        // SAFETY: four bytes of our own local buffer into the viewport just copied.
        unsafe { aph_ppu_put(at + k * 4, bytes.as_ptr(), 4) };
    }
    static N: AtomicU32 = AtomicU32::new(0);
    if N.fetch_add(1, Ordering::Relaxed) < 6 {
        let _ = writeln!(
            std::io::stderr(),
            "[aspect] Scaleform viewport @{at:08X} {bw}x{bh}: {} {start}, {size} for {r:.4}",
            if slot == 2 { "columns" } else { "rows" }
        );
    }
}

/// Sharp menu text ([`crate::menu_text`]): the viewport's scale word set as SetViewport copies
/// it in, before the stage is laid out from it.
fn glyph_raster_scale(movie: u32) {
    let k = crate::menu_text::current();
    let at = crate::menu_text::apply(
        movie,
        k,
        // SAFETY: a guest word read through the runtime, on the PPU thread inside SetViewport.
        |ea| unsafe { aph_vm_read32(ea) },
        // SAFETY: four bytes of our own local array into the viewport SetViewport just copied.
        |ea, b| unsafe { aph_ppu_put(ea, b.as_ptr(), 4) },
    );
    static N: AtomicU32 = AtomicU32::new(0);
    if let Some(at) = at
        && N.fetch_add(1, Ordering::Relaxed) < 4
    {
        let _ = writeln!(
            std::io::stderr(),
            "[menu-text] Scaleform glyphs rasterized at {k}x (scale word @{at:08X})"
        );
    }
}

/// The part of a `bw` x `bh` (16:9) frame that comes out 16:9 in a picture `ratio` wide:
/// (viewport word of the start, start, size); word 2 is left (and 4 width), word 3 top (5
/// height). `None` for 16:9 itself.
fn narrowed(bw: u32, bh: u32, ratio: f64) -> Option<(u32, u32, u32)> {
    if ratio > WIDE + 1e-6 {
        let w = (f64::from(bw) * WIDE / ratio).round() as u32;
        Some((2, (bw - w) / 2, w))
    } else if ratio < WIDE - 1e-6 {
        let h = (f64::from(bh) * ratio / WIDE).round() as u32;
        Some((3, (bh - h) / 2, h))
    } else {
        None
    }
}

/// Whether a pre-rendered movie is playing: its frame count moved within the last 150 ms.
/// The movie is drawn over the whole 16:9 frame, which the widened targets stretch; Perihelion
/// then presents in the frame's own shape ([`present::set_movie`]) so it keeps its proportions.
/// Read by the final pass too ([`movie`]), which leaves such a frame without cutscene bars.
fn movie_tick() -> bool {
    static SEEN: AtomicU32 = AtomicU32::new(0);
    static AT: OnceLock<std::time::Instant> = OnceLock::new();
    static MOVED_MS: AtomicU64 = AtomicU64::new(u64::MAX);
    // Bink frames the game has played in its one-shot movie slots (looping menu backgrounds
    // don't count); Relaxed: a stale read only delays the change.
    let n = crate::acit::movies::g_acit_movie_frames.load(std::sync::atomic::Ordering::Relaxed);
    let ms = u64::try_from(
        AT.get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis(),
    )
    .unwrap_or(u64::MAX);
    if SEEN.swap(n, Ordering::Relaxed) != n {
        MOVED_MS.store(ms, Ordering::Relaxed);
    }
    let on = playing(MOVED_MS.load(Ordering::Relaxed), ms);
    MOVIE.store(on, Ordering::Relaxed);
    on
}

/// A movie is still playing `now_ms` if its frames last moved at most 150 ms before.
fn playing(moved_ms: u64, now_ms: u64) -> bool {
    moved_ms != u64::MAX && now_ms.saturating_sub(moved_ms) <= 150
}

static MOVIE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a pre-rendered movie was playing at the last present ([`movie_tick`]).
pub fn movie() -> bool {
    MOVIE.load(Ordering::Relaxed)
}

/// Settings > Display > Cutscene edge lighting (`APH_CUTSCENE_EDGE_LIGHT=1`): the bars beside
/// a 16:9 cutscene glow with its edge colours instead of black.
pub fn edge_light() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| env("APH_CUTSCENE_EDGE_LIGHT").as_deref() == Some("1"))
}

/// Before the renderer starts: tells Perihelion whether the 3D view widens, so it sizes the
/// render targets for the chosen shape (wider or taller than the 16:9 frame).
#[unsafe(no_mangle)]
pub extern "C" fn aph_aspect_start() {
    present::set_widens(widen());
}

/// Each present: tells Perihelion whether the 3D view widens (so it draws the frame in the
/// chosen shape), then runs the probes.
///
/// `APH_ASPECT_PROBE=1`: at the 30th, 90th and 150th second of presents, scan guest memory
/// for projection matrices and log each one (address, the matrix, the struct's 0x120 bytes
/// before it), so the camera that the 3D view is drawn from can be found and its builder
/// hooked. One scan reads the guest's readable memory once; off, a present costs two loads.
#[unsafe(no_mangle)]
pub extern "C" fn aph_aspect_present() {
    present::set_widens(widen());
    present::set_movie(movie_tick());
    static ON: OnceLock<bool> = OnceLock::new();
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    static MODE: OnceLock<u8> = OnceLock::new();
    let mode = *MODE.get_or_init(|| match env("APH_ASPECT_PROBE").as_deref() {
        Some("1") => 1,
        Some("2") => 2,
        _ => 0,
    });
    let _ = ON.get_or_init(|| mode != 0);
    let n = FRAMES.fetch_add(1, Ordering::Relaxed);
    if mode == 0 {
        return;
    }
    if mode == 2 {
        trap_present(n);
        return;
    }
    if n != 1800 && n != 5400 && n != 9000 {
        return;
    }
    let mut out = std::io::stderr().lock();
    let _ = writeln!(out, "[aspect-probe] scan at present {n}");
    const BLOCK: u32 = 1 << 16;
    let mut buf = vec![0u8; BLOCK as usize + 0x40];
    let mut hits = 0u32;
    let mut ea: u32 = 0x10000;
    while ea < 0xF000_0000 && hits < 200 {
        // SAFETY: a host address in the guest arena; nothing is read through it here.
        let host = unsafe { aph_vm_host(ea) };
        if !readable(host, buf.len()) {
            ea += BLOCK;
            continue;
        }
        // SAFETY: the range was just found readable; the game may be writing it, which a
        // probe tolerates (a torn matrix fails the test or logs one odd row).
        unsafe { aph_vm_read(ea, buf.as_mut_ptr(), buf.len() as u32) };
        for i in (0..BLOCK as usize).step_by(4) {
            let Some((p00, p11)) = projection_at(&buf, i) else {
                continue;
            };
            hits += 1;
            let at = ea + i as u32;
            let row = |k: usize| -> String {
                (0..4)
                    .map(|c| format!("{:9.5}", f32_be(&buf, i + k * 16 + c * 4)))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let _ = writeln!(
                out,
                "[aspect-probe] proj @{at:08X} P00 {p00:.5} P11 {p11:.5} ratio {:.4} | {} | {} | {} | {}",
                (p11 / p00).abs(),
                row(0),
                row(1),
                row(2),
                row(3)
            );
            // The struct around it: 0x120 bytes before, as floats, for matching offsets in code.
            let base = at.saturating_sub(0x120);
            let mut ctx = vec![0u8; 0x120];
            // SAFETY: inside or just below a readable block; checked first.
            let host_b = unsafe { aph_vm_host(base) };
            if readable(host_b, ctx.len()) {
                // SAFETY: as above.
                unsafe { aph_vm_read(base, ctx.as_mut_ptr(), ctx.len() as u32) };
                let words: Vec<String> = (0..0x120 / 4)
                    .map(|k| {
                        let u = u32::from_be_bytes(ctx[k * 4..k * 4 + 4].try_into().unwrap());
                        let f = f32::from_bits(u);
                        if f.is_finite() && (1e-4..1e6).contains(&f.abs()) {
                            format!("{f:.4}")
                        } else {
                            format!("#{u:08X}")
                        }
                    })
                    .collect();
                let _ = writeln!(
                    out,
                    "[aspect-probe]   before @{base:08X}: {}",
                    words.join(" ")
                );
            }
            if hits >= 200 {
                break;
            }
        }
        ea += BLOCK;
    }
    let _ = writeln!(
        out,
        "[aspect-probe] scan at present {n}: {hits} projections"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Screen x (0 to 1) of a view-space point through a projection whose P00 is `p00`.
    fn screen_x(p00: f64, x: f64, z: f64) -> f64 {
        0.5 + 0.5 * p00 * x / z
    }

    #[test]
    fn hor_plus_keeps_the_vertical_angle_and_widens_the_horizontal() {
        let (p00, p11) = (1.28225_f64, 2.26958_f64);
        for ratio in [21.0 / 9.0, 64.0 / 27.0, 32.0 / 9.0] {
            let (d00, d11) = widen_factors(ratio);
            assert!((d11 - 1.0).abs() < 1e-12, "vertical angle kept at {ratio}");
            // The picture's shape is the projection's P11 / P00 times 16:9 over the game's.
            let shape = (p11 / d11) / (p00 / d00) * WIDE / (p11 / p00);
            assert!((shape - ratio).abs() < 1e-9);
            // tan of half the horizontal angle grows by the same factor.
            assert!(((1.0 / (p00 / d00)) / (1.0 / p00) - ratio / WIDE).abs() < 1e-12);
        }
        // Narrower than 16:9 keeps the horizontal angle instead (Vert+).
        let (d00, d11) = widen_factors(16.0 / 10.0);
        assert!((d00 - 1.0).abs() < 1e-12 && d11 > 1.0);
    }

    #[test]
    fn the_middle_16_9_of_a_wide_view_is_the_games_own_framing() {
        let p00 = 1.28225_f64;
        for ratio in [21.0 / 9.0, 32.0 / 9.0, 16.0 / 10.0, 4.0 / 3.0] {
            let k = frame_factor(ratio);
            let (hx, hy) = frame_half(k);
            let (d00, d11) = widen_factors(ratio);
            // A point at the game's 16:9 left and right edges lands on the frame's edges.
            let z = 7.0;
            let edge = z / p00;
            for (x, want) in [
                (-edge, 0.5 - hx),
                (edge, 0.5 + hx),
                (0.3 * edge, 0.5 + 0.3 * hx),
            ] {
                assert!(
                    (screen_x(p00 / d00, x, z) - want).abs() < 1e-12,
                    "{ratio}: {x}"
                );
            }
            // And the vertical: the frame's height is the game's whole view (Hor+) or its part.
            assert!((hy - 0.5 / d11).abs() < 1e-12, "{ratio}");
        }
    }

    #[test]
    fn frame_factor_and_half_at_the_shapes_offered() {
        assert!((frame_factor(0.0) - 1.0).abs() < 1e-12);
        assert!((frame_factor(f64::NAN) - 1.0).abs() < 1e-12);
        assert_eq!(frame_half(1.0), (0.5, 0.5));
        let (hx, hy) = frame_half(frame_factor(32.0 / 9.0));
        assert!((hx - 0.25).abs() < 1e-12 && (hy - 0.5).abs() < 1e-12);
        let (hx, hy) = frame_half(frame_factor(21.0 / 9.0));
        assert!((hx - 0.5 * 16.0 / 21.0).abs() < 1e-12 && (hy - 0.5).abs() < 1e-12);
        let (hx, hy) = frame_half(frame_factor(16.0 / 10.0));
        assert!((hx - 0.5).abs() < 1e-12 && (hy - 0.45).abs() < 1e-12);
        assert_eq!(frame_half(0.0), (0.5, 0.5));
    }

    #[test]
    fn shape_rect_fits_any_shape() {
        assert_eq!(shape_rect(3440.0, 1440.0, WIDE), wide_rect(3440.0, 1440.0));
        let (x, y, w, h) = shape_rect(5120.0, 1440.0, 21.0 / 9.0);
        assert!((w - 3360.0).abs() < 1e-9 && (h - 1440.0).abs() < 1e-12);
        assert!((x - 880.0).abs() < 1e-9 && y == 0.0);
        let (x, y, w, h) = shape_rect(1920.0, 1200.0, WIDE);
        assert!(
            x == 0.0
                && (w - 1920.0).abs() < 1e-12
                && (h - 1080.0).abs() < 1e-9
                && (y - 60.0).abs() < 1e-9
        );
        assert_eq!(shape_rect(800.0, 600.0, 0.0), (0.0, 0.0, 800.0, 600.0));
    }

    #[test]
    fn fov_eases_to_its_target_without_overshoot() {
        let mut c = 150.0;
        for _ in 0..18 {
            c = fov_eased(c, 100, 1.0 / 60.0);
            assert!(c >= 100.0);
        }
        assert!((c - 100.0).abs() < 2.0, "settled in 0.3 s: {c}");
        assert!((fov_eased(120.0, 120, 0.016) - 120.0).abs() < 1e-12);
    }

    #[test]
    fn fov_scales_the_angle_not_its_tangent() {
        // The main view: P00 1.28225, 76 degrees across.
        let p00 = 1.28225_f64;
        let deg = |k: f64| 2.0 * (k / p00).atan().to_degrees();
        assert!((fov_factor(p00, 100) - 1.0).abs() < 1e-12);
        assert!((deg(fov_factor(p00, 100)) - 75.9).abs() < 0.1);
        assert!((deg(fov_factor(p00, 150)) - 75.9 * 1.5).abs() < 0.1);
        assert!((deg(fov_factor(-p00, 75)) - 75.9 * 0.75).abs() < 0.1);
        // A wide view caps at 160 degrees.
        assert!((2.0 * (fov_factor(0.5, 150) / 0.5).atan().to_degrees() - 160.0).abs() < 1e-6);
        // Already past the cap (170 degrees across): widening leaves it, never narrows it.
        let wide = 1.0 / 85.0_f64.to_radians().tan();
        assert!((fov_factor(wide, 150) - 1.0).abs() < 1e-12);
        assert!(fov_factor(wide, 75) < 1.0);
    }

    #[test]
    fn widen_keeps_the_smaller_angle() {
        assert_eq!(widen_factors(WIDE), (1.0, 1.0));
        let (a, b) = widen_factors(21.0 / 9.0);
        assert!((a - 1.3125).abs() < 1e-12 && b == 1.0);
        // 16:10 is narrower: P11 shrinks (more height), P00 and the sides stay.
        let (a, b) = widen_factors(1.6);
        assert!(a == 1.0 && (b - WIDE / 1.6).abs() < 1e-12);
        // Either way the projection's P11 / P00 becomes the picture's shape.
        for r in [1.6, 21.0 / 9.0, 32.0 / 9.0] {
            let (a, b) = widen_factors(r);
            assert!((WIDE * a / b - r).abs() < 1e-12);
        }
    }

    #[test]
    fn narrows_the_middle() {
        assert_eq!(narrowed(1280, 720, WIDE), None);
        assert_eq!(narrowed(1280, 720, 21.0 / 9.0), Some((2, 152, 975)));
        assert_eq!(narrowed(1280, 720, 32.0 / 9.0), Some((2, 320, 640)));
        assert_eq!(narrowed(1280, 720, 1.6), Some((3, 36, 648)));
    }

    #[test]
    fn a_movie_plays_while_its_frames_move() {
        assert!(!playing(u64::MAX, 10));
        assert!(playing(1000, 1100));
        assert!(!playing(1000, 1200));
    }

    #[test]
    fn wide_rect_bars() {
        assert_eq!(wide_rect(1280.0, 720.0), (0.0, 0.0, 1280.0, 720.0));
        let (x, y, w, h) = wide_rect(1680.0, 720.0);
        assert!((x - 200.0).abs() < 1e-9 && y == 0.0 && (w - 1280.0).abs() < 1e-9 && h == 720.0);
        let (x, y, w, h) = wide_rect(1280.0, 800.0);
        assert!(x == 0.0 && (y - 40.0).abs() < 1e-9 && w == 1280.0 && (h - 720.0).abs() < 1e-9);
    }

    #[test]
    fn finds_a_projection() {
        let mut b = vec![0u8; 0x40];
        let put = |b: &mut Vec<u8>, i: usize, f: f32| {
            b[i..i + 4].copy_from_slice(&f.to_bits().to_be_bytes())
        };
        put(&mut b, 0, 1.29);
        put(&mut b, 0x14, 1.29 * 16.0 / 9.0);
        put(&mut b, 0x28, 1.0);
        put(&mut b, 0x2C, -1.0);
        assert!(projection_at(&b, 0).is_some());
        put(&mut b, 4, 0.5);
        assert!(projection_at(&b, 0).is_none());
    }
}
