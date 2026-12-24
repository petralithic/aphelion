//! The hot-code lists (game/hot_ppu.txt, game/hot_spu_modules.cmake and mac/macos.order), from
//! macOS `sample` reports of the game.
//!
//!     hot-funcs EXE ACIT_DIR REPORT [REPORT ...]
//!
//! 147 MB of lifted code, with the hot functions scattered through it, costs cache and TLB misses
//! on every far call. EXE is an unstripped build of the version the lists are for, and the reports
//! are `sample PID 15 1 -mayDie -file REPORT` of it in several levels. A function on a sampled
//! stack is listed even when no sample landed in it: it runs, so it should sit with the rest.
//!
//! The build makes headers from the first two lists (game/lifted_headers.cmake) and forces them
//! into the lifted sources: they put the sampled code in sections that Windows' linker sorts by
//! name, hottest group first, and that ELF linkers keep together. macos.order goes to ld, with
//! each function next to the caller that calls it most. Only where the code sits changes.

use acit_lift::Result;
use object::{Object, ObjectSymbol, SymbolKind};
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

/// One function in the exe, by the name a report shows, with its linker symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sym {
    size: u64,
    name: String,
    raw: String,
}

fn lifted_name(name: &str) -> bool {
    if let Some(hex) = name.strip_prefix("func_") {
        return hex.len() == 8 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'));
    }
    ["_spu_func_", "_spu_region_"].iter().any(|k| {
        name.rfind(k).is_some_and(|i| {
            let hex = &name[i + k.len()..];
            !hex.is_empty() && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
        })
    })
}

/// The name a report shows for a Mach-O symbol: a lifted PPU function's is C++, the rest are C.
/// None for Rust symbols, whose hashes change from build to build.
fn shown(raw: &str) -> Option<&str> {
    if let Some(f) = raw.strip_prefix("__Z13func_") {
        return (f.len() > 8).then(|| &raw["__Z13".len().."__Z13func_".len() + 8]);
    }
    raw.strip_prefix('_')
        .filter(|n| !n.starts_with("_Z") && !n.starts_with("_R"))
}

fn symbols(exe: &Path) -> Result<Vec<Sym>> {
    let data = std::fs::read(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let file = object::File::parse(&*data).map_err(|e| format!("{}: {e}", exe.display()))?;
    let mut all: Vec<(u64, &str)> = file
        .symbols()
        .filter(|s| s.kind() == SymbolKind::Text && s.is_definition())
        .filter_map(|s| Some((s.address(), s.name().ok()?)))
        .collect();
    all.sort_unstable();
    Ok(all
        .iter()
        .enumerate()
        .filter_map(|(i, &(at, raw))| {
            let next = all[i..].iter().find(|n| n.0 > at).map_or(at + 16, |n| n.0);
            Some(Sym {
                size: next - at,
                name: shown(raw)?.to_string(),
                raw: raw.to_string(),
            })
        })
        .collect())
}

/// What the reports say of the exe's functions, by index.
#[derive(Default)]
struct Profile {
    /// Samples that landed in a function; 0 for one only ever seen calling others.
    hits: HashMap<usize, u64>,
    /// Samples under each caller and callee.
    calls: HashMap<(usize, usize), u64>,
}

/// Reads the call graphs of `sample` reports.
fn profile(syms: &[Sym], reports: &[String]) -> Profile {
    let line = Regex::new(r"^([ +!:|]*)(\d+) (\S[^( ]*)[^\n]*?  \(in ").unwrap();
    let index: HashMap<&str, usize> = syms
        .iter()
        .enumerate()
        .map(|(i, s)| (&*s.name, i))
        .collect();
    let mut p = Profile::default();
    let mut own: HashMap<usize, i64> = HashMap::new();
    for text in reports {
        let graph = text.split("\nTotal number in stack").next().unwrap_or(text);
        // The open frames: column, function.
        let mut open: Vec<(usize, Option<usize>)> = Vec::new();
        for l in graph.lines() {
            let Some(m) = line.captures(l) else {
                if l.contains(" Thread_") {
                    open.clear();
                }
                continue;
            };
            let (at, n) = (m[1].len(), m[2].parse::<i64>().unwrap_or(0));
            while open.last().is_some_and(|o| o.0 >= at) {
                open.pop();
            }
            let f = index.get(&m[3]).copied();
            let caller = open.last().and_then(|o| o.1);
            if let Some(c) = caller {
                *own.entry(c).or_default() -= n;
            }
            if let Some(f) = f {
                *own.entry(f).or_default() += n;
                if let Some(c) = caller.filter(|&c| c != f) {
                    *p.calls.entry((c, f)).or_default() += n.unsigned_abs();
                }
            }
            open.push((at, f));
        }
    }
    p.hits = own
        .into_iter()
        .map(|(f, n)| (f, u64::try_from(n).unwrap_or(0)))
        .collect();
    p
}

/// The most code a function is placed behind its caller in: past it, nothing is near anything.
const CLUSTER: u64 = 1 << 20;

/// The profiled functions, each after the caller it is most often under, the clusters with the
/// most samples a byte first (Ottoni and Maher, "Optimizing Function Placement for Large-Scale
/// Data-Center Applications", CGO 2017).
fn placed(syms: &[Sym], p: &Profile) -> Vec<usize> {
    let mut hot: Vec<usize> = p.hits.keys().copied().collect();
    hot.sort_by_key(|&i| (std::cmp::Reverse(p.hits[&i]), i));
    let mut best: HashMap<usize, (u64, std::cmp::Reverse<usize>)> = HashMap::new();
    for (&(c, f), &n) in &p.calls {
        let b = best.entry(f).or_insert((0, std::cmp::Reverse(usize::MAX)));
        *b = (*b).max((n, std::cmp::Reverse(c)));
    }
    let mut home: HashMap<usize, usize> = hot.iter().map(|&i| (i, i)).collect();
    let mut clusters: BTreeMap<usize, Vec<usize>> = hot.iter().map(|&i| (i, vec![i])).collect();
    let bytes = |c: &[usize]| c.iter().map(|&i| syms[i].size).sum::<u64>();
    for &f in &hot {
        let Some(&(_, std::cmp::Reverse(c))) = best.get(&f) else {
            continue;
        };
        let (into, from) = (home[&c], home[&f]);
        if into == from || bytes(&clusters[&into]) + bytes(&clusters[&from]) > CLUSTER {
            continue;
        }
        let moved = clusters.remove(&from).unwrap_or_default();
        for &m in &moved {
            home.insert(m, into);
        }
        clusters.entry(into).or_default().extend(moved);
    }
    let mut groups: Vec<Vec<usize>> = clusters.into_values().collect();
    let density = |c: &[usize]| {
        let hits: u64 = c.iter().map(|i| p.hits[i]).sum();
        u128::from(hits) * (1 << 40) / u128::from(bytes(c).max(1))
    };
    groups.sort_by_key(|g| (std::cmp::Reverse(density(g)), g[0]));
    groups.concat()
}

/// 0: the first 80% of the samples, 1: the next 19%, 2: the rest.
fn tier(run: u64, grand: u64) -> usize {
    if run * 100 <= grand * 80 {
        0
    } else if run * 100 <= grand * 99 {
        1
    } else {
        2
    }
}

/// The two lists, by file name.
fn generate(syms: &[Sym], hits: &HashMap<usize, u64>) -> Vec<(&'static str, String)> {
    let mut order: Vec<usize> = hits.keys().copied().collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(hits[&i]), i));

    let ppu: Vec<usize> = order
        .iter()
        .copied()
        .filter(|&i| syms[i].name.starts_with("func_"))
        .collect();
    let grand = ppu.iter().map(|i| hits[i]).sum::<u64>().max(1);
    let mut tiers: [Vec<usize>; 3] = Default::default();
    let mut run = 0;
    for &i in &ppu {
        run += hits[&i];
        tiers[tier(run, grand)].push(i);
    }
    let mut list = String::from(
        "# Lifted PPU functions by how hot they are (acit-lift hot-funcs): ADDRESS TIER, tier 0 the\n\
         # hottest. The build groups them in the exe (lifted_headers.cmake). Only where code sits\n\
         # changes: delete lines, or all of them, and nothing changes but speed.\n",
    );
    for (t, group) in tiers.iter_mut().enumerate() {
        group.sort_by(|&a, &b| syms[a].name.cmp(&syms[b].name));
        for &i in group.iter() {
            let _ = writeln!(list, "{} {t}", &syms[i].name["func_".len()..]);
        }
    }
    println!(
        "hot_ppu.txt {} functions, {} KB, tiers {:?}",
        ppu.len(),
        ppu.iter().map(|&i| syms[i].size).sum::<u64>() / 1024,
        tiers
            .iter()
            .map(|g| (g.len(), g.iter().map(|&i| syms[i].size).sum::<u64>() / 1024))
            .collect::<Vec<_>>()
    );

    // SPU functions can be static, so they aren't redeclared: their whole module (one source
    // file) goes in a section, through a #pragma in the forced header.
    let module = |n: &str| n.split("_spu_").next().unwrap_or(n).to_string();
    let mut mods: BTreeMap<String, u64> = BTreeMap::new();
    for (&i, &n) in hits {
        if lifted_name(&syms[i].name) && !syms[i].name.starts_with("func_") {
            *mods.entry(module(&syms[i].name)).or_default() += n;
        }
    }
    let mut ranked: Vec<(String, u64)> = mods.into_iter().collect();
    ranked.sort_by_key(|(m, n)| (std::cmp::Reverse(*n), m.clone()));
    let grand = ranked.iter().map(|(_, n)| n).sum::<u64>().max(1);
    let mut spu: [Vec<String>; 2] = Default::default();
    let mut run = 0;
    for (m, n) in ranked {
        run += n;
        let t = tier(run, grand);
        if t < 2 {
            spu[t].push(m);
        }
    }
    let mut cmake = String::from(
        "# Generated by acit-lift hot-funcs: lifted SPU modules by how hot they are.\n",
    );
    for (t, group) in spu.iter_mut().enumerate() {
        group.sort();
        let _ = writeln!(cmake, "set(APH_HOT_SPU{t} {})", group.join(" "));
    }
    println!("spu modules {} and {}", spu[0].len(), spu[1].len());
    vec![
        ("game/hot_ppu.txt", list),
        ("game/hot_spu_modules.cmake", cmake),
    ]
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [exe, out, reports @ ..] = args.as_slice() else {
        return Err("usage: hot-funcs EXE ACIT_DIR REPORT [REPORT ...]".into());
    };
    if reports.is_empty() {
        return Err("usage: hot-funcs EXE ACIT_DIR REPORT [REPORT ...]".into());
    }
    let syms = symbols(Path::new(exe))?;
    let texts: Vec<String> = reports
        .iter()
        .map(|p| {
            std::fs::read(p)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .map_err(|e| format!("{p}: {e}"))
        })
        .collect::<Result<_>>()?;
    let p = profile(&syms, &texts);
    if p.hits.is_empty() {
        return Err(
            "no function of the exe is in the reports: is it the build they sampled?".into(),
        );
    }
    let out = Path::new(out);
    let mut files = generate(&syms, &p.hits);
    let order = placed(&syms, &p);
    println!(
        "macos.order {} functions, {} KB",
        order.len(),
        order.iter().map(|&i| syms[i].size).sum::<u64>() / 1024
    );
    let lines = order
        .iter()
        .map(|&i| format!("{}\n", syms[i].raw))
        .collect();
    files.push(("mac/macos.order", lines));
    for (name, text) in files {
        acit_lift::write_if_changed(&out.join(name), text.as_bytes())?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hot-funcs: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sym(size: u64, name: &str) -> Sym {
        Sym {
            size,
            name: name.into(),
            raw: format!("_{name}"),
        }
    }

    #[test]
    fn names() {
        assert!(lifted_name("func_0008E0D8"));
        assert!(!lifted_name("func_8E0D8"));
        assert!(lifted_name("job_B04E80_spu_func_0ACB0"));
        assert!(lifted_name("igpm_rt_spu_region_10"));
        assert!(!lifted_name("main"));
        assert_eq!(
            shown("__Z13func_0008E0D8P11ppu_context"),
            Some("func_0008E0D8")
        );
        assert_eq!(shown("_spu_drain_call_full"), Some("spu_drain_call_full"));
        assert_eq!(shown("__RNvNtCs1_3abc"), None);
        assert_eq!(shown("__ZN3abcEv"), None);
    }

    #[test]
    fn lists_from_a_report() {
        let syms = vec![
            sym(0x100, "func_00000001"),
            sym(0x100, "func_00000002"),
            sym(0x100, "func_00000003"),
            sym(0x40, "job_A_spu_func_10"),
            sym(0x40, "job_B_spu_func_10"),
            sym(0x40, "helper"),
        ];
        let report = "Call graph:\n\
             \x20   1000 Thread_1   DispatchQueue_1: com.apple.main-thread  (serial)\n\
             \x20   + 1000 func_00000001(ppu_context*)  (in acit) + 9  [0x1]\n\
             \x20   +   900 func_00000003(ppu_context*)  (in acit) + 9,12  [0x1,0x2]\n\
             \x20   +   ! 600 helper  (in acit) + 4  [0x3]\n\
             \x20   +   ! 100 __mmap  (in libsystem_kernel.dylib) + 4  [0x3]\n\
             \x20   +   100 func_00000002(ppu_context*)  (in acit) + 9  [0x1]\n\
             \x20   100 Thread_2: spu\n\
             \x20   + 90 job_A_spu_func_10  (in acit) + 4  [0x3]\n\
             \x20   + 10 job_B_spu_func_10  (in acit) + 4  [0x3]\n\
             \n\
             Total number in stack (recursive counted multiple, when >=5):\n\
             \x20       5000 func_00000002(ppu_context*)  (in acit) + 0  [0x1]\n"
            .to_string();
        let p = profile(&syms, &[report]);
        // func_00000001 only calls, and time under a system call is nobody's.
        let hits: Vec<u64> = (0..6).map(|i| p.hits[&i]).collect();
        assert_eq!(hits, [0, 100, 200, 90, 10, 600]);
        let files = generate(&syms, &p.hits);
        assert_eq!(files[0].0, "game/hot_ppu.txt");
        assert!(
            files[0]
                .1
                .ends_with("speed.\n00000003 0\n00000001 2\n00000002 2\n")
        );
        assert_eq!(
            files[1].1,
            "# Generated by acit-lift hot-funcs: lifted SPU modules by how hot they are.\n\
             set(APH_HOT_SPU0 )\nset(APH_HOT_SPU1 job_A)\n"
        );
        // Each beside its caller, and the call tree with the most samples a byte first.
        assert_eq!(placed(&syms, &p), [3, 0, 2, 5, 1, 4]);
    }
}
