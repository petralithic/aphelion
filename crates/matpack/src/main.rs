//! `aph-materials`: makes a material pack (crates/engine matpack.rs) from a texture dump
//! (`APH_TEXTURE_DUMP_DIR`, texpack.rs): for each dumped texture an upscaled, de-lit albedo,
//! and the normal, roughness/metal and emissive maps its class calls for, plus one
//! `materials.tsv` row.
//!
//! ```text
//! aph-materials build DUMP OUT [--scale N] [--cap PX] [--jobs N]
//! aph-materials extract USRDIR OUT [LEVEL ...] [--global]
//! ```
//!
//! `extract` (extract.rs) writes a folder like a dump's from the game files, with no game run.
//!
//! The upscale is Lanczos-3 for now, a stand-in for the model the model-bench queue will run;
//! everything after it stays the same when the model replaces it. Tiling textures are padded
//! by wrapping before every filter, so their seams stay seamless; others clamp.
//!
//! The steps, each in its own function below:
//! 1. classify from colour statistics (normal map, UI, sky, water, foliage, metal, emissive,
//!    stone; character needs usage data and is never guessed);
//! 2. de-light: divide out a low-frequency luminance estimate (baked sun and large-scale shade),
//!    partly, by class, keeping the texture's mean so nothing washes out;
//! 3. upscale the albedo (alpha premultiplied) by N, at most PX on the long side;
//! 4. height from high-passed luminance at the output size, normal from its slope, with a
//!    strength by class;
//! 5. roughness from the class's base, rougher in crevices; metal from the class;
//! 6. emissive from bright, saturated, small regions.
//!
//! Weapons and characters come with better than a guess: the game's own gloss mask, painted for
//! the same texture coordinates (red: how much each texel shines; blue: how much it glows).
//! `--gloss` names it, and roughness, metal and emissive then come from it ([`from_gloss`]).

mod dds;
mod extract;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use aphelion_engine::matpack::{self, Class, Material};
use aphelion_engine::texpack;

const USAGE: &str = "\
aph-materials build DUMP OUT [--scale N] [--cap PX] [--jobs N] [--png | --astc]
                       [--map-scale N] [--sky-scale N] [--zstd LEVEL]
                       [--class FILE [--only]] [--ui-scaler lanczos|scale2x|nearest]
    DUMP: a texture dump folder (<key>.png from APH_TEXTURE_DUMP_DIR)
    OUT:  the pack folder to write (pack.txt, materials.txt, materials.tsv, maps)
    --scale N  upscale factor (default 4); --cap PX longest side (default 2048);
    --jobs N   worker threads (default 2);
    --png      write the maps as PNG (the intermediate) instead of BC7/BC5 DDS;
    --astc     write ASTC 4x4 DDS instead, for GPUs without BC (phones);
    --map-scale N  normal and roughness maps at most N times the source (default: --scale;
               character textures with parts keep --scale); --sky-scale N  sky colour likewise;
    --zstd LEVEL  write each DDS zstd-compressed as <name>.dds.zst (the engine reads either);
    --class FILE  force classes: lines of `<key> [class]` (other lines skipped), a missing or
               unknown class meaning ui (so a HUD key list works as is); --only builds just those;
    --upscaler-cmd CMD  the model in place of the Lanczos stand-in, run as `CMD IN.png OUT.png N`
               (an mbench-leased runner); a result of another size is fitted with Lanczos;
    --parts FILE  character textures' parts: lines of `<key> <part>`, part one of cloth,
               leather, skin, thin (ears), eye, armour, or `<key> mask <PNG>`: each texel's part in red,
               40 per part number in that order, 240 up inferred, or `<key> auto`: inferred from the texture's own
               colours (skin by warm hue, the rest cloth; metal textures armour; not for fur)
               (#589's shading reads them from the roughness map);
    --upscaler-serve CMD  the same, with the model started once: CMD reads lines
               `IN<tab>OUT<tab>wrap|clamp` and answers `ok` or `err MESSAGE` (aph-texup --serve);
    --gloss FILE  the game's own gloss masks: lines of `<key> <mask key>`, both in the dump
               (`aph-materials pairs` finds them): roughness, metal, fine relief and emissive from the mask, not guessed;
    --skip-fmt LIST  format bytes to leave out, comma-separated (eb: the 64x64 G8B8 textures
               level 2 makes anew every frame, never seen twice);
    --ui-scaler   how ui textures (HUD, text) grow: lanczos (default), scale2x (edges stay hard,
               powers of two only, else lanczos) or nearest
aph-materials extract USRDIR OUT [LEVEL ...] [--global]
    USRDIR: the game's PS3_GAME/USRDIR (1.20, decrypted); OUT: the folder to write <key>.png
    and sources.tsv to, as a dump; LEVEL: a level's folder name (great_clock_a, axiom_city);
    --global: the global archive's textures (the user interface: menus, HUD icons, the
               galactic map); the heroes and their weapons come with every level
aph-materials pairs DRAWS DUMP
    prints --gloss lines from DRAWS, a replay's draw log (rsx-gpu-replay --texdump DIR --draw-log
    FILE): the textures each draw samples together, where the third is a gloss mask by its colours
aph-materials check PACK
    reads every image and map in PACK as the engine does (.dds.zst included): errors fail";

/// `check PACK`: every image and map read as the engine reads them.
fn run_check(pack: &Path) -> ExitCode {
    match texpack::check(pack) {
        Ok(r) => {
            for e in &r.errors {
                eprintln!("error: {e}");
            }
            println!(
                "{}: {} read, {} errors, {} warnings",
                pack.display(),
                r.images,
                r.errors.len(),
                r.warnings.len()
            );
            if r.errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("aph-materials: {e}");
            ExitCode::FAILURE
        }
    }
}

/// sources.tsv after a run: `old`'s lines for keys this run didn't write, then the `new` ones
/// (each key once). A rerun into the same folder writes its keys again, maybe from another
/// level, so its line replaces the old one.
fn merge_sources(old: &str, new: &str) -> String {
    let key = |l: &str| l.split('\t').next().unwrap_or_default().to_owned();
    let fresh: HashSet<String> = new.lines().map(key).collect();
    let mut seen = HashSet::new();
    let mut out = String::with_capacity(old.len() + new.len());
    let kept = old.lines().filter(|l| !fresh.contains(&key(l)));
    for l in kept.chain(new.lines().filter(|l| seen.insert(key(l)))) {
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// `extract USRDIR OUT [LEVEL ...] [--global]` (extract.rs).
fn run_extract(args: &[String]) -> ExitCode {
    let global = args.iter().any(|a| a == "--global");
    let pos: Vec<&String> = args.iter().filter(|a| *a != "--global").collect();
    let [usrdir, out, levels @ ..] = pos.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let (usrdir, out) = (Path::new(usrdir.as_str()), Path::new(out.as_str()));
    if let Err(e) = std::fs::create_dir_all(out) {
        eprintln!("aph-materials: {}: {e}", out.display());
        return ExitCode::FAILURE;
    }
    let mut seen = HashSet::new();
    let mut sources = String::new();
    let mut runs: Vec<(String, Result<extract::Report, String>)> = levels
        .iter()
        .map(|l| ((*l).clone(), extract::level(usrdir, l, out, &mut seen)))
        .collect();
    if global {
        runs.push(("global".into(), extract::global(usrdir, out, &mut seen)));
    }
    let mut failed = false;
    for (name, r) in runs {
        match r {
            Ok(r) => {
                println!(
                    "{name}: {} written, {} already written, {} skipped",
                    r.written, r.duplicate, r.skipped
                );
                sources.push_str(&r.sources);
            }
            Err(e) => {
                eprintln!("aph-materials: {name}: {e}");
                failed = true;
            }
        }
    }
    let tsv = out.join("sources.tsv");
    let old = std::fs::read_to_string(&tsv).unwrap_or_default();
    if let Err(e) = std::fs::write(&tsv, merge_sources(&old, &sources)) {
        eprintln!("aph-materials: {}: {e}", tsv.display());
        failed = true;
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("extract") {
        return run_extract(&args[1..]);
    }
    if let [c, pack] = args.as_slice()
        && c == "check"
    {
        return run_check(Path::new(pack));
    }
    if let [c, draws, dump] = args.as_slice()
        && c == "pairs"
    {
        // A draw log is gigabytes: read a line at a time (a pipe will do).
        let r = std::fs::File::open(draws)
            .map_err(|e| format!("{draws}: {e}"))
            .and_then(|f| pairs(std::io::BufReader::new(f), Path::new(dump)));
        return match r {
            Ok(lines) => {
                for l in &lines {
                    println!("{l}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("aph-materials: {e}");
                ExitCode::FAILURE
            }
        };
    }
    let Some(("build", rest)) = args.split_first().map(|(c, r)| (c.as_str(), r)) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let mut pos = Vec::new();
    let mut opt = Options {
        scale: 4,
        cap: 2048,
        jobs: 2,
        png: false,
        astc: false,
        classes: HashMap::new(),
        only: false,
        skip_fmt: Vec::new(),
        upscaler: Vec::new(),
        served: None,
        ui_scaler: Scaler::Lanczos,
        parts: HashMap::new(),
        gloss: HashMap::new(),
        map_scale: None,
        sky_scale: None,
        zstd: None,
    };
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        let mut num = |name: &str| {
            it.next()
                .and_then(|v| v.parse::<u32>().ok())
                .filter(|&v| v > 0)
                .ok_or_else(|| format!("{name} needs a positive number"))
        };
        let r = match a.as_str() {
            "--scale" => num("--scale").map(|v| opt.scale = v),
            "--cap" => num("--cap").map(|v| opt.cap = v),
            "--map-scale" => num("--map-scale").map(|v| opt.map_scale = Some(v)),
            "--sky-scale" => num("--sky-scale").map(|v| opt.sky_scale = Some(v)),
            "--zstd" => num("--zstd").map(|v| opt.zstd = Some(v.min(22) as i32)),
            "--jobs" => num("--jobs").map(|v| opt.jobs = v as usize),
            "--png" => {
                opt.png = true;
                Ok(())
            }
            "--astc" => {
                opt.astc = true;
                Ok(())
            }
            "--upscaler-cmd" => it
                .next()
                .ok_or_else(|| "--upscaler-cmd needs a command".to_owned())
                .map(|c| opt.upscaler = c.split_whitespace().map(str::to_owned).collect()),
            "--upscaler-serve" => it
                .next()
                .ok_or_else(|| "--upscaler-serve needs a command".to_owned())
                .and_then(|c| Served::start(c))
                .map(|s| opt.served = Some(Mutex::new(s))),
            "--skip-fmt" => it
                .next()
                .ok_or_else(|| "--skip-fmt needs a list".to_owned())
                .map(|l| opt.skip_fmt = l.split(',').map(str::to_ascii_lowercase).collect()),
            "--only" => {
                opt.only = true;
                Ok(())
            }
            "--parts" => it
                .next()
                .ok_or_else(|| "--parts needs a file".to_owned())
                .and_then(|f| {
                    let t = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
                    opt.parts =
                        part_list(&t, Path::new(f).parent().unwrap_or_else(|| Path::new(".")));
                    Ok(())
                }),
            "--gloss" => it
                .next()
                .ok_or_else(|| "--gloss needs a file".to_owned())
                .and_then(|f| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}")))
                .and_then(|t| gloss_list(&t))
                .map(|g| opt.gloss = g),
            "--class" => it
                .next()
                .ok_or_else(|| "--class needs a file".to_owned())
                .and_then(|f| std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}")))
                .map(|t| opt.classes = class_overrides(&t)),
            "--ui-scaler" => match it.next().map(String::as_str) {
                Some("lanczos") => Ok(Scaler::Lanczos),
                Some("scale2x") => Ok(Scaler::Scale2x),
                Some("nearest") => Ok(Scaler::Nearest),
                _ => Err("--ui-scaler is lanczos, scale2x or nearest".to_owned()),
            }
            .map(|s| opt.ui_scaler = s),
            _ => {
                pos.push(PathBuf::from(a));
                Ok(())
            }
        };
        if let Err(e) = r {
            eprintln!("aph-materials: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    }
    let [dump, out] = pos.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    match build(dump, out, &opt) {
        Ok(s) => {
            println!(
                "{} textures, {} failed; classes: {}",
                s.done, s.failed, s.classes
            );
            if s.failed == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("aph-materials: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Options {
    scale: u32,
    cap: u32,
    jobs: usize,
    /// PNG maps instead of the shipped DDS.
    png: bool,
    /// ASTC 4x4 maps (a pack for GPUs without BC) instead of BC7/BC5.
    astc: bool,
    /// Classes forced by key (`--class`), e.g. the HUD's textures as ui.
    classes: HashMap<String, Class>,
    /// Build only the keys in `classes`.
    only: bool,
    /// Format bytes (two hex digits) to leave out: textures the game makes every frame.
    skip_fmt: Vec<String>,
    /// An external upscaler (`--upscaler-cmd`), run as `CMD... IN.png OUT.png SCALE`; empty for
    /// the Lanczos stand-in.
    upscaler: Vec<String>,
    /// A model kept loaded (`--upscaler-serve`), asked one texture at a time.
    served: Option<Mutex<Served>>,
    /// How ui textures grow.
    ui_scaler: Scaler,
    /// Character textures' parts (`--parts`), by key.
    parts: HashMap<String, Parts>,
    /// The game's gloss mask for a texture (`--gloss`), by key.
    gloss: HashMap<String, String>,
    /// Normal and roughness maps' largest scale (`--map-scale`).
    map_scale: Option<u32>,
    /// Sky colour's largest scale (`--sky-scale`).
    sky_scale: Option<u32>,
    /// zstd level for the DDS files (`--zstd`).
    zstd: Option<i32>,
}

/// Mip levels to leave off the top of a `dw`-wide map built from a `w`-wide source so it is at
/// most `scale` times the source (never below the source's own size).
const fn drop_for(dw: usize, w: usize, scale: Option<u32>) -> usize {
    let Some(s) = scale else {
        return 0;
    };
    let mut d = 0;
    while dw >> (d + 1) >= w * s as usize && dw >> (d + 1) >= w {
        d += 1;
    }
    d
}

/// A texture's parts: one for the whole texture, or a mask PNG giving each texel's part (red
/// = the part's number times 40: 0 none, 1 cloth or leather, 2 skin, 3 thin skin, 4 eye,
/// 5 armour; any size, read nearest), for a texture holding several (a head with fur, face
/// and eyes).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Parts {
    Whole(Part),
    Mask(PathBuf),
    /// Inferred from the texture itself ([`infer_parts`]).
    Auto,
}

/// A character texture's part (`--parts`), for the character shading (#589): written into its
/// roughness map's blue and alpha, which a plain map leaves 0 and 1. Blue says which part:
/// cloth and leather (sheen) a third, skin two thirds, an eye one; alpha three quarters marks
/// thin skin (ears, where light shows through) and, with blue none, armour and robot metal
/// (worn edges); it stays above the half that says "maps".
/// The map is then BC7 (four channels) instead of BC5, at the same size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Sheen,
    Skin,
    Thin,
    Eye,
    Armour,
}

impl Part {
    /// A mask texel's part (red, [`Parts::Mask`]).
    const fn from_mask(r: u8) -> Option<Self> {
        Some(match (r as u32 + 20) / 40 {
            1 => Self::Sheen,
            2 => Self::Skin,
            3 => Self::Thin,
            4 => Self::Eye,
            5 => Self::Armour,
            _ => return None,
        })
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "cloth" | "leather" | "sheen" => Self::Sheen,
            "skin" => Self::Skin,
            "thin" | "ear" | "ears" => Self::Thin,
            "eye" | "eyes" => Self::Eye,
            "armour" | "armor" | "robot" | "metal" => Self::Armour,
            _ => return None,
        })
    }

    /// The roughness map's (blue, alpha).
    const fn code(self) -> (u8, u8) {
        match self {
            Self::Sheen => (85, 255),
            Self::Skin => (170, 255),
            Self::Thin => (170, 191),
            Self::Eye => (255, 255),
            Self::Armour => (0, 191),
        }
    }
}

/// `--parts` lines: `<key> <part>`, `<key> mask <PNG>` (relative to `dir`) or `<key> auto`;
/// lines without a key or a known part are skipped.
fn part_list(text: &str, dir: &Path) -> HashMap<String, Parts> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let key = f.next()?.to_ascii_lowercase();
            texpack::parse_key(&key)?;
            let part = f.next()?.to_ascii_lowercase();
            let parts = if part == "mask" {
                Parts::Mask(dir.join(f.next()?))
            } else if part == "auto" {
                Parts::Auto
            } else {
                Parts::Whole(Part::parse(&part)?)
            };
            Some((key, parts))
        })
        .collect()
}

/// `--gloss` lines: `<key> <mask key>`, `#` starts a comment.
fn gloss_list(text: &str) -> Result<HashMap<String, String>, String> {
    let mut out = HashMap::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").to_ascii_lowercase();
        let f: Vec<&str> = line.split_whitespace().collect();
        match f[..] {
            [] => {}
            [k, m] if texpack::parse_key(k).is_some() && texpack::parse_key(m).is_some() => {
                out.insert(k.to_owned(), m.to_owned());
            }
            _ => return Err(format!("--gloss line {}: `<key> <mask key>`", i + 1)),
        }
    }
    Ok(out)
}

/// A mask texel's red from which the part is inferred ([`Parts::Mask`]).
const MASK_INFER: u8 = 240;

/// A character texture's parts inferred from its own colours (`<key> auto`), at its size: a
/// metal texture (`metal`, its class) is armour throughout; elsewhere warm, moderately
/// saturated texels (red over green over blue, hue under 50 degrees) are skin and the rest
/// cloth. Each texel then takes the part most of its 3x3 neighbours have, so single texels
/// of stitching or speckle don't flip. Meant for characters without fur (fur is the fur
/// agent's masks' 0): warm fur would read as skin.
fn infer_parts(rgba: &[u8], w: usize, h: usize, metal: bool) -> Vec<Option<Part>> {
    if metal {
        return vec![Some(Part::Armour); w * h];
    }
    let raw: Vec<Option<Part>> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|q| {
            if q[3] < 128 {
                return None;
            }
            let [r, g, b] = [q[0], q[1], q[2]].map(|c| f32::from(c) / 255.0);
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            let sat = if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
            let hue = if mx - mn > 1e-4 && r >= g && r >= b {
                60.0 * (g - b) / (mx - mn)
            } else {
                -1.0
            };
            let skin = r >= g
                && g >= b
                && (0.0..50.0).contains(&hue)
                && (0.15..0.65).contains(&sat)
                && (0.2..0.97).contains(&mx);
            Some(if skin { Part::Skin } else { Part::Sheen })
        })
        .collect();
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let (mut skin, mut cloth, mut none) = (0, 0, 0);
            for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    match raw[ny * w + nx] {
                        Some(Part::Skin) => skin += 1,
                        Some(_) => cloth += 1,
                        None => none += 1,
                    }
                }
            }
            if none > skin.max(cloth) {
                None
            } else if skin > cloth {
                Some(Part::Skin)
            } else {
                Some(Part::Sheen)
            }
        })
        .collect()
}

/// Each output texel's (blue, alpha) for `parts` at `w` x `h`: (0, 255), a plain map's, where
/// a mask gives none. `src` is the source texture (RGBA8, its size) and `metal` its class,
/// for [`Parts::Auto`].
fn part_codes(
    parts: &Parts,
    w: usize,
    h: usize,
    src: (&[u8], usize, usize),
    metal: bool,
) -> Result<Vec<(u8, u8)>, String> {
    match parts {
        Parts::Whole(p) => Ok(vec![p.code(); w * h]),
        Parts::Auto => {
            let (rgba, sw, sh) = src;
            if sw == 0 || sh == 0 {
                return Err("auto parts: empty texture".to_owned());
            }
            let inferred = infer_parts(rgba, sw, sh, metal);
            Ok((0..w * h)
                .map(|i| {
                    let (x, y) = (i % w * sw / w, i / w * sh / h);
                    inferred[y * sw + x].map_or((0, 255), Part::code)
                })
                .collect())
        }
        Parts::Mask(path) => {
            let m = texpack::decode_png(path)?;
            let (mw, mh) = (m.w as usize, m.h as usize);
            if mw == 0 || mh == 0 {
                return Err(format!("{}: empty mask", path.display()));
            }
            // Red 240 and up: "infer here" ([`infer_parts`] at that texel), so a fur mask can
            // leave everything that isn't fur to the inference.
            let (rgba, sw, sh) = src;
            let inferred =
                (sw > 0 && sh > 0 && m.rgba.as_chunks::<4>().0.iter().any(|q| q[0] >= MASK_INFER))
                    .then(|| infer_parts(rgba, sw, sh, metal));
            Ok((0..w * h)
                .map(|i| {
                    let (x, y) = (i % w * mw / w, i / w * mh / h);
                    let red = m.rgba[(y * mw + x) * 4];
                    match &inferred {
                        Some(inf) if red >= MASK_INFER => inf[i / w * sh / h * sw + i % w * sw / w],
                        _ => Part::from_mask(red),
                    }
                    .map_or((0, 255), Part::code)
                })
                .collect())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scaler {
    Lanczos,
    /// Scale2x (`EPX`) per doubling: hard edges stay hard, no new colours.
    Scale2x,
    Nearest,
}

/// `--class` lines: `<key> [class]`; lines without a key are skipped, and a missing or unknown
/// class (a HUD key list's count column) means ui.
fn class_overrides(text: &str) -> HashMap<String, Class> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let key = f.next()?.to_ascii_lowercase();
            texpack::parse_key(&key)?;
            let class = f.next().and_then(Class::parse).unwrap_or(Class::Ui);
            Some((key, class))
        })
        .collect()
}

struct Summary {
    done: usize,
    failed: usize,
    classes: String,
}

fn build(dump: &Path, out: &Path, opt: &Options) -> Result<Summary, String> {
    let mut keys: Vec<(String, PathBuf)> = std::fs::read_dir(dump)
        .map_err(|e| format!("{}: {e}", dump.display()))?
        .flatten()
        .map(|e| e.path())
        .filter_map(|p| {
            let stem = p.file_stem()?.to_str()?.to_ascii_lowercase();
            let png = p.extension()?.eq_ignore_ascii_case("png");
            let fmt = stem.rsplit('-').next().unwrap_or("");
            let keep = (!opt.only || opt.classes.contains_key(&stem))
                && !opt.skip_fmt.iter().any(|f| f == fmt);
            // Lookup strips (a side under 4, such as 512x1 ramps) are data the shader indexes:
            // growing them would change what it reads, so they keep the game's own.
            let key = texpack::parse_key(&stem)?;
            // Lookup strips stay the game's, and so do render targets it rewrites.
            (png && keep && key.w.min(key.h) >= 4 && !key.left_out()).then_some((stem, p))
        })
        .collect();
    if opt.only {
        let missing: Vec<&str> = opt
            .classes
            .keys()
            .filter(|k| !keys.iter().any(|(s, _)| s == *k))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            eprintln!("not in the dump: {}", missing.join(" "));
        }
    }
    keys.sort();
    texpack::init(out)?;
    std::fs::write(out.join("materials.txt"), matpack::manifest())
        .map_err(|e| format!("{}: {e}", out.display()))?;
    let next = AtomicUsize::new(0);
    let rows = Mutex::new(Vec::with_capacity(keys.len()));
    let failed = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..opt.jobs.max(1) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((key, path)) = keys.get(i) else {
                        break;
                    };
                    match process(key, path, out, opt) {
                        Ok(m) => rows.lock().unwrap().push((key.clone(), m)),
                        Err(e) => {
                            eprintln!("{key}: {e}");
                            failed.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
    });
    let _ = std::fs::remove_dir(out.join(".upscale"));
    let mut rows = rows.into_inner().unwrap();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let mut text = String::from(matpack::HEADER);
    text.push('\n');
    let mut counts = [0usize; Class::ALL.len()];
    for (k, m) in &rows {
        text.push_str(&matpack::row(k, m));
        text.push('\n');
        counts[Class::ALL.iter().position(|c| *c == m.class).unwrap_or(0)] += 1;
    }
    std::fs::write(out.join("materials.tsv"), text)
        .map_err(|e| format!("{}: {e}", out.display()))?;
    let classes = Class::ALL
        .iter()
        .zip(counts)
        .filter(|(_, n)| *n > 0)
        .map(|(c, n)| format!("{} {n}", c.name()))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(Summary {
        done: rows.len(),
        failed: failed.load(Ordering::Relaxed),
        classes,
    })
}

/// An image in linear float RGBA (alpha as stored).
#[derive(Clone)]
struct Img {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055f32.mul_add(c.powf(1.0 / 2.4), -0.055)
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn luma(p: [f32; 4]) -> f32 {
    0.0722f32.mul_add(p[2], 0.2126f32.mul_add(p[0], 0.7152 * p[1]))
}

impl Img {
    fn from_srgb8(w: usize, h: usize, rgba: &[u8]) -> Self {
        let lut: Vec<f32> = (0..256).map(|i| srgb_to_linear(i as f32 / 255.0)).collect();
        let px = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                [
                    lut[p[0] as usize],
                    lut[p[1] as usize],
                    lut[p[2] as usize],
                    f32::from(p[3]) / 255.0,
                ]
            })
            .collect();
        Self { w, h, px }
    }

    fn to_srgb8(&self) -> Vec<u8> {
        self.px
            .iter()
            .flat_map(|p| {
                [
                    to_u8(linear_to_srgb(p[0])),
                    to_u8(linear_to_srgb(p[1])),
                    to_u8(linear_to_srgb(p[2])),
                    to_u8(p[3]),
                ]
            })
            .collect()
    }

    fn luma(&self) -> Vec<f32> {
        self.px.iter().map(|&p| luma(p)).collect()
    }
}

/// Index with wrap (tiling) or clamp.
const fn at(i: isize, n: usize, wrap: bool) -> usize {
    let n = n as isize;
    if wrap {
        i.rem_euclid(n) as usize
    } else if i < 0 {
        0
    } else if i >= n {
        (n - 1) as usize
    } else {
        i as usize
    }
}

/// Three box passes each way: close to a Gaussian of sigma about `r`.
fn blur(v: &[f32], w: usize, h: usize, r: usize, wrap: bool) -> Vec<f32> {
    let r = r.max(1);
    let mut a = v.to_vec();
    let mut b = vec![0.0f32; v.len()];
    let norm = 1.0 / (2 * r + 1) as f32;
    for _ in 0..3 {
        for y in 0..h {
            let row = &a[y * w..(y + 1) * w];
            let mut acc: f32 = (-(r as isize)..=r as isize)
                .map(|i| row[at(i, w, wrap)])
                .sum();
            for x in 0..w {
                b[y * w + x] = acc * norm;
                acc += row[at(x as isize + r as isize + 1, w, wrap)]
                    - row[at(x as isize - r as isize, w, wrap)];
            }
        }
        for x in 0..w {
            let col = |y: isize| b[at(y, h, wrap) * w + x];
            let mut acc: f32 = (-(r as isize)..=r as isize).map(col).sum();
            for y in 0..h {
                a[y * w + x] = acc * norm;
                acc += col(y as isize + r as isize + 1) - col(y as isize - r as isize);
            }
        }
    }
    a
}

/// Whether the texture tiles: its opposite edges are about as alike as neighbouring columns.
fn tiles(img: &Img) -> bool {
    let (w, h) = (img.w, img.h);
    if w < 8 || h < 8 {
        return false;
    }
    let l = img.luma();
    let col_diff = |a: usize, b: usize| {
        (0..h)
            .map(|y| (l[y * w + a] - l[y * w + b]).abs())
            .sum::<f32>()
            / h as f32
    };
    let row_diff = |a: usize, b: usize| {
        (0..w)
            .map(|x| (l[a * w + x] - l[b * w + x]).abs())
            .sum::<f32>()
            / w as f32
    };
    let inner = f32::midpoint(col_diff(w / 2, w / 2 + 1), row_diff(h / 2, h / 2 + 1)) + 1e-3;
    let edge = f32::midpoint(col_diff(0, w - 1), row_diff(0, h - 1));
    edge < inner * 2.0
}

struct Stats {
    sat: f32,
    hue_green: f32,
    hue_blue: f32,
    luma_std: f32,
    detail: f32,
    hard_alpha: f32,
    clear: f32,
    normal_like: f32,
    /// Share of texels with blue at full and red equal to alpha: a two-channel normal map
    /// (X in red and alpha, Y in green) as the game samples it.
    two_channel: f32,
    /// Share of texels near black or white, unsaturated: a mask, not a surface.
    binary: f32,
}

fn hsv(p: [f32; 4]) -> (f32, f32, f32) {
    let [r, g, b] = [
        linear_to_srgb(p[0]),
        linear_to_srgb(p[1]),
        linear_to_srgb(p[2]),
    ];
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let s = if max > 0.0 { d / max } else { 0.0 };
    let h = if d <= 1e-6 {
        0.0
    } else if (max - r).abs() < f32::EPSILON {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() < f32::EPSILON {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s, max)
}

fn stats(img: &Img, wrap: bool) -> Stats {
    let n = img.px.len() as f32;
    let (mut sat, mut green, mut blue, mut hard, mut clear, mut nrm) =
        (0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut two, mut bin) = (0.0f32, 0.0f32);
    for &p in &img.px {
        let (h, s, _) = hsv(p);
        sat += s;
        if s > 0.25 && (70.0..170.0).contains(&h) {
            green += 1.0;
        }
        if s > 0.25 && (170.0..250.0).contains(&h) {
            blue += 1.0;
        }
        if p[3] < 0.05 || p[3] > 0.95 {
            hard += 1.0;
        }
        if p[3] < 0.05 {
            clear += 1.0;
        }
        // Stored normal maps: blue (out of the surface) high, red and green around the middle.
        let [r, g, b] = [
            linear_to_srgb(p[0]),
            linear_to_srgb(p[1]),
            linear_to_srgb(p[2]),
        ];
        if b > 0.7 && (r - 0.5).abs() < 0.3 && (g - 0.5).abs() < 0.3 {
            nrm += 1.0;
        }
        if b > 0.995 && (r - p[3]).abs() < 0.01 && (r - 0.5).abs() < 0.45 {
            two += 1.0;
        }
        let v = r.max(g).max(b);
        // Near black any hue counts (DXT noise makes dark texels look saturated).
        if v < 0.08 || (v > 0.92 && s < 0.08) {
            bin += 1.0;
        }
    }
    let l = img.luma();
    let lm = l.iter().sum::<f32>() / n;
    let luma_std = (l.iter().map(|v| (v - lm) * (v - lm)).sum::<f32>() / n).sqrt();
    let smooth = blur(&l, img.w, img.h, 1, wrap);
    let detail = l
        .iter()
        .zip(&smooth)
        .map(|(a, b)| (a - b).abs())
        .sum::<f32>()
        / n;
    Stats {
        sat: sat / n,
        hue_green: green / n,
        hue_blue: blue / n,
        luma_std,
        detail,
        hard_alpha: hard / n,
        clear: clear / n,
        normal_like: nrm / n,
        two_channel: two / n,
        binary: bin / n,
    }
}

/// Step 1. Heuristics, in order; the first that fits wins.
fn classify(img: &Img, st: &Stats, emissive_frac: f32) -> Class {
    let pow2 = img.w.is_power_of_two() && img.h.is_power_of_two();
    if st.normal_like > 0.9 && st.sat > 0.2 {
        return Class::Normal;
    }
    // A two-channel normal map holds any slope, so its colours are not all near (0.5, 0.5, 1).
    if st.two_channel > 0.98 {
        return Class::Normal;
    }
    // Black-and-white masks (cut-outs, blend weights): left as they are, like ui.
    if st.binary > 0.9 && st.clear < 0.25 {
        return Class::Ui;
    }
    if st.clear > 0.25 && st.hard_alpha > 0.9 {
        return if st.hue_green > 0.4 {
            Class::Foliage
        } else {
            Class::Ui
        };
    }
    if !pow2 {
        return Class::Ui;
    }
    if emissive_frac > 0.5 {
        return Class::Emissive;
    }
    if img.w >= 256 && st.detail < 0.004 {
        return Class::Sky;
    }
    if st.hue_green > 0.5 {
        return Class::Foliage;
    }
    if st.hue_blue > 0.6 && st.luma_std < 0.12 {
        return Class::Water;
    }
    if st.sat < 0.12 && st.luma_std > 0.08 {
        return Class::Metal;
    }
    Class::Stone
}

/// Whether a texture gets an emissive map: a whole emissive texture glows; elsewhere only small
/// bright regions (`efrac` of the texels) do. The HUD is drawn unlit, so ui never glows, and a
/// character's small bright regions are eye whites, teeth and highlights, not lights (Ratchet's
/// eye glowed on Zolar).
fn glows(class: Class, efrac: f32) -> bool {
    class == Class::Emissive
        || (!matches!(class, Class::Ui | Class::Character) && (0.002..0.25).contains(&efrac))
}

/// How much baked shade step 2 removes, and the class's surface values.
const fn class_params(c: Class) -> (f32, f32, f32, f32) {
    // (de-light strength, normal strength, base roughness, metal)
    match c {
        Class::Stone => (0.6, 3.0, 0.85, 0.0),
        Class::Foliage => (0.4, 1.5, 0.6, 0.0),
        Class::Metal => (0.5, 1.5, 0.35, 1.0),
        Class::Water => (0.2, 0.5, 0.08, 0.0),
        Class::Character => (0.3, 1.0, 0.55, 0.0),
        Class::Emissive | Class::Normal => (0.0, 0.0, 0.5, 0.0),
        Class::Sky | Class::Ui => (0.0, 0.0, 1.0, 0.0),
    }
}

/// Step 6 at source size: bright, saturated pixels, as a 0..1 mask.
fn emissive_mask(img: &Img) -> Vec<f32> {
    img.px
        .iter()
        .map(|&p| {
            let (_, s, v) = hsv(p);
            let m = ((v - 0.85) / 0.1).clamp(0.0, 1.0) * ((s - 0.45) / 0.2).clamp(0.0, 1.0);
            m * p[3]
        })
        .collect()
}

/// Step 2: divide by the low-frequency luminance (radius an eighth of the size), to the power
/// `k`, so large shading gradients flatten while detail and the mean stay.
fn delight(img: &mut Img, k: f32, wrap: bool) {
    if k <= 0.0 {
        return;
    }
    let l = img.luma();
    let n = l.len() as f32;
    let mean = (l.iter().sum::<f32>() / n).max(1e-4);
    let r = (img.w.max(img.h) / 8).max(2);
    let low = blur(&l, img.w, img.h, r, wrap);
    let mut scaled = 0.0f32;
    for (p, lo) in img.px.iter_mut().zip(&low) {
        let s = (lo / mean).clamp(0.25, 4.0).powf(k);
        for c in &mut p[..3] {
            *c /= s;
        }
        scaled += luma(*p);
    }
    // Keep the mean the art had.
    let fix = mean / (scaled / n).max(1e-4);
    for p in &mut img.px {
        for c in &mut p[..3] {
            *c = (*c * fix).min(1.0);
        }
    }
}

/// Step 3: Lanczos-3 to `dw` x `dh` (straight alpha, as the game filters: additive sprites
/// keep their colour under alpha 0), padding by wrap or clamp first so
/// the filter sees the right neighbours at the edges.
fn upscale(
    rgba: &[u8],
    w: usize,
    h: usize,
    dw: usize,
    dh: usize,
    wrap: bool,
) -> Result<Vec<u8>, String> {
    use fast_image_resize::images::Image;
    use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
    if dw == w && dh == h {
        return Ok(rgba.to_vec());
    }
    let pad = 4usize;
    let (pw, ph) = (w + 2 * pad, h + 2 * pad);
    let mut padded = vec![0u8; pw * ph * 4];
    for y in 0..ph {
        let sy = at(y as isize - pad as isize, h, wrap);
        for x in 0..pw {
            let sx = at(x as isize - pad as isize, w, wrap);
            padded[(y * pw + x) * 4..][..4].copy_from_slice(&rgba[(sy * w + sx) * 4..][..4]);
        }
    }
    let (sx, sy) = (dw as f64 / w as f64, dh as f64 / h as f64);
    let (opw, oph) = (
        (pw as f64 * sx).round() as u32,
        (ph as f64 * sy).round() as u32,
    );
    let src = Image::from_vec_u8(pw as u32, ph as u32, padded, PixelType::U8x4)
        .map_err(|e| e.to_string())?;
    let mut dst = Image::new(opw, oph, PixelType::U8x4);
    Resizer::new()
        .resize(
            &src,
            &mut dst,
            &ResizeOptions::new()
                .resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3))
                .use_alpha(false),
        )
        .map_err(|e| e.to_string())?;
    let big = dst.into_vec();
    let (ox, oy) = (
        (pad as f64 * sx).round() as usize,
        (pad as f64 * sy).round() as usize,
    );
    let mut out = Vec::with_capacity(dw * dh * 4);
    for y in 0..dh {
        let row = ((oy + y) * opw as usize + ox) * 4;
        out.extend_from_slice(&big[row..row + dw * 4]);
    }
    Ok(out)
}

/// Steps 4 and 5 at output size: height is luminance minus its blur (radius 2), the normal its
/// slope times `strength`, roughness `base` plus up to 0.15 where the height dips.
fn normal_and_rough(
    img: &Img,
    strength: f32,
    base: f32,
    metal: f32,
    wrap: bool,
) -> (Vec<u8>, Vec<u8>) {
    let (w, h) = (img.w, img.h);
    let l = img.luma();
    let low = blur(&l, w, h, 2, wrap);
    let hp: Vec<f32> = l.iter().zip(&low).map(|(a, b)| a - b).collect();
    let n = hp.len() as f32;
    let sd = (hp.iter().map(|v| v * v).sum::<f32>() / n).sqrt().max(1e-4);
    let mut nrm = Vec::with_capacity(w * h * 4);
    let mut rm = Vec::with_capacity(w * h * 4);
    let g = |x: isize, y: isize| hp[at(y, h, wrap) * w + at(x, w, wrap)] / sd;
    for y in 0..h as isize {
        for x in 0..w as isize {
            // Sobel, in units of the height's spread.
            let dx = (2.0f32.mul_add(g(x + 1, y), g(x + 1, y - 1)) + g(x + 1, y + 1))
                - (2.0f32.mul_add(g(x - 1, y), g(x - 1, y - 1)) + g(x - 1, y + 1));
            let dy = (2.0f32.mul_add(g(x, y + 1), g(x - 1, y + 1)) + g(x + 1, y + 1))
                - (2.0f32.mul_add(g(x, y - 1), g(x - 1, y - 1)) + g(x + 1, y - 1));
            let k = strength * 0.02;
            // +V is up in the texture: image rows grow downwards.
            let v = [-dx * k, dy * k, 1.0];
            let len = v[2].mul_add(v[2], v[0].mul_add(v[0], v[1] * v[1])).sqrt();
            // Alpha 1 everywhere: the game's shaders read a map at alpha 0 as no map (a
            // transparent black stand-in is bound where a texture has none), and BC5 has none.
            nrm.extend_from_slice(&[
                to_u8((v[0] / len).mul_add(0.5, 0.5)),
                to_u8((v[1] / len).mul_add(0.5, 0.5)),
                to_u8((v[2] / len).mul_add(0.5, 0.5)),
                255,
            ]);
            let dip = (-g(x, y)).clamp(0.0, 2.0) / 2.0;
            rm.extend_from_slice(&[to_u8(0.15f32.mul_add(dip, base)), to_u8(metal), 0, 255]);
        }
    }
    (nrm, rm)
}

/// How strongly a gloss mask's fine marks (brushing, scratches, worn edges) stand in the normal map.
const GLOSS_RELIEF: f32 = 1.0;

/// What a gloss mask says about its texture, at the texture's own size (RGBA8).
struct Gloss {
    /// Roughness in R, metal in G.
    rough_metal: Vec<u8>,
    /// The mask's shine as grey, the height of its fine marks.
    shine: Vec<u8>,
    /// The texture's colour where it glows.
    glow: Vec<u8>,
    /// Mean roughness and metal.
    mean: [f32; 2],
    /// Mean linear colour of the glowing part; black when nothing glows.
    glow_rgb: [f32; 3],
}

/// A mask at `w` x `h`, the size of the texture it covers: the game streams the two apart, so a
/// draw can pair a texture with a mask twice its size.
fn fit(m: &texpack::Image, w: usize, h: usize) -> Result<Vec<u8>, String> {
    let (mut px, mut mw, mut mh) = (m.rgba.to_vec(), m.w as usize, m.h as usize);
    if mw * h != mh * w {
        return Err(format!("its gloss mask is another shape: {mw}x{mh}"));
    }
    while mw > w {
        (px, mw, mh) = dds::half(&px, mw, mh, dds::Kind::Data);
    }
    if mw < w {
        px = upscale(&px, mw, mh, w, h, false)?;
    }
    Ok(px)
}

/// Whether an image is one of the game's gloss masks by its colours: shine in red, glow in blue,
/// next to nothing in green, and not all black.
fn is_gloss(rgba: &[u8]) -> bool {
    let px = rgba.as_chunks::<4>().0;
    let dark_green = px.iter().filter(|p| p[1] <= p[0].max(p[2]) / 4 + 8).count();
    let shine: usize = px.iter().map(|p| usize::from(p[0])).sum();
    dark_green * 100 >= px.len() * 97 && shine > px.len() * 12
}

/// `pairs DRAWS DUMP`: `--gloss` lines for the colour and gloss textures the game draws together.
/// Its lit materials sample colour, normal map and gloss mask as textures 0, 1 and 2.
fn pairs(draws: impl std::io::BufRead, dump: &Path) -> Result<Vec<String>, String> {
    let names: HashMap<String, String> = std::fs::read_dir(dump)
        .map_err(|e| format!("{}: {e}", dump.display()))?
        .flatten()
        .filter_map(|e| Some(e.path().file_stem()?.to_str()?.to_ascii_lowercase()))
        .filter(|n| texpack::parse_key(n).is_some())
        .map(|n| (n[..16].to_owned(), n))
        .collect();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    for l in draws.lines() {
        let l = l.map_err(|e| e.to_string())?;
        let unit = |u: &str| l.split_whitespace().find_map(|w| w.strip_prefix(u));
        if let (Some(c), Some(_), Some(g)) = (unit("t0="), unit("t1="), unit("t2=")) {
            seen.insert((c.to_owned(), g.to_owned()));
        }
    }
    let mut masks: HashMap<&str, bool> = HashMap::new();
    let mut out: BTreeMap<&str, &str> = BTreeMap::new();
    for (c, g) in &seen {
        let (Some(cn), Some(gn)) = (names.get(c), names.get(g)) else {
            continue;
        };
        let mut mask = |n: &str, k| {
            *masks.entry(k).or_insert_with(|| {
                texpack::decode_png(&dump.join(format!("{n}.png"))).is_ok_and(|i| is_gloss(&i.rgba))
            })
        };
        if !mask(cn, c) && mask(gn, g) {
            // The largest of the masks it is drawn with.
            let size = |n: &str| texpack::parse_key(n).map_or(0, |k| k.w * k.h);
            let e = out.entry(cn).or_insert(gn);
            if size(gn) > size(e) {
                *e = gn;
            }
        }
    }
    Ok(out.iter().map(|(c, g)| format!("{c} {g}")).collect())
}

/// Roughness, metal and glow of `rgba` from the game's gloss mask over it.
///
/// The mask doesn't name materials, but with the colour it tells them apart. What glows (blue) is
/// lit glass: smooth, no metal. What shines and has no hue is bare metal. What has a hue is paint,
/// metal only where it shines the most: edges worn through. The rest is rough: rust, rubber.
fn from_gloss(rgba: &[u8], mask: &[u8]) -> Gloss {
    let step = |a: f32, b: f32, x: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * 2.0f32.mul_add(-t, 3.0)
    };
    let n = rgba.len() / 4;
    let mut g = Gloss {
        rough_metal: Vec::with_capacity(rgba.len()),
        shine: Vec::with_capacity(rgba.len()),
        glow: Vec::with_capacity(rgba.len()),
        mean: [0.0; 2],
        glow_rgb: [0.0; 3],
    };
    let mut glowing = 0.0;
    for (p, m) in rgba.as_chunks::<4>().0.iter().zip(mask.as_chunks::<4>().0) {
        let c = [p[0], p[1], p[2]].map(|x| f32::from(x) / 255.0);
        let (shine, glow) = (f32::from(m[0]) / 255.0, f32::from(m[2]) / 255.0);
        let hi = c[0].max(c[1]).max(c[2]);
        let lo = c[0].min(c[1]).min(c[2]);
        let hue = if hi > 0.0 { (hi - lo) / hi } else { 0.0 };
        let glass = step(0.15, 0.4, glow);
        // A near-black grey is plastic or a shadow, not metal.
        let bare = step(0.1, 0.3, shine) * (1.0 - step(0.22, 0.45, hue)) * step(0.12, 0.3, hi);
        let metal = bare.max(0.8 * step(0.7, 0.95, shine)) * (1.0 - glass);
        let rough = 0.12f32.mul_add(-metal, 0.62f32.mul_add(-shine.sqrt(), 0.92));
        let rough = rough.clamp(0.22, 0.95).mul_add(1.0 - glass, 0.12 * glass);
        g.rough_metal.extend([to_u8(rough), to_u8(metal), 0, 255]);
        g.shine.extend([m[0], m[0], m[0], 255]);
        let lit = c.map(|x| srgb_to_linear(x) * glow);
        g.glow.extend(
            lit.map(|x| to_u8(linear_to_srgb(x)))
                .into_iter()
                .chain([255]),
        );
        g.mean[0] += rough / n as f32;
        g.mean[1] += metal / n as f32;
        // Compression leaves a little blue everywhere: it isn't light.
        if glow > 0.05 {
            glowing += glow;
            for (sum, x) in g.glow_rgb.iter_mut().zip(lit) {
                *sum += x;
            }
        }
    }
    if glowing > 0.0 {
        g.glow_rgb = g.glow_rgb.map(|x| x / glowing);
    }
    g
}

/// A model process started once (`--upscaler-serve`): one request line per texture.
struct Served {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    output: std::io::BufReader<std::process::ChildStdout>,
}

impl Served {
    fn start(cmd: &str) -> Result<Self, String> {
        let mut words = cmd.split_whitespace();
        let prog = words.next().ok_or("--upscaler-serve needs a command")?;
        let mut child = std::process::Command::new(prog)
            .args(words)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("{prog}: {e}"))?;
        let input = child.stdin.take();
        let output = std::io::BufReader::new(child.stdout.take().ok_or("no stdout")?);
        Ok(Self {
            child,
            input,
            output,
        })
    }

    fn ask(&mut self, src: &Path, dst: &Path, wrap: bool) -> Result<(), String> {
        use std::io::{BufRead, Write};
        let input = self.input.as_mut().ok_or("the upscaler is closed")?;
        writeln!(
            input,
            "{}\t{}\t{}",
            src.display(),
            dst.display(),
            if wrap { "wrap" } else { "clamp" }
        )
        .and_then(|()| input.flush())
        .map_err(|e| format!("the upscaler: {e}"))?;
        let mut line = String::new();
        self.output
            .read_line(&mut line)
            .map_err(|e| format!("the upscaler: {e}"))?;
        match line.trim_end() {
            "ok" => Ok(()),
            "" => Err("the upscaler exited".into()),
            other => Err(format!("the upscaler: {other}")),
        }
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

/// Step 3 through an external model (`--upscaler-cmd`, or `--upscaler-serve` kept loaded): the
/// de-lit albedo goes out as a PNG in `OUT/.upscale/`, the model writes its result beside it,
/// and a result of another size than `dw` x `dh` (the cap, or a model with a fixed factor) is
/// fitted with Lanczos.
#[allow(clippy::too_many_arguments)]
fn external_upscale(
    cmd: &[String],
    served: Option<&Mutex<Served>>,
    key: &str,
    rgba: &[u8],
    (w, h): (usize, usize),
    (dw, dh): (usize, usize),
    scale: u32,
    out: &Path,
    wrap: bool,
) -> Result<Vec<u8>, String> {
    let dir = out.join(".upscale");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (src, dst) = (
        dir.join(format!("{key}.in.png")),
        dir.join(format!("{key}.out.png")),
    );
    texpack::write_png(&src, w as u32, h as u32, rgba)?;
    let ran = served.map_or_else(
        || {
            std::process::Command::new(&cmd[0])
                .args(&cmd[1..])
                .arg(&src)
                .arg(&dst)
                .arg(scale.to_string())
                .status()
                .map_err(|e| format!("{}: {e}", cmd[0]))
                .and_then(|s| {
                    s.success()
                        .then_some(())
                        .ok_or_else(|| format!("{} failed: {s}", cmd[0]))
                })
        },
        |s| {
            s.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .ask(&src, &dst, wrap)
        },
    );
    let _ = std::fs::remove_file(&src);
    ran?;
    let up = texpack::decode_png(&dst);
    let _ = std::fs::remove_file(&dst);
    let up = up?;
    let (uw, uh) = (up.w as usize, up.h as usize);
    if (uw, uh) == (dw, dh) {
        Ok(up.rgba.into_vec())
    } else {
        upscale(&up.rgba, uw, uh, dw, dh, wrap)
    }
}

/// Grows a ui texture (HUD, text) to `dw` x `dh`. Scale2x needs a power-of-two factor, the same
/// on both axes; anything else falls back to Lanczos.
fn scale_ui(
    rgba: &[u8],
    w: usize,
    h: usize,
    dw: usize,
    dh: usize,
    wrap: bool,
    scaler: Scaler,
) -> Result<Vec<u8>, String> {
    let f = dw / w;
    let even = dw == w * f && dh == h * f;
    match scaler {
        Scaler::Nearest if even => {
            let mut out = Vec::with_capacity(dw * dh * 4);
            for y in 0..dh {
                for x in 0..dw {
                    out.extend_from_slice(&rgba[((y / f) * w + x / f) * 4..][..4]);
                }
            }
            Ok(out)
        }
        Scaler::Scale2x if even && f.is_power_of_two() => {
            let (mut cur, mut cw, mut ch) = (rgba.to_vec(), w, h);
            while cw < dw {
                cur = scale2x(&cur, cw, ch, wrap);
                (cw, ch) = (cw * 2, ch * 2);
            }
            Ok(cur)
        }
        _ => upscale(rgba, w, h, dw, dh, wrap),
    }
}

/// One Scale2x (EPX) doubling: each texel becomes four, each taking a neighbour's colour where
/// two neighbours agree across that corner, so diagonal edges stay sharp and no colour is new.
fn scale2x(rgba: &[u8], w: usize, h: usize, wrap: bool) -> Vec<u8> {
    let px = |x: isize, y: isize| -> [u8; 4] {
        let i = (at(y, h, wrap) * w + at(x, w, wrap)) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    };
    let ow = w * 2;
    let mut out = vec![0u8; ow * h * 2 * 4];
    for y in 0..h as isize {
        for x in 0..w as isize {
            let (p, a, b, c, d) = (
                px(x, y),
                px(x, y - 1),
                px(x + 1, y),
                px(x - 1, y),
                px(x, y + 1),
            );
            let e = [
                if c == a && c != d && a != b { a } else { p },
                if a == b && a != c && b != d { b } else { p },
                if d == c && d != b && c != a { c } else { p },
                if b == d && b != a && d != c { d } else { p },
            ];
            let (ox, oy) = (x as usize * 2, y as usize * 2);
            for (i, q) in e.iter().enumerate() {
                let o = ((oy + i / 2) * ow + ox + i % 2) * 4;
                out[o..o + 4].copy_from_slice(q);
            }
        }
    }
    out
}

/// Upscales one of the game's own normal maps: Lanczos, then each texel renormalised.
fn renormalise(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let v = [0, 1, 2].map(|i| f32::from(p[i]) / 127.5 - 1.0);
        let len = v[2]
            .mul_add(v[2], v[0].mul_add(v[0], v[1] * v[1]))
            .sqrt()
            .max(1e-4);
        for i in 0..3 {
            p[i] = to_u8((v[i] / len).mul_add(0.5, 0.5));
        }
    }
}

fn process(key: &str, path: &Path, out: &Path, opt: &Options) -> Result<Material, String> {
    let src = texpack::decode_png(path)?;
    let (w, h) = (src.w as usize, src.h as usize);
    let mut img = Img::from_srgb8(w, h, &src.rgba);
    let wrap = tiles(&img);
    let st = stats(&img, wrap);
    let emask = emissive_mask(&img);
    let efrac = emask.iter().sum::<f32>() / emask.len() as f32;
    let class = opt
        .classes
        .get(key)
        .copied()
        .unwrap_or_else(|| classify(&img, &st, efrac));
    let (k, nstrength, base, metal) = class_params(class);

    // Output size: N times, the long side at most the cap, never smaller than the source.
    let long = w.max(h) as u32;
    let s = f64::from(opt.scale.min((opt.cap / long).max(1)));
    let (dw, dh) = ((w as f64 * s) as usize, (h as f64 * s) as usize);
    let store = |scale: Option<u32>| dds::Store {
        astc4: opt.astc,
        drop: drop_for(dw.max(dh), w.max(h), scale),
        zstd: opt.zstd,
    };
    let write = |suffix: &str, kind: dds::Kind, rgba: &[u8], store: dds::Store| {
        if opt.png {
            texpack::write_png(
                &out.join(format!("{key}{suffix}.png")),
                dw as u32,
                dh as u32,
                rgba,
            )
        } else {
            dds::write(
                &out.join(format!("{key}{suffix}.dds")),
                rgba,
                dw,
                dh,
                kind,
                store,
            )
        }
    };

    if class == Class::Normal {
        let mut up = upscale(&src.rgba, w, h, dw, dh, wrap)?;
        if st.two_channel > 0.98 {
            // Z is fixed at 1 and the shader normalises (X, Y, 1): keep the encoding.
            write("", dds::Kind::Data, &up, store(None))?;
        } else {
            renormalise(&mut up);
            write("", dds::Kind::GameNormal, &up, store(None))?;
        }
        return Ok(Material {
            class,
            albedo: [0.0; 3],
            roughness: base,
            metal,
            emissive_rgb: [0.0; 3],
            emissive: 0.0,
            maps: "a".into(),
        });
    }

    let gloss = match opt.gloss.get(key) {
        None => None,
        Some(mask) => {
            let m = texpack::decode_png(&path.with_file_name(format!("{mask}.png")))?;
            Some(from_gloss(&src.rgba, &fit(&m, w, h)?))
        }
    };
    delight(&mut img, k, wrap);
    let albedo_up = if class == Class::Ui {
        // HUD and text: never de-lit (k is 0), grown by the chosen scaler from the source.
        scale_ui(&src.rgba, w, h, dw, dh, wrap, opt.ui_scaler)?
    } else {
        let lit = img.to_srgb8();
        if opt.upscaler.is_empty() && opt.served.is_none() {
            upscale(&lit, w, h, dw, dh, wrap)?
        } else {
            external_upscale(
                &opt.upscaler,
                opt.served.as_ref(),
                key,
                &lit,
                (w, h),
                (dw, dh),
                opt.scale,
                out,
                wrap,
            )?
        }
    };
    let colour = if class == Class::Sky {
        opt.sky_scale
    } else {
        None
    };
    write("", dds::Kind::Colour, &albedo_up, store(colour))?;
    let big = Img::from_srgb8(dw, dh, &albedo_up);
    let mut maps = String::from("a");
    if nstrength > 0.0 {
        let (mut nrm, mut rm) = normal_and_rough(&big, nstrength, base, metal, wrap);
        if let Some(gl) = &gloss {
            rm = upscale(&gl.rough_metal, w, h, dw, dh, wrap)?;
            let height = upscale(&gl.shine, w, h, dw, dh, wrap)?;
            nrm = normal_and_rough(
                &Img::from_srgb8(dw, dh, &height),
                GLOSS_RELIEF,
                0.0,
                0.0,
                wrap,
            )
            .0;
        }
        // Part codes don't survive a mip's averaging: a character's maps keep full size.
        let maps_at = if opt.parts.contains_key(key) {
            None
        } else {
            opt.map_scale
        };
        write(".n", dds::Kind::Normal, &nrm, store(maps_at))?;
        match opt.parts.get(key) {
            Some(parts) => {
                let codes = part_codes(parts, dw, dh, (&src.rgba, w, h), class == Class::Metal)?;
                let rm: Vec<u8> = rm
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(codes)
                    .flat_map(|(q, (b, a))| [q[0], q[1], b, a])
                    .collect();
                write(".r", dds::Kind::Data, &rm, store(None))?;
            }
            None => write(".r", dds::Kind::Rg, &rm, store(maps_at))?,
        }
        maps.push_str("nr");
    }

    if let Some(gl) = &gloss {
        write(
            ".e",
            dds::Kind::Colour,
            &upscale(&gl.glow, w, h, dw, dh, wrap)?,
            store(None),
        )?;
        maps.push('e');
    }
    let glow = gloss.is_none() && glows(class, efrac);
    let mut emissive_rgb = [0.0f32; 3];
    let mut emissive = 0.0;
    if glow {
        let mut sum = [0.0f32; 4];
        for (p, m) in img.px.iter().zip(&emask) {
            let m = if class == Class::Emissive { p[3] } else { *m };
            for c in 0..3 {
                sum[c] = f32::mul_add(p[c], m, sum[c]);
            }
            sum[3] += m;
        }
        if sum[3] > 0.0 {
            emissive_rgb = [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3]];
            emissive = 1.0;
            let mask: Vec<u8> = img
                .px
                .iter()
                .zip(&emask)
                .flat_map(|(p, m)| {
                    let m = if class == Class::Emissive { p[3] } else { *m };
                    [
                        to_u8(linear_to_srgb(p[0] * m)),
                        to_u8(linear_to_srgb(p[1] * m)),
                        to_u8(linear_to_srgb(p[2] * m)),
                        255,
                    ]
                })
                .collect();
            write(
                ".e",
                dds::Kind::Colour,
                &upscale(&mask, w, h, dw, dh, wrap)?,
                store(None),
            )?;
            maps.push('e');
        }
    }

    let n = img.px.len() as f32;
    let mut mean = [0.0f32; 3];
    for p in &img.px {
        for c in 0..3 {
            mean[c] += p[c] / n;
        }
    }
    Ok(Material {
        class,
        albedo: mean,
        roughness: gloss.as_ref().map_or(base, |g| g.mean[0]),
        metal: gloss.as_ref().map_or(metal, |g| g.mean[1]),
        emissive_rgb: gloss.as_ref().map_or(emissive_rgb, |g| g.glow_rgb),
        emissive: gloss.as_ref().map_or(emissive, |g| {
            f32::from(u8::from(g.glow_rgb.iter().any(|&x| x > 0.0)))
        }),
        maps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rerun_lists_each_key_once() {
        let first = "a\tlevel1\nb\tlevel1\n";
        let once = merge_sources("", first);
        assert_eq!(once, first);
        assert_eq!(merge_sources(&once, first), first);
        // A key written again from another level names that level.
        assert_eq!(
            merge_sources(&once, "b\tlevel2\nc\tlevel2\n"),
            "a\tlevel1\nb\tlevel2\nc\tlevel2\n"
        );
    }

    #[test]
    fn map_scale_drops_the_levels_above_it_and_never_below_the_source() {
        // 512 at 4x is 2048: a 2x map leaves one level off.
        assert_eq!(drop_for(2048, 512, Some(2)), 1);
        assert_eq!(drop_for(2048, 512, Some(1)), 2);
        assert_eq!(drop_for(2048, 512, None), 0);
        // 1024 capped at 2048 is already 2x: nothing to drop.
        assert_eq!(drop_for(2048, 1024, Some(2)), 0);
    }

    fn solid(w: usize, h: usize, p: [f32; 4]) -> Img {
        Img {
            w,
            h,
            px: vec![p; w * h],
        }
    }

    #[test]
    fn srgb_round_trips() {
        for i in 0..=255u8 {
            let v = f32::from(i) / 255.0;
            assert_eq!(to_u8(linear_to_srgb(srgb_to_linear(v))), i);
        }
    }

    #[test]
    fn blur_keeps_a_flat_image_and_its_mean() {
        let v = vec![0.5; 64];
        assert!(
            blur(&v, 8, 8, 2, true)
                .iter()
                .all(|x| (x - 0.5).abs() < 1e-5)
        );
        let ramp: Vec<f32> = (0..64).map(|i| (i % 8) as f32).collect();
        let b = blur(&ramp, 8, 8, 1, true);
        let (m0, m1) = (ramp.iter().sum::<f32>(), b.iter().sum::<f32>());
        assert!((m0 - m1).abs() < 1e-3);
    }

    #[test]
    fn delight_flattens_a_gradient_and_keeps_the_mean() {
        let mut img = solid(32, 32, [0.0, 0.0, 0.0, 1.0]);
        for y in 0..32 {
            for x in 0..32 {
                let v = 0.1 + 0.6 * x as f32 / 31.0;
                img.px[y * 32 + x] = [v, v, v, 1.0];
            }
        }
        let before = img.luma();
        let mean0 = before.iter().sum::<f32>() / 1024.0;
        delight(&mut img, 1.0, false);
        let after = img.luma();
        let mean1 = after.iter().sum::<f32>() / 1024.0;
        assert!((mean0 - mean1).abs() < 0.01, "{mean0} {mean1}");
        let span = |l: &[f32]| l[31] - l[0];
        assert!(span(&after) < span(&before) * 0.5);
    }

    #[test]
    fn a_flat_normal_map_is_classed_as_one() {
        let img = Img::from_srgb8(16, 16, &[128, 128, 255, 255].repeat(256));
        let st = stats(&img, true);
        assert_eq!(classify(&img, &st, 0.0), Class::Normal);
    }

    #[test]
    fn a_steep_two_channel_normal_map_and_a_mask_are_classed() {
        // X in red and alpha, Y in green, blue at 1: steep slopes, far from (0.5, 0.5, 1).
        let px: Vec<u8> = (0..256u32)
            .flat_map(|i| {
                let x = (40 + (i * 7) % 180) as u8;
                [x, (30 + (i * 13) % 200) as u8, 255, x]
            })
            .collect();
        let img = Img::from_srgb8(16, 16, &px);
        let st = stats(&img, true);
        assert!(st.two_channel > 0.98);
        assert_eq!(classify(&img, &st, 0.0), Class::Normal);
        // White stays a surface, not a normal map.
        let img = Img::from_srgb8(16, 16, &[255, 255, 255, 255].repeat(256));
        assert!(stats(&img, true).two_channel < 0.5);
        // Black and white blotches: a mask.
        let px: Vec<u8> = (0..256u32)
            .flat_map(|i| {
                if (i * 37) % 5 < 2 {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            })
            .collect();
        let img = Img::from_srgb8(16, 16, &px);
        let st = stats(&img, true);
        assert_eq!(classify(&img, &st, 0.0), Class::Ui);
    }

    #[test]
    fn upscale_of_a_tiling_image_keeps_its_seam() {
        // Seamless means shift-invariant: upscaling the image rolled by 3 texels gives the
        // upscale rolled by 12 pixels, so the wrap at the edge is like any interior column.
        let mut rgba = Vec::new();
        for y in 0..8u32 {
            for x in 0..8u32 {
                let v = ((x * 37 + y * 91) % 256) as u8;
                rgba.extend_from_slice(&[v, 255 - v, v / 2, 255]);
            }
        }
        let rolled: Vec<u8> = (0..64)
            .flat_map(|i| {
                let (x, y) = (i % 8, i / 8);
                let s = (y * 8 + (x + 3) % 8) * 4;
                rgba[s..s + 4].to_vec()
            })
            .collect();
        let a = upscale(&rgba, 8, 8, 32, 32, true).unwrap();
        let b = upscale(&rolled, 8, 8, 32, 32, true).unwrap();
        assert_eq!(a.len(), 32 * 32 * 4);
        for y in 0..32 {
            for x in 0..32 {
                let pa = &a[(y * 32 + (x + 12) % 32) * 4..][..4];
                let pb = &b[(y * 32 + x) * 4..][..4];
                for c in 0..4 {
                    assert!(pa[c].abs_diff(pb[c]) <= 1, "{x},{y}: {pa:?} {pb:?}");
                }
            }
        }
        // A ramp across the image does not tile: its edges differ more than its columns.
        let ramp: Vec<u8> = (0..64)
            .flat_map(|i| [(i % 8 * 32) as u8, 0, 0, 255])
            .collect();
        assert!(!tiles(&Img::from_srgb8(8, 8, &ramp)));
    }

    #[test]
    fn a_flat_surface_has_a_straight_up_normal() {
        let img = solid(8, 8, [0.3, 0.3, 0.3, 1.0]);
        let (n, r) = normal_and_rough(&img, 3.0, 0.85, 0.0, true);
        assert!(
            n.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == 128 && p[1] == 128 && p[2] == 255)
        );
        assert!(
            r.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == to_u8(0.85) && p[1] == 0)
        );
    }

    #[test]
    fn scale2x_keeps_a_diagonal_edge_hard() {
        // A 2x2 checker: corners agree diagonally, so nothing changes but the size.
        let (k, w) = ([0u8, 0, 0, 255], [255u8, 255, 255, 255]);
        let src: Vec<u8> = [k, w, w, k].concat();
        let out = scale2x(&src, 2, 2, false);
        assert_eq!(out.len(), 4 * 4 * 4);
        let colours: std::collections::HashSet<[u8; 4]> =
            out.as_chunks::<4>().0.iter().copied().collect();
        assert_eq!(colours.len(), 2, "no new colours");
        // A step edge: the top-left texel's outer corner rounds toward the black side.
        let src: Vec<u8> = [k, w, k, k].concat();
        let out = scale2x(&src, 2, 2, false);
        let at = |x: usize, y: usize| &out[(y * 4 + x) * 4..][..4];
        assert_eq!(at(2, 1), &k[..], "the inner corner fills in");
        assert_eq!(at(3, 0), &w[..]);
    }

    #[test]
    fn part_lists_read_known_parts_and_code_them_apart() {
        let k = "00de130a0fb744aa-64x64-86";
        let m = "00df431ca8145901-128x128-86";
        let p = part_list(
            &format!(
                "{k} ears\nnot-a-key skin\n{m} mask head.png\n00df431ca8145902-128x128-86 fur\n"
            ),
            Path::new("/m"),
        );
        assert_eq!(p.len(), 2);
        assert_eq!(p.get(k), Some(&Parts::Whole(Part::Thin)));
        assert_eq!(p.get(m), Some(&Parts::Mask("/m/head.png".into())));
        // Mask reds: the part's number times 40, with slack; none is a plain map.
        assert_eq!(Part::from_mask(0), None);
        assert_eq!(Part::from_mask(78), Some(Part::Skin));
        assert_eq!(Part::from_mask(160), Some(Part::Eye));
        assert_eq!(Part::from_mask(255), None);
        assert_eq!(
            part_codes(&Parts::Whole(Part::Eye), 2, 1, (&[], 0, 0), false).unwrap(),
            vec![(255, 255); 2]
        );
        assert_eq!(
            part_list("00de130a0fb744aa-64x64-86 auto\n", Path::new("/"))
                .get("00de130a0fb744aa-64x64-86"),
            Some(&Parts::Auto)
        );
    }

    #[test]
    fn characters_and_the_hud_never_glow_from_bright_spots() {
        assert!(glows(Class::Metal, 0.01));
        assert!(!glows(Class::Character, 0.01));
        assert!(!glows(Class::Ui, 0.01));
        assert!(
            !glows(Class::Stone, 0.5),
            "a mostly bright texture is lit, not glowing"
        );
        assert!(glows(Class::Emissive, 0.0));
    }

    #[test]
    fn inferred_parts_find_skin_by_its_warm_colour_and_armour_by_class() {
        // Left half a warm skin tone, right half a blue cloth, one clear texel.
        let (w, h) = (6, 4);
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let px = if x < 3 {
                    [200, 140, 110, 255]
                } else {
                    [40, 60, 150, 255]
                };
                rgba.extend(if (x, y) == (5, 3) { [0, 0, 0, 0] } else { px });
            }
        }
        let p = infer_parts(&rgba, w, h, false);
        assert_eq!(p[0], Some(Part::Skin));
        assert_eq!(p[w + 1], Some(Part::Skin));
        assert_eq!(p[w + 4], Some(Part::Sheen));
        // A lone clear texel in cloth takes its neighbours' part.
        assert_eq!(p[3 * w + 5], Some(Part::Sheen));
        assert!(
            infer_parts(&rgba, w, h, true)
                .iter()
                .all(|q| *q == Some(Part::Armour))
        );
        // Auto codes at twice the size read the source nearest.
        let c = part_codes(&Parts::Auto, 12, 8, (&rgba, w, h), false).unwrap();
        assert_eq!(c[0], Part::Skin.code());
        assert_eq!(c[11], Part::Sheen.code());
        // A mask: fur (0) on the left column, "infer here" elsewhere.
        let dir = std::env::temp_dir().join(format!("matpack-mask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mask: Vec<u8> = (0..w * h)
            .flat_map(|i| [if i % w == 0 { 0 } else { MASK_INFER }, 0, 0, 255])
            .collect();
        texpack::write_png(&dir.join("m.png"), w as u32, h as u32, &mask).unwrap();
        let c = part_codes(&Parts::Mask(dir.join("m.png")), w, h, (&rgba, w, h), false).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(c[0], (0, 255), "fur: a plain map");
        assert_eq!(c[1], Part::Skin.code());
        assert_eq!(c[5], Part::Sheen.code());
        let codes: Vec<(u8, u8)> = [Part::Sheen, Part::Skin, Part::Thin, Part::Eye, Part::Armour]
            .map(Part::code)
            .to_vec();
        // Every alpha says "maps" (at least half), and the parts stay a third apart in blue.
        assert!(codes.iter().all(|&(_, a)| a >= 128));
        assert!(codes[..4].iter().all(|&(b, _)| b >= 85));
        // Armour: no blue, alpha below a plain map's.
        assert_eq!(codes[4], (0, 191));
        assert_eq!(codes[1].0, codes[2].0);
        assert!(codes[2].1 < 255);
    }

    #[test]
    fn class_overrides_read_a_hud_key_list() {
        let t = "frames 600, keys 14\n\
                 89948c43af99055e-1024x512-86\t1080\t1280x720\thud1\n\
                 7758409d96457e35-128x128-86 stone\n";
        let m = class_overrides(t);
        assert_eq!(m.len(), 2);
        assert_eq!(m["89948c43af99055e-1024x512-86"], Class::Ui);
        assert_eq!(m["7758409d96457e35-128x128-86"], Class::Stone);
    }

    #[test]
    fn ui_scalers_fall_back_to_lanczos_off_powers_of_two() {
        let src = vec![128u8; 3 * 3 * 4];
        let a = scale_ui(&src, 3, 3, 9, 9, false, Scaler::Scale2x).unwrap();
        assert_eq!(a.len(), 9 * 9 * 4);
        let n = scale_ui(&src, 3, 3, 9, 9, false, Scaler::Nearest).unwrap();
        assert!(n.iter().all(|&v| v == 128));
    }

    #[test]
    fn a_gloss_mask_tells_metal_paint_glass_and_rust_apart() {
        // Colour, and the mask over it: brushed steel, blue paint, a worn edge of it, a lit
        // lens, rust, black rubber.
        let rgba = [
            [150, 148, 145, 255],
            [30, 60, 140, 255],
            [30, 60, 140, 255],
            [40, 200, 220, 255],
            [150, 50, 20, 255],
            [20, 20, 20, 255],
        ]
        .concat();
        let mask = [
            [120, 0, 0, 255],
            [60, 0, 0, 255],
            [250, 0, 0, 255],
            [120, 0, 230, 255],
            [5, 0, 0, 255],
            [40, 0, 0, 255],
        ]
        .concat();
        let g = from_gloss(&rgba, &mask);
        let at = |i: usize| (g.rough_metal[4 * i], g.rough_metal[4 * i + 1]);
        let (steel, paint, worn, lens, rust, rubber) = (at(0), at(1), at(2), at(3), at(4), at(5));
        assert!(steel.1 > 240 && steel.0 < 120, "{steel:?}");
        assert!(paint.1 == 0 && paint.0 > steel.0, "{paint:?}");
        assert!(worn.1 > 180 && worn.0 < steel.0, "{worn:?}");
        assert!(lens.1 == 0 && lens.0 < 40, "{lens:?}");
        assert!(rust.1 == 0 && rust.0 > 200, "{rust:?}");
        assert!(rubber.1 == 0 && rubber.0 > steel.0, "{rubber:?}");
        // Only the lens glows, in its own colour.
        assert!(g.glow[12] < g.glow[13] && g.glow[13] < g.glow[14]);
        assert_eq!(&g.glow[..3], [0, 0, 0]);
        assert!(g.glow_rgb[2] > g.glow_rgb[0]);
    }

    #[test]
    fn pairs_come_from_textures_drawn_together_and_a_mask_is_halved_to_fit() {
        let d = std::env::temp_dir().join(format!("aph-pairs-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (c, n, g) = (
            "0".repeat(15) + "1",
            "0".repeat(15) + "2",
            "0".repeat(15) + "3",
        );
        let put = |k: &str, side: u32, p: [u8; 4]| {
            let px = p.repeat((side * side) as usize);
            texpack::write_png(
                &d.join(format!("{k}-{side}x{side}-86.png")),
                side,
                side,
                &px,
            )
            .unwrap();
        };
        put(&c, 4, [150, 148, 145, 255]);
        put(&n, 4, [0, 128, 255, 128]);
        put(&g, 8, [120, 0, 0, 255]);
        // The second draw has its colour third, the last no third texture.
        let draws = format!(
            "aa 8x8 blend 0 rt_tex 0 t0={c} t1={n} t2={g}\naa 8x8 t0={c} t1={n} t2={c}\npresent\naa 8x8 t0={c}\n"
        );
        assert_eq!(
            pairs(draws.as_bytes(), &d).unwrap(),
            [format!("{c}-4x4-86 {g}-8x8-86")]
        );
        let mask = texpack::decode_png(&d.join(format!("{g}-8x8-86.png"))).unwrap();
        assert_eq!(fit(&mask, 4, 4).unwrap(), [120, 0, 0, 255].repeat(16));
        assert!(fit(&mask, 4, 2).is_err());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn gloss_lists_name_two_textures_a_line() {
        let (k, m) = ("0123456789abcdef-8x8-86", "1123456789abcdef-8x8-86");
        let l = gloss_list(&format!("# weapons\n{k} {m} # wrench\n")).unwrap();
        assert_eq!(l.get(k).map(String::as_str), Some(m));
        assert!(gloss_list(&format!("{k}\n")).is_err());
        assert!(gloss_list(&format!("{k} mask.png\n")).is_err());
    }
}
