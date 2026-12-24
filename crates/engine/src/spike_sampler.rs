//! Spike sampler: what every thread was doing during the slowest frames (Apple arm64, diagnostics).
//!
//! Was games/acit/game/spike_sampler.cpp. Off unless `APH_SPIKE_SAMPLES` names a file (written as
//! `<file>.<pid>`); without it a present costs one cached environment check. With it set, a
//! sampler thread suspends each other thread every `APH_SPIKE_PERIOD_US` (default 2000) just long
//! enough to read its registers and walk its frame-pointer chain (up to 14 return addresses), into
//! a ring of the last few seconds. Each present at least `APH_SPIKE_MS` (default 25) after the
//! previous one, inside the benchmark's measured window ([`crate::frame_times`]), asks the sampler
//! to append that frame's samples to the file:
//!
//! ```text
//! load <address of the executable's Mach-O header>     once, for atos -l
//! image <Mach-O header address> <path>                  once per loaded image (later ones too)
//! thread <id> <name>                                    once per thread seen
//! spike <start ns> <end ns> <ms>
//! s <ns> <thread id> <run state> <pc> <return addresses...>
//! ```
//!
//! Run state is `thread_basic_info`'s (1 running, 2 stopped, 3 waiting, 4 uninterruptible,
//! 5 halted). Symbolize with `atos -o BINARY -l LOAD ADDRESS...`; an address in a system library
//! with `atos -o PATH -l HEADER ADDRESS...` for the image whose header is the highest one at or
//! below it.

#[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
mod imp {
    use crate::frame_times::WINDOW;
    use std::collections::HashSet;
    use std::ffi::{CStr, c_char, c_void};
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    /// pc, lr, then 14 frame-pointer return addresses.
    const DEPTH: usize = 16;
    const RING: usize = 1 << 16;
    const SPANS: u32 = 64;
    /// Strips pointer authentication bits.
    const ADDR_MASK: u64 = 0x0000_7fff_ffff_ffff;

    #[derive(Clone, Copy, Default)]
    struct Sample {
        t: u64,
        tid: u64,
        state: u32,
        depth: u32,
        pc: [u64; DEPTH],
    }

    /// `arm_thread_state64_t` (mach/arm/_structs.h), plain arm64 layout.
    #[repr(C)]
    #[derive(Default)]
    struct ArmThreadState64 {
        x: [u64; 29],
        fp: u64,
        lr: u64,
        sp: u64,
        pc: u64,
        cpsr: u32,
        pad: u32,
    }
    const ARM_THREAD_STATE64: i32 = 6;
    #[allow(clippy::cast_possible_truncation)]
    const ARM_THREAD_STATE64_COUNT: u32 = (size_of::<ArmThreadState64>() / 4) as u32;

    unsafe extern "C" {
        fn thread_suspend(thread: libc::mach_port_t) -> libc::kern_return_t;
        fn thread_resume(thread: libc::mach_port_t) -> libc::kern_return_t;
        fn thread_get_state(
            thread: libc::mach_port_t,
            flavor: i32,
            state: *mut u32,
            count: *mut u32,
        ) -> libc::kern_return_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
        fn mach_thread_self() -> libc::mach_port_t;
        /// What `mach_task_self()` (a macro) reads.
        static mach_task_self_: libc::mach_port_t;
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_header(index: u32) -> *const c_void;
        fn _dyld_get_image_name(index: u32) -> *const c_char;
    }

    /// Spans of slow frames: the present thread is the only producer (head), the sampler the
    /// only consumer (tail). A full queue drops the span.
    struct Spans {
        slots: [(AtomicU64, AtomicU64); SPANS as usize],
        head: AtomicU32,
        tail: AtomicU32,
    }
    static SPAN_Q: Spans = Spans {
        slots: [const { (AtomicU64::new(0), AtomicU64::new(0)) }; SPANS as usize],
        head: AtomicU32::new(0),
        tail: AtomicU32::new(0),
    };

    fn now_ns() -> u64 {
        static ORIGIN: OnceLock<Instant> = OnceLock::new();
        u64::try_from(ORIGIN.get_or_init(Instant::now).elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Reads one thread while it is suspended. Nothing between the suspend and the resume
    /// allocates or takes a lock the suspended thread could hold: its stack bounds are looked up
    /// first, because `pthread_from_mach_thread_np` takes libpthread's thread-list lock, which a
    /// thread starting or exiting holds (suspended there, the sampler would wait on it forever and
    /// the game would stay frozen).
    fn read_thread(thread: libc::mach_port_t, s: &mut Sample) {
        s.depth = 0;
        let (mut lo, mut hi) = (0u64, 0u64);
        // SAFETY: plain Mach and pthread queries on a thread port this task owns. The frame
        // chain is read only inside the thread's own stack bounds, which stay mapped while it is
        // suspended.
        unsafe {
            let pt = libc::pthread_from_mach_thread_np(thread);
            if pt != 0 {
                hi = libc::pthread_get_stackaddr_np(pt) as u64;
                lo = hi - libc::pthread_get_stacksize_np(pt) as u64;
            }
            if thread_suspend(thread) != libc::KERN_SUCCESS {
                return;
            }
            let mut st = ArmThreadState64::default();
            let mut count = ARM_THREAD_STATE64_COUNT;
            if thread_get_state(
                thread,
                ARM_THREAD_STATE64,
                (&raw mut st).cast(),
                &raw mut count,
            ) == libc::KERN_SUCCESS
            {
                let mut push = |a: u64| {
                    s.pc[s.depth as usize] = a;
                    s.depth += 1;
                };
                push(st.pc & ADDR_MASK);
                push(st.lr & ADDR_MASK);
                let mut fp = st.fp & ADDR_MASK;
                while (s.depth as usize) < DEPTH && fp >= lo && fp + 16 <= hi && fp & 7 == 0 {
                    let frame = fp as *const u64;
                    let ret = frame.add(1).read() & ADDR_MASK;
                    if ret == 0 {
                        break;
                    }
                    s.pc[s.depth as usize] = ret;
                    s.depth += 1;
                    let next = frame.read() & ADDR_MASK;
                    if next <= fp {
                        break;
                    }
                    fp = next;
                }
            }
            thread_resume(thread);
        }
    }

    struct Sampler {
        out: BufWriter<File>,
        ring: Box<[Sample]>,
        count: u64,
        named: HashSet<u64>,
        images: u32,
    }

    impl Sampler {
        fn write_span(&mut self, start: u64, end: u64) -> std::io::Result<()> {
            #[allow(clippy::cast_precision_loss)]
            let ms = (end - start) as f64 / 1e6;
            writeln!(self.out, "spike {start} {end} {ms:.3}")?;
            let first = self.count.saturating_sub(RING as u64);
            let slot = |i: u64| &self.ring[(i % RING as u64) as usize];
            let mut i = self.count;
            while i > first && slot(i - 1).t >= start {
                i -= 1;
            }
            for i in i..self.count {
                let s = slot(i);
                if s.t > end {
                    break;
                }
                write!(self.out, "s {} {} {}", s.t, s.tid, s.state)?;
                for pc in &s.pc[..s.depth as usize] {
                    write!(self.out, " {pc:x}")?;
                }
                writeln!(self.out)?;
            }
            self.out.flush()
        }

        fn sweep(&mut self, me: libc::mach_port_t) {
            // SAFETY: dyld only appends to its image list; the header and name stay valid.
            unsafe {
                // Libraries can load at any time (MoltenVK's Metal driver plug-ins, for one).
                let n = _dyld_image_count();
                while self.images < n {
                    let h = _dyld_get_image_header(self.images);
                    let name = _dyld_get_image_name(self.images);
                    if !h.is_null() && !name.is_null() {
                        let name = CStr::from_ptr(name).to_string_lossy();
                        let _ = writeln!(self.out, "image {:x} {name}", h as u64);
                    }
                    self.images += 1;
                }
            }
            let task = unsafe { mach_task_self_ };
            let mut threads: libc::thread_act_array_t = std::ptr::null_mut();
            let mut n: libc::mach_msg_type_number_t = 0;
            // SAFETY: task_threads hands back n send rights in a vm allocation this function
            // releases below; the info structs are the sizes their COUNT constants name.
            unsafe {
                if libc::task_threads(task, &raw mut threads, &raw mut n) != libc::KERN_SUCCESS {
                    return;
                }
                for k in 0..n as usize {
                    let th = *threads.add(k);
                    if th != me {
                        let mut id: libc::thread_identifier_info = std::mem::zeroed();
                        let mut c = libc::THREAD_IDENTIFIER_INFO_COUNT;
                        let mut ext: libc::thread_extended_info = std::mem::zeroed();
                        let mut ce = libc::THREAD_EXTENDED_INFO_COUNT;
                        if libc::thread_info(
                            th,
                            libc::THREAD_IDENTIFIER_INFO as u32,
                            (&raw mut id).cast(),
                            &raw mut c,
                        ) == libc::KERN_SUCCESS
                            && libc::thread_info(
                                th,
                                libc::THREAD_EXTENDED_INFO as u32,
                                (&raw mut ext).cast(),
                                &raw mut ce,
                            ) == libc::KERN_SUCCESS
                        {
                            if self.named.insert(id.thread_id) {
                                let name = CStr::from_ptr(ext.pth_name.as_ptr());
                                let name = name.to_string_lossy();
                                let name = if name.is_empty() { "-".into() } else { name };
                                let _ = writeln!(self.out, "thread {} {name}", id.thread_id);
                            }
                            let slot = (self.count % RING as u64) as usize;
                            let s = &mut self.ring[slot];
                            s.t = now_ns();
                            s.tid = id.thread_id;
                            s.state = ext.pth_run_state as u32;
                            read_thread(th, s);
                            self.count += 1;
                        }
                    }
                    mach_port_deallocate(task, th);
                }
                libc::vm_deallocate(
                    task,
                    threads as libc::vm_address_t,
                    n as usize * size_of::<libc::thread_act_t>(),
                );
            }
        }

        fn run(mut self, period: Duration) -> ! {
            let me = unsafe { mach_thread_self() };
            loop {
                self.sweep(me);
                let head = SPAN_Q.head.load(Ordering::Acquire);
                let mut tail = SPAN_Q.tail.load(Ordering::Relaxed);
                while tail != head {
                    let (a, b) = &SPAN_Q.slots[(tail % SPANS) as usize];
                    let _ = self.write_span(a.load(Ordering::Relaxed), b.load(Ordering::Relaxed));
                    tail = tail.wrapping_add(1);
                }
                SPAN_Q.tail.store(tail, Ordering::Release);
                std::thread::sleep(period);
            }
        }
    }

    /// Reads a number the way `strtoull` does: leading digits after blanks, 0 when there are none.
    fn leading_u64(v: &str) -> u64 {
        let v = v.trim_start();
        let digits = v.bytes().take_while(u8::is_ascii_digit).count();
        v[..digits].parse().unwrap_or(0)
    }

    fn env_u64(name: &str, fallback: u64) -> u64 {
        std::env::var(name)
            .ok()
            .filter(|v| !v.is_empty())
            .map_or(fallback, |v| leading_u64(&v))
    }

    struct Present {
        threshold_ns: u64,
        last: u64,
    }

    /// Starts the sampler the first time; `None` when it is off or could not start.
    fn start() -> Option<Mutex<Present>> {
        let path = std::env::var_os("APH_SPIKE_SAMPLES").filter(|p| !p.is_empty())?;
        let mut file = path;
        file.push(format!(".{}", std::process::id()));
        let Ok(f) = File::create(&file) else {
            eprintln!("[spike-sampler] cannot write {}", file.to_string_lossy());
            return None;
        };
        let mut out = BufWriter::new(f);
        // SAFETY: image 0 is the executable, loaded for the life of the process.
        let load = unsafe { _dyld_get_image_header(0) } as u64;
        let _ = writeln!(out, "load {load:x}");
        let threshold_ns = env_u64("APH_SPIKE_MS", 25) * 1_000_000;
        let period = Duration::from_micros(env_u64("APH_SPIKE_PERIOD_US", 2000));
        let sampler = Sampler {
            out,
            ring: vec![Sample::default(); RING].into_boxed_slice(),
            count: 0,
            named: HashSet::new(),
            images: 0,
        };
        std::thread::Builder::new()
            .name("spike-sampler".into())
            .spawn(move || sampler.run(period))
            .ok()?;
        Some(Mutex::new(Present {
            threshold_ns,
            last: 0,
        }))
    }

    pub fn present() {
        static P: OnceLock<Option<Mutex<Present>>> = OnceLock::new();
        let Some(p) = P.get_or_init(start) else {
            return;
        };
        let now = now_ns();
        let Ok(mut p) = p.lock() else { return };
        if p.last != 0 && now - p.last >= p.threshold_ns && WINDOW.load(Ordering::Relaxed) == 1 {
            let head = SPAN_Q.head.load(Ordering::Relaxed);
            if head.wrapping_sub(SPAN_Q.tail.load(Ordering::Acquire)) < SPANS {
                let (a, b) = &SPAN_Q.slots[(head % SPANS) as usize];
                a.store(p.last, Ordering::Relaxed);
                b.store(now, Ordering::Relaxed);
                SPAN_Q.head.store(head.wrapping_add(1), Ordering::Release);
            }
        }
        p.last = now;
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn numbers_read_like_strtoull() {
            assert_eq!(super::leading_u64("2000"), 2000);
            assert_eq!(super::leading_u64(" 25ms"), 25);
            assert_eq!(super::leading_u64("x"), 0);
        }
    }
}

/// Called once per guest present (the frame clock's guest present). A no-op off Apple arm64.
pub fn present() {
    #[cfg(all(target_vendor = "apple", target_arch = "aarch64"))]
    imp::present();
}
