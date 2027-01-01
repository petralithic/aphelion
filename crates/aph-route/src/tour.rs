//! The planet tour: every level's test save, loaded once in each look, captured after the same
//! wait, so the Classic and Remastered looks can be compared side by side on every planet.
//!
//! The seeds are `savesync acit-warp` copies of one late-game save, one folder per level:
//! `SEEDS/warp-NN-slug/seed/{GAME.SAV,ICON0.PNG,PARAM.PFD,PARAM.SFO}`. Each run clones the
//! test profile `SEEDS/tools/fakehome` into the scratch folder, puts the seed in slot 2, starts
//! the headless runner with the game binary, presses Cross at the main menu (LOAD on slot 2
//! loads that level at its checkpoint), waits, captures one frame and stops. The owner's
//! profile and saves are never read or written.
//!
//! Output, in OUT: `NN-slug-classic.png` and `NN-slug-remastered.png` at the run's full
//! internal resolution, `NN-slug.png` with the two side by side at half size, and `sheet.png`
//! with every pair at a quarter size. Nothing is measured, so the tour runs as an ordinary
//! (not exclusive) job.

use crate::sys::{self, CANCEL};
use crate::visual::{Image, read_png};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Tour {
    /// The game binary to run.
    pub bin: PathBuf,
    pub out: PathBuf,
    /// Folder with the `warp-NN-slug` seeds and `tools/fakehome`.
    pub seeds: PathBuf,
    pub scratch: PathBuf,
    pub scale: u32,
    /// Level numbers to visit (1 to 21); empty is every seed found.
    pub levels: Vec<u32>,
    /// Extra game variables for the Remastered run (`K=V,K=V`).
    pub remaster_env: String,
    /// The looks to capture, of [`LOOKS`] (`APH_TOUR_LOOKS`).
    pub looks: Vec<&'static str>,
    /// Seconds from Cross at the menu to the capture.
    pub wait_s: u64,
    /// Pad inputs after Cross, in both looks so both see the same place: (seconds after Cross,
    /// the runner's `input` text: `MASK [POLLS [LX LY RX RY]]`), from `APH_TOUR_STEPS`.
    pub steps: Vec<(u64, String)>,
    /// The runner command (this binary's `headless` mode, or HEADLESS).
    pub runner: Vec<String>,
}

const RUN: &str = "acit-headless-stk-tour";
const WORK: &str = "tour-work";
const LOOKS: [&str; 2] = ["classic", "remastered"];
/// The game's line when it missed every press of LOAD and stays on its menu, how many times such a
/// run is made in all, and the error of the last.
const STUCK_LINE: &str = "the load list never came";
const TRIES: u32 = 3;
const STUCK: &str = "the game stayed on its menu";

/// The looks `text` names (`remastered`, or `classic,remastered`): both when it is empty.
pub fn parse_looks(text: &str) -> Result<Vec<&'static str>, String> {
    if text.trim().is_empty() {
        return Ok(LOOKS.to_vec());
    }
    text.split(',')
        .map(|w| {
            let known = LOOKS.into_iter().find(|l| *l == w.trim());
            known.ok_or_else(|| format!("no look {w:?}: classic or remastered"))
        })
        .collect()
}

/// The seed folders to visit, by level number.
pub(crate) fn seeds(t: &Tour) -> io::Result<Vec<(u32, String, PathBuf)>> {
    let mut found = Vec::new();
    for e in fs::read_dir(&t.seeds)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix("warp-") else {
            continue;
        };
        let Some((n, slug)) = rest.split_once('-') else {
            continue;
        };
        let Ok(n) = n.parse::<u32>() else { continue };
        if t.levels.is_empty() || t.levels.contains(&n) {
            found.push((n, slug.to_string(), t.seeds.join(&name).join("seed")));
        }
    }
    found.sort_by_key(|s| s.0);
    Ok(found)
}

/// `APH_TOUR_STEPS`: `SECONDS MASK [POLLS [LX LY RX RY]]` steps separated by `;`, in time order
/// (`5 0 240 128 0 128 128; 10 0 60 128 128 0 128` walks forward for 240 polls, then turns the
/// camera left). A step `SECONDS mark` sends no input: it creates the Remastered run's
/// `RSX_CAPTURE_AFTER_FILE` (from `APH_TOUR_ENV`), so a GPU capture starts on this clock, with
/// the steps around it, rather than on its own seconds from the first present.
///
/// # Errors
/// A step without a time, out of order, or with text the runner won't take.
pub fn parse_steps(s: &str) -> Result<Vec<(u64, String)>, String> {
    let mut out: Vec<(u64, String)> = Vec::new();
    for step in s.split(';').map(str::trim).filter(|x| !x.is_empty()) {
        let (t, input) = step
            .split_once(' ')
            .ok_or_else(|| format!("{step}: no input"))?;
        let t: u64 = t.parse().map_err(|_| format!("{step}: no time"))?;
        let input = input.trim();
        if out.last().is_some_and(|l| l.0 > t) {
            return Err(format!("{step}: steps go in time order"));
        }
        let ok = input == "mark"
            || input.len() <= 100
                && input
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b'x' || b == b' ');
        if !ok {
            return Err(format!("{step}: not pad input"));
        }
        out.push((t, input.to_string()));
    }
    Ok(out)
}

/// The capture's start marker, `RSX_CAPTURE_AFTER_FILE` in a run's `K=V,K=V` game variables.
fn marker(env: &str) -> Option<PathBuf> {
    env.split(',')
        .find_map(|kv| kv.strip_prefix("RSX_CAPTURE_AFTER_FILE="))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn request(run: &Path, text: &str) -> io::Result<()> {
    let req = run.join("request.txt");
    let deadline = Instant::now() + Duration::from_secs(10);
    while req.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    if req.exists() {
        return Err(io::Error::other("runner did not take the previous request"));
    }
    fs::write(run.join("request.new"), format!("{text}\n"))?;
    fs::rename(run.join("request.new"), req)
}

/// Waits up to `secs` for `done`, polling every half second; false on timeout, cancel or exit.
fn wait_for(child: &mut Child, secs: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if done() {
            return true;
        }
        if CANCEL.load(Ordering::SeqCst) || child.try_wait().ok().flatten().is_some() {
            return false;
        }
        thread::sleep(Duration::from_millis(500));
    }
    false
}

fn sleep_unless_cancelled(secs: u64) {
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end && !CANCEL.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(200));
    }
}

/// One level in one look: the capture's path in OUT, or why it failed.
/// Waits up to ten minutes for any other game run (another tour, a route, the owner's play) to
/// end: the runner refuses to start beside one, and would only fail after the menu timeout.
fn wait_for_no_game() -> Result<(), String> {
    let end = Instant::now() + Duration::from_secs(600);
    while ["acit", "MyGameRecomp-player"]
        .iter()
        .any(|n| sys::pgrep_exact(n))
    {
        if Instant::now() >= end || CANCEL.load(Ordering::SeqCst) {
            return Err("another game is still running after 10 minutes".into());
        }
        thread::sleep(Duration::from_secs(5));
    }
    Ok(())
}

/// `game_env` with the game's own "continue at start" off, unless it names that setting itself.
fn one_press(game_env: &str) -> String {
    if game_env.contains("APH_AUTO_CONTINUE=") {
        game_env.to_string()
    } else {
        format!("{game_env},APH_AUTO_CONTINUE=0")
    }
}

/// Captures one frame of `seed` with `game_env` (passed as `RCCIT_GAME_ENV`), writing
/// `<stem>.png`, `<stem>.game.log` and `<stem>.runner.log` in `dest_dir`. A run that never leaves
/// the menu is made again.
pub(crate) fn capture_one(
    t: &Tour,
    seed: &Path,
    dest_dir: &Path,
    stem: &str,
    game_env: &str,
) -> Result<PathBuf, String> {
    let mut last = Err(STUCK.into());
    for _ in 0..TRIES {
        last = try_capture(t, seed, dest_dir, stem, game_env);
        if !last.as_ref().is_err_and(|e| e == STUCK) || CANCEL.load(Ordering::SeqCst) {
            break;
        }
    }
    last
}

fn try_capture(
    t: &Tour,
    seed: &Path,
    dest_dir: &Path,
    stem: &str,
    game_env: &str,
) -> Result<PathBuf, String> {
    wait_for_no_game()?;
    let work = t.scratch.join(WORK);
    let run = t.scratch.join(RUN);
    for d in [&work, &run] {
        if d.exists() {
            fs::remove_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
    }
    let home = work.join("fakehome");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    // An APFS clone of the test profile: cheap, and the original stays untouched.
    let ok = Command::new("/bin/cp")
        .arg("-cR")
        .arg(t.seeds.join("tools/fakehome"))
        .arg(&home)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err("could not clone tools/fakehome".into());
    }
    let slot = home.join("profiles/default/hdd0/home/00000001/savedata/BCUS98124_SAVE_2");
    fs::create_dir_all(&slot).map_err(|e| e.to_string())?;
    for f in ["GAME.SAV", "ICON0.PNG", "PARAM.PFD", "PARAM.SFO"] {
        fs::copy(seed.join(f), slot.join(f)).map_err(|e| format!("{f}: {e}"))?;
    }
    fs::copy(&t.bin, work.join("acit")).map_err(|e| format!("{}: {e}", t.bin.display()))?;
    // One press of LOAD, this one: the game's own "continue at start" would race it, and a press it
    // loses goes into the level and is logged as a run stuck on the menu.
    let game_env = &one_press(game_env);
    // A marker left by an earlier run would start this run's capture at once.
    let mark = marker(game_env);
    if let Some(m) = &mark {
        let _ = fs::remove_file(m);
    }
    let log =
        fs::File::create(dest_dir.join(format!("{stem}.runner.log"))).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&t.runner[0]);
    cmd.args(&t.runner[1..])
        .arg(&home)
        .arg(&t.scratch)
        .arg(RUN)
        .args([
            "--player",
            &format!("{WORK}/acit"),
            "--update120",
            "--owner-slot",
            "2",
        ])
        .args(["--res-scale", &t.scale.to_string()])
        .env("RCCIT_GAME_ENV", game_env)
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let game_log = run.join("game.log");
    let menu = wait_for(&mut child, 300, || {
        fs::read_to_string(&game_log).is_ok_and(|l| crate::drive::menu_takes_input(&l))
    });
    let result = if menu {
        sleep_unless_cancelled(10);
        let shot = run.join("capture-1.png");
        request(&run, "input 0x4000")
            .map_err(|e| e.to_string())
            .and_then(|()| {
                let mut at = 0;
                for (s, input) in &t.steps {
                    sleep_unless_cancelled(s.saturating_sub(at));
                    at = *s;
                    if input == "mark" {
                        if let Some(m) = &mark {
                            fs::write(m, b"").map_err(|e| format!("{}: {e}", m.display()))?;
                        }
                        continue;
                    }
                    request(&run, &format!("input {input}")).map_err(|e| e.to_string())?;
                }
                let left = t.wait_s.saturating_sub(at);
                let stuck = || fs::read_to_string(&game_log).is_ok_and(|l| l.contains(STUCK_LINE));
                if wait_for(&mut child, left, stuck) || stuck() {
                    return Err(STUCK.into());
                }
                request(&run, "capture").map_err(|e| e.to_string())
            })
            .and_then(|()| {
                // The runner creates the file before the frame is written into it, so wait
                // until it decodes rather than until it exists.
                if wait_for(&mut child, 90, || read_png(&shot).is_ok()) {
                    let dest = dest_dir.join(format!("{stem}.png"));
                    fs::copy(&shot, &dest).map_err(|e| e.to_string())?;
                    Ok(dest)
                } else {
                    Err("no capture within 90 s".into())
                }
            })
    } else {
        Err("main menu not reached within 300 s".into())
    };
    let _ = request(&run, "stop");
    if !wait_for(&mut child, 60, || false) && child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let _ = fs::copy(&game_log, dest_dir.join(format!("{stem}.game.log")));
    sys::remove_quietly(&run);
    let _ = fs::remove_dir_all(&work);
    result
}

fn visit(t: &Tour, n: u32, slug: &str, seed: &Path, look: &str) -> Result<PathBuf, String> {
    let mut env = format!("APH_LOOK={look}");
    if look == "remastered" && !t.remaster_env.is_empty() {
        env = format!("{env},{}", t.remaster_env);
    }
    capture_one(t, seed, &t.out, &format!("{n:02}-{slug}-{look}"), &env)
}

/// `img` shrunk by an integer factor `f` with a box filter.
pub(crate) fn shrink(img: &Image, f: usize) -> Image {
    let (w, h) = (img.w / f, img.h / f);
    let mut rgb = vec![0u8; w * h * 3];
    let area = (f * f) as u32;
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0u32; 3];
            for dy in 0..f {
                let row = (y * f + dy) * img.w;
                for dx in 0..f {
                    let p = (row + x * f + dx) * 3;
                    for c in 0..3 {
                        acc[c] += u32::from(img.rgb[p + c]);
                    }
                }
            }
            let o = (y * w + x) * 3;
            for c in 0..3 {
                rgb[o + c] = u8::try_from(acc[c] / area).unwrap_or(255);
            }
        }
    }
    Image { w, h, rgb }
}

/// Copies `src` into `dst` with its top-left corner at (`x`, `y`), clipped to `dst`.
pub(crate) fn blit(dst: &mut Image, src: &Image, x: usize, y: usize) {
    for row in 0..src.h.min(dst.h.saturating_sub(y)) {
        let n = src.w.min(dst.w.saturating_sub(x)) * 3;
        let d = ((y + row) * dst.w + x) * 3;
        let s = row * src.w * 3;
        dst.rgb[d..d + n].copy_from_slice(&src.rgb[s..s + n]);
    }
}

pub(crate) fn write_png(img: &Image, path: &Path) -> Result<(), String> {
    let file = fs::File::create(path).map_err(|e| e.to_string())?;
    let w = u32::try_from(img.w).map_err(|e| e.to_string())?;
    let h = u32::try_from(img.h).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .and_then(|mut wr| wr.write_image_data(&img.rgb))
        .map_err(|e| e.to_string())
}

/// Two captures side by side, each shrunk by `f`, with a 4-pixel gap.
fn pair(a: &Image, b: &Image, f: usize) -> Image {
    let (a, b) = (shrink(a, f), shrink(b, f));
    let mut out = Image {
        w: a.w + b.w + 4,
        h: a.h.max(b.h),
        rgb: vec![0; (a.w + b.w + 4) * a.h.max(b.h) * 3],
    };
    blit(&mut out, &a, 0, 0);
    blit(&mut out, &b, a.w + 4, 0);
    out
}

/// Checks that `t.scratch` holds the game image and MoltenVK ICD the runner needs.
pub(crate) fn check_scratch(t: &Tour, prefix: &str, emit: &mut dyn FnMut(&str)) -> bool {
    // The runner builds the 1.20 game image from update/ and game/; without them every run would wait
    // out the menu timeout and fail only in its runner log.
    // The runner also points Vulkan at acit1832/MoltenVK_icd.json; without it the game falls
    // back to the null renderer and never reaches the menu.
    if let Some(missing) = ["update", "game", "acit1832/MoltenVK_icd.json"]
        .iter()
        .find(|d| !t.scratch.join(d).exists())
    {
        emit(&format!(
            "{prefix}: {} has no {missing}: --scratch must be the game-data folder",
            t.scratch.display()
        ));
        return false;
    }
    true
}

/// Runs the tour; true if every level was captured in every look asked for.
pub fn run(t: &Tour, emit: &mut dyn FnMut(&str)) -> bool {
    if !check_scratch(t, "tour", emit) {
        return false;
    }
    if let Err(e) = fs::create_dir_all(&t.out) {
        emit(&format!("tour: {}: {e}", t.out.display()));
        return false;
    }
    let levels = match seeds(t) {
        Ok(l) if !l.is_empty() => l,
        Ok(_) => {
            emit("tour: no warp-NN seeds matched");
            return false;
        }
        Err(e) => {
            emit(&format!("tour: {}: {e}", t.seeds.display()));
            return false;
        }
    };
    let mut ok = true;
    let mut pairs = Vec::new();
    for (n, slug, seed) in &levels {
        let mut shots = Vec::new();
        for look in &t.looks {
            if CANCEL.load(Ordering::SeqCst) {
                return false;
            }
            match visit(t, *n, slug, seed, look) {
                Ok(p) => {
                    emit(&format!("tour: {n:02} {slug} {look}: {}", p.display()));
                    shots.push(p);
                }
                Err(e) => {
                    emit(&format!("tour: {n:02} {slug} {look}: FAILED: {e}"));
                    ok = false;
                }
            }
        }
        if let [a, b] = shots.as_slice() {
            match (read_png(a), read_png(b)) {
                (Ok(a), Ok(b)) => {
                    let p = pair(&a, &b, 2);
                    let dest = t.out.join(format!("{n:02}-{slug}.png"));
                    if let Err(e) = write_png(&p, &dest) {
                        emit(&format!("tour: {}: {e}", dest.display()));
                    }
                    pairs.push(shrink(&p, 2));
                }
                (Err(e), _) | (_, Err(e)) => emit(&format!("tour: {e}")),
            }
        }
    }
    if let Some(first) = pairs.first() {
        let (cw, ch) = (first.w + 8, first.h + 8);
        let cols = 3;
        let rows = pairs.len().div_ceil(cols);
        let mut sheet = Image {
            w: cw * cols,
            h: ch * rows,
            rgb: vec![0; cw * cols * ch * rows * 3],
        };
        for (i, p) in pairs.iter().enumerate() {
            blit(&mut sheet, p, (i % cols) * cw, (i / cols) * ch);
        }
        let dest = t.out.join("sheet.png");
        match write_png(&sheet, &dest) {
            Ok(()) => emit(&format!("tour: sheet {}", dest.display())),
            Err(e) => emit(&format!("tour: {}: {e}", dest.display())),
        }
    }
    ok
}

/// The per-look captures in a tour's OUT folder (`NN-slug-classic.png`, `NN-slug-remastered.png`).
fn captures(out: &Path) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = fs::read_dir(out)
        .map_err(|e| format!("{}: {e}", out.display()))?
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|n| LOOKS.iter().any(|l| n.ends_with(&format!("-{l}.png"))))
        .collect();
    names.sort();
    Ok(names)
}

/// Makes tour `outs[0]`'s captures the golden set in `reference`, replacing it: tiles that differ
/// between it and any other tour named (the same build, run again) are recorded as volatile,
/// as `visual::bless` does for the route's stills. Only for tours that were looked at.
pub fn bless(outs: &[PathBuf], reference: &Path) -> Result<String, String> {
    use crate::visual::{DEFAULT, TILE, compare, dilate};
    let first = outs.first().ok_or("no tour named")?;
    let names = captures(first)?;
    if names.is_empty() {
        return Err(format!("{}: no captures", first.display()));
    }
    if reference.exists() {
        fs::remove_dir_all(reference).map_err(|e| format!("{}: {e}", reference.display()))?;
    }
    fs::create_dir_all(reference).map_err(|e| format!("{}: {e}", reference.display()))?;
    let mut volatile_total = 0;
    for name in &names {
        let base = read_png(&first.join(name))?;
        let mut volatile = std::collections::BTreeSet::new();
        for o in &outs[1..] {
            let other = o.join(name);
            if other.exists() {
                volatile.extend(compare(&read_png(&other)?, &base, &DEFAULT, &[])?.bad_list);
            }
        }
        let volatile = dilate(&volatile, base.w.div_ceil(TILE), base.h.div_ceil(TILE));
        volatile_total += volatile.len();
        fs::copy(first.join(name), reference.join(name)).map_err(|e| e.to_string())?;
        let list: String = volatile.iter().map(|t| format!("{t}\n")).collect();
        let stem = name.trim_end_matches(".png");
        fs::write(reference.join(format!("{stem}.volatile")), list).map_err(|e| e.to_string())?;
    }
    let sources: String = outs.iter().map(|o| format!("{}\n", o.display())).collect();
    fs::write(reference.join("source.txt"), sources).map_err(|e| e.to_string())?;
    Ok(format!(
        "{} captures, {volatile_total} volatile tiles",
        names.len()
    ))
}

/// The darkest mean luma (0 to 255) a Remastered capture of the look check's seed may have: a
/// lit level is far above it, and round 6.11's ray-traced Remastered frames were 0.
pub const LOOK_MIN_LUMA: f64 = 12.0;
/// The largest share of pixels that may differ from the golden capture: the look may change a
/// lot between rounds (new effects), but past this it is another picture.
pub const LOOK_MAX_DIFF: f64 = 0.6;

/// Mean luma (0 to 255) of `img`.
#[must_use]
pub fn mean_luma(img: &Image) -> f64 {
    let n = img.w * img.h;
    if n == 0 {
        return 0.0;
    }
    let sum: u64 = img
        .rgb
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| u64::from(p[0]) * 54 + u64::from(p[1]) * 183 + u64::from(p[2]) * 19)
        .sum();
    sum as f64 / 256.0 / n as f64
}

/// The look check's verdict from a capture's mean luma and its share of pixels differing from
/// the golden (`None` without a golden of the same size): Ok with a summary, or Err why it fails.
///
/// # Errors
/// Too dark, or too far from the golden.
pub fn look_verdict(mean: f64, diff: Option<f64>) -> Result<String, String> {
    let golden = diff.map_or_else(
        || "no golden at this size".to_string(),
        |d| format!("{:.1}% of pixels differ from the golden", d * 100.0),
    );
    if mean.is_nan() || mean < LOOK_MIN_LUMA {
        return Err(format!(
            "mean luma {mean:.1} under {LOOK_MIN_LUMA} (black frame); {golden}"
        ));
    }
    if diff.is_some_and(|d| d.is_nan() || d > LOOK_MAX_DIFF) {
        return Err(format!(
            "{golden}, over {:.0}%; mean luma {mean:.1}",
            LOOK_MAX_DIFF * 100.0
        ));
    }
    Ok(format!("mean luma {mean:.1}; {golden}"))
}

/// The round build's look check: one seed (the first of `t.levels`, else level 1) warped in the
/// Remastered look with the default settings (plus `t.remaster_env`), one capture, judged by
/// [`look_verdict`] against the golden in `reference` when it has one at this size. True if it
/// passes. About a minute: the menu, Cross, `t.wait_s` and the capture.
pub fn look_check(t: &Tour, reference: &Path, emit: &mut dyn FnMut(&str)) -> bool {
    if !check_scratch(t, "lookcheck", emit) {
        return false;
    }
    if let Err(e) = fs::create_dir_all(&t.out) {
        emit(&format!("lookcheck: {}: {e}", t.out.display()));
        return false;
    }
    let want = t.levels.first().copied().unwrap_or(1);
    let probe = Tour {
        levels: vec![want],
        ..t.clone()
    };
    let Some((n, slug, seed)) = seeds(&probe).ok().and_then(|s| s.into_iter().next()) else {
        emit(&format!(
            "lookcheck: FAILED: no warp-{want:02} seed in {}",
            t.seeds.display()
        ));
        return false;
    };
    let stem = format!("{n:02}-{slug}-remastered");
    let mut env = "APH_LOOK=remastered".to_string();
    if !t.remaster_env.is_empty() {
        env = format!("{env},{}", t.remaster_env);
    }
    let img = match capture_one(t, &seed, &t.out, &stem, &env).and_then(|p| read_png(&p)) {
        Ok(i) => i,
        Err(e) => {
            emit(&format!("lookcheck: {stem}: FAILED: {e}"));
            return false;
        }
    };
    let diff = read_png(&reference.join(format!("{stem}.png")))
        .ok()
        .filter(|g| g.w == img.w && g.h == img.h)
        .and_then(|g| {
            let volatile =
                crate::visual::read_volatile(&reference.join(format!("{stem}.volatile")));
            crate::visual::compare(&img, &g, &crate::visual::DEFAULT, &volatile).ok()
        })
        .map(|d| d.total);
    match look_verdict(mean_luma(&img), diff) {
        Ok(s) => {
            emit(&format!("lookcheck: {stem}: ok: {s}"));
            true
        }
        Err(e) => {
            emit(&format!("lookcheck: {stem}: FAILED: {e}"));
            false
        }
    }
}

/// Compares tour `out`'s captures with the golden set: one line per capture; true if all match.
pub fn check(out: &Path, reference: &Path, emit: &mut dyn FnMut(&str)) -> bool {
    use crate::visual::{DEFAULT, compare, read_volatile};
    let names = match captures(reference) {
        Ok(n) if !n.is_empty() => n,
        Ok(_) | Err(_) => {
            emit(&format!(
                "tourcheck: no golden captures in {}",
                reference.display()
            ));
            return false;
        }
    };
    let mut ok = true;
    for name in names {
        let stem = name.trim_end_matches(".png");
        let volatile = read_volatile(&reference.join(format!("{stem}.volatile")));
        let verdict = read_png(&out.join(&name)).and_then(|a| {
            read_png(&reference.join(&name)).and_then(|b| compare(&a, &b, &DEFAULT, &volatile))
        });
        match verdict {
            Ok(d) => {
                ok &= d.pass;
                emit(&format!(
                    "tourcheck: {stem} {} ({:.2}% of pixels differ, {} tiles over, {} went dark)",
                    if d.pass { "match" } else { "DIFFERS" },
                    d.total * 100.0,
                    d.bad_tiles,
                    d.went_dark
                ));
            }
            Err(e) => {
                ok = false;
                emit(&format!("tourcheck: {stem} ERROR {e}"));
            }
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, v: u8) -> Image {
        Image {
            w,
            h,
            rgb: vec![v; w * h * 3],
        }
    }

    #[test]
    fn a_tour_presses_load_once_unless_told_otherwise() {
        assert_eq!(
            one_press("APH_LOOK=remastered"),
            "APH_LOOK=remastered,APH_AUTO_CONTINUE=0"
        );
        let own = "APH_LOOK=original,APH_AUTO_CONTINUE=1";
        assert_eq!(one_press(own), own);
    }

    #[test]
    fn the_capture_marker_comes_from_the_game_variables() {
        assert_eq!(
            marker("APH_LOOK=remastered,RSX_CAPTURE=/c,RSX_CAPTURE_AFTER_FILE=/m/go"),
            Some(PathBuf::from("/m/go"))
        );
        assert_eq!(marker("APH_LOOK=classic"), None);
        assert_eq!(marker("RSX_CAPTURE_AFTER_FILE="), None);
    }

    #[test]
    fn tour_steps_parse_in_order_and_refuse_other_text() {
        let s = parse_steps(" 5 0 240 128 0 128 128 ;10 0x1000; ").unwrap();
        assert_eq!(
            s,
            vec![
                (5, "0 240 128 0 128 128".to_string()),
                (10, "0x1000".to_string())
            ]
        );
        assert!(parse_steps("").unwrap().is_empty());
        assert!(parse_steps("10 0x1000; 5 0x0800").is_err());
        assert!(parse_steps("x 0x1000").is_err());
        assert!(parse_steps("5 stop").is_err());
        assert_eq!(parse_steps("5 0x1000; 6 mark").unwrap()[1].1, "mark");
        assert!(parse_steps("5").is_err());
    }

    #[test]
    fn looks_default_to_both_and_a_wrong_one_is_refused() {
        assert_eq!(parse_looks("").unwrap(), LOOKS);
        assert_eq!(parse_looks(" remastered ").unwrap(), ["remastered"]);
        assert!(parse_looks("remastered,remade").is_err());
    }

    #[test]
    fn shrink_averages_boxes() {
        let mut img = solid(4, 2, 0);
        // Left 2x2 box: two pixels at 200, two at 0, so 100.
        for p in [0, 1] {
            img.rgb[p * 3..p * 3 + 3].copy_from_slice(&[200, 200, 200]);
        }
        let s = shrink(&img, 2);
        assert_eq!((s.w, s.h), (2, 1));
        assert_eq!(&s.rgb[..3], &[100, 100, 100]);
        assert_eq!(&s.rgb[3..], &[0, 0, 0]);
    }

    #[test]
    fn the_look_check_fails_black_frames_and_other_pictures() {
        // Round 6.11's ray-traced Remastered capture: all black.
        assert_eq!(mean_luma(&solid(8, 4, 0)), 0.0);
        assert!(look_verdict(mean_luma(&solid(8, 4, 0)), None).is_err());
        assert!(look_verdict(0.0, Some(0.02)).is_err());
        // Near-black (a fade) fails too; a lit frame passes with or without a golden.
        assert!(look_verdict(LOOK_MIN_LUMA - 0.5, None).is_err());
        let lit = mean_luma(&solid(8, 4, 90));
        assert!((lit - 90.0).abs() < 1.0, "{lit}");
        assert!(look_verdict(lit, None).is_ok());
        assert!(look_verdict(lit, Some(LOOK_MAX_DIFF - 0.01)).is_ok());
        // Lit but another picture (a menu, a loading screen) against the golden fails.
        assert!(look_verdict(lit, Some(LOOK_MAX_DIFF + 0.01)).is_err());
        assert!(look_verdict(f64::NAN, None).is_err());
        assert!(look_verdict(lit, Some(f64::NAN)).is_err());
    }

    #[test]
    fn pair_places_both_sides() {
        let p = pair(&solid(4, 4, 10), &solid(4, 4, 250), 2);
        assert_eq!((p.w, p.h), (2 + 2 + 4, 2));
        assert_eq!(p.rgb[0], 10);
        assert_eq!(p.rgb[(2 + 4) * 3], 250);
        assert_eq!(p.rgb[2 * 3], 0);
    }
}
