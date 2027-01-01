//! The Android launch's decisions as plain functions, so they are checked on any host: which
//! cores the game's threads get, what a log line names, and the settings files' lines.

/// A set of CPUs (the game reads at most 32), bit `c` for CPU `c`.
pub type Cpus = u64;

/// Where the game's threads run, from each core's `cpu_capacity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub n: usize,
    pub nfast: usize,
    pub mode: i32,
    /// The whole process, when some cores are not fast.
    pub fast: Option<Cpus>,
    /// The top core is kept for the main thread (`g_acit_main_core_own`).
    pub main_core_own: bool,
    /// The game's other threads are placed on `others`.
    pub others_on: bool,
    /// Under four fast cores: only the main thread stays on them, the rest may use any core.
    pub spread: bool,
    pub top: Option<usize>,
    pub others: Cpus,
    /// The small cores, which no game thread uses: helpers and the file threads go there.
    pub spare: Cpus,
    /// The SPU lanes' set: `others`, plus `spare` with `APH_SPU_SPILL=1`.
    pub lane: Cpus,
    pub spill: bool,
}

/// The game on the device's fast cores. Left to itself the scheduler gave its threads the small
/// ones for about a tenth of their time: a third of the speed, and the main thread waits on the
/// slowest job of the frame. Fast = at least half the top core's capacity. `mode` is `APH_CPUS`:
/// 0 all cores (no plan); 2 (the default) the top core kept for the main thread when four others
/// remain. With under four fast cores (2 big + 6 small is common in midrange phones) the game's
/// three to four cores of work do not fit on them: only the main thread stays there, the rest may
/// use every core. `test_fast` (`APH_TEST_FAST=<n>`) counts only the n highest-numbered as fast,
/// to test that. `spill` is `APH_SPU_SPILL=1` (v121-android.63b, off by default): the SPU lanes
/// may also take a small core at ~0.4x rather than wait for a mid one.
pub fn plan(caps: &[i64], mode: i32, test_fast: Option<i64>, spill: bool) -> Option<Plan> {
    if mode <= 0 {
        return None;
    }
    let n = caps.len().min(32);
    let mut cap = caps[..n].to_vec();
    let (mut top, mut top_cpu) = (0, None);
    for (c, &v) in cap.iter().enumerate() {
        if v >= top {
            (top, top_cpu) = (v, Some(c));
        }
    }
    if top == 0 {
        return None;
    }
    if let Some(keep) = test_fast {
        let mut seen = 0;
        for v in cap.iter_mut().rev() {
            if seen >= keep {
                *v = 0;
            } else if *v != 0 {
                seen += 1;
            }
        }
    }
    let (mut fast, mut others, mut little) = (0, 0, 0);
    let (mut nfast, mut nothers) = (0, 0);
    for (c, &v) in cap.iter().enumerate() {
        if v * 2 < top {
            if v != 0 {
                little |= 1 << c;
            }
            continue;
        }
        fast |= 1 << c;
        nfast += 1;
        if Some(c) != top_cpu {
            others |= 1 << c;
            nothers += 1;
        }
    }
    let main_core_own = mode == 2 && nothers >= 4;
    let mut others_on = main_core_own;
    let spread = nfast < 4 && nfast < n;
    if spread {
        others = (1u64 << n) - 1;
        others_on = true;
    }
    let spare = little;
    let spill = spill && others_on && !spread && spare != 0;
    Some(Plan {
        n,
        nfast,
        mode,
        fast: (nfast >= 1 && nfast < n).then_some(fast),
        main_core_own,
        others_on,
        spread,
        top: top_cpu,
        others,
        spare,
        lane: if spill { others | spare } else { others },
        spill,
    })
}

impl Plan {
    /// The `[android] cpus:` line.
    pub fn line(&self) -> String {
        format!(
            "[android] cpus: {} fast of {}, mode {}, {}",
            self.nfast,
            self.n,
            self.mode,
            if self.spread {
                "main thread on the fast ones, the rest anywhere"
            } else if self.others_on {
                "top core kept for the main thread"
            } else {
                "top core shared"
            }
        )
    }
}

/// `strtoul(s, &end, 10)`: leading blanks, then digits; the value (0 when none) and the rest.
fn number(s: &str) -> (u64, &str) {
    let t = s.trim_start();
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return (0, s);
    }
    (t[..digits].parse().unwrap_or(u64::MAX), &t[digits..])
}

/// A thread name as the kernel keeps it: 15 bytes at most.
fn comm(s: &str) -> String {
    let mut end = s.len().min(15);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Guest thread names by guest thread id, from `sys_ppu_thread_create` lines.
pub struct GuestNames(Vec<String>);

impl Default for GuestNames {
    fn default() -> Self {
        Self(vec![String::new(); 256])
    }
}

/// The host thread a log line announces, and the name it gets: `[hosttid] <tid> <role>`,
/// Perihelion's `[thread] <tid> <role>` (its SPU lanes as `spu w...`, which placement, `[sched]`
/// and the performance hints look for), and the pair `[SYS] sys_ppu_thread_create tid=<n>
/// name="<guest name>"` ... `[THREAD <n>] host thread started, ... hosttid=<tid>`.
pub fn thread_named(line: &str, guests: &mut GuestNames) -> Option<(u64, String)> {
    let (tid, name) = if let Some(rest) = line.strip_prefix("[hosttid] ") {
        let (tid, rest) = number(rest);
        let role = rest.trim_start_matches(' ');
        let lane = role.strip_prefix("spurs lane wid=").and_then(|r| {
            let (w, r) = number(r);
            let (s, _) = number(r.strip_prefix(" spu=")?);
            Some((w, s))
        });
        let name = lane.map_or_else(|| role.to_string(), |(w, s)| format!("spu w{w}.{s}"));
        (tid, name)
    } else if let Some(rest) = line.strip_prefix("[thread] ") {
        let (tid, rest) = number(rest);
        if tid == 0 {
            return None; // no tid: 0 would name the calling thread
        }
        let role = rest.trim_start_matches(' ');
        let name = if role == "spurs kernel" {
            "spurs kernel".to_string()
        } else if role.starts_with("spurs pm") {
            "spu w pm".to_string()
        } else if let Some(n) = role.strip_prefix("spurs jc ") {
            format!("spu w jc{n}")
        } else if role == "spu job" {
            "spu w job".to_string()
        } else if role == "raw spu" {
            "spu w raw".to_string()
        } else if let Some(g) = role.strip_prefix("spu-hle ") {
            format!("spu w h{g}")
        } else {
            format!("spu w {}", role.strip_prefix("spu ")?)
        };
        (tid, name)
    } else if let Some(rest) = line.strip_prefix("[SYS] sys_ppu_thread_create tid=") {
        let (g, _) = number(rest);
        if let (Some(i), Ok(g)) = (line.find("name=\""), usize::try_from(g))
            && g < 256
        {
            let name = &line[i + 6..];
            guests.0[g] = comm(&name[..name.find('"').unwrap_or(name.len())]);
        }
        return None;
    } else if let (Some(rest), Some(i)) = (line.strip_prefix("[THREAD "), line.find("hosttid=")) {
        let (g, _) = number(rest);
        let (tid, _) = number(&line[i + 8..]);
        let known = usize::try_from(g)
            .ok()
            .and_then(|g| guests.0.get(g))
            .filter(|n| !n.is_empty());
        (
            tid,
            known.cloned().unwrap_or_else(|| format!("ppu thread {g}")),
        )
    } else {
        return None;
    };
    let name = comm(&name);
    (tid != 0 && !name.is_empty()).then_some((tid, name))
}

/// Where in a pumped line a thread announcement starts: another thread's print can run into
/// it, so the markers are looked for anywhere; any other line starting with `[` is tried whole.
pub fn announcement(line: &str) -> Option<&str> {
    line.find("[hosttid] ")
        .or_else(|| line.find("[THREAD "))
        .map(|i| &line[i..])
        .or_else(|| line.starts_with('[').then_some(line))
}

/// The lines the run log keeps after its first 800: the ones a diagnosis reads.
pub fn run_log_wants(line: &str) -> bool {
    const KEYS: [&str; 38] = [
        // What held the picture still: a long frame, no frame at all, a save, a level's files.
        "[stall",
        "[hitch]",
        "[present-slow]",
        "[cellSaveData]",
        "[autosave]",
        "[world]",
        "[savesync]",
        "[perf]",
        "[about]",
        "[heat]",
        "[place]",
        "[limit]",
        "[cellAudio]",
        "[settings]",
        "[android]",
        "[thermal]",
        "[shaders]",
        "[options]",
        "[log]",
        "[sched]",
        "[gpu-time]",
        "[boot]",
        "[prof]",
        "[RSX vulkan]",
        "[cellGame]",
        "[cellSpurs] audio",
        "[crash]",
        "rror",
        "fail",
        "FAIL",
        "fatal",
        "Fatal",
        "abort",
        "signal",
        "lost",
        "Out of memory",
        "exiting",
        "DIALOG",
    ];
    KEYS.iter().any(|k| line.contains(k))
}

/// What stays of a run log that has grown past its size: its start, which has the device and the
/// settings, and its newest lines, `head` and `tail` bytes at most, whole lines only.
pub fn trimmed(log: &[u8], head: usize, tail: usize) -> Vec<u8> {
    if log.len() <= head + tail {
        return log.to_vec();
    }
    let start = log[..head]
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |i| i + 1);
    let from = log.len() - tail;
    let end = log[from..]
        .iter()
        .position(|b| *b == b'\n')
        .map_or(log.len(), |i| from + i + 1);
    let mut out = log[..start].to_vec();
    out.extend_from_slice(b"[log] older lines were dropped here\n");
    out.extend_from_slice(&log[end..]);
    out
}

/// A `KEY=VALUE` settings line (`#` comments and lines without `=` skipped).
pub fn setting(line: &str) -> Option<(&str, &str)> {
    let line = &line[..line.find(['\r', '\n']).unwrap_or(line.len())];
    if line.starts_with('#') {
        return None;
    }
    line.split_once('=')
}

/// A diagnostic switch (the runtime's `aph_diag_switch`, which is inline C), on when set to anything but 0, or else when
/// `APH_PROFILE=1` (the launcher's Performance diagnostics).
pub fn diag_switch(own: Option<&str>, profile: Option<&str>) -> bool {
    match own {
        Some(v) if !v.is_empty() => !v.starts_with('0'),
        _ => profile.is_some_and(|p| p.starts_with('1')),
    }
}

/// The start's settings, in the order they are put into the environment, each with its file: a
/// later one wins. env.txt (old builds), the launcher's settings/settings.txt (the player's
/// settings, which the game's own menu writes too) and launch.env (what the launcher sets up for
/// this run: mods, a game folder used in place). `read` gives a file's text.
pub fn settings(read: impl Fn(&str) -> Option<Vec<u8>>) -> Vec<(&'static str, String, String)> {
    let mut all = Vec::new();
    for name in ["env.txt", "settings/settings.txt", "launch.env"] {
        let text = read(name).unwrap_or_default();
        for (k, v) in String::from_utf8_lossy(&text).lines().filter_map(setting) {
            if !k.is_empty() && !k.contains('\0') && !v.contains('\0') {
                all.push((name, k.to_owned(), v.to_owned()));
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_run_log_keeps_its_start_and_its_newest_lines() {
        assert_eq!(trimmed(b"a\nb\n", 10, 10), b"a\nb\n");
        let got = trimmed(b"start\nset\nold\nold\nnew\nlast\n", 12, 11);
        assert_eq!(
            got,
            b"start\nset\n[log] older lines were dropped here\nnew\nlast\n"
        );
    }

    /// Cooler, picked in the game, then a start by Play or by Restart Game: both write launch.env
    /// and read all three again. What an old build or the launcher left behind doesn't win.
    #[test]
    fn a_start_takes_the_rate_the_menu_saved() {
        let files = [
            ("env.txt", "APH_FPS_CAP=120\n"),
            (
                "settings/settings.txt",
                "APH_BATTERY_SAVER=1\nAPH_FPS_CAP=40\n",
            ),
            ("launch.env", "# the launcher's\nAPH_MODS=\n"),
        ];
        let all = settings(|name| {
            let text = files.iter().find(|f| f.0 == name)?.1;
            Some(text.as_bytes().to_vec())
        });
        let last = |key: &str| all.iter().rev().find(|s| s.1 == key).map(|s| s.2.as_str());
        assert_eq!(last("APH_BATTERY_SAVER"), Some("1"));
        assert_eq!(last("APH_FPS_CAP"), Some("40"));
        let saver = aphelion_settings::battery_saver_on(last("APH_BATTERY_SAVER"));
        assert_eq!(
            crate::limit::chosen(last("APH_FPS_CAP").unwrap(), saver),
            40
        );
    }

    #[test]
    fn plans_follow_the_capacities() {
        // 1 big, 3 mid, 4 small (a 2023 flagship): no four others, so the top core is shared.
        let p = plan(&[300, 300, 300, 300, 800, 800, 800, 1024], 2, None, false).unwrap();
        assert_eq!(
            (p.nfast, p.fast, p.others_on, p.spread),
            (4, Some(0xF0), false, false)
        );
        assert_eq!(p.top, Some(7));
        assert_eq!(p.spare, 0x0F);
        assert_eq!(
            p.line(),
            "[android] cpus: 4 fast of 8, mode 2, top core shared"
        );
        // 5 fast: the top core kept for the main thread.
        let p = plan(&[300, 300, 300, 800, 800, 800, 800, 1024], 2, None, true).unwrap();
        assert!(p.main_core_own && p.others_on && p.spill);
        assert_eq!((p.others, p.lane), (0x78, 0x7F));
        // 2 big + 6 small: spread over every core.
        let p = plan(&[400, 400, 400, 400, 400, 400, 1000, 1000], 2, None, false).unwrap();
        assert!(p.spread && p.others_on && !p.main_core_own);
        assert_eq!((p.others, p.top), (0xFF, Some(7)));
        assert_eq!(
            p.line(),
            "[android] cpus: 2 fast of 8, mode 2, main thread on the fast ones, the rest anywhere"
        );
        // All equal: no process affinity; APH_CPUS=0 or no capacities: no plan.
        assert_eq!(plan(&[1024; 8], 2, None, false).unwrap().fast, None);
        assert!(
            plan(&[1024; 8], 0, None, false).is_none() && plan(&[0; 4], 2, None, false).is_none()
        );
        // APH_TEST_FAST=2 keeps the two highest-numbered.
        assert_eq!(
            plan(&[1024; 8], 2, Some(2), false).unwrap().fast,
            Some(0xC0)
        );
    }

    #[test]
    fn announcements_name_threads() {
        let mut g = GuestNames::default();
        let mut t = |l: &str| thread_named(announcement(l)?, &mut g);
        assert_eq!(
            t("[hosttid] 4242 rsx frame clock / FIFO walker"),
            Some((4242, "rsx frame clock".into()))
        );
        assert_eq!(
            t("[hosttid] 77 spurs lane wid=2 spu=0"),
            Some((77, "spu w2.0".into()))
        );
        assert_eq!(
            t("xx[hosttid] 78 PPU main thread"),
            Some((78, "PPU main thread".into()))
        );
        assert_eq!(t("[thread] 90 spurs jc 3"), Some((90, "spu w jc3".into())));
        assert_eq!(
            t("[thread] 91 spu-hle snd:1"),
            Some((91, "spu w hsnd:1".into()))
        );
        assert_eq!(
            t("[thread] 92 spu audio:0"),
            Some((92, "spu w audio:0".into()))
        );
        assert_eq!(
            t("[thread] 93 spurs kernel"),
            Some((93, "spurs kernel".into()))
        );
        assert_eq!(t("[thread] 0 spurs kernel"), None);
        assert_eq!(t("[thread] 94 audio mixer"), None);
        assert_eq!(
            t("[SYS] sys_ppu_thread_create tid=5 name=\"fios mediathread\" prio=1"),
            None
        );
        assert_eq!(
            t("[THREAD 5] host thread started, entry 0x1 hosttid=1234"),
            Some((1234, "fios mediathrea".into()))
        );
        assert_eq!(
            t("[THREAD 6] host thread started hosttid=99"),
            Some((99, "ppu thread 6".into()))
        );
        assert_eq!(t("[perf] 60 fps"), None);
        assert_eq!(t("plain line"), None);
    }

    #[test]
    fn settings_and_switches() {
        assert_eq!(setting("APH_CPUS=0\r\n"), Some(("APH_CPUS", "0")));
        assert_eq!(setting("A=b=c"), Some(("A", "b=c")));
        assert_eq!(setting("# A=1"), None);
        assert_eq!(setting("nothing"), None);
        assert!(
            run_log_wants("[perf] 30 fps")
                && run_log_wants("[gpu-time] 5.0 s: 300 frames")
                && run_log_wants("[limit] fps=40")
                && run_log_wants("[heat] battery_c=38.5")
                && run_log_wants("Vulkan error")
                && run_log_wants("[stall] no guest flip for 5 s at flip 9")
                && run_log_wants("[hitch] frame 2 70.8 ms: 4 draws")
                && run_log_wants("[cellSaveData] save 'X' done")
                && !run_log_wants("[spu] ok")
        );
        assert!(diag_switch(Some("1"), None) && !diag_switch(Some("0"), Some("1")));
        assert!(diag_switch(Some(""), Some("1")) && !diag_switch(None, None));
    }
}
