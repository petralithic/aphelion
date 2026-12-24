//! The frame clock: the RSX's vblank, the FIFO walker and the presents (was main.cpp's
//! `frame_clock`).
//!
//! On real hardware the RSX raises a vblank interrupt about 60 times a second and that is what
//! drives the game's frame loop. With no RSX it is made here: a host thread calls
//! `cellGcmTickVBlank`/`TickFlip`, which run the handlers the guest registered, and drains the GCM
//! FIFO. Without this the game initialises, registers its handlers and waits forever.
//!
//! The ticks follow real elapsed time, not how long a present took: a hidden or occluded window
//! makes a present block hard, and pacing the ticks behind it paces the whole game behind it.
//!
//! Between passes the walker waits for FIFO work: a short spin, then short sleeps that poll `put`
//! ([`crate::walker_idle`], not on Windows, whose sleeps are too coarse), then a wake that a guest
//! thread which moved `put` and needs it consumed now (`cellGcm_fifo_wake`/`sync`) gives through
//! `g_gcm_wake_walker`, with a 1 ms timeout. The guest waits on RSX labels every frame, so every
//! ms between its kick and the walker starting is a ms of its frame time (a fixed 4 ms sleep per
//! pass held macOS at 62 FPS where this gives 79, and Android at 52 in an idle menu).
//! Linux, which kept the fixed sleep in main.cpp, has the same walker now.
//! `APH_WALKER_WAKE=0` (not Windows or Android) keeps the old fixed 4 ms sleep.

use super::stall;
use super::sys::{self, elog, now_us};
use crate::modal_present;
use perihelion_runtime::world;
use std::ffi::{CString, c_char, c_int};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::Thread;
use std::time::{Duration, Instant};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;

/// How long a quit waits for a save in progress. The launcher's Ctrl-C (crates/launcher
/// session.rs, `SAVE_GRACE`) waits a little longer than this before it ends the game.
const SAVE_WAIT_US: u64 = 10_000_000;

/// Frames handed to the backend at a guest flip: one per frame the guest finished. Presents
/// before the guest's first flip (so a fresh window is not left blank through boot) carry no
/// guest frame and are not counted. The frame clock writes it, guest threads and the Android
/// second screen read it (Relaxed: a counter, nothing is published through it).
static FRAMES_PRESENTED: AtomicU32 = AtomicU32::new(0);

/// `unsigned ppu_boot_frames_presented(void)`: the Android second screen's frame count (crates/companion).
#[unsafe(no_mangle)]
pub extern "C" fn ppu_boot_frames_presented() -> u32 {
    FRAMES_PRESENTED.load(Ordering::Relaxed)
}

/// The walker thread, woken by guest threads that moved `put`.
static WALKER: OnceLock<Thread> = OnceLock::new();

/// `g_gcm_wake_walker`: wakes the walker for a drain now. A park token is an auto-reset event:
/// a wake before the walker waits makes its next wait return at once.
unsafe extern "C" fn walker_wake() {
    if let Some(t) = WALKER.get() {
        t.unpark();
    }
}

struct Backend {
    present: unsafe extern "C" fn(),
    pump: unsafe extern "C" fn() -> c_int,
}

/// Vulkan, or (desktop Unix, with `APH_RSX=null` or no Vulkan device) the headless software
/// backend. Windows has no headless fallback: Vulkan or a clear error. Android needs Vulkan.
fn init_backend(title: &CString) -> (&'static str, Option<Backend>) {
    let null = std::env::var("APH_RSX").is_ok_and(|v| v == "null");
    if !null {
        // SAFETY: the title outlives the call.
        if unsafe { sys::rsx_vulkan_backend_init(WIDTH, HEIGHT, title.as_ptr()) } == 0 {
            let vk = Backend {
                present: sys::rsx_vulkan_backend_present,
                pump: sys::rsx_vulkan_backend_pump_messages,
            };
            return ("Vulkan", Some(vk));
        }
        #[cfg(target_os = "android")]
        {
            elog!("[rsx] Vulkan initialization failed; Android requires a working Vulkan renderer");
            return ("Vulkan", None);
        }
        #[cfg(target_os = "linux")]
        if std::env::var("PS3RECOMP_VK_WINDOW").is_ok_and(|w| !w.is_empty() && !w.starts_with('0'))
        {
            return ("Vulkan", None);
        }
        #[cfg(not(target_os = "android"))]
        elog!("[rsx] Vulkan init failed -- falling back to the null backend");
    }
    #[cfg(target_os = "android")]
    return ("null (headless software)", None);
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let text = wide(
            "Vulkan could not be started.\n\nUpdate your graphics driver (NVIDIA, AMD or Intel) -- \
             the game needs Vulkan 1.0 or newer.\n\nDetails are in log.txt next to ACIT.exe.",
        );
        let caption = wide("Ratchet & Clank: A Crack in Time");
        // SAFETY: both strings are NUL-terminated UTF-16 that outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_OK | MB_ICONERROR,
            )
        };
        sys::exit_now(3);
    }
    #[cfg(all(unix, not(target_os = "android")))]
    {
        // SAFETY: the title outlives the call.
        let ok = unsafe { sys::rsx_null_backend_init(WIDTH, HEIGHT, title.as_ptr()) } == 0;
        let b = Backend {
            present: sys::rsx_null_backend_present,
            pump: sys::rsx_null_backend_pump_messages,
        };
        ("null (headless software)", ok.then_some(b))
    }
    #[cfg(not(any(unix, windows)))]
    ("null (headless software)", None)
}

/// The exit status when no backend started: the frame clock can't run the game without one.
#[cfg_attr(target_os = "android", allow(dead_code))]
fn no_renderer_exit(started: bool) -> Option<i32> {
    (!started).then_some(3)
}

/// A number the way `atoll` reads one: leading digits after blanks and a sign, 0 when none.
fn leading_i64(v: &str) -> i64 {
    let v = v.trim_start();
    let (neg, rest) = v
        .strip_prefix('-')
        .map_or((false, v.strip_prefix('+').unwrap_or(v)), |r| (true, r));
    let n: i64 = rest[..rest.bytes().take_while(u8::is_ascii_digit).count()]
        .parse()
        .unwrap_or(0);
    if neg { -n } else { n }
}

/// How the walker waits between passes.
struct Wait {
    /// Off (`APH_WALKER_WAKE=0`): a fixed 4 ms sleep a pass.
    wake: bool,
    spin: Duration,
    poll: Duration,
    /// Android: poll asleep every 10 us during the spin rather than yield (`APH_WALKER_YIELD=1`
    /// yields). ~10,000 yields a second were 3.0% of this thread's samples in a fight, and a
    /// yield that finds a lane runnable gives it the core to the next 4 ms tick.
    sleep_spin: bool,
}

impl Wait {
    fn from_env() -> Self {
        let var = |k| std::env::var(k).ok();
        let wake = cfg!(any(windows, target_os = "android"))
            || !var("APH_WALKER_WAKE").is_some_and(|v| v.starts_with('0'));
        #[cfg(windows)]
        // Few CPU threads: the wake is quick, and every ms spun is a ms the SPU lanes wait.
        let default_spin = if unsafe { sys::aph_few_cpus() } != 0 {
            50
        } else {
            1000
        };
        // The game keeps ~8 cores busy (a phone has fewer big cores); 100 us is enough for the
        // wake to take over and leaves the rest to the main thread and the SPU lanes (unlocked
        // A/B: frames >= 20 ms 1.07-1.28% -> 0.58-0.66%, 1% low 31-35 -> 42-46).
        #[cfg(not(windows))]
        let default_spin = 100;
        let spin = var("APH_WALKER_SPIN_US").map_or(default_spin, |v| leading_i64(&v));
        // RSX_WALKER_POLL_MS: the wait when nothing woke the walker (most FIFO kicks do not
        // pass through the wake hook, so this is the latency from a kick to the RSX starting it).
        let poll = var("RSX_WALKER_POLL_MS")
            .map_or(1, |v| leading_i64(&v))
            .max(1);
        Self {
            wake,
            spin: Duration::from_micros(u64::try_from(spin).unwrap_or(0)),
            poll: Duration::from_millis(u64::try_from(poll).unwrap_or(1)),
            sleep_spin: cfg!(target_os = "android")
                && !var("APH_WALKER_YIELD").is_some_and(|v| v.starts_with('1')),
        }
    }

    fn pending() -> bool {
        // SAFETY: reads the FIFO's get and put.
        unsafe { sys::cellGcm_fifo_pending() != 0 }
    }

    /// Until there is FIFO work or the wait times out.
    fn wait(&self) {
        if !self.wake {
            std::thread::sleep(Duration::from_millis(4));
            return;
        }
        if Self::pending() {
            return;
        }
        let start = Instant::now();
        let mut got = false;
        while start.elapsed() < self.spin {
            if self.sleep_spin {
                std::thread::sleep(Duration::from_micros(10));
            } else {
                std::thread::yield_now();
            }
            if Self::pending() {
                got = true;
                break;
            }
        }
        #[cfg(not(windows))]
        if !got {
            got = crate::walker_idle::fine_wait(crate::walker_idle::config(), Self::pending);
        }
        if !got {
            std::thread::park_timeout(self.poll);
        }
    }
}

/// `RSX_THREAD_STATS=1`: where the frame-clock thread's time goes, every 5 s (draining the FIFO,
/// which issues every draw; presenting; idle).
struct ThreadStats {
    on: bool,
    t0: u64,
    drain_us: u64,
    present_us: u64,
}

impl ThreadStats {
    #[allow(clippy::cast_precision_loss)]
    fn report(&mut self) {
        if !self.on {
            return;
        }
        let now = now_us();
        if self.t0 == 0 {
            self.t0 = now;
            return;
        }
        if now - self.t0 < 5_000_000 {
            return;
        }
        let span = (now - self.t0) as f64;
        elog!(
            "[rsx-thread] drain {:.1}%  present {:.1}%  other/idle {:.1}%",
            100.0 * self.drain_us as f64 / span,
            100.0 * self.present_us as f64 / span,
            100.0 - 100.0 * (self.drain_us + self.present_us) as f64 / span
        );
        (self.drain_us, self.present_us, self.t0) = (0, 0, now);
    }
}

/// The macOS beach-ball watch for `APH_LOAD_STATS` (passes 100 ms or more apart).
#[cfg(target_vendor = "apple")]
#[derive(Default)]
struct PassStats {
    pass_us: u64,
    present0: u64,
    drain0: u64,
    worst_ms: f64,
    last_present_us: u64,
}

struct Clock {
    backend: Option<Backend>,
    wait: Wait,
    stats: ThreadStats,
    stall: stall::Watch,
    modal: modal_present::Clock,
    last_flip: u32,
    pump_us: u64,
    /// Set when the quit began: (time, whether it is a restart).
    quit: Option<(u64, bool)>,
    last_free_present_ms: u64,
    #[cfg(target_vendor = "apple")]
    pass: PassStats,
    #[cfg(windows)]
    memlog: super::memlog::MemLog,
}

fn flips() -> u32 {
    // SAFETY: reads a counter.
    unsafe { sys::cellGcm_flip_request_count() }
}

impl Clock {
    fn present_guest_frame(&mut self, b_present: unsafe extern "C" fn()) {
        let ftr0 = crate::frame_trace::now();
        let t = now_us();
        // SAFETY: timeline log and the backend's present, on the frame clock as they expect.
        unsafe {
            sys::ps3_tl(b'P' as c_char, 0, 0);
            b_present();
        }
        let d = now_us() - t;
        self.stats.present_us += d;
        // SAFETY: only this thread writes the total; the draw engine's report reads it.
        unsafe { sys::g_rt_present_total_us += d };
        FRAMES_PRESENTED.fetch_add(1, Ordering::Relaxed);
        #[cfg(target_vendor = "apple")]
        {
            let now = now_us();
            let last = std::mem::replace(&mut self.pass.last_present_us, now);
            if last != 0 && now - last >= 100_000 {
                #[allow(clippy::cast_precision_loss)]
                let ms = (now - last) as f64 / 1e3;
                super::load_stats::stat(format_args!(
                    "frame {ms:.0} ms (presents >= 100 ms apart)"
                ));
            }
        }
        crate::spike_sampler::present();
        crate::aspect::aph_aspect_fov(crate::acit::camera::aph_fov_percent());
        crate::aspect::aph_aspect_present();
        let ftr1 = crate::frame_trace::now();
        crate::frame_times::record_present();
        crate::frame_trace::present(
            ftr0,
            ftr1,
            crate::frame_times::WINDOW.load(Ordering::Relaxed),
        );
    }

    fn drain(&mut self) {
        let t = now_us();
        // SAFETY: the FIFO drain and the timeline, on the frame clock as they expect.
        unsafe {
            let q = sys::ps3_qpc_us();
            sys::cellGcm_rsx_process_fifo();
            let d = now_us() - t;
            self.stats.drain_us += d;
            sys::g_rt_drain_total_us += d;
            if d >= 100 {
                // PS3_TIMELINE: drains that did work.
                sys::ps3_tl_at(q, b'D' as c_char, u32::try_from(d).unwrap_or(u32::MAX), 0);
            }
        }
    }

    /// The game-side per-pass work that reads guest memory.
    fn game_pass() {
        // SAFETY: vm_base is set before the clock starts; each hook bounds its own reads.
        unsafe {
            let vm = super::guest_vm::base();
            // APH_RAMDUMP=<dir> (test-only): guest memory snapshots on request.
            crate::ramdump::aph_ramdump_poll(vm, flips());
            // The trigger feel and the click and half-pull actions follow the equipped weapon as
            // soon as it changes, not only at its next sound; keyboard players need it too.
            crate::ds_weapons::acit_dsw_frame(vm);
            // The level for its placed lights (Remastered lighting; nothing without a light file).
            crate::placed_lights::aph_placed_lights_level(crate::discord::current_level());
            // Aim assist follows active input and live menu changes.
            crate::aim::aph_aim_frame(
                vm,
                i32::from(perihelion_runtime::libs::input::pad::keyboard_prompts()),
            );
        }
    }

    /// Window closed, Quit Game in the menu, or the benchmark is over: quit. No save or load
    /// starts from then on, and one already writing finishes first (up to 10 s) while this loop
    /// keeps the game running, so no save file is cut short. Then leave at once: guest threads
    /// are still running and an orderly exit would wait on them.
    fn quit_check(&mut self, b: &Backend, pump: bool) {
        // SAFETY: the backend's event pump and the host UI's and saves' queries, on this thread.
        unsafe {
            // The window's events also while a save finishes: one that doesn't answer gets killed
            // by its player, and the save with it.
            let closed = pump && (b.pump)() != 0;
            if self.quit.is_none()
                && pump
                && (closed
                    || sys::rsx_host_ui_quit_requested() != 0
                    || crate::benchmark::done()
                    || super::signals::requested())
            {
                let req = if super::signals::requested() {
                    3
                } else {
                    sys::rsx_host_ui_quit_requested()
                };
                self.quit = Some((now_us(), req == 2));
                let busy = sys::ps3_savedata_close();
                elog!(
                    "[quit] requested ({}); {}",
                    match req {
                        2 => "Restart Game",
                        3 => "SIGINT or SIGTERM",
                        0 => "window closed",
                        _ => "Quit Game",
                    },
                    if busy != 0 {
                        "waiting for the save in progress"
                    } else {
                        "no save in progress"
                    }
                );
            }
            let Some((at, restart)) = self.quit else {
                return;
            };
            if sys::ps3_savedata_busy() != 0 && now_us() - at <= SAVE_WAIT_US {
                return;
            }
            #[allow(clippy::cast_precision_loss)]
            let ms = (now_us() - at) as f64 / 1000.0;
            elog!(
                "[quit] {} after {ms:.0} ms -- exiting",
                if sys::ps3_savedata_busy() != 0 {
                    "a save is still writing (gave up waiting)"
                } else {
                    "saves finished"
                }
            );
            crate::ffi::ui::aph_display_restore_mode();
            if restart {
                super::restart::now(); // returns only on Windows and Android, or if it failed
            }
            elog!("[rsx] window closed -- exiting");
            sys::exit_now(0);
        }
    }

    fn pass(&mut self, tick_us: &mut u64, next_tick: &mut u64) {
        #[cfg(windows)]
        self.memlog.pass(now_us());
        self.wait.wait();
        let now = now_us();
        let now_ms = now / 1000;
        if world::held() {
            self.stall.hold(now_ms);
        } else {
            self.stall.pass(now_ms, flips());
        }
        Self::game_pass();

        let mut fired = 0;
        let present = self.backend.as_ref().map(|b| b.present);
        while now >= *next_tick && fired < 240 {
            // SAFETY: the vblank and flip handlers run on the frame clock, as they expect.
            // A held world counts no vblanks: they are time to the game.
            unsafe {
                if !world::held() {
                    sys::cellGcmTickVBlank();
                }
                sys::cellGcmTickFlip();
            }
            if let Some(p) = present {
                // Present a pending flip before draining further. The flip fires at a get==put
                // frame boundary on the guest thread, so the batch held now is exactly the
                // completed frame; presenting after the drain races the guest's next-frame
                // writes and shows a mixed one.
                // SAFETY: takes the flag.
                if unsafe { sys::cellGcm_take_flip_pending() } != 0 {
                    self.present_guest_frame(p);
                    self.last_flip = flips();
                }
                // Drain every tick: it writes the RSX sync-fence labels the game's per-frame
                // logic blocks on, so it keeps advancing at 60 Hz even while present throttles.
                self.drain();
            }
            *next_tick += *tick_us;
            fired += 1;
            *tick_us = crate::ffi::ui::aph_vblank_us();
        }
        if fired >= 240 {
            *next_tick = now; // fell too far behind: resync
        }

        let Some(b) = self.backend.take() else { return };
        self.after_ticks(&b, now_ms);
        self.backend = Some(b);
    }

    /// Drains at the outer cadence too, not only on the tick: titles fence every render pass on
    /// a label the drain writes, and one wave of those at 16 ms apiece paces the guest into
    /// single-figure frame rates. The real RSX writes them in microseconds.
    fn after_ticks(&mut self, b: &Backend, now_ms: u64) {
        // SAFETY: takes the flag.
        if unsafe { sys::cellGcm_take_flip_pending() } != 0 {
            self.present_guest_frame(b.present);
            self.last_flip = flips();
        }
        self.drain();
        self.stats.report();

        // Window events every 4 ms, not every pass: SDL_PollEvent also polls every input
        // device, and once per pass it was a quarter of this thread's busy time.
        let pnow = now_us();
        let pump = pnow - self.pump_us >= 4000;
        if pump {
            self.pump_us = pnow;
        }
        #[cfg(target_vendor = "apple")]
        if super::load_stats::on() {
            // SAFETY: reads the totals this thread writes.
            let (pres, drain) = unsafe { (sys::g_rt_present_total_us, sys::g_rt_drain_total_us) };
            let p = &mut self.pass;
            if p.pass_us == 0 {
                super::load_stats::stat(format_args!("first event pump"));
            } else if pnow - p.pass_us >= 100_000 {
                #[allow(clippy::cast_precision_loss)]
                let ms = (pnow - p.pass_us) as f64 / 1e3;
                p.worst_ms = p.worst_ms.max(ms);
                #[allow(clippy::cast_precision_loss)]
                super::load_stats::stat(format_args!(
                    "main thread {ms:.0} ms without pumping events (present {:.0}, FIFO drain {:.0}; longest so far {:.0})",
                    (pres - p.present0) as f64 / 1e3,
                    (drain - p.drain0) as f64 / 1e3,
                    p.worst_ms
                ));
            }
            (p.pass_us, p.present0, p.drain0) = (pnow, pres, drain);
        }
        self.quit_check(b, pump);

        // Present on a guest flip, once per flip: a present on a fixed clock can catch the
        // drain mid-frame and flash a partial one, and presenting without taking the pending
        // flag showed the frame again (or the next one early), which hitched ship landings.
        let fc = flips();
        if fc != self.last_flip {
            // SAFETY: takes the flag.
            let _ = unsafe { sys::cellGcm_take_flip_pending() };
            self.present_guest_frame(b.present);
            self.last_flip = fc;
        } else if world::held() || unsafe { sys::rsx_host_ui_modal() } != 0 {
            // The world is held under the settings menu, or the save screen or a message dialog
            // waits on the player, and the game may have stopped flipping: present its last
            // frame again once no flip has come for 100 ms, at ~30 Hz (held: ~60).
            if self.modal.due(now_ms, self.last_flip, world::held()) {
                // SAFETY: the backend's present, on this thread.
                unsafe { (b.present)() };
            }
        } else if fc == 0 && now_ms - self.last_free_present_ms >= 500 {
            // Before the first flip, presents only keep a fresh window from staying blank:
            // twice a second (every pass would be a full readback on Vulkan, starving the guest).
            self.last_free_present_ms = now_ms;
            // SAFETY: the backend's present, on this thread.
            unsafe { (b.present)() };
        }
    }
}

/// Runs the frame clock on the calling thread, for good (Apple: Cocoa creates and pumps windows
/// on the process's main thread).
pub fn run() -> ! {
    let title = std::env::var("PS3_TITLE")
        .ok()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "ps3recomp".into());
    let title = CString::new(title).unwrap_or_default();
    let wait = Wait::from_env();
    if wait.wake {
        let _ = WALKER.set(std::thread::current());
        // SAFETY: the hook is read by guest threads after this store; it is set before the
        // backend starts and the guest can only call it once the game runs.
        unsafe { sys::g_gcm_wake_walker = Some(walker_wake) };
    }
    #[cfg(target_os = "android")]
    // Named before the window opens: SDL attaches this thread to Java under its name then.
    // SAFETY: PR_SET_NAME with a NUL-terminated name.
    unsafe {
        libc::prctl(libc::PR_SET_NAME, c"rsx frame clock".as_ptr(), 0, 0, 0);
    }
    elog!(
        "[hosttid] {} rsx frame clock / FIFO walker",
        sys::host_tid()
    );
    // Names the thread and, on macOS, puts the walker in the top scheduling class beside the
    // main PPU thread (it is on the frame's critical path).
    let _ = perihelion_runtime::thread::thread_started(c"rsx walker");
    #[cfg(target_vendor = "apple")]
    super::load_stats::stat(format_args!("renderer init starts"));
    // SAFETY: a physical core of its own on SMT CPUs with 6+ cores (sys_timer.c quiet cores).
    #[cfg(windows)]
    unsafe {
        sys::aph_cpu_role(0);
    }
    crate::shader_keys::aph_shader_keys_register();
    crate::savesync_menu::aph_savesync_register();
    #[cfg(target_os = "android")]
    // SAFETY: registers the heat-state text for the [perf] line.
    unsafe {
        sys::rsx_host_ui_set_perf_extra(Some(super::android::perf_extra_fn()));
    }
    crate::aspect::aph_aspect_start();
    let (name, backend) = init_backend(&title);
    #[cfg(not(target_os = "android"))]
    if let Some(code) = no_renderer_exit(backend.is_some()) {
        // Without a backend nothing drains the FIFO or checks for quit: the game would sit on
        // its sync-fence labels for good (macOS and iOS did, when Vulkan and the null backend
        // both failed).
        sys::err(if cfg!(target_os = "linux") {
            "Aphelion could not start Vulkan. See the [RSX vulkan] messages above.\n\
             Check the Vulkan driver and display session with vulkaninfo --summary.\n"
        } else {
            "[rsx] no renderer could start; see the [RSX vulkan] messages above\n"
        });
        sys::exit_now(code);
    }
    #[cfg(target_vendor = "apple")]
    super::load_stats::stat(format_args!("renderer init done"));
    elog!(
        "[rsx] {name} backend init {}",
        if backend.is_some() {
            "OK -- window open"
        } else {
            "FAILED"
        }
    );
    #[cfg(target_os = "android")]
    if backend.is_none() {
        super::android::log::drain();
        // SAFETY: a blocking message box with C strings.
        unsafe {
            sys::SDL_ShowSimpleMessageBox(
                0x10, // SDL_MESSAGEBOX_ERROR
                c"Aphelion graphics unavailable".as_ptr(),
                c"The Vulkan renderer could not start on this device.\n\nOpen Diagnostics > Last game log in the launcher to see the Vulkan error. If the lines are missing, turn on Logging and try again, then share log.txt.".as_ptr(),
                std::ptr::null_mut(),
            );
        }
        std::process::exit(1);
    }

    let mut clock = Clock {
        backend,
        wait,
        stats: ThreadStats {
            on: std::env::var_os("RSX_THREAD_STATS").is_some(),
            t0: 0,
            drain_us: 0,
            present_us: 0,
        },
        stall: stall::Watch::from_env(),
        modal: modal_present::Clock::new(),
        last_flip: 0,
        pump_us: 0,
        quit: None,
        last_free_present_ms: 0,
        #[cfg(target_vendor = "apple")]
        pass: PassStats::default(),
        #[cfg(windows)]
        memlog: super::memlog::MemLog::default(),
    };
    // The vblank beat, on the microsecond clock: `APH_VBLANK_HZ`, or the rate the frame-rate cap
    // needs ([`crate::ffi::ui::aph_vblank_us`]), read every tick so a cap at the display's
    // refresh follows the display.
    let mut tick_us = crate::ffi::ui::aph_vblank_us();
    let mut next_tick = now_us();
    loop {
        clock.pass(&mut tick_us, &mut next_tick);
    }
}

/// The frame clock on a thread of its own (4 MB stack).
pub fn start() {
    let started = std::thread::Builder::new()
        .name("rsx frame clock".into())
        .stack_size(4 << 20)
        .spawn(|| run());
    if let Err(e) = started {
        elog!("[rsx] could not start the frame clock thread: {e}");
        sys::exit_now(1);
    }
}

#[cfg(test)]
mod tests {
    use super::{leading_i64, no_renderer_exit};

    #[test]
    fn no_backend_ends_the_game() {
        // macOS and iOS used to go on without one: no drain, no quit check, a hang.
        assert_eq!(no_renderer_exit(false), Some(3));
        assert_eq!(no_renderer_exit(true), None);
    }

    #[test]
    fn numbers_read_like_atoll() {
        assert_eq!(leading_i64("250"), 250);
        assert_eq!(leading_i64(" 12us"), 12);
        assert_eq!(leading_i64("-3"), -3);
        assert_eq!(leading_i64("x"), 0);
    }
}
