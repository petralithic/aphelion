//! No GPU work while the iPhone or iPad app is in the background.
//!
//! iOS stops an app that submits GPU work from the background. The renderer (Perihelion's
//! `rsx_vulkan_backend.c`) loads Vulkan by `dlopen` of `PS3RECOMP_VULKAN_LIBRARY` and takes every
//! function from that library's `vkGetInstanceProcAddr`. The iOS shell (games/acit/ios/shell)
//! points that variable at the app's own executable, whose `vkGetInstanceProcAddr` is the one
//! here: it forwards everything to the real loader (`APH_VULKAN_LOADER`) except the calls that
//! put work on the GPU (queue submits, presents and image acquires), which wait at a gate while
//! the app is inactive. The shell closes the gate when its scene deactivates and opens it when
//! the scene is active again ([`aph_ios_gpu_pause`]).
//!
//! The game's frame loop runs on the main thread (SDL calls the game's main there), and the main
//! thread delivers the foreground notification, so a main-thread call waiting at the gate keeps
//! the run loop turning; any other thread sleeps on a condition variable. Closing the gate waits
//! for calls already past it, then for the queues they used to go idle, so nothing is left
//! running on the GPU when the app goes to the background.

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

pub type Handle = *mut c_void;
pub type VoidFn = unsafe extern "C" fn();
type GetProcAddr = unsafe extern "C" fn(Handle, *const c_char) -> Option<VoidFn>;
type QueueSubmit = unsafe extern "C" fn(Handle, u32, *const c_void, u64) -> i32;
type QueuePresent = unsafe extern "C" fn(Handle, *const c_void) -> i32;
type DestroyDevice = unsafe extern "C" fn(Handle, *const c_void);
type AcquireNextImage = unsafe extern "C" fn(Handle, u64, u64, u64, u64, *mut u32) -> i32;
type AcquireNextImage2 = unsafe extern "C" fn(Handle, *const c_void, *mut u32) -> i32;
type QueueWaitIdle = unsafe extern "C" fn(Handle) -> i32;

/// `VK_ERROR_INITIALIZATION_FAILED`: the real loader or function is missing.
pub const VK_ERROR_INITIALIZATION_FAILED: i32 = -3;

#[derive(Default)]
struct Gate {
    paused: bool,
    /// Calls past the gate and not yet returned.
    inflight: u32,
    /// Calls that waited at the gate since it last closed.
    held: u32,
    since: Option<Instant>,
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    paused: false,
    inflight: 0,
    held: 0,
    since: None,
});
static OPEN: Condvar = Condvar::new();
/// The first instance the renderer asked functions for: device functions come from the real
/// loader's trampolines for it, which dispatch on the queue or device handle.
static INSTANCE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// The queues work went to, for the drain when the gate closes. Held for the whole drain, so a
/// device can't be destroyed under it.
static QUEUES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// The real loader's `vkGetInstanceProcAddr`.
fn real_gipa() -> Option<GetProcAddr> {
    static REAL: OnceLock<usize> = OnceLock::new();
    let p = *REAL.get_or_init(|| {
        let Some(path) = std::env::var_os("APH_VULKAN_LOADER") else {
            eprintln!("[ios] APH_VULKAN_LOADER is not set: no Vulkan loader to forward to");
            return 0;
        };
        let Ok(path) = std::ffi::CString::new(path.as_encoded_bytes()) else {
            return 0;
        };
        // SAFETY: a NUL-terminated path; the handle stays open for the life of the process.
        let lib = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if lib.is_null() {
            eprintln!(
                "[ios] cannot open the Vulkan loader {}",
                path.to_string_lossy()
            );
            return 0;
        }
        // SAFETY: an open handle and a NUL-terminated name.
        unsafe { libc::dlsym(lib, c"vkGetInstanceProcAddr".as_ptr()) as usize }
    });
    // SAFETY: a nonzero `p` is the loader's vkGetInstanceProcAddr.
    (p != 0).then(|| unsafe { std::mem::transmute::<usize, GetProcAddr>(p) })
}

/// The real loader's function `name`, for the instance seen first.
pub fn real(slot: &AtomicUsize, name: &CStr) -> usize {
    let cached = slot.load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let Some(gipa) = real_gipa() else { return 0 };
    // SAFETY: the loader's own lookup with a NUL-terminated name.
    let f =
        unsafe { gipa(INSTANCE.load(Ordering::Acquire), name.as_ptr()) }.map_or(0, |f| f as usize);
    slot.store(f, Ordering::Release);
    f
}

fn is_main_thread() -> bool {
    // SAFETY: no arguments; true on the process's main thread.
    unsafe { libc::pthread_main_np() == 1 }
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: u8) -> i32;
}

/// Waits while the gate is closed, then counts the caller in.
fn enter(queue: Handle) {
    let mut g = GATE.lock().unwrap_or_else(PoisonError::into_inner);
    if g.paused {
        g.held += 1;
        if g.held == 1 {
            eprintln!(
                "[ios] GPU work held at the gate ({} thread)",
                if is_main_thread() { "main" } else { "other" }
            );
        }
    }
    while g.paused {
        if is_main_thread() {
            // The main thread hears about the return to the foreground: keep its run loop
            // turning while it waits.
            drop(g);
            // SAFETY: CoreFoundation's own mode constant, on the main thread's run loop.
            unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, 0) };
            g = GATE.lock().unwrap_or_else(PoisonError::into_inner);
        } else {
            g = OPEN
                .wait_timeout(g, Duration::from_millis(100))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
    g.inflight += 1;
    drop(g);
    if !queue.is_null() {
        let mut q = QUEUES.lock().unwrap_or_else(PoisonError::into_inner);
        if !q.contains(&(queue as usize)) {
            q.push(queue as usize);
        }
    }
}

fn leave() {
    let mut g = GATE.lock().unwrap_or_else(PoisonError::into_inner);
    g.inflight = g.inflight.saturating_sub(1);
    drop(g);
    OPEN.notify_all();
}

/// Closes (`paused`) or opens the gate. Closing waits up to 2 s for the calls already past the
/// gate, then for the queues they used to go idle. Called by the iOS shell on the main thread.
#[unsafe(no_mangle)]
pub extern "C" fn aph_ios_gpu_pause(paused: bool) {
    let mut g = GATE.lock().unwrap_or_else(PoisonError::into_inner);
    if g.paused == paused {
        return;
    }
    g.paused = paused;
    if paused {
        g.held = 0;
        g.since = Some(Instant::now());
        let end = Instant::now() + Duration::from_secs(2);
        while g.inflight > 0 && Instant::now() < end {
            g = OPEN
                .wait_timeout(g, Duration::from_millis(10))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let busy = g.inflight;
        drop(g);
        // vkQueueWaitIdle needs the queue to itself: only once every call past the gate is out.
        let drained = if busy == 0 { drain() } else { 0 };
        eprintln!(
            "[ios] GPU work paused (app inactive); {drained} queue(s) idle, {busy} call(s) still running"
        );
    } else {
        let secs = g.since.take().map_or(0.0, |t| t.elapsed().as_secs_f64());
        let held = g.held;
        drop(g);
        OPEN.notify_all();
        eprintln!("[ios] GPU work resumed after {secs:.1} s; {held} call(s) waited");
    }
}

/// Waits for every queue work went to to finish. Only with the gate closed and no call past it,
/// so no other thread is using those queues.
fn drain() -> usize {
    static WAIT_IDLE: AtomicUsize = AtomicUsize::new(0);
    let f = real(&WAIT_IDLE, c"vkQueueWaitIdle");
    if f == 0 {
        return 0;
    }
    // SAFETY: the loader's vkQueueWaitIdle.
    let wait_idle = unsafe { std::mem::transmute::<usize, QueueWaitIdle>(f) };
    let queues = QUEUES.lock().unwrap_or_else(PoisonError::into_inner);
    for &q in queues.iter() {
        // SAFETY: a queue the renderer submitted to; nothing else is using it (see above).
        unsafe { wait_idle(q as Handle) };
    }
    queues.len()
}

macro_rules! gated {
    ($slot:ident, $name:literal, $ty:ty, $queue:expr, $call:expr) => {{
        static $slot: AtomicUsize = AtomicUsize::new(0);
        let f = real(&$slot, $name);
        if f == 0 {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        // SAFETY: the loader's function of this name, with its Vulkan signature.
        let f = unsafe { std::mem::transmute::<usize, $ty>(f) };
        enter($queue);
        let r = ($call)(f);
        leave();
        r
    }};
}

unsafe extern "C" fn queue_submit(q: Handle, n: u32, s: *const c_void, fence: u64) -> i32 {
    gated!(F, c"vkQueueSubmit", QueueSubmit, q, |f: QueueSubmit| {
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(q, n, s, fence) }
    })
}

unsafe extern "C" fn queue_submit2(q: Handle, n: u32, s: *const c_void, fence: u64) -> i32 {
    gated!(F, c"vkQueueSubmit2", QueueSubmit, q, |f: QueueSubmit| {
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(q, n, s, fence) }
    })
}

unsafe extern "C" fn queue_submit2_khr(q: Handle, n: u32, s: *const c_void, fence: u64) -> i32 {
    gated!(F, c"vkQueueSubmit2KHR", QueueSubmit, q, |f: QueueSubmit| {
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(q, n, s, fence) }
    })
}

unsafe extern "C" fn queue_present(q: Handle, info: *const c_void) -> i32 {
    gated!(
        F,
        c"vkQueuePresentKHR",
        QueuePresent,
        q,
        |f: QueuePresent| {
            // SAFETY: the caller's arguments, passed through.
            unsafe { f(q, info) }
        }
    )
}

unsafe extern "C" fn acquire_next_image(
    d: Handle,
    sc: u64,
    timeout: u64,
    sem: u64,
    fence: u64,
    idx: *mut u32,
) -> i32 {
    gated!(
        F,
        c"vkAcquireNextImageKHR",
        AcquireNextImage,
        std::ptr::null_mut(),
        |f: AcquireNextImage| {
            // SAFETY: the caller's arguments, passed through.
            unsafe { f(d, sc, timeout, sem, fence, idx) }
        }
    )
}

unsafe extern "C" fn acquire_next_image2(d: Handle, info: *const c_void, idx: *mut u32) -> i32 {
    gated!(
        F,
        c"vkAcquireNextImage2KHR",
        AcquireNextImage2,
        std::ptr::null_mut(),
        |f: AcquireNextImage2| {
            // SAFETY: the caller's arguments, passed through.
            unsafe { f(d, info, idx) }
        }
    )
}

/// `vkDestroyDevice`, forgetting the queues first: they go with the device, and the next drain
/// would wait on freed handles. Another device's queues come back with its next submit.
unsafe extern "C" fn destroy_device(device: Handle, allocator: *const c_void) {
    static F: AtomicUsize = AtomicUsize::new(0);
    let f = real(&F, c"vkDestroyDevice");
    if f == 0 {
        return;
    }
    let mut queues = QUEUES.lock().unwrap_or_else(PoisonError::into_inner);
    queues.clear();
    // SAFETY: the loader's vkDestroyDevice with the caller's arguments; no drain runs (it holds
    // the queue list).
    unsafe { std::mem::transmute::<usize, DestroyDevice>(f)(device, allocator) };
}

/// The gated function for `name`, if it is one.
fn gated_fn(name: &CStr) -> Option<VoidFn> {
    #[cfg(target_abi = "sim")]
    if let Some(f) = crate::ios_sim_draw::gated_fn(name) {
        return Some(f);
    }
    let f: usize = match name.to_bytes() {
        b"vkQueueSubmit" => queue_submit as *const () as usize,
        b"vkQueueSubmit2" => queue_submit2 as *const () as usize,
        b"vkQueueSubmit2KHR" => queue_submit2_khr as *const () as usize,
        b"vkQueuePresentKHR" => queue_present as *const () as usize,
        b"vkAcquireNextImageKHR" => acquire_next_image as *const () as usize,
        b"vkAcquireNextImage2KHR" => acquire_next_image2 as *const () as usize,
        b"vkDestroyDevice" => destroy_device as *const () as usize,
        b"vkGetDeviceProcAddr" => vk_get_device_proc_addr as *const () as usize,
        b"vkGetInstanceProcAddr" => vkGetInstanceProcAddr as *const () as usize,
        _ => return None,
    };
    // SAFETY: each is an `extern "C"` function with the Vulkan signature of `name`.
    Some(unsafe { std::mem::transmute::<usize, VoidFn>(f) })
}

unsafe extern "C" fn vk_get_device_proc_addr(
    device: Handle,
    name: *const c_char,
) -> Option<VoidFn> {
    if name.is_null() {
        return None;
    }
    // SAFETY: the caller's NUL-terminated function name.
    let n = unsafe { CStr::from_ptr(name) };
    if let Some(f) = gated_fn(n) {
        return Some(f);
    }
    static REAL_GDPA: AtomicUsize = AtomicUsize::new(0);
    let f = real(&REAL_GDPA, c"vkGetDeviceProcAddr");
    if f == 0 {
        return None;
    }
    // SAFETY: the loader's vkGetDeviceProcAddr, with the caller's arguments.
    unsafe { std::mem::transmute::<usize, GetProcAddr>(f)(device, name) }
}

/// The Vulkan entry point the renderer and SDL find in the app's executable (see the module
/// docs): the real loader's, with the GPU-work calls gated.
///
/// # Safety
/// Vulkan's contract for `vkGetInstanceProcAddr`.
#[allow(non_snake_case)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vkGetInstanceProcAddr(
    instance: Handle,
    name: *const c_char,
) -> Option<VoidFn> {
    if name.is_null() {
        return None;
    }
    if !instance.is_null() {
        let _ = INSTANCE.compare_exchange(
            std::ptr::null_mut(),
            instance,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
    // SAFETY: the caller's NUL-terminated function name.
    let n = unsafe { CStr::from_ptr(name) };
    if let Some(f) = gated_fn(n) {
        return Some(f);
    }
    // SAFETY: the loader's own lookup with the caller's arguments.
    real_gipa().and_then(|gipa| unsafe { gipa(instance, name) })
}
