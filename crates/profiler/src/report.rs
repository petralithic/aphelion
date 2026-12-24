//! A window's samples into the text of profile.txt and profile_raw.txt.
//!
//! The thread names, symbol lookups and CPU clocks come from the device ([`Host`]), so the
//! arithmetic and the text are the same on any machine and checked there.

use std::collections::HashMap;
use std::fmt::Write;

/// A second of one full core: a sample per 2 ms of a thread's CPU time.
pub const SAMPLES_PER_CORE: f64 = 500.0;

/// Where a pc is, from dladdr: the exported function's name (empty if none), the library's
/// file name and load address (0 when dladdr knew nothing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PcInfo {
    pub name: String,
    pub lib: String,
    pub base: u64,
}

impl Default for PcInfo {
    fn default() -> Self {
        PcInfo {
            name: String::new(),
            lib: "?".into(),
            base: 0,
        }
    }
}

pub trait Host {
    fn thread_name(&mut self, tid: i32) -> String;
    /// An uncached lookup (dladdr); [`Reporter`] caches it per pc.
    fn pc_info(&mut self, pc: u64) -> PcInfo;
    fn clocks(&mut self) -> String;
}

/// What a report produces: the two files' contents and the one line for the log.
pub struct Written {
    pub profile: String,
    pub raw: String,
    pub line: String,
}

pub struct Reporter<H> {
    pub host: H,
    /// dladdr is a linear search of the library's symbol table (libmain.so exports the lifted
    /// code: hundreds of thousands of symbols), and the same pcs come back window after window:
    /// each is looked up once.
    pcs: HashMap<u64, PcInfo>,
    reports: Vec<String>,
    raws: Vec<String>,
    /// The slowest window of the run so far (at least 10 fps: not a load or a stall), kept
    /// besides the last three: one test dipped to 20 fps on a moon 2 minutes
    /// before the end, and that window had already rolled out of profile.txt when the game
    /// was closed.
    slow_report: String,
    slow_raw: String,
    slow_fps: f64,
    slow_window: i32,
}

fn pc_info<'a, H: Host>(host: &mut H, pcs: &'a mut HashMap<u64, PcInfo>, pc: u64) -> &'a PcInfo {
    if !pcs.contains_key(&pc) && pcs.len() > 150_000 {
        pcs.clear();
    }
    pcs.entry(pc).or_insert_with(|| host.pc_info(pc))
}

/// What a pc is: the exported function it is in, else its library and offset (rounded to
/// 256 bytes, so one static function's samples mostly stay together).
fn place(w: &PcInfo, pc: u64) -> String {
    if w.base == 0 {
        format!("{pc:#x}")
    } else if !w.name.is_empty() {
        w.name.clone()
    } else {
        format!("{}+{:#x}", w.lib, pc.wrapping_sub(w.base) & !0xFF)
    }
}

/// Count pairs sorted by count, most first (ties by key, so the order is fixed).
fn by_count<K: Ord + Clone>(m: &HashMap<K, u32>) -> Vec<(u32, K)> {
    let mut v: Vec<(u32, K)> = m.iter().map(|(k, &n)| (n, k.clone())).collect();
    v.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    v
}

impl<H: Host> Reporter<H> {
    pub fn new(host: H) -> Self {
        Reporter {
            host,
            pcs: HashMap::new(),
            reports: Vec::new(),
            raws: Vec::new(),
            slow_report: String::new(),
            slow_raw: String::new(),
            slow_fps: 1e9,
            slow_window: 0,
        }
    }

    /// One window: `samples` are its (tid, pc) pairs, `secs` its length and `flips` the guest
    /// frames shown in it.
    pub fn report(
        &mut self,
        window: i32,
        samples: impl IntoIterator<Item = (i32, u64)>,
        secs: f64,
        flips: u32,
    ) -> Written {
        let mut per: HashMap<i32, HashMap<u64, u32>> = HashMap::new();
        let mut total: HashMap<i32, u32> = HashMap::new();
        let mut all = 0u32;
        for (tid, pc) in samples {
            *per.entry(tid).or_default().entry(pc).or_default() += 1;
            *total.entry(tid).or_default() += 1;
            all += 1;
        }
        let threads = by_count(&total);
        let core = secs * SAMPLES_PER_CORE;
        let fps = if secs > 0.0 {
            f64::from(flips) / secs
        } else {
            0.0
        };

        let mut r = String::new();
        let cores = if secs > 0.0 {
            f64::from(all) / core
        } else {
            0.0
        };
        let _ = writeln!(
            r,
            "== window {window}: {secs:.0} s, {fps:.1} fps (guest flips), {cores:.1} cores busy in all =="
        );
        let _ = writeln!(r, "CPU clocks: {}", self.host.clocks());
        r.push_str("Threads, % of one core:\n");
        for &(n, tid) in threads.iter().take(14) {
            let _ = writeln!(
                r,
                "  {:5.1}%  {}",
                f64::from(n) / core * 100.0,
                self.host.thread_name(tid)
            );
        }
        // profile_raw.txt: each listed thread's exact sample addresses as library + offset, for
        // symbolizing on the build PC with the unstripped library of the same build (static
        // functions and inlined helpers included, which the names here are not).
        let mut raw = format!("# window {window}: {secs:.0} s, {fps:.1} fps\n");
        let mut brief = String::new();
        for (t, &(n, tid)) in threads.iter().take(10).enumerate() {
            if n < (core * 0.03) as u32 {
                break; // under 3% of a core: not worth listing
            }
            let pcs = by_count(&per[&tid]);
            let mut fns: HashMap<String, u32> = HashMap::new();
            let mut named = 0u32;
            for &(c, pc) in pcs.iter().take(3000) {
                let w = pc_info(&mut self.host, &mut self.pcs, pc);
                *fns.entry(place(w, pc)).or_default() += c;
                named += c;
            }
            let fs = by_count(&fns);
            let tn = self.host.thread_name(tid);
            let _ = writeln!(r, "{tn} ({n} samples):");
            let _ = writeln!(raw, "thread\t{tn}\t{n}");
            for &(c, pc) in pcs.iter().take(1500) {
                let w = pc_info(&mut self.host, &mut self.pcs, pc);
                let off = if w.base != 0 {
                    pc.wrapping_sub(w.base)
                } else {
                    pc
                };
                let _ = writeln!(raw, "{c}\t{}\t{off:#x}", w.lib);
            }
            for (c, name) in fs.iter().take(24) {
                let _ = writeln!(r, "  {:5.1}%  {name}", f64::from(*c) * 100.0 / f64::from(n));
            }
            if named < n {
                let _ = writeln!(
                    r,
                    "  {:5.1}%  (spread over other places)",
                    f64::from(n - named) * 100.0 / f64::from(n)
                );
            }
            if t < 4 {
                let sep = if brief.is_empty() { "" } else { ", " };
                let _ = write!(brief, "{sep}{tn} {:.0}%", f64::from(n) / core * 100.0);
            }
        }
        let line = format!("[prof] window {window}: {fps:.1} fps; {brief}\n");

        if (10.0..self.slow_fps).contains(&fps) {
            self.slow_fps = fps;
            self.slow_window = window;
            self.slow_report = r.clone();
            self.slow_raw = raw.clone();
        }
        self.reports.insert(0, r);
        self.reports.truncate(3);
        self.raws.insert(0, raw);
        self.raws.truncate(3);
        // Not one of the three above.
        let slow_extra = self.slow_window != 0 && self.slow_window <= window - 3;

        let mut profile = String::from(
            "A Crack in Time (Android) -- performance profile, newest window first.\n\
             Samples every 2 ms of each thread's CPU time; 100% = one CPU core busy the whole window.\n\n",
        );
        for s in &self.reports {
            profile.push_str(s);
            profile.push('\n');
        }
        let mut raw_all: String = self.raws.concat();
        if slow_extra {
            profile.push_str("-- and the slowest window of this run so far --\n");
            profile.push_str(&self.slow_report);
            profile.push('\n');
            raw_all.push_str(&self.slow_raw);
        }
        Written {
            profile,
            raw: raw_all,
            line,
        }
    }
}

/// The hint session's log line: on or not, and which threads by name, so a run log shows
/// whether the SPU lanes are in it.
pub fn hint_threads_line(on: bool, tids: &[i32], name: impl Fn(i32) -> Option<String>) -> String {
    let list: Vec<String> = tids
        .iter()
        .map(|&t| format!("{} {t}", name(t).unwrap_or_else(|| "?".into())))
        .collect();
    format!(
        "[android] performance hints: {} ({} threads: {})\n",
        if on { "on" } else { "not available" },
        tids.len(),
        list.join(", ")
    )
}

/// Every 30 s from the hint tick: each core's clock, and the Adreno's clock and how busy it
/// was (Qualcomm's kgsl driver), to tell a GPU-bound frame from a CPU-bound one. An offline
/// core has no cpufreq file and is left out; the GPU reads -1 where SELinux hides it.
pub fn clocks_line(read: impl Fn(&str) -> Option<i64>, last_frame_us: u64) -> String {
    use std::fmt::Write;
    let mut line = String::from("[android] clocks (MHz):");
    for c in 0..16 {
        if let Some(khz) = read(&format!(
            "/sys/devices/system/cpu/cpu{c}/cpufreq/scaling_cur_freq"
        )) {
            let _ = write!(line, " cpu{c} {}", khz / 1000);
        }
    }
    let gpu_mhz = read("/sys/class/kgsl/kgsl-3d0/gpuclk").map_or(-1, |hz| hz / 1_000_000);
    let gpu_busy = read("/sys/class/kgsl/kgsl-3d0/gpu_busy_percentage").unwrap_or(-1);
    #[allow(clippy::cast_precision_loss)]
    let ms = last_frame_us as f64 / 1000.0;
    let _ = writeln!(
        line,
        ", gpu {gpu_mhz} MHz {gpu_busy}% busy, last frame {ms:.1} ms"
    );
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_line_names_each_thread() {
        let line = hint_threads_line(true, &[10, 11, 12], |t| {
            (t != 12).then(|| format!("spu w{t}"))
        });
        assert_eq!(
            line,
            "[android] performance hints: on (3 threads: spu w10 10, spu w11 11, ? 12)\n"
        );
        assert!(
            hint_threads_line(false, &[], |_| None)
                .starts_with("[android] performance hints: not available (0 threads: )")
        );
    }

    #[test]
    fn clocks_skip_offline_cores_and_hidden_gpu() {
        let read = |p: &str| match p {
            "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq" => Some(1_800_000),
            "/sys/devices/system/cpu/cpu7/cpufreq/scaling_cur_freq" => Some(3_200_000),
            "/sys/class/kgsl/kgsl-3d0/gpuclk" => Some(900_000_000),
            _ => None,
        };
        assert_eq!(
            clocks_line(read, 27_460),
            "[android] clocks (MHz): cpu0 1800 cpu7 3200, gpu 900 MHz -1% busy, last frame 27.5 ms\n"
        );
    }

    struct Fake;
    impl Host for Fake {
        fn thread_name(&mut self, tid: i32) -> String {
            format!("t{tid}")
        }
        fn pc_info(&mut self, pc: u64) -> PcInfo {
            match pc >> 12 {
                1 => PcInfo {
                    name: "fn_a".into(),
                    lib: "libmain.so".into(),
                    base: 0x1000,
                },
                2 => PcInfo {
                    name: String::new(),
                    lib: "libmain.so".into(),
                    base: 0x1000,
                },
                _ => PcInfo::default(),
            }
        }
        fn clocks(&mut self) -> String {
            "not readable".into()
        }
    }

    #[test]
    fn one_window() {
        let mut rep = Reporter::new(Fake);
        let mut s = vec![(3, 0x1010u64); 600];
        s.extend(std::iter::repeat_n((3, 0x2345u64), 300));
        s.extend(std::iter::repeat_n((4, 0x9000u64), 100));
        s.extend(std::iter::repeat_n((5, 0x1000u64), 10));
        let w = rep.report(1, s, 2.0, 60);
        assert_eq!(
            w.profile,
            "A Crack in Time (Android) -- performance profile, newest window first.\n\
             Samples every 2 ms of each thread's CPU time; 100% = one CPU core busy the whole window.\n\n\
             == window 1: 2 s, 30.0 fps (guest flips), 1.0 cores busy in all ==\n\
             CPU clocks: not readable\n\
             Threads, % of one core:\n\
             \x20  90.0%  t3\n\
             \x20  10.0%  t4\n\
             \x20   1.0%  t5\n\
             t3 (900 samples):\n\
             \x20  66.7%  fn_a\n\
             \x20  33.3%  libmain.so+0x1300\n\
             t4 (100 samples):\n\
             \x20 100.0%  0x9000\n\n"
        );
        assert_eq!(
            w.raw,
            "# window 1: 2 s, 30.0 fps\nthread\tt3\t900\n600\tlibmain.so\t0x10\n300\tlibmain.so\t0x1345\nthread\tt4\t100\n100\t?\t0x9000\n"
        );
        assert_eq!(w.line, "[prof] window 1: 30.0 fps; t3 90%, t4 10%\n");
    }

    #[test]
    fn slowest_window_is_kept_past_the_last_three() {
        let mut rep = Reporter::new(Fake);
        let fps = [60, 20, 5, 60, 60, 60];
        let mut last = None;
        for (i, f) in fps.iter().enumerate() {
            last = Some(rep.report(i as i32 + 1, [(1, 0x1000)], 1.0, *f));
        }
        let w = last.unwrap();
        assert!(w.profile.contains(
            "-- and the slowest window of this run so far --\n== window 2: 1 s, 20.0 fps"
        ));
        assert_eq!(w.profile.matches("== window").count(), 4);
        assert_eq!(w.raw.matches("# window").count(), 4);
    }
}
