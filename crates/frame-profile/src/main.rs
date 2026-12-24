//! frame-phases: where the main PPU thread's frame goes, by the game loop's top-level calls.
//!
//! Reads a spike-sampler file (crates/engine/src/spike_sampler.rs) taken with
//! `APH_SPIKE_MS=0`, so every frame of the measured window is written with its samples, and
//! the game binary it came from (for symbols). Each main-thread sample is attributed to the
//! call the gameplay loop function was making at the time: the frame just inside the loop
//! function on the sample's stack. A sample whose stack is too deep for the sampler to reach
//! the loop function is attributed through the outermost lifted function it does show, when
//! samples that did reach the loop put that function under one call (95% or more); the rest
//! stay unattributed and are reported as such.
//!
//! Each sample in a frame stands for that frame's duration divided by the thread's samples
//! in it, so the numbers are milliseconds per frame. `--render A,B,...` names the loop calls
//! that build the frame's rendering; the tool then reports the simulation side (everything
//! else in the loop), the render side and the frame end apart, per frame, and what a frame
//! would cost if the two sides ran on separate threads (their maximum instead of their sum).
//!
//! Usage: frame-phases SPIKES BINARY [--loop F,F,...] [--render F,F,...] [--end F,...]
//!        [--top N] [--leaves N] [--within PAT] [--ms LO..HI] [--list MS] [--groups "LABEL=pat|pat;LABEL=pat"]   (functions as 8-digit guest addresses)
//!
//! `--groups` splits each other thread's running time by the innermost frame on its stack
//! whose symbol (or `lib:<file>` for a system library) contains one of a group's patterns.

use object::{Object, ObjectSegment, ObjectSymbol, SymbolKind};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::ExitCode;

/// The 1.20 gameplay loop bodies (each calls the update 004E27B8, the render build 004E05F0
/// and the frame end 0052C880 once a frame).
const LOOPS_120: &str = "003359EC,00333170,00337E74";
/// The frame end: the limiter (005C54A0) and the RSX label wait (005C594C) run inside it.
const END_120: &str = "0052C880";

/// Stack contents worth reporting inside a phase: (label, symbol substring).
const MARKS: &[(&str, &str)] = &[
    ("SPU job wait 00696400", "func_00696400"),
    ("RSX label wait 005C594C", "func_005C594C"),
    ("limiter", "aph_frame_limit"),
    ("collision sync wait 005562B8", "func_005562B8"),
    ("render dispatcher 00552CEC", "func_00552CEC"),
    ("GCM writer 0094F850", "func_0094F850"),
    ("GCM writer 0094F53C", "func_0094F53C"),
    ("GCM writer 0094F624", "func_0094F624"),
    ("SPU-coherent notify", "spu_coh_notify_write"),
];

struct Symbols {
    addrs: Vec<u64>,
    names: Vec<String>,
}

impl Symbols {
    fn load(path: &str) -> Result<(Self, (u64, u64)), String> {
        let data = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let file = object::File::parse(&*data).map_err(|e| format!("{path}: {e}"))?;
        let text = file
            .segments()
            .find(|s| s.name().ok().flatten() == Some("__TEXT"))
            .map(|s| (s.address(), s.size()))
            .ok_or("no __TEXT segment")?;
        let mut syms: Vec<(u64, String)> = file
            .symbols()
            .filter(|s| s.kind() == SymbolKind::Text && s.is_definition() && s.address() != 0)
            .filter_map(|s| Some((s.address(), short_name(s.name().ok()?))))
            .collect();
        syms.sort_by_key(|s| s.0);
        syms.dedup_by_key(|s| s.0);
        let (addrs, names) = syms.into_iter().unzip();
        Ok((Self { addrs, names }, text))
    }

    fn name(&self, addr: u64) -> Option<&str> {
        let i = self.addrs.partition_point(|&a| a <= addr);
        (i > 0).then(|| self.names[i - 1].as_str())
    }
}

/// `__Z13func_004E1BE0P11ppu_context` -> `func_004E1BE0`; other names lose one leading `_`.
fn short_name(raw: &str) -> String {
    if let Some(at) = raw.find("func_") {
        let hex = &raw[at + 5..];
        if hex.len() >= 8 && hex[..8].bytes().all(|b| b.is_ascii_hexdigit()) {
            return format!("func_{}", &hex[..8]);
        }
    }
    raw.strip_prefix('_').unwrap_or(raw).to_string()
}

fn is_lifted(name: &str) -> bool {
    name.starts_with("func_")
}

struct Sample {
    /// Sample time, ns.
    t: u64,
    tid: u64,
    state: u32,
    /// Innermost first: pc, lr, then return addresses.
    stack: Vec<u32>,
    /// Where the pc is: its symbol in the game binary, or `lib:` and the library's file name.
    leaf: u32,
}

struct Frame {
    /// When the frame started (ns, the sampler's clock), for `--list`.
    start_ns: u64,
    ms: f64,
    samples: Vec<Sample>,
}

struct Input {
    load: u64,
    threads: HashMap<u64, String>,
    frames: Vec<Frame>,
    /// Symbol table index per distinct address: names are interned as u32 ids.
    names: Vec<String>,
}

fn parse(
    path: &str,
    syms: &Symbols,
    (text_vmaddr, text_size): (u64, u64),
) -> Result<Input, String> {
    let f = fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut input = Input {
        load: 0,
        threads: HashMap::new(),
        frames: Vec::new(),
        names: Vec::new(),
    };
    let mut images: Vec<(u64, String)> = Vec::new();
    let mut ids: HashMap<String, u32> = HashMap::new();
    let mut addr_ids: HashMap<u64, u32> = HashMap::new();
    let mut intern = |name: &str, names: &mut Vec<String>| -> u32 {
        if let Some(&id) = ids.get(name) {
            return id;
        }
        let id = names.len() as u32;
        names.push(name.to_string());
        ids.insert(name.to_string(), id);
        id
    };
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| format!("{path}: {e}"))?;
        let mut w = line.split(' ');
        match w.next() {
            Some("load") => {
                input.load =
                    u64::from_str_radix(w.next().unwrap_or(""), 16).map_err(|e| e.to_string())?
            }
            Some("image") => {
                let at = u64::from_str_radix(w.next().unwrap_or(""), 16).unwrap_or(0);
                let path = w.collect::<Vec<_>>().join(" ");
                let file = path.rsplit('/').next().unwrap_or(&path).to_string();
                let i = images.partition_point(|e| e.0 < at);
                images.insert(i, (at, file));
            }
            Some("thread") => {
                let id: u64 = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                input.threads.insert(id, w.collect::<Vec<_>>().join(" "));
            }
            Some("spike") => {
                let start_ns: u64 = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let _end = w.next();
                let ms: f64 = w.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
                input.frames.push(Frame {
                    start_ns,
                    ms,
                    samples: Vec::new(),
                });
            }
            Some("s") => {
                let Some(frame) = input.frames.last_mut() else {
                    continue;
                };
                let t: u64 = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let tid: u64 = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let state: u32 = w.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                let slide = input.load.wrapping_sub(text_vmaddr);
                let mut stack = Vec::new();
                let mut leaf = 0;
                for (depth, v) in w.enumerate() {
                    let Ok(pc) = u64::from_str_radix(v, 16) else {
                        continue;
                    };
                    // Return addresses point after the call: look up the call itself.
                    let pc = pc.wrapping_sub(u64::from(depth > 0));
                    let id = match addr_ids.get(&pc) {
                        Some(&id) => id,
                        None => {
                            // In the game binary: its symbol. Elsewhere: `lib:` and the
                            // library's file name (system libraries aren't symbolized here).
                            let id = if pc >= input.load && pc - input.load < text_size {
                                intern(syms.name(pc - slide).unwrap_or("?"), &mut input.names)
                            } else {
                                let i = images.partition_point(|e| e.0 <= pc);
                                let lib = if i > 0 { images[i - 1].1.as_str() } else { "?" };
                                intern(&format!("lib:{lib}"), &mut input.names)
                            };
                            addr_ids.insert(pc, id);
                            id
                        }
                    };
                    if depth == 0 {
                        leaf = id;
                    }
                    // Recursion and inlined thunks repeat a name: keep one entry per call level.
                    if stack.last() != Some(&id) {
                        stack.push(id);
                    }
                }
                frame.samples.push(Sample {
                    t,
                    tid,
                    state,
                    stack,
                    leaf,
                });
            }
            _ => {}
        }
    }
    Ok(input)
}

fn list(arg: &str) -> Vec<String> {
    arg.split(',')
        .filter(|s| !s.is_empty())
        .map(|s| format!("func_{}", s.to_uppercase()))
        .collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut pos = Vec::new();
    let (mut loops, mut render, mut end, mut top) =
        (list(LOOPS_120), Vec::new(), list(END_120), 25usize);
    let mut groups = String::new();
    let mut during = String::new();
    let mut leaves = 6usize;
    let mut within = String::new();
    let mut ms = String::new();
    let mut list_ms: Option<f64> = None;
    let mut i = 0;
    while i < args.len() {
        let next = args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--loop" => loops = list(&next),
            "--render" => render = list(&next),
            "--end" => end = list(&next),
            "--top" => top = next.parse().unwrap_or(top),
            "--groups" => groups = next.clone(),
            "--during" => during = next.clone(),
            "--leaves" => leaves = next.parse().unwrap_or(leaves),
            "--within" => within = next.clone(),
            "--ms" => ms = next.clone(),
            "--list" => list_ms = next.parse().ok(),
            a => {
                pos.push(a.to_string());
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    let [spikes, binary] = &pos[..] else {
        eprintln!(
            "usage: frame-phases SPIKES BINARY [--loop F,..] [--render F,..] [--end F,..] [--top N] [--leaves N] [--within PAT] [--ms LO..HI] [--list MS] [--groups \"L=pat|pat;L=pat\"] [--during FUNC]"
        );
        return ExitCode::from(2);
    };
    let groups: Vec<(String, Vec<String>)> = groups
        .split(";")
        .filter_map(|g| g.split_once("="))
        .map(|(k, v)| (k.to_string(), v.split("|").map(str::to_string).collect()))
        .collect();
    let o = Opts {
        loops,
        render,
        end,
        top,
        groups,
        during,
        leaves,
        within,
        ms: ms
            .split_once("..")
            .map(|(a, b)| (a.parse().unwrap_or(0.0), b.parse().unwrap_or(f64::INFINITY)))
            .unwrap_or((0.0, f64::INFINITY)),
        list: list_ms,
    };
    match run(spikes, binary, &o) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("frame-phases: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Function lists and report options for `run`.
struct Opts {
    loops: Vec<String>,
    render: Vec<String>,
    end: Vec<String>,
    top: usize,
    groups: Vec<(String, Vec<String>)>,
    during: String,
    /// How many leaf functions to list per other thread.
    leaves: usize,
    /// Only other-thread samples with a frame whose symbol contains this count in the leaf
    /// and group lists (busy totals count all samples).
    within: String,
    /// Only frames whose duration is in this range (ms, `--ms LO..HI`, either end optional).
    ms: (f64, f64),
    /// List each kept frame of at least this many ms one by one (`--list MS`).
    list: Option<f64>,
}

fn run(spikes: &str, binary: &str, o: &Opts) -> Result<(), String> {
    let (loops, render, end, top, groups, during) = (
        &o.loops,
        &o.render,
        &o.end,
        o.top,
        &o.groups[..],
        o.during.as_str(),
    );
    let (syms, text) = Symbols::load(binary)?;
    let mut input = parse(spikes, &syms, text)?;
    let (lo, hi) = o.ms;
    // Times in `--list` are from the first frame written, before frames are filtered out.
    let t0 = input.frames.first().map_or(0, |f| f.start_ns);
    input.frames.retain(|f| f.ms >= lo && f.ms < hi);
    let id_of = |n: &String| input.names.iter().position(|x| x == n).map(|p| p as u32);
    let loop_ids: Vec<u32> = loops.iter().filter_map(id_of).collect();
    if loop_ids.is_empty() {
        return Err("no sample reaches a gameplay loop function".into());
    }
    let name = |id: u32| input.names[id as usize].as_str();

    // The main thread: the one whose samples most often reach a loop function.
    let mut reach: HashMap<u64, usize> = HashMap::new();
    for s in input.frames.iter().flat_map(|f| &f.samples) {
        if s.stack.iter().any(|id| loop_ids.contains(id)) {
            *reach.entry(s.tid).or_default() += 1;
        }
    }
    let main_tid = *reach.iter().max_by_key(|e| e.1).ok_or("no main thread")?.0;

    // Phase of a main-thread sample that reaches the loop: the call just inside it.
    let phase_of = |s: &Sample| -> Option<u32> {
        let at = s.stack.iter().position(|id| loop_ids.contains(id))?;
        Some(if at == 0 { s.stack[0] } else { s.stack[at - 1] })
    };
    // Observed map for deep samples: outermost lifted function -> phase counts.
    let outermost = |s: &Sample| {
        s.stack
            .iter()
            .rev()
            .copied()
            .find(|&id| is_lifted(name(id)))
    };
    let mut seen: HashMap<u32, HashMap<u32, usize>> = HashMap::new();
    for s in input
        .frames
        .iter()
        .flat_map(|f| &f.samples)
        .filter(|s| s.tid == main_tid)
    {
        if let Some(p) = phase_of(s) {
            let at = s
                .stack
                .iter()
                .position(|id| loop_ids.contains(id))
                .unwrap_or(0);
            for &id in &s.stack[..at] {
                *seen.entry(id).or_default().entry(p).or_default() += 1;
            }
        }
    }
    let infer = |id: u32| -> Option<u32> {
        let m = seen.get(&id)?;
        let total: usize = m.values().sum();
        let (&p, &n) = m.iter().max_by_key(|e| e.1)?;
        (n * 100 >= total * 95).then_some(p)
    };

    const DIRECT: u8 = 0;
    const INFERRED: u8 = 1;
    let mut phase_ms: HashMap<u32, [f64; 2]> = HashMap::new(); // [running, not running]
    let mut mark_ms: HashMap<(u32, usize), f64> = HashMap::new();
    let mut mark_total = vec![0.0f64; MARKS.len()];
    let mut writers_any = 0.0f64;
    let mut how_ms = [0.0f64; 3]; // direct, inferred, unattributed
    let mut unattributed: HashMap<u32, f64> = HashMap::new();
    let mut thread_ms: HashMap<u64, [f64; 2]> = HashMap::new();
    let mut leaf_ms: HashMap<(u64, u32), f64> = HashMap::new();
    let mut group_ms: HashMap<(u64, usize), f64> = HashMap::new();
    let mut per_frame: Vec<(f64, f64, f64, f64)> = Vec::new(); // frame, sim, render, end
    let mark_ids: Vec<Vec<u32>> = MARKS
        .iter()
        .map(|(_, pat)| {
            (0..input.names.len() as u32)
                .filter(|&id| name(id).contains(pat))
                .collect()
        })
        .collect();
    let render_ids: Vec<u32> = render.iter().filter_map(id_of).collect();
    let end_ids: Vec<u32> = end.iter().filter_map(id_of).collect();
    let mut frames = 0usize;
    let mut total_ms = 0.0;
    for f in &input.frames {
        let main: Vec<&Sample> = f.samples.iter().filter(|s| s.tid == main_tid).collect();
        if main.is_empty() {
            continue;
        }
        frames += 1;
        total_ms += f.ms;
        let w = f.ms / main.len() as f64;
        let (mut sim, mut ren, mut fend) = (0.0, 0.0, 0.0);
        for s in &main {
            let mut any_writer = false;
            for (k, ids) in mark_ids.iter().enumerate() {
                if s.stack.iter().any(|id| ids.contains(id)) {
                    mark_total[k] += w;
                    any_writer |= MARKS[k].0.starts_with("GCM writer");
                }
            }
            if any_writer {
                writers_any += w;
            }
            let (phase, how) = match phase_of(s) {
                Some(p) => (Some(p), DIRECT),
                None => (outermost(s).and_then(infer), INFERRED),
            };
            let Some(p) = phase else {
                how_ms[2] += w;
                if let Some(o) = outermost(s) {
                    *unattributed.entry(o).or_default() += w;
                }
                continue;
            };
            how_ms[how as usize] += w;
            phase_ms.entry(p).or_default()[usize::from(s.state != 1)] += w;
            for (k, ids) in mark_ids.iter().enumerate() {
                if s.stack.iter().any(|id| ids.contains(id)) {
                    *mark_ms.entry((p, k)).or_default() += w;
                }
            }
            if render_ids.contains(&p) {
                ren += w;
            } else if end_ids.contains(&p) {
                fend += w;
            } else {
                sim += w;
            }
        }
        per_frame.push((f.ms, sim, ren, fend));
        // Other threads: busy (running) and other time, per frame, from their own samples.
        let mut by_tid: BTreeMap<u64, (usize, usize)> = BTreeMap::new();
        for s in f.samples.iter().filter(|s| s.tid != main_tid) {
            let e = by_tid.entry(s.tid).or_default();
            e.0 += 1;
            e.1 += usize::from(s.state == 1);
        }
        for s in f
            .samples
            .iter()
            .filter(|s| s.tid != main_tid && s.state == 1)
            .filter(|s| {
                o.within.is_empty()
                    || s.stack
                        .iter()
                        .any(|&id| name(id).contains(o.within.as_str()))
            })
        {
            let wt = f.ms / by_tid[&s.tid].0 as f64;
            *leaf_ms.entry((s.tid, s.leaf)).or_default() += wt;
            let g = s
                .stack
                .iter()
                .find_map(|&id| {
                    groups
                        .iter()
                        .position(|(_, pats)| pats.iter().any(|p| name(id).contains(p.as_str())))
                })
                .unwrap_or(groups.len());
            *group_ms.entry((s.tid, g)).or_default() += wt;
        }
        for (tid, (n, run)) in by_tid {
            let t = thread_ms.entry(tid).or_default();
            t[0] += f.ms * run as f64 / n as f64;
            t[1] += f.ms;
        }
    }
    if frames == 0 {
        return Err("no frame has main-thread samples".into());
    }
    let n = frames as f64;
    let main_samples: usize = input
        .frames
        .iter()
        .flat_map(|f| &f.samples)
        .filter(|s| s.tid == main_tid)
        .count();
    println!(
        "frames {frames}, mean frame {:.3} ms ({:.1} FPS), main thread {} ({}), {:.1} samples a frame",
        total_ms / n,
        1000.0 * n / total_ms,
        input.threads.get(&main_tid).map_or("-", String::as_str),
        main_tid,
        main_samples as f64 / n
    );
    println!(
        "attribution, ms a frame: through the loop {:.3}, inferred from deeper samples {:.3}, unattributed {:.3}",
        how_ms[0] / n,
        how_ms[1] / n,
        how_ms[2] / n
    );
    println!(
        "\nloop call (phase)            ms/frame   share  running  not running  {}",
        MARKS.iter().map(|m| m.0).collect::<Vec<_>>().join(" | ")
    );
    let mut rows: Vec<(u32, [f64; 2])> = phase_ms.into_iter().collect();
    rows.sort_by(|a, b| (b.1[0] + b.1[1]).total_cmp(&(a.1[0] + a.1[1])));
    for (p, [run, wait]) in rows.iter().take(top) {
        let marks: Vec<String> = (0..MARKS.len())
            .map(|k| format!("{:.3}", mark_ms.get(&(*p, k)).copied().unwrap_or(0.0) / n))
            .collect();
        let tag = if render_ids.contains(p) {
            " [render]"
        } else if end_ids.contains(p) {
            " [end]"
        } else {
            ""
        };
        println!(
            "{:<28} {:>8.3} {:>6.1}% {:>8.3} {:>12.3}  {}",
            format!("{}{tag}", name(*p)),
            (run + wait) / n,
            100.0 * (run + wait) / total_ms,
            run / n,
            wait / n,
            marks.join(" | ")
        );
    }
    println!("\nmain thread, ms a frame with each on the stack (all samples, attributed or not):");
    for (k, (label, _)) in MARKS.iter().enumerate() {
        println!("  {label:<32} {:.3}", mark_total[k] / n);
    }
    println!("  {:<32} {:.3}", "any GCM writer", writers_any / n);
    if rows.len() > top {
        let rest: f64 = rows[top..].iter().map(|r| r.1[0] + r.1[1]).sum();
        println!(
            "{:<28} {:>8.3}  ({} more calls)",
            "rest",
            rest / n,
            rows.len() - top
        );
    }
    let mut un: Vec<(u32, f64)> = unattributed.into_iter().collect();
    un.sort_by(|a, b| b.1.total_cmp(&a.1));
    if !un.is_empty() {
        println!("\nunattributed, by outermost function seen:");
        for (id, ms) in un.iter().take(8) {
            println!("  {:<40} {:.3}", name(*id), ms / n);
        }
    }
    if !render_ids.is_empty() {
        let (mut sum, mut max, mut s_tot, mut r_tot, mut e_tot) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let mut ideal: Vec<f64> = Vec::new();
        for &(fms, s, r, e) in &per_frame {
            // Unattributed time stays on the critical path in both versions.
            let other = fms - s - r - e;
            sum += fms;
            max += s.max(r) + e + other;
            s_tot += s;
            r_tot += r;
            e_tot += e;
            ideal.push(s.max(r) + e + other);
        }
        ideal.sort_by(f64::total_cmp);
        let p99 = ideal[(ideal.len() * 99 / 100).min(ideal.len() - 1)];
        println!(
            "\nsplit: simulation {:.3}, render build {:.3}, frame end {:.3} ms a frame; as is {:.3} ms ({:.1} FPS); \
             with simulation and render build on separate threads at best {:.3} ms ({:.1} FPS), 99th percentile {:.3} ms",
            s_tot / n,
            r_tot / n,
            e_tot / n,
            sum / n,
            1000.0 * n / sum,
            max / n,
            1000.0 * n / max,
            p99
        );
    }
    println!("\nother threads, busy ms a frame (samples running):");
    let mut ts: Vec<(u64, [f64; 2])> = thread_ms.into_iter().collect();
    ts.sort_by(|a, b| b.1[0].total_cmp(&a.1[0]));
    for (tid, [busy, _]) in ts.iter().take(12) {
        println!(
            "  {:<32} {:>7.3}  {:>5.1}%",
            format!(
                "{} ({tid})",
                input.threads.get(tid).map_or("-", String::as_str)
            ),
            busy / n,
            100.0 * busy / total_ms
        );
        let mut leaves: Vec<(u32, f64)> = leaf_ms
            .iter()
            .filter(|e| e.0.0 == *tid)
            .map(|e| (e.0.1, *e.1))
            .collect();
        leaves.sort_by(|a, b| b.1.total_cmp(&a.1));
        let shown: Vec<String> = leaves
            .iter()
            .take(o.leaves)
            .map(|(id, ms)| format!("{} {:.3}", name(*id), ms / n))
            .collect();
        println!("      running in: {}", shown.join(", "));
        if !groups.is_empty() {
            let gs: Vec<String> = (0..=groups.len())
                .map(|g| {
                    let label = groups.get(g).map_or("other", |x| x.0.as_str());
                    format!(
                        "{label} {:.3}",
                        group_ms.get(&(*tid, g)).copied().unwrap_or(0.0) / n
                    )
                })
                .collect();
            println!("      by group: {}", gs.join(", "));
        }
    }
    // The main thread's own leaves while running, for the same view of it.
    let mut main_leaf: HashMap<u32, f64> = HashMap::new();
    for f in &input.frames {
        let main: Vec<&Sample> = f.samples.iter().filter(|s| s.tid == main_tid).collect();
        for s in main.iter().filter(|s| s.state == 1) {
            *main_leaf.entry(s.leaf).or_default() += f.ms / main.len() as f64;
        }
    }
    let mut ml: Vec<(u32, f64)> = main_leaf.into_iter().collect();
    ml.sort_by(|a, b| b.1.total_cmp(&a.1));
    let shown: Vec<String> = ml
        .iter()
        .take(10)
        .map(|(id, ms)| format!("{} {:.3}", name(*id), ms / n))
        .collect();
    println!("\nmain thread running in (leaf): {}", shown.join(", "));
    // Inclusive: each function counted once per sample it is anywhere on the stack of
    // (the sampler keeps 16 frames, so deep roots are undercounted).
    let mut incl: HashMap<u32, [f64; 2]> = HashMap::new(); // [running, all]
    for f in &input.frames {
        let main: Vec<&Sample> = f.samples.iter().filter(|s| s.tid == main_tid).collect();
        for s in &main {
            let w = f.ms / main.len() as f64;
            let mut ids: Vec<u32> = s.stack.clone();
            ids.push(s.leaf);
            ids.sort_unstable();
            ids.dedup();
            for id in ids {
                let e = incl.entry(id).or_default();
                e[1] += w;
                if s.state == 1 {
                    e[0] += w;
                }
            }
        }
    }
    let mut inc: Vec<(u32, [f64; 2])> = incl.into_iter().collect();
    inc.sort_by(|a, b| b.1[1].total_cmp(&a.1[1]));
    println!(
        "\nmain thread, inclusive ms a frame (all samples / running), top {}:",
        4 * top
    );
    for (id, [run, all]) in inc.iter().take(4 * top) {
        println!("  {:<48} {:>7.3} {:>7.3}", name(*id), all / n, run / n);
    }
    if !during.is_empty() {
        report_during(&input, main_tid, during, groups, n);
    }
    if let Some(min) = o.list {
        println!(
            "\nframes of {min} ms or more: start (s), ms; main thread samples (running/all), phases, marks, \
             innermost functions; other threads running (share of their samples)"
        );
        // Share of a set of samples, as "name 3/5" strings, most first.
        fn top_counts(counts: HashMap<String, usize>, of: usize, k: usize) -> String {
            let mut v: Vec<(String, usize)> = counts.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            v.iter()
                .take(k)
                .map(|(n, c)| format!("{n} {c}/{of}"))
                .collect::<Vec<_>>()
                .join(", ")
        }
        for f in input.frames.iter().filter(|f| f.ms >= min) {
            let main: Vec<&Sample> = f.samples.iter().filter(|s| s.tid == main_tid).collect();
            let running = main.iter().filter(|s| s.state == 1).count();
            let mut phases: HashMap<String, usize> = HashMap::new();
            let mut marks: HashMap<String, usize> = HashMap::new();
            let mut inner: HashMap<String, usize> = HashMap::new();
            for s in &main {
                let p = phase_of(s).or_else(|| outermost(s).and_then(infer));
                *phases
                    .entry(p.map_or("?".into(), |p| name(p).to_string()))
                    .or_default() += 1;
                for (k, ids) in mark_ids.iter().enumerate() {
                    if s.stack.iter().any(|id| ids.contains(id)) {
                        *marks.entry(MARKS[k].0.to_string()).or_default() += 1;
                    }
                }
                // The leaf, and the innermost lifted function when the leaf is runtime code.
                let leaf = name(s.leaf).to_string();
                let lifted = s.stack.iter().copied().find(|&id| is_lifted(name(id)));
                let key = match lifted {
                    Some(l) if !is_lifted(&leaf) => format!("{leaf} < {}", name(l)),
                    _ => leaf,
                };
                *inner.entry(key).or_default() += 1;
            }
            let mut others: BTreeMap<u64, (usize, usize, HashMap<String, usize>)> = BTreeMap::new();
            for s in f.samples.iter().filter(|s| s.tid != main_tid) {
                let e = others.entry(s.tid).or_default();
                e.0 += 1;
                if s.state == 1 {
                    e.1 += 1;
                    *e.2.entry(name(s.leaf).to_string()).or_default() += 1;
                }
            }
            let mut busy: Vec<(u64, usize, usize, HashMap<String, usize>)> = others
                .into_iter()
                .filter(|e| e.1.1 > 0)
                .map(|(t, (n, r, l))| (t, n, r, l))
                .collect();
            busy.sort_by(|a, b| (b.2 * a.1).cmp(&(a.2 * b.1)));
            let busy: Vec<String> = busy
                .into_iter()
                .take(6)
                .map(|(t, n, r, l)| {
                    format!(
                        "{} {r}/{n} [{}]",
                        input.threads.get(&t).map_or("-", String::as_str),
                        top_counts(l, r, 2)
                    )
                })
                .collect();
            println!(
                "{:>8.3} s {:>7.1} ms  main {running}/{}  phases: {}  marks: {}  in: {}\n                    others: {}",
                f.start_ns.saturating_sub(t0) as f64 / 1e9,
                f.ms,
                main.len(),
                top_counts(phases, main.len(), 3),
                top_counts(marks, main.len(), 4),
                top_counts(inner, main.len(), 4),
                busy.join("; ")
            );
        }
    }
    Ok(())
}

/// What the other threads were doing while the main thread had `during` on its stack: each
/// other thread's samples from the same sampling rounds (the sampler reads every thread within
/// a few microseconds each period), as ms a frame of the main thread's time there.
fn report_during(
    input: &Input,
    main_tid: u64,
    during: &str,
    groups: &[(String, Vec<String>)],
    n: f64,
) {
    let name = |id: u32| input.names[id as usize].as_str();
    let ids: Vec<u32> = (0..input.names.len() as u32)
        .filter(|&id| name(id).contains(during))
        .collect();
    let mut main_ms = 0.0;
    let mut busy: HashMap<u64, f64> = HashMap::new();
    let mut leaves: HashMap<(u64, u32), f64> = HashMap::new();
    let mut gms: HashMap<(u64, usize), f64> = HashMap::new();
    let mut callers: HashMap<u32, f64> = HashMap::new();
    let mut blocked: HashMap<(u64, u32), f64> = HashMap::new();
    for f in &input.frames {
        let main: Vec<&Sample> = f.samples.iter().filter(|s| s.tid == main_tid).collect();
        if main.is_empty() {
            continue;
        }
        let w = f.ms / main.len() as f64;
        for m in main
            .iter()
            .filter(|s| s.stack.iter().any(|id| ids.contains(id)))
        {
            main_ms += w;
            let at = m.stack.iter().rposition(|id| ids.contains(id));
            *callers
                .entry(
                    at.and_then(|a| m.stack.get(a + 1))
                        .copied()
                        .unwrap_or(u32::MAX),
                )
                .or_default() += w;
            for s in f
                .samples
                .iter()
                .filter(|s| s.tid != main_tid && s.t.abs_diff(m.t) < 500_000)
            {
                if s.state != 1 {
                    // The innermost frame outside the system libraries: what it is blocked for.
                    let lib = |id: &&u32| name(**id).starts_with("lib:");
                    let at = *s.stack.iter().find(|id| !lib(id)).unwrap_or(&s.leaf);
                    *blocked.entry((s.tid, at)).or_default() += w;
                    continue;
                }
                *busy.entry(s.tid).or_default() += w;
                *leaves.entry((s.tid, s.leaf)).or_default() += w;
                let g = s
                    .stack
                    .iter()
                    .find_map(|&id| {
                        groups.iter().position(|(_, pats)| {
                            pats.iter().any(|p| name(id).contains(p.as_str()))
                        })
                    })
                    .unwrap_or(groups.len());
                *gms.entry((s.tid, g)).or_default() += w;
            }
        }
    }
    println!(
        "\nwhile the main thread is in {during} ({:.3} ms a frame), other threads running (ms a frame):",
        main_ms / n
    );
    println!("  by caller: {}", top(input, callers, 12, n));
    let mut ts: Vec<(u64, f64)> = busy.into_iter().collect();
    ts.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (tid, ms) in ts.iter().take(12) {
        println!(
            "  {:<32} {:>7.3}",
            format!(
                "{} ({tid})",
                input.threads.get(tid).map_or("-", String::as_str)
            ),
            ms / n
        );
        let of = |m: &HashMap<(u64, u32), f64>| -> Vec<(u32, f64)> {
            m.iter()
                .filter(|e| e.0.0 == *tid)
                .map(|e| (e.0.1, *e.1))
                .collect()
        };
        println!("      running in: {}", top(input, of(&leaves), 8, n));
        println!("      blocked in: {}", top(input, of(&blocked), 5, n));
        if !groups.is_empty() {
            let g: Vec<String> = (0..=groups.len())
                .map(|k| {
                    let label = groups.get(k).map_or("other", |x| x.0.as_str());
                    format!(
                        "{label} {:.3}",
                        gms.get(&(*tid, k)).copied().unwrap_or(0.0) / n
                    )
                })
                .collect();
            println!("      by group: {}", g.join(", "));
        }
    }
}

/// The `k` largest of `items` (function, ms) as "name ms" in ms a frame; an id past the names
/// (a sample with no caller) prints as "-".
fn top(input: &Input, items: impl IntoIterator<Item = (u32, f64)>, k: usize, n: f64) -> String {
    let mut v: Vec<(u32, f64)> = items.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    let name = |id: u32| input.names.get(id as usize).map_or("-", String::as_str);
    let shown: Vec<String> = v
        .iter()
        .take(k)
        .map(|&(id, ms)| format!("{} {:.3}", name(id), ms / n))
        .collect();
    shown.join(", ")
}
