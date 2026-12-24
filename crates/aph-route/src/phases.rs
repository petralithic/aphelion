//! Where the CPU goes during boot and the level load: every thread's CPU time at the start and
//! end of each phase (libproc, nothing suspended), and the busiest threads in between.
//!
//! A phase line reads `load threads: 14.2 s wall, 21.0 s CPU (1.5 cores); guest 1 9.8 s
//! (69%); rsx frame clock / FIFO walker 3.1 s (22%); ...`, a thread's share being its CPU
//! time over the wall time. Threads are named from the game log: the runtime's `[hosttid]`
//! lines and each guest thread's `[THREAD n] host thread started ... hosttid=` line with the
//! name it was created with.

use crate::sys::{self, ThreadTime};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

#[derive(Clone)]
pub struct Snapshot {
    at: Instant,
    threads: Vec<ThreadTime>,
}

pub fn snapshot(pid: i32) -> Snapshot {
    Snapshot {
        at: Instant::now(),
        threads: sys::thread_times(pid),
    }
}

/// With `APH_PHASE_SAMPLE=<ms>` set, starts macOS `sample` on `pid` for `seconds` at that
/// interval, writing its call trees to `out`. A diagnostic only: `sample` suspends the whole
/// game for each sample (at 1 ms it doubled a Zolar load), so a sampled run's times and FPS
/// don't count. `None` without the variable or if `sample` can't start.
pub fn sample(pid: i32, out: &Path, seconds: u32) -> Option<Child> {
    let ms: u32 = std::env::var("APH_PHASE_SAMPLE").ok()?.parse().ok()?;
    Command::new("/usr/bin/sample")
        .arg(pid.to_string())
        .arg(seconds.to_string())
        .arg(ms.max(1).to_string())
        .arg("-mayDie")
        .arg("-file")
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Host thread id to a name, from the game log.
pub fn host_thread_names(log: &str) -> HashMap<u64, String> {
    let mut guest: HashMap<&str, &str> = HashMap::new();
    let mut names = HashMap::new();
    for l in log.lines() {
        if let Some(rest) = l.strip_prefix("[SYS] sys_ppu_thread_create tid=")
            && let Some((tid, more)) = rest.split_once(' ')
            && let Some(n) = more.strip_prefix("name=\"")
            && let Some((n, _)) = n.split_once('"')
        {
            guest.insert(tid, n);
        } else if let Some(rest) = l.strip_prefix("[hosttid] ")
            && let Some((id, what)) = rest.split_once(' ')
            && let Ok(id) = id.parse()
        {
            names.insert(id, what.to_string());
        } else if let Some(rest) = l.strip_prefix("[THREAD ")
            && let Some((tid, more)) = rest.split_once(']')
            && more.contains("host thread started")
            && let Some(id) = more.rsplit("hosttid=").next()
            && let Ok(id) = id.trim().parse()
        {
            let label = match guest.get(tid) {
                Some(n) => format!("guest {tid} {n}"),
                None => format!("guest {tid}"),
            };
            names.insert(id, label);
        }
    }
    names
}

/// The phase line for `name` between two snapshots: the `top` busiest threads by CPU time.
pub fn line(
    name: &str,
    from: &Snapshot,
    to: &Snapshot,
    names: &HashMap<u64, String>,
    top: usize,
) -> String {
    let wall = to.at.duration_since(from.at).as_secs_f64();
    summarize(name, wall, &from.threads, &to.threads, names, top)
}

fn summarize(
    name: &str,
    wall: f64,
    from: &[ThreadTime],
    to: &[ThreadTime],
    names: &HashMap<u64, String>,
    top: usize,
) -> String {
    let before: HashMap<u64, u64> = from.iter().map(|t| (t.id, t.cpu_ns)).collect();
    let mut busy: Vec<(String, f64)> = to
        .iter()
        .map(|t| {
            let d = t
                .cpu_ns
                .saturating_sub(before.get(&t.id).copied().unwrap_or(0));
            let label = if !t.name.is_empty() {
                t.name.clone()
            } else if let Some(n) = names.get(&t.id) {
                n.clone()
            } else {
                format!("thread {}", t.id)
            };
            (label, d as f64 / 1e9)
        })
        .filter(|(_, s)| *s > 0.0)
        .collect();
    busy.sort_by(|a, b| b.1.total_cmp(&a.1));
    let total: f64 = busy.iter().map(|(_, s)| s).sum();
    let mut out = format!(
        "{name} threads: {wall:.1} s wall, {total:.1} s CPU ({:.1} cores)",
        total / wall.max(1e-9)
    );
    for (label, s) in busy.iter().take(top) {
        let _ = write!(
            out,
            "; {label} {s:.2} s ({:.0}%)",
            100.0 * s / wall.max(1e-9)
        );
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: u64, name: &str, ms: u64) -> ThreadTime {
        ThreadTime {
            id,
            name: name.into(),
            cpu_ns: ms * 1_000_000,
        }
    }

    #[test]
    fn busiest_first_with_shares_of_wall_time() {
        let names = host_thread_names(
            "[hosttid] 2 rsx frame clock / FIFO walker\n\
             [SYS] sys_ppu_thread_create tid=35 name=\"Load Thread\" entry=0x00D0F6B8\n\
             [THREAD 35] host thread started, entry=0x00D0F6B8 hosttid=3\n\
             [THREAD 4] host thread started, entry=0x00D17F48 hosttid=4\n",
        );
        let from = [t(1, "main", 100), t(2, "", 0)];
        let to = [
            t(1, "main", 1100),
            t(2, "", 500),
            t(3, "", 250),
            t(4, "", 50),
            t(5, "", 10),
        ];
        assert_eq!(
            summarize("load", 2.0, &from, &to, &names, 4),
            "load threads: 2.0 s wall, 1.8 s CPU (0.9 cores); main 1.00 s (50%); \
             rsx frame clock / FIFO walker 0.50 s (25%); guest 35 Load Thread 0.25 s (12%); \
             guest 4 0.05 s (2%)\n"
        );
    }

    #[test]
    fn reads_this_process() {
        let me = sys::thread_times(std::process::id() as i32);
        let mut id = 0u64;
        // SAFETY: writes this thread's id into `id`.
        unsafe { libc::pthread_threadid_np(0 as libc::pthread_t, &mut id) };
        assert!(
            me.iter().any(|t| t.id == id),
            "this thread ({id}) not among {me:?}"
        );
    }
}
