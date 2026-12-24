//! The game's threads on the device's cores: the plan ([`super::plan::plan`]) applied, host
//! threads named and placed as the log announces them, helper placement for the runtime, and
//! the `[sched]` report.

use super::log::direct;
use super::plan::{self, Cpus, GuestNames, Plan};
use std::ffi::{c_char, c_int, c_long};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Set once, by [`cpu_policy`] in the launch, before the game's threads start; read by every
/// thread placing itself.
struct Policy {
    plan: Plan,
    /// `APH_SOUND_CPU`: 0 the shared cores, 1 those and the top core, 2 the shared cores at a
    /// raised priority, 3 the top core alone.
    sound_cpu: i64,
    /// `APH_FIOS_LITTLE` (not 0): the game's file-streaming threads on the small cores.
    fios_little: bool,
}

static POLICY: OnceLock<Policy> = OnceLock::new();

fn set_of(cpus: Cpus) -> libc::cpu_set_t {
    // SAFETY: a zeroed cpu_set_t is the empty set.
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    for c in (0..64).filter(|c| cpus & (1 << c) != 0) {
        // SAFETY: c < 64 fits a cpu_set_t (1024 CPUs).
        unsafe { libc::CPU_SET(c, &mut set) };
    }
    set
}

/// `sched_setaffinity` for thread `tid` (0: the calling thread). True when it took.
fn place(tid: u64, cpus: Cpus) -> bool {
    let set = set_of(cpus);
    // SAFETY: a full cpu_set_t of its own size.
    unsafe {
        libc::sched_setaffinity(
            tid as libc::pid_t,
            size_of::<libc::cpu_set_t>(),
            &raw const set,
        ) == 0
    }
}

fn env_i64(k: &str) -> Option<i64> {
    std::env::var(k).ok().map(|v| {
        let v = v.trim_start();
        let n = v
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'-')
            .count();
        v[..n].parse().unwrap_or(0)
    })
}

/// Reads each core's capacity and places the process; called once, after the settings files.
pub fn cpu_policy() {
    let caps: Vec<i64> = (0..32)
        .map_while(|c| {
            std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{c}/cpu_capacity")).ok()
        })
        .map(|s| s.trim().parse().unwrap_or(0))
        .collect();
    let mode =
        env_i64("APH_CPUS").filter(|_| std::env::var("APH_CPUS").is_ok_and(|v| !v.is_empty()));
    // atoi: an unset or empty APH_CPUS is mode 2.
    let spill = std::env::var("APH_SPU_SPILL").is_ok_and(|v| v.starts_with('1'));
    #[allow(clippy::cast_possible_truncation)]
    let Some(p) = plan::plan(
        &caps,
        mode.unwrap_or(2) as i32,
        env_i64("APH_TEST_FAST"),
        spill,
    ) else {
        return;
    };
    if let Some(fast) = p.fast {
        place(0, fast);
    }
    // The top core is the main thread's (crates/engine/src/acit/waits.rs).
    crate::acit::waits::g_acit_main_core_own.store(i32::from(p.main_core_own), Ordering::Relaxed);
    direct(&p.line());
    if p.spill {
        direct("[android] SPU lanes: mid and small cores (APH_SPU_SPILL)");
    }
    let _ = POLICY.set(Policy {
        plan: p,
        sound_cpu: env_i64("APH_SOUND_CPU").unwrap_or(0),
        fios_little: !std::env::var("APH_FIOS_LITTLE").is_ok_and(|v| v.starts_with('0')),
    });
}

/// The threads `[sched]` reports: the main thread, the SPU lanes, the render threads and the
/// first SPURS kernel (sound). Filled as they are named.
static SCHED: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Named {
    guests: Option<GuestNames>,
    kernels: u32,
    kernel_seen: bool,
    slack_lines: u32,
}

static NAMED: Mutex<Named> = Mutex::new(Named {
    guests: None,
    kernels: 0,
    kernel_seen: false,
    slack_lines: 0,
});

/// A log line that may announce a host thread ([`plan::thread_named`]): the thread is named,
/// told to the profiler and placed. Host threads named after what the runtime says they are, so
/// a profiler, `top -H` and the companion's status page show "PPU main thread" or "spu w2.0"
/// rather than the process name sixty times over.
pub fn announced(line: &str) {
    let mut st = NAMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let guests = st.guests.get_or_insert_with(GuestNames::default);
    let Some((tid, name)) = plan::thread_named(line, guests) else {
        return;
    };
    let _ = std::fs::write(format!("/proc/self/task/{tid}/comm"), &name);
    if let Ok(c) = std::ffi::CString::new(name.as_str()) {
        // SAFETY: a NUL-terminated name for the profiler's thread table.
        unsafe { crate::profiler::acit_perf_thread(tid as std::ffi::c_ulong, c.as_ptr()) };
    }
    let is = |p: &str| name.starts_with(p);
    let first_kernel = name == "spurs kernel" && !std::mem::replace(&mut st.kernel_seen, true);
    if is("PPU main") || is("spu w") || is("rsx") || first_kernel {
        let mut s = SCHED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if s.len() < 16 {
            s.push((tid, name.clone()));
        }
    }
    // The first SPURS kernel is the sound synthesizer's. On the shared cores it saturates at loud
    // moments and the sound stretches, with no dropouts; on the top core it keeps up, but where
    // the main thread is the limit that costs far more (the moon: 37 fps shared, 33 and 27 with
    // modes 1 and 3; Great Clock D gains 1-2).
    let sound = name == "spurs kernel" && {
        st.kernels += 1;
        st.kernels == 1
    };
    if let Some(pol) = POLICY.get() {
        let p = &pol.plan;
        // The game's file-streaming threads (FIOS: "fios mediathread" x7, "fios scheduler" x3)
        // go to the small cores, which no other game thread uses: on the shared cores every
        // timed wake was a chance to preempt the render thread or an SPU lane.
        if pol.fios_little && p.others_on && p.spare != 0 && is("fios") {
            place(tid, p.spare);
        } else if p.others_on
            && sound
            && pol.sound_cpu == 3
            && let Some(top) = p.top
        {
            place(tid, 1 << top);
        } else if p.others_on
            && (!sound || pol.sound_cpu == 0 || pol.sound_cpu == 2)
            && !is("PPU main")
        {
            place(tid, if is("spu w") { p.lane } else { p.others });
        }
        if sound && pol.sound_cpu == 2 {
            // SAFETY: a priority for a thread of this process.
            unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, -10) };
        }
    }
    // The timer slack each busy thread really has (the launch sets 1 ns before they start), so
    // a log shows that it took.
    if st.slack_lines < 12 && (is("PPU main") || is("rsx") || is("spu w") || is("spurs")) {
        // Under /proc/<tid>, not under task/, and another thread's may need a right apps lack.
        let ns = std::fs::read_to_string(format!("/proc/{tid}/timerslack_ns"))
            .map_or_else(|_| "unknown".to_owned(), |s| format!("{} ns", s.trim()));
        direct(&format!("[android] {name}: timer slack {ns}"));
        st.slack_lines += 1;
    }
}

fn spare() -> Option<Cpus> {
    POLICY.get().map(|p| p.plan.spare).filter(|&s| s != 0)
}

/// `int aph_little_thread(void)`: a light thread that wakes often at a raised priority (the
/// cellAudio mixer, AAudio's callback) to the small cores; made by game threads, they inherited
/// the fast set, the main thread's top core included. 0 where no small cores are kept apart.
#[unsafe(no_mangle)]
pub extern "C" fn aph_little_thread() -> c_int {
    match (POLICY.get(), spare()) {
        (Some(p), Some(s)) if p.plan.others_on => c_int::from(place(0, s)),
        _ => 0,
    }
}

fn name_self(name: *const c_char) {
    if !name.is_null() {
        // SAFETY: the caller's NUL-terminated name; the kernel copies 15 bytes.
        unsafe { libc::prctl(libc::PR_SET_NAME, name, 0, 0, 0) };
    }
}

/// `void acit_background_thread(const char*)`: a helper whose timing does not matter (button
/// prompt scans, the profiler) to the small cores at a low priority, named for the profiler.
///
/// # Safety
/// `name` is null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_background_thread(name: *const c_char) {
    name_self(name);
    if let Some(s) = spare() {
        place(0, s);
    }
    // SAFETY: this thread's own priority.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::gettid() as libc::id_t, 10) };
}

/// `void aph_place_helper(const char*, int)`: a helper the frame does not wait on directly but
/// that should not lag (the Vulkan backend's pipeline builds): the mid and small cores, never
/// the top one. `background` != 0: as [`acit_background_thread`].
///
/// # Safety
/// `name` is null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_place_helper(name: *const c_char, background: c_int) {
    if background != 0 {
        // SAFETY: as the caller's.
        unsafe { acit_background_thread(name) };
        return;
    }
    name_self(name);
    if let (Some(p), Some(s)) = (POLICY.get(), spare())
        && p.plan.others_on
    {
        place(0, p.plan.others | s);
    }
}

/// The core swap A/B the companion's Status page reads; the swap is not on main, so it stays
/// all zero.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static g_acit_ab: [AtomicI64; 6] = [const { AtomicI64::new(0) }; 6];
const _: () = assert!(size_of::<c_long>() == size_of::<AtomicI64>());

fn schedstat(tid: u64) -> Option<(u64, u64)> {
    let s = std::fs::read_to_string(format!("/proc/self/task/{tid}/schedstat")).ok()?;
    let mut it = s.split_whitespace().map(str::parse::<u64>);
    Some((it.next()?.ok()?, it.next()?.ok()?))
}

fn nice(tid: u64) -> i32 {
    // SAFETY: errno reset, then getpriority, whose -1 is a value as well as an error.
    unsafe {
        *libc::__errno() = 0;
        let n = libc::getpriority(libc::PRIO_PROCESS, tid as libc::id_t);
        if *libc::__errno() != 0 { 99 } else { n }
    }
}

/// `[sched]` every 10 s: for each key thread, ms a second on a core and ms a second runnable but
/// waiting for one, with its nice. The four mid cores carry the SPU lanes, the render threads and
/// the sound kernel together; this says whether the ones the main thread waits on are kept
/// waiting for a core. Then the threads named in `MORE`, all threads of a name summed.
#[allow(clippy::cast_precision_loss)]
fn sched_thread() {
    const MORE: [&str; 6] = [
        "cellAudio mix",
        "syn_tick_timer_",
        "snd_stream_thre",
        "fios mediathrea",
        "fios scheduler",
        "Bink Audio",
    ];
    // SAFETY: names and places this thread.
    unsafe { acit_background_thread(c"sched stats".as_ptr()) };
    let mut prev_key: Vec<(u64, u64, u64)> = Vec::new();
    let mut prev_more: Vec<(u64, u64, u64)> = Vec::new();
    let mut a = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(10));
        let secs = a.elapsed().as_secs_f64();
        a = std::time::Instant::now();
        // Smaller than before: the id is another thread's now, with a count of its own.
        let rate = |now: u64, then: u64| now.saturating_sub(then) as f64 / 1e6 / secs;
        let mut msg =
            format!("[sched] {secs:.0} s, ms a second on a core / waiting for one (nice):");
        let mut shown = 0;
        let key = SCHED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        prev_key.resize(key.len(), (0, 0, 0));
        for (i, (tid, name)) in key.iter().enumerate() {
            let Some((run, wait)) = schedstat(*tid) else {
                prev_key[i] = (0, 0, 0);
                continue;
            };
            let (t0, r0, w0) = prev_key[i];
            if t0 == *tid && secs > 0.0 {
                msg += &format!(
                    " {name} {:.0}/{:.0} ({});",
                    rate(run, r0),
                    rate(wait, w0),
                    nice(*tid)
                );
                shown += 1;
            }
            prev_key[i] = (*tid, run, wait);
        }
        let mut sum = [(0usize, 0.0f64, 0.0f64, 99i32); MORE.len()];
        let mut seen = Vec::new();
        for e in std::fs::read_dir("/proc/self/task")
            .into_iter()
            .flatten()
            .flatten()
        {
            let Some(tid) = e.file_name().to_str().and_then(|s| s.parse::<u64>().ok()) else {
                continue;
            };
            let comm =
                std::fs::read_to_string(format!("/proc/self/task/{tid}/comm")).unwrap_or_default();
            let comm = comm.trim_end_matches('\n');
            let Some(k) = MORE.iter().position(|m| comm.starts_with(m)) else {
                continue;
            };
            let Some((run, wait)) = schedstat(tid) else {
                continue;
            };
            if let Some(&(_, r0, w0)) = prev_more.iter().find(|p| p.0 == tid) {
                sum[k].1 += rate(run, r0);
                sum[k].2 += rate(wait, w0);
            }
            seen.push((tid, run, wait));
            sum[k].0 += 1;
            let n = nice(tid);
            if n != 99 {
                sum[k].3 = n;
            }
        }
        prev_more = seen;
        for (k, &(n, r, w, ni)) in sum.iter().enumerate() {
            if n > 0 {
                msg += &format!(" {} x{n} {r:.0}/{w:.0} ({ni});", MORE[k]);
            }
        }
        if shown > 0 {
            direct(&msg);
        }
    }
}

/// `[sched]`, off unless asked for (`APH_SCHED_STATS=1` or `APH_PROFILE=1`).
pub fn sched_setup() {
    let on = plan::diag_switch(
        std::env::var("APH_SCHED_STATS").ok().as_deref(),
        std::env::var("APH_PROFILE").ok().as_deref(),
    );
    if on {
        let _ = std::thread::Builder::new().spawn(sched_thread);
    }
}
