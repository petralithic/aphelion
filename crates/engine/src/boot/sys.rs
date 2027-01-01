//! What the boot code needs from the runtime (Perihelion's C and C++), and small host helpers.
//!
//! Every runtime function the frame clock calls is declared here, once, so the unsafe boundary
//! is one list. The helpers give the clock one monotonic microsecond clock, the host thread id
//! the runtime logs use, and a stderr that reaches the same file the C side writes on every
//! platform.

use std::ffi::{c_char, c_int, c_uint, c_void};
use std::sync::OnceLock;
use std::time::Instant;

unsafe extern "C" {
    // The GCM half of the frame clock (cellGcmSys.c).
    pub fn cellGcmTickVBlank();
    pub fn cellGcmTickFlip();
    pub fn cellGcm_take_flip_pending() -> c_int;
    pub fn cellGcm_rsx_process_fifo();
    pub fn cellGcm_flip_request_count() -> c_uint;
    pub fn cellGcm_fifo_pending() -> c_int;
    /// Called by a guest thread that moved `put` and wants the walker to drain now.
    pub static mut g_gcm_wake_walker: Option<unsafe extern "C" fn()>;

    // The stall watch (sys_ppu_thread.c).
    pub fn ppu_threads_dump_stacks(main_ctx: *mut c_void);
    /// Perihelion `spu::watch`: `APH_LINE_RING`, the watched line's recent history.
    pub fn aph_ring_dump();

    // Timeline and clocks (sys_timer.c, cellGcmSys.c).
    pub fn ps3_tl(ev: c_char, a: u32, b: u32);
    pub fn ps3_tl_at(t: u64, ev: c_char, a: u32, b: u32);
    pub fn ps3_qpc_us() -> u64;

    // The renderer's host UI and the frame clock's totals (rsx_host_ui, rsx_draw_engine.c).
    pub fn rsx_host_ui_modal() -> c_int;
    pub fn rsx_host_ui_quit_requested() -> c_int;
    pub static mut g_rt_drain_total_us: u64;
    pub static mut g_rt_present_total_us: u64;

    // Saves (cellSaveData.c): no new save after this; how many are still writing.
    pub fn ps3_savedata_close() -> c_int;
    pub fn ps3_savedata_busy() -> c_int;

    // The Vulkan RSX backend (rsx_vulkan_backend.h).
    pub fn rsx_vulkan_backend_init(w: u32, h: u32, title: *const c_char) -> c_int;
    pub fn rsx_vulkan_backend_present();
    pub fn rsx_vulkan_backend_pump_messages() -> c_int;

    /// C stdio's flush; `fflush(NULL)` flushes every open stream.
    pub fn fflush(stream: *mut c_void) -> c_int;
}

// The headless software backend: desktop Unix only (Windows has none, Android needs Vulkan).
#[cfg(all(unix, not(target_os = "android")))]
unsafe extern "C" {
    pub fn rsx_null_backend_init(w: u32, h: u32, title: *const c_char) -> c_int;
    pub fn rsx_null_backend_present();
    pub fn rsx_null_backend_pump_messages() -> c_int;
}

#[cfg(windows)]
unsafe extern "C" {
    /// sys_timer.c: 0 puts the calling thread (the FIFO walker) on a quiet core of its own.
    pub fn aph_cpu_role(role: c_int);
    /// sys_timer.c: few CPU threads, so spins stay short.
    pub fn aph_few_cpus() -> c_int;
    /// The CRT's write to a descriptor: fd 2 is log.txt in a windowed game.
    fn _write(fd: c_int, buf: *const c_void, count: c_uint) -> c_int;
}

unsafe extern "C" {
    /// Perihelion: the text to put after each `[perf]` line.
    pub fn rsx_host_ui_set_perf_extra(f: Option<unsafe extern "C" fn() -> *const c_char>);
}

#[cfg(target_os = "android")]
unsafe extern "C" {
    pub fn SDL_ShowSimpleMessageBox(
        flags: u32,
        title: *const c_char,
        message: *const c_char,
        window: *mut c_void,
    ) -> c_int;
}

/// Microseconds on one monotonic clock since the first call.
pub fn now_us() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    u64::try_from(ORIGIN.get_or_init(Instant::now).elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// The host thread id the runtime's `[hosttid]` lines use (the kernel's id on Linux and
/// Android, which the Android log pump names threads by).
pub fn host_tid() -> u64 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: gettid has no preconditions.
    return u64::try_from(unsafe { libc::gettid() }).unwrap_or(0);
    #[cfg(target_vendor = "apple")]
    {
        let mut tid = 0u64;
        // SAFETY: a null thread asks for the calling thread's id.
        unsafe { libc::pthread_threadid_np(0, &raw mut tid) };
        return tid;
    }
    #[cfg(windows)]
    // SAFETY: GetCurrentThreadId has no preconditions.
    return u64::from(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() });
    #[allow(unreachable_code)]
    0
}

/// Sets an environment variable where C code reads it too: on Windows the C runtime keeps its own
/// copy, which `std::env::set_var` does not reach. Call before the game's threads start.
pub fn put_env(k: &str, v: &str) {
    #[cfg(windows)]
    super::windows::put_env(k, v);
    #[cfg(not(windows))]
    if !k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0') {
        // SAFETY: boot runs this before the threads that read the environment.
        unsafe { std::env::set_var(k, v) };
    }
}

/// Writes `text` to stderr's descriptor, where the C side's lines go too (on Windows the CRT's
/// fd 2, which a windowed game points at log.txt; Rust's own stderr is the Win32 handle).
pub fn err(text: &str) {
    #[cfg(windows)]
    for chunk in text.as_bytes().chunks(1 << 20) {
        // SAFETY: a plain write of a live buffer; chunks keep the length in range.
        unsafe { _write(2, chunk.as_ptr().cast(), chunk.len() as c_uint) };
    }
    #[cfg(not(windows))]
    {
        use std::io::Write;
        let _ = std::io::stderr().write_all(text.as_bytes());
    }
}

/// `eprintln!` through [`err`].
macro_rules! elog {
    ($($t:tt)*) => { $crate::boot::sys::err(&format!("{}\n", format_args!($($t)*))) };
}
pub(crate) use elog;

/// Flushes C stdio and Rust's stdout before the process leaves without unwinding.
pub fn flush_all() {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    // SAFETY: fflush(NULL) flushes every C stream.
    unsafe { fflush(std::ptr::null_mut()) };
}

/// Ends the process at once with `code`: guest threads are still running, and an orderly exit
/// would wait on them or run destructors under them.
pub fn exit_now(code: i32) -> ! {
    flush_all();
    #[cfg(windows)]
    // SAFETY: terminates this process.
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        TerminateProcess(GetCurrentProcess(), code as u32);
    }
    #[cfg(unix)]
    // SAFETY: _exit ends the process without running exit handlers.
    unsafe {
        libc::_exit(code)
    }
    #[allow(unreachable_code)]
    std::process::abort()
}
