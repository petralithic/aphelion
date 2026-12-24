//! thread-cpu: each thread's CPU time over a window, for a running process (macOS).
//!
//! Usage: thread-cpu PID SECONDS
//!
//! Reads every thread's user and system time through proc_pidinfo (no task port needed for
//! a process of the same user), waits SECONDS, reads them again and prints each thread that
//! used CPU in between: its thread id (the same id the spike sampler records, so
//! `frame-phases` threads can be matched), its name, and its CPU time as a share of one
//! core. This is what a thread actually ran, unlike a sampled run state, which also counts
//! a thread that is runnable but waiting for a core.

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use aphelion_frame_profile::threads::threads;
    use std::collections::HashMap;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(pid), Some(secs)) = (
        args.first().and_then(|v| v.parse::<i32>().ok()),
        args.get(1).and_then(|v| v.parse::<f64>().ok()),
    ) else {
        eprintln!("usage: thread-cpu PID SECONDS");
        return std::process::ExitCode::from(2);
    };
    let first = threads(pid);
    if first.is_empty() {
        eprintln!("thread-cpu: no threads read for pid {pid}");
        return std::process::ExitCode::FAILURE;
    }
    let t0 = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_secs_f64(secs));
    let second = threads(pid);
    let wall = t0.elapsed().as_secs_f64();
    let before: HashMap<u64, (u64, u64)> = first
        .into_iter()
        .map(|t| (t.id, (t.user, t.system)))
        .collect();
    let mut rows: Vec<(u64, String, f64, f64)> = second
        .into_iter()
        .filter_map(|t| {
            let (u, s) = before.get(&t.id).copied()?;
            let user = t.user.saturating_sub(u) as f64 / 1e9;
            let system = t.system.saturating_sub(s) as f64 / 1e9;
            (user + system > 0.0).then_some((t.id, t.name, user, system))
        })
        .collect();
    rows.sort_by(|a, b| (b.2 + b.3).total_cmp(&(a.2 + a.3)));
    println!("pid {pid}, {wall:.1} s wall; thread id, name, CPU % of one core (user, system)");
    let mut total = 0.0;
    for (id, name, user, system) in &rows {
        total += user + system;
        println!(
            "{id:>12} {:<24} {:>6.1}%  ({:.1}% user, {:.1}% system)",
            if name.is_empty() { "-" } else { name },
            100.0 * (user + system) / wall,
            100.0 * user / wall,
            100.0 * system / wall
        );
    }
    println!("all threads {:.2} cores", total / wall);
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("thread-cpu is macOS only");
}
