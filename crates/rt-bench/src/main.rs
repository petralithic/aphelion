//! `rt-bench`: Metal ray tracing cost on a synthetic scene shaped like a
//! measured A Crack in Time frame.
//!
//! macOS only; elsewhere it prints a note and exits 0.

#[cfg(target_os = "macos")]
mod metal_bench;

const HELP: &str = "rt-bench: Metal ray tracing build/refit/trace cost on a synthetic frame

USAGE: rt-bench [OPTIONS]

OPTIONS:
  --tris N          triangles in the scene (default: run 332000, 396000 and 100000)
  --draws N         draws in the scene (default: 2174, scaled with --tris when not given)
  --max-draw N      triangles in the largest draw (default 5018)
  --layout L        per-draw | merged | both (default both)
  --res R           1x (1280x720) | 2x (2560x1440) | both (default both)
  --iters K         timed iterations per case (default 50)
  --warmup W        untimed warm-up iterations per case (default 5)
  --seed S          RNG seed (default 1)
  --mode M          full | instances | both (default full). instances builds
                    one primitive structure per mesh once and, per frame, an
                    instance structure over every draw (first scene only)
  --meshes N        distinct meshes for --mode instances (default: run 200
                    and one per draw)
  -h, --help        print this help

Sun direction is (-0.7638, 0.5610, 0.3192). Times are GPU command-buffer
times (GPUEndTime - GPUStartTime) except rows marked cpu.";

/// Parsed command line.
#[derive(Debug, Clone)]
pub struct Options {
    pub tris: Option<u32>,
    pub draws: Option<u32>,
    pub max_draw: u32,
    pub per_draw: bool,
    pub merged: bool,
    pub res_1x: bool,
    pub res_2x: bool,
    pub iters: usize,
    pub warmup: usize,
    pub seed: u64,
    pub full: bool,
    pub instances: bool,
    pub meshes: Option<u32>,
}

fn parse() -> Result<Options, String> {
    let mut o = Options {
        tris: None,
        draws: None,
        max_draw: 5018,
        per_draw: true,
        merged: true,
        res_1x: true,
        res_2x: true,
        iters: 50,
        warmup: 5,
        seed: 1,
        full: true,
        instances: false,
        meshes: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "-h" || a == "--help" {
            println!("{HELP}");
            std::process::exit(0);
        }
        let v = args.next().ok_or_else(|| format!("{a} needs a value"))?;
        let num = |v: &str| v.parse::<u64>().map_err(|e| format!("{a}: {e}"));
        // Counts that must fit a u32: `--tris 5000000000` is an error, not a small number.
        let num32 = |v: &str| {
            num(v).and_then(|n| u32::try_from(n).map_err(|_| format!("{a}: {v} is too large")))
        };
        match a.as_str() {
            "--tris" => o.tris = Some(num32(&v)?),
            "--draws" => o.draws = Some(num32(&v)?),
            "--max-draw" => o.max_draw = num32(&v)?,
            "--iters" => o.iters = num(&v)?.max(1) as usize,
            "--warmup" => o.warmup = num(&v)? as usize,
            "--seed" => o.seed = num(&v)?,
            "--meshes" => o.meshes = Some(num32(&v)?.max(1)),
            "--mode" => {
                (o.full, o.instances) = match v.as_str() {
                    "full" => (true, false),
                    "instances" => (false, true),
                    "both" => (true, true),
                    _ => return Err(format!("--mode: unknown {v}")),
                }
            }
            "--layout" => {
                (o.per_draw, o.merged) = match v.as_str() {
                    "per-draw" => (true, false),
                    "merged" => (false, true),
                    "both" => (true, true),
                    _ => return Err(format!("--layout: unknown {v}")),
                }
            }
            "--res" => {
                (o.res_1x, o.res_2x) = match v.as_str() {
                    "1x" => (true, false),
                    "2x" => (false, true),
                    "both" => (true, true),
                    _ => return Err(format!("--res: unknown {v}")),
                }
            }
            _ => return Err(format!("unknown option {a}; see --help")),
        }
    }
    Ok(o)
}

fn main() {
    let opts = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("rt-bench: {e}");
            std::process::exit(2);
        }
    };
    #[cfg(target_os = "macos")]
    if let Err(e) = metal_bench::run(&opts) {
        eprintln!("rt-bench: {e}");
        std::process::exit(1);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = opts;
        println!("rt-bench measures Metal ray tracing and runs on macOS only; nothing to do here.");
    }
}
