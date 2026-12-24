//! ppu-profile [--incl] SAMPLE_FILE [RECOMP_DIR] [TOP] : ranks the lifted PPU functions
//! (`func_XXXXXXXX`) on the game's main thread by self time (`--incl`: by inclusive time,
//! the function and everything below it outside waits: candidates for replacing a whole
//! subtree), from a macOS `sample` report of the game.
//!
//! Each sample is charged to the innermost lifted function on its stack. Samples in a
//! wait (a sleep, a condition variable, a semaphore, and with RECOMP_DIR a lifted guest
//! wait: a function with the PPU's `or 31,31,31` low-priority hint, or one the runtime
//! instruments as a wait with `aph_wait_begin`) count as `wait` and are left out of
//! `own`; everything else below that function (runtime helpers,
//! memory slow paths, libc) counts as its `own` time, since replacing the function
//! replaces those calls too. `leaf` is the part spent in the function's own
//! instructions, `incl` the samples with the function anywhere on the stack outside
//! waits (once per stack). With RECOMP_DIR, the last column is what the function
//! itself calls (`own`) and what anything it can reach calls (`reach`), as
//! `ppu-closure` prints: a function whose reach calls the firmware or spins can't be
//! verified on the PPU replay bench. Used to pick functions for native replacements
//! (docs/replay-benchmarks.md).

#[path = "../lift.rs"]
mod lift;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Host frames that mean the thread is waiting, not running game code.
const WAITS: &[&str] = &[
    "__psynch_cvwait",
    "__psynch_mutexwait",
    "__semwait_signal",
    "semaphore_wait",
    "__ulock_wait",
    "nanosleep",
    "usleep",
    "sched_yield",
    "swtch_pri",
    "thread_switch",
    "mach_msg",
    "kevent",
    "pthread_cond_wait",
    "aph_wait_begin",
];

#[derive(Default)]
struct Row {
    own: u64,
    leaf: u64,
    wait: u64,
    incl: u64,
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let by_incl = args.iter().any(|a| a == "--incl");
    args.retain(|a| a != "--incl");
    let Some(path) = args.first() else {
        eprintln!("usage: ppu-profile [--incl] SAMPLE_FILE [RECOMP_DIR] [TOP]");
        std::process::exit(2);
    };
    let top: usize = args
        .iter()
        .skip(1)
        .find_map(|s| s.parse().ok())
        .unwrap_or(30);
    let lift = args
        .iter()
        .skip(1)
        .find(|s| s.parse::<usize>().is_err())
        .map(|d| {
            lift::Lift::index(&PathBuf::from(d)).unwrap_or_else(|e| {
                eprintln!("{d}: {e}");
                std::process::exit(1)
            })
        });
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
        eprintln!("{path}: {e}");
        std::process::exit(1)
    });
    // The lifted functions that wait: a guest spin (the PPU's `or 31,31,31` hint) or one
    // the runtime instruments as a wait (`aph_wait_begin`: job and frame waits that poll
    // the clock and sleep).
    let mut waiters: HashSet<u32> = HashSet::new();
    if let Some(l) = &lift {
        let mut by_file: Vec<Vec<(usize, usize, u32)>> = vec![Vec::new(); l.files.len()];
        for (&a, f) in &l.funcs {
            if f.feat & lift::feat::SPIN != 0 {
                waiters.insert(a);
            } else if f.feat & lift::feat::HOOK != 0 {
                by_file[f.file].push((f.start, f.end, a));
            }
        }
        for (fi, fs) in by_file.iter().enumerate() {
            if fs.is_empty() {
                continue;
            }
            let Ok(src) = std::fs::read(&l.files[fi]) else {
                continue;
            };
            for &(s, e, a) in fs {
                if memchr::memmem::find(&src[s..e], b"aph_wait_begin(").is_some() {
                    waiters.insert(a);
                }
            }
        }
    }
    let spins = |s: &str| addr_of(s).is_some_and(|a| waiters.contains(&a));

    // The main thread's call graph: from its header line to the next thread's.
    let mut lines = text
        .lines()
        .skip_while(|l| !l.contains("com.apple.main-thread"));
    let Some(head) = lines.next() else {
        eprintln!("{path}: no main thread in the call graph");
        std::process::exit(1)
    };
    let (top_depth, total, _) = count_of(head).unwrap_or((0, 0, ""));
    // (depth, count, symbol) for each node, depth-first, as `sample` prints them.
    let nodes: Vec<(usize, u64, &str)> = lines
        .map_while(count_of)
        .take_while(|&(d, _, _)| d > top_depth)
        .collect();

    let mut rows: HashMap<&str, Row> = HashMap::new();
    let (mut waits, mut outside) = (0u64, 0u64);
    // The current stack: (depth, symbol).
    let mut stack: Vec<(usize, &str)> = Vec::new();
    for (i, &(depth, n, sym)) in nodes.iter().enumerate() {
        while stack.last().is_some_and(|&(d, _)| d >= depth) {
            stack.pop();
        }
        stack.push((depth, sym));
        // Samples that stop at this node: its count less its direct children's.
        let rest = &nodes[i + 1..];
        let child = rest.first().map_or(usize::MAX, |&(d, _, _)| d);
        let children: u64 = rest
            .iter()
            .take_while(|&&(d, _, _)| d > depth)
            .filter(|&&(d, _, _)| d == child)
            .map(|&(_, c, _)| c)
            .sum();
        let stop = n.saturating_sub(children);
        if stop == 0 {
            continue;
        }
        let inner = stack.iter().rposition(|&(_, s)| is_lifted(s));
        let waiting = stack[inner.unwrap_or(0)..]
            .iter()
            .any(|&(_, s)| WAITS.iter().any(|w| s.contains(w)) || (is_lifted(s) && spins(s)));
        if waiting {
            waits += stop;
        }
        let Some(k) = inner else {
            outside += u64::from(!waiting) * stop;
            continue;
        };
        let r = rows.entry(name(stack[k].1)).or_default();
        if waiting {
            r.wait += stop;
            continue;
        }
        r.own += stop;
        if k + 1 == stack.len() {
            r.leaf += stop;
        }
        let mut seen: Vec<&str> = Vec::new();
        for &(_, s) in &stack[..=k] {
            if is_lifted(s) && !seen.contains(&name(s)) {
                seen.push(name(s));
                rows.entry(name(s)).or_default().incl += stop;
            }
        }
    }

    let lifted: u64 = rows.values().map(|r| r.own).sum();
    println!(
        "{path}: main thread {total} samples: lifted code {lifted}, waits {waits}, other {outside}"
    );
    println!(
        "{:<10} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}  calls",
        "function", "own", "own%", "leaf", "incl", "incl%", "wait"
    );
    let key = |r: &Row| if by_incl { r.incl } else { r.own };
    let mut v: Vec<_> = rows.into_iter().filter(|(_, r)| key(r) > 0).collect();
    v.sort_by(|a, b| key(&b.1).cmp(&key(&a.1)).then(a.0.cmp(b.0)));
    for (f, r) in v.into_iter().take(top) {
        let calls = lift
            .as_ref()
            .zip(addr_of(f))
            .and_then(|(l, a)| Some((l, a, l.funcs.get(&a)?)))
            .map_or(String::new(), |(l, a, func)| {
                let reach = l.closure([a]);
                let all = reach.iter().fold(0, |acc, x| acc | l.funcs[x].feat);
                format!(
                    "own {} | reach {} funcs: {}",
                    lift::feat::names(func.feat),
                    reach.len(),
                    lift::feat::names(all)
                )
            });
        println!(
            "{:<10} {:>6} {:>5.1}% {:>6} {:>6} {:>5.1}% {:>6}  {calls}",
            f.trim_start_matches("func_"),
            r.own,
            100.0 * r.own as f64 / lifted.max(1) as f64,
            r.leaf,
            r.incl,
            100.0 * r.incl as f64 / lifted.max(1) as f64,
            r.wait
        );
    }
}

/// Parses `    + ! : | 209 func_00526310(ppu_context*)  (in X) + 1452  [0x...]` into its
/// depth (the column of the count), count and symbol text.
fn count_of(line: &str) -> Option<(usize, u64, &str)> {
    let start = line.find(|c: char| !" +!:|".contains(c))?;
    let rest = &line[start..];
    let end = rest.find(' ')?;
    let n = rest[..end].parse().ok()?;
    Some((start, n, rest[end + 1..].trim_start()))
}

fn is_lifted(sym: &str) -> bool {
    sym.starts_with("func_")
}

/// The lifted function's guest address.
fn addr_of(sym: &str) -> Option<u32> {
    u32::from_str_radix(name(sym).strip_prefix("func_")?, 16).ok()
}

/// The symbol without its argument list, image and offset.
fn name(sym: &str) -> &str {
    sym.split(['(', ' ']).next().unwrap_or(sym)
}
