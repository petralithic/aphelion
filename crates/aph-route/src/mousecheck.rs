//! `aph-route mousecheck`: the headless mouse-camera regression (macOS): a scripted mouse turn
//! must turn each camera.
//!
//! Runs a built game offscreen (no window, no audio), loads a save into gameplay and, for each
//! camera mode it can reach from there, checks that:
//! - a scripted mouse move reaches that camera's hook (`APH_MOUSE_TRACE` `[mouse] <camera> turn`
//!   lines, crates/mouse; patch-lift's `MOUSE_CAMERAS`),
//! - the picture turns: the frame shifts sideways by much more than it does standing still, and
//!   the same way the right stick turns it (the stick still works alongside the mouse),
//!
//! and that a mouse move in the pause menu turns nothing, then or after the game resumes.
//!
//! ```text
//! aph-route mousecheck --player game/build/acit --elf input/EBOOT.ELF \
//!     --game /path/to/disc --installed /path/to/hdd0/game/BCUS98124 \
//!     --save /path/to/BCUS98124_SAVE_x --work /tmp/mouse-test [--map]
//! ```
//! (update 1.20: add `--update /path/to/update`, the folder with its EBOOT.ELF, PARAM.SFO and
//! USRDIR; `--elf` is then that EBOOT.ELF)
//!
//! `--game` is the disc folder holding `PS3_GAME`, `--installed` the game's HDD install from a
//! profile that has played, cloned so it is never written. `--save` is a save folder whose LOAD
//! entry is gameplay with the default camera, copied too. Exits 0 when every mode passes, 1 on
//! a failure, 2 when a mode could not be measured. Refuses when a game is already running, and
//! checks every input and `--work` before it clears or starts anything.
//!
//! Replaces games/acit/tests/mac_mouse_cameras.py and its guard test.

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime};

use crate::sys;

const SELECT: u32 = 0x0001;
const START: u32 = 0x0008;
const CROSS: u32 = 0x4000;
/// (mode, key held through it with the test hook, cameras whose hook may answer in that mode).
/// Mouse3 (the right button) is strafe, L2, in the default keyboard and mouse controls.
const MODES: &[(&str, Option<&str>, &[&str])] = &[
    ("follow", None, &["follow"]),
    ("strafe", Some("Mouse3"), &["strafe"]),
];
/// What this tool made, so it may clear it next time.
const MARKER: &str = ".mac_mouse_cameras-work";
/// A right-stick push (the mouse where no camera is active) counts as a person at the pad, and
/// scripted pad input (START, SELECT) then stands down for 20 s (cellPad pad_note_human).
const HUMAN_HOLD: f64 = 21.0;
const PERSON: &str = "[cellPad] controller in use";

#[derive(Default)]
pub struct Opts {
    pub player: PathBuf,
    pub elf: PathBuf,
    pub game: PathBuf,
    pub save: PathBuf,
    pub work: PathBuf,
    pub update: Option<PathBuf>,
    pub installed: Option<PathBuf>,
    pub settings: Option<PathBuf>,
    pub vk_icd: Option<PathBuf>,
    pub level_wait: f64,
    pub map: bool,
}

const USAGE: &str = "usage: aph-route mousecheck --player BIN --elf EBOOT.ELF --game DISC --save SAVE --work DIR \
[--update DIR] [--installed DIR] [--settings FILE] [--vk-icd FILE] [--level-wait S] [--map]";

impl Opts {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut o = Self {
            level_wait: 45.0,
            ..Self::default()
        };
        let mut it = args.iter();
        let mut need = [false; 5];
        while let Some(a) = it.next() {
            if a == "--map" {
                o.map = true;
                continue;
            }
            let v = it.next().ok_or(USAGE)?;
            let p = PathBuf::from(v);
            match a.as_str() {
                "--player" => (o.player, need[0]) = (p, true),
                "--elf" => (o.elf, need[1]) = (p, true),
                "--game" => (o.game, need[2]) = (p, true),
                "--save" => (o.save, need[3]) = (p, true),
                "--work" => (o.work, need[4]) = (p, true),
                "--update" => o.update = Some(p),
                "--installed" => o.installed = Some(p),
                "--settings" => o.settings = Some(p),
                "--vk-icd" => o.vk_icd = Some(p),
                "--level-wait" => o.level_wait = v.parse().map_err(|_| USAGE)?,
                _ => return Err(USAGE.into()),
            }
        }
        if need.contains(&false) {
            return Err(USAGE.into());
        }
        Ok(o)
    }
}

fn abs(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

fn inside(path: &Path, folder: &Path) -> bool {
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| abs(p));
    real(path).starts_with(real(folder))
}

/// A check that a path is what it should be.
type Test = fn(&Path) -> bool;

/// Everything given exists, before anything is touched, and `--work` (cleared on every run)
/// holds none of it; `--work` is only cleared when it is empty or this tool made it.
pub fn check_inputs(o: &Opts) -> Result<(), String> {
    let work = abs(&o.work);
    let file = |p: &Path| p.is_file();
    let dir = |p: &Path| p.is_dir();
    let mut need: Vec<(PathBuf, Test, String)> = vec![
        (o.player.clone(), file, "--player".into()),
        (o.elf.clone(), file, "--elf".into()),
        (o.game.join("PS3_GAME"), dir, "--game (its PS3_GAME)".into()),
        (o.save.clone(), dir, "--save".into()),
    ];
    if let Some(u) = &o.update {
        need.push((u.join("PARAM.SFO"), file, "--update (its PARAM.SFO)".into()));
        need.push((u.join("USRDIR"), dir, "--update (its USRDIR)".into()));
    }
    for (opt, test) in [
        (&o.installed, dir as Test),
        (&o.settings, file),
        (&o.vk_icd, file),
    ] {
        if let Some(p) = opt {
            need.push((p.clone(), test, p.display().to_string()));
        }
    }
    for (path, ok, what) in &need {
        if !ok(path) {
            return Err(format!(
                "{what} is missing or not what it should be: {}",
                path.display()
            ));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let named: [(&str, Option<&PathBuf>); 9] = [
        ("--player", Some(&o.player)),
        ("--elf", Some(&o.elf)),
        ("--game", Some(&o.game)),
        ("--save", Some(&o.save)),
        ("--update", o.update.as_ref()),
        ("--installed", o.installed.as_ref()),
        ("--settings", o.settings.as_ref()),
        ("--vk-icd", o.vk_icd.as_ref()),
        ("the current folder", Some(&cwd)),
    ];
    for (name, path) in named {
        if let Some(p) = path
            && inside(p, &work)
        {
            return Err(format!(
                "--work {} holds {name} ({}); it is cleared on every run, so give it a folder of its own",
                work.display(),
                p.display()
            ));
        }
    }
    if let Ok(meta) = fs::symlink_metadata(&work) {
        if !meta.is_dir() {
            return Err(format!("--work {} is not a folder", work.display()));
        }
        let empty = fs::read_dir(&work).map_or(true, |mut d| d.next().is_none());
        if !empty && !work.join(MARKER).is_file() {
            return Err(format!(
                "--work {} is not empty and was not made by this script; give it an empty or new folder",
                work.display()
            ));
        }
    }
    Ok(())
}

/// A PPM frame: width, height, RGB bytes.
struct Img(usize, usize, Vec<u8>);

fn ppm(path: &Path) -> Result<Img, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut parts = data.splitn(4, |&b| b == b'\n');
    let (_, Some(size), _, Some(px)) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("{}: not a PPM", path.display()));
    };
    let size = String::from_utf8_lossy(size);
    let mut wh = size.split_whitespace().map(str::parse::<usize>);
    match (wh.next(), wh.next()) {
        (Some(Ok(w)), Some(Ok(h))) if px.len() >= w * h * 3 => Ok(Img(w, h, px.to_vec())),
        _ => Err(format!("{}: not a PPM", path.display())),
    }
}

fn centered(v: Vec<f64>) -> Vec<f64> {
    let m = v.iter().sum::<f64>() / v.len().max(1) as f64;
    v.into_iter().map(|c| c - m).collect()
}

fn px_sum(img: &Img, x: usize, y: usize) -> f64 {
    let i = (y * img.0 + x) * 3;
    f64::from(u32::from(img.2[i]) + u32::from(img.2[i + 1]) + u32::from(img.2[i + 2]))
}

/// Mean brightness of each column over the band above the hero (a tenth to a third of the way
/// down): the scenery the camera turned past, never Ratchet himself, who stays put on screen.
fn profile(img: &Img) -> Vec<f64> {
    centered(
        (0..img.0)
            .step_by(2)
            .map(|x| {
                (img.1 / 10..img.1 / 3)
                    .step_by(2)
                    .map(|y| px_sum(img, x, y))
                    .sum()
            })
            .collect(),
    )
}

/// Mean brightness of each row over the left and right quarters (Ratchet stays in the
/// middle): what a pitch moves up or down.
fn vprofile(img: &Img) -> Vec<f64> {
    let w = img.0;
    centered(
        (0..img.1)
            .step_by(2)
            .map(|y| {
                (0..w / 4)
                    .step_by(2)
                    .chain((3 * w / 4..w).step_by(2))
                    .map(|x| px_sum(img, x, y))
                    .sum()
            })
            .collect(),
    )
}

/// The best offset of `pb` against `pa` within `most`, its mean difference there, and the mean
/// difference not shifted at all.
fn best_shift(pa: &[f64], pb: &[f64], most: i64) -> (i64, f64, f64) {
    let n = pa.len() as i64;
    let cost = |s: i64| {
        let (lo, hi) = (s.max(0), n.min(n + s));
        let sum: f64 = (lo..hi)
            .map(|i| (pa[i as usize] - pb[(i - s) as usize]).abs())
            .sum();
        sum / (hi - lo).max(1) as f64
    };
    let mut best = -most;
    for s in -most..=most {
        if cost(s) < cost(best) {
            best = s;
        }
    }
    (best, cost(best), cost(0))
}

/// How far (in columns of 2 pixels) picture b is shifted sideways from a.
fn shift(a: &Img, b: &Img) -> (i64, f64, f64) {
    best_shift(&profile(a), &profile(b), 150)
}

/// As [`shift`], up and down, in rows of 2 pixels.
fn vshift(a: &Img, b: &Img) -> (i64, f64, f64) {
    best_shift(&vprofile(a), &vprofile(b), 80)
}

/// `(camera, x, y)` of every `[mouse] <camera> turn <x> <y>` line.
fn turns_in(text: &str) -> Vec<(String, f64, f64)> {
    text.match_indices("[mouse] ")
        .filter_map(|(i, m)| {
            let mut w = text[i + m.len()..].split_whitespace();
            let (cam, kw, x, y) = (w.next()?, w.next()?, w.next()?, w.next()?);
            (kw == "turn").then(|| Some((cam.to_owned(), x.parse().ok()?, y.parse().ok()?)))?
        })
        .collect()
}

fn turn_count(text: &str) -> usize {
    text.match_indices("[mouse] ")
        .filter(|(i, m)| {
            text[i + m.len()..]
                .split_whitespace()
                .nth(1)
                .is_some_and(|k| k == "turn")
        })
        .count()
}

/// Sleeps; after Ctrl-C (or the owner starting to play) the signal handler has told the game to
/// quit, and this ends the check once it is gone.
fn secs(s: f64) {
    sleep(Duration::from_secs_f64(s));
    if sys::CANCEL.load(Ordering::SeqCst) {
        let group = sys::CHILD_GROUP.load(Ordering::SeqCst);
        if group > 0 {
            sleep(Duration::from_secs(2));
            sys::kill_group(group, libc::SIGKILL);
        }
        std::process::exit(130);
    }
}

fn mtime(p: &Path) -> SystemTime {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// One headless game, driven through its pad and test-hook files.
struct Game {
    work: PathBuf,
    p: Child,
    pad: PathBuf,
    ui_file: PathBuf,
    gate: PathBuf,
    frame: PathBuf,
    log: PathBuf,
}

type Res<T> = Result<T, String>;

fn io<T>(r: std::io::Result<T>, what: &Path) -> Res<T> {
    r.map_err(|e| format!("{}: {e}", what.display()))
}

fn clone_tree(from: &Path, to: &Path) -> Res<()> {
    let st = Command::new("/bin/cp")
        .args(["-c", "-R"])
        .arg(from)
        .arg(to)
        .status()
        .map_err(|e| e.to_string())?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("cp -c -R {} failed", from.display()))
    }
}

impl Game {
    fn start(o: &Opts) -> Res<Self> {
        let work = abs(&o.work);
        if work.exists() {
            io(fs::remove_dir_all(&work), &work)?;
        }
        io(fs::create_dir_all(&work), &work)?;
        io(fs::write(work.join(MARKER), ""), &work)?;
        let hdd0 = work.join("hdd0");
        let save_name = o.save.file_name().unwrap_or_default();
        let savedata = hdd0.join("home/00000001/savedata");
        io(fs::create_dir_all(&savedata), &savedata)?;
        clone_tree(&o.save, &savedata.join(save_name))?;
        io(fs::create_dir_all(hdd0.join("game")), &hdd0)?;
        if let Some(inst) = &o.installed {
            // The game's own HDD install (made on first boot), cloned.
            clone_tree(inst, &hdd0.join("game/BCUS98124"))?;
        }
        let mut vfs = o.game.clone();
        if let Some(update) = &o.update {
            // The disc's files with the update's PARAM.SFO; its USRDIR installed in hdd0.
            vfs = work.join("vfs");
            io(fs::create_dir_all(vfs.join("PS3_GAME")), &vfs)?;
            for (from, to, skip) in [
                (o.game.clone(), vfs.clone(), "PS3_GAME"),
                (o.game.join("PS3_GAME"), vfs.join("PS3_GAME"), "PARAM.SFO"),
            ] {
                for e in io(fs::read_dir(&from), &from)?.flatten() {
                    if e.file_name() != skip {
                        io(
                            std::os::unix::fs::symlink(e.path(), to.join(e.file_name())),
                            &to,
                        )?;
                    }
                }
            }
            let sfo = update.join("PARAM.SFO");
            io(fs::copy(&sfo, vfs.join("PS3_GAME/PARAM.SFO")), &sfo)?;
            let install = hdd0.join("game/BCUS98124");
            io(fs::create_dir_all(&install), &install)?;
            io(fs::copy(&sfo, install.join("PARAM.SFO")), &sfo)?;
            clone_tree(&update.join("USRDIR"), &install)?;
        }
        let g = |n: &str| work.join(n);
        let (pad, ui_file, gate, frame, log) = (
            g("pad.txt"),
            g("ui.txt"),
            g("capture.gate"),
            g("frame.ppm"),
            g("game.log"),
        );
        io(fs::write(&pad, ""), &pad)?;
        let settings = g("settings.txt");
        match &o.settings {
            Some(s) => io(fs::copy(s, &settings).map(drop), s)?,
            None => io(fs::write(&settings, ""), &settings)?,
        }
        let mut cmd = Command::new(abs(&o.player));
        cmd.arg(abs(&o.elf)).current_dir(&work);
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy().into_owned();
            if [
                "APH_", "PS3", "PAD_", "RSX_", "SPU_", "PPU_", "GCM_", "SDL_",
            ]
            .iter()
            .any(|p| k.starts_with(p))
            {
                cmd.env_remove(k);
            }
        }
        let path = |p: &Path| p.as_os_str().to_owned();
        cmd.envs([
            ("SDL_VIDEODRIVER", "dummy".into()),
            ("SDL_AUDIODRIVER", "dummy".into()),
            ("SDL_MAC_BACKGROUND_APP", "1".into()),
            ("PS3RECOMP_VK_WINDOW", "0".into()),
            ("PS3RECOMP_VK_FULLSCREEN", "0".into()),
            ("PS3RECOMP_VK_DUMP", path(&frame)),
            ("PS3RECOMP_VK_DUMP_GATE", path(&gate)),
            ("PS3RECOMP_VK_GUEST_PROGRAMS", "1".into()),
            ("PS3_VFS_ROOT", path(&vfs)),
            ("PS3_HDD0_ROOT", path(&hdd0)),
            ("PAD_IGNORE_REAL", "1".into()),
            ("PAD_SCRIPT_ONLY", "1".into()),
            ("PAD_FILE", path(&pad)),
            ("APH_UI_FILE", path(&ui_file)),
            ("APH_SETTINGS_FILE", path(&settings)),
            ("APH_KBM", "1".into()),
            ("APH_MOUSE_TRACE", "1".into()),
            ("APH_HLE_SPURS", "1".into()),
            ("APH_AUTOSKIP_MOVIES", "1".into()),
            ("APH_SKIP_INTRO", "1".into()),
            ("APH_SKIP_PRESS_START", "1".into()),
            ("APH_SAVE_UI", "0".into()),
            ("APH_RES_SCALE", "1".into()),
            ("APH_ASYNC_PIPELINES", "0".into()),
        ]);
        if let Some(icd) = &o.vk_icd {
            cmd.env("VK_DRIVER_FILES", icd);
        }
        let out = io(fs::File::create(&log), &log)?;
        let err = io(out.try_clone(), &log)?;
        let p = io(
            cmd.stdin(Stdio::null())
                .stdout(out)
                .stderr(err)
                .process_group(0)
                .spawn(),
            &o.player,
        )?;
        // The game has its own process group, so Ctrl-C reaches it only through the handler.
        sys::CHILD_GROUP.store(i32::try_from(p.id()).unwrap_or(0), Ordering::SeqCst);
        Ok(Self {
            work,
            p,
            pad,
            ui_file,
            gate,
            frame,
            log,
        })
    }

    fn text(&self) -> String {
        fs::read(&self.log)
            .map(|b| b.iter().map(|&c| char::from(c)).collect())
            .unwrap_or_default()
    }

    fn alive(&mut self) -> Res<()> {
        match self.p.try_wait() {
            Ok(Some(st)) => Err(format!(
                "the game exited ({st}); see {}",
                self.log.display()
            )),
            _ => Ok(()),
        }
    }

    fn wait_for(&mut self, found: impl Fn(&str) -> bool, seconds: f64) -> Res<bool> {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            self.alive()?;
            if found(&self.text()) {
                return Ok(true);
            }
            secs(0.5);
        }
        Ok(false)
    }

    /// After a level load: at least `least` s, then on while the game is still loading (a file
    /// read in the last 5 s), up to `most` s. False when it is still loading at `most`.
    fn settle(&mut self, least: f64, most: f64) -> Res<bool> {
        let start = Instant::now();
        loop {
            self.alive()?;
            let el = start.elapsed().as_secs_f64();
            let before = self.text().len();
            secs(5.0);
            let t = self.text();
            let new = t.get(before..).unwrap_or("");
            let loading =
                new.contains("[fs] open") || new.contains("[fs] read") || new.contains("levels/");
            if el + 5.0 >= least && !loading {
                return Ok(true);
            }
            if el + 5.0 >= most {
                return Ok(false);
            }
        }
    }

    /// Writes a command file once the previous one was taken (empty or gone).
    fn post(file: &Path, line: &str) {
        let end = Instant::now() + Duration::from_secs(10);
        while fs::metadata(file).is_ok_and(|m| m.len() > 0) && Instant::now() < end {
            secs(0.05);
        }
        let new = file.with_extension("txt.new");
        if fs::write(&new, format!("{line}\n")).is_ok() {
            let _ = fs::rename(&new, file);
        }
    }

    /// A pad line (`mask polls lx ly rx ry`).
    fn press(&self, line: &str) {
        Self::post(&self.pad, line);
    }

    /// A test hook command (rsx_host_ui).
    fn ui(&self, line: &str) {
        Self::post(&self.ui_file, line);
    }

    fn mouse(&self, dx: i32, dy: i32) {
        self.ui(&format!("mouse {dx} {dy}"));
    }

    fn capture(&self, label: &str) -> Res<Img> {
        let old = mtime(&self.frame);
        io(fs::write(&self.gate, ""), &self.gate)?;
        let end = Instant::now() + Duration::from_secs(30);
        while Instant::now() < end {
            if mtime(&self.frame) > old && fs::metadata(&self.frame).is_ok_and(|m| m.len() > 100) {
                secs(0.1);
                break;
            }
            secs(0.05);
        }
        let _ = fs::remove_file(&self.gate);
        if !self.frame.exists() {
            return Err(format!("no frame within 30 s; see {}", self.log.display()));
        }
        secs(0.2);
        // Kept to look at.
        let keep = self.work.join(format!("{label}.ppm"));
        let _ = fs::copy(&self.frame, &keep);
        ppm(&self.frame)
    }

    fn stop(&mut self) {
        if self.p.try_wait().is_ok_and(|s| s.is_none()) {
            let pg = i32::try_from(self.p.id()).unwrap_or(0);
            // SAFETY: signals the game's own process group, which this tool started.
            unsafe { libc::kill(-pg, libc::SIGTERM) };
            let end = Instant::now() + Duration::from_secs(15);
            while self.p.try_wait().is_ok_and(|s| s.is_none()) && Instant::now() < end {
                secs(0.1);
            }
            if self.p.try_wait().is_ok_and(|s| s.is_none()) {
                // SAFETY: as above.
                unsafe { libc::kill(-pg, libc::SIGKILL) };
                let _ = self.p.wait();
            }
        }
        sys::CHILD_GROUP.store(0, Ordering::SeqCst);
    }
}

/// A panic in a scene must not leave the game running.
impl Drop for Game {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A mode's result: passed, failed, or `None` when it could not be measured.
type Outcome = (String, Option<bool>, String);

fn moved(m: (i64, f64, f64), still: (i64, f64, f64)) -> bool {
    m.0.abs() >= 4.max(3 * still.0.abs()) && m.1 < m.2
}

/// Stand still, then the stick, then the mouse, with the mode's key held throughout.
#[allow(clippy::too_many_lines, reason = "one scripted scene, step by step")]
fn turns(
    g: &Game,
    mode: &str,
    cameras: &[&str],
    key: Option<&str>,
    follow_way: &mut Option<bool>,
    results: &mut Vec<Outcome>,
) -> Res<()> {
    if let Some(k) = key {
        g.ui(&format!("hold 8000 {k}"));
    }
    // Small turns (a few degrees), so the picture shifts by less than the search range.
    secs(1.5);
    let a = g.capture(&format!("{mode}-still-0"))?;
    secs(0.5);
    let b = g.capture(&format!("{mode}-still-1"))?;
    let still = shift(&a, &b);
    g.press("0 6 128 128 255 128");
    secs(0.8);
    let s1 = g.capture(&format!("{mode}-stick"))?;
    let stick = shift(&b, &s1);
    // The stick's vertical axis (down), for which way up the mouse's pitch should go. Not with
    // a key held: the scripted stick is ignored then, and the time would run the hold out.
    let mut stick_tilt = (0, 0.0, 0.0);
    if key.is_none() {
        secs(0.5);
        let v0 = g.capture(&format!("{mode}-stick-v0"))?;
        g.press("0 6 128 128 128 255");
        secs(0.8);
        let v1 = g.capture(&format!("{mode}-stick-v1"))?;
        stick_tilt = vshift(&v0, &v1);
    }
    secs(0.5);
    let lines_at = g.text().len();
    let m0 = g.capture(&format!("{mode}-mouse-0"))?;
    g.mouse(40, 0);
    secs(0.6);
    let m1 = g.capture(&format!("{mode}-mouse-1"))?;
    let mouse = shift(&m0, &m1);
    let mark = g.text().len();
    // Pitch: by what the picture does, not only the hook's log line; a small move down, then
    // back up by as much. The camera can drift by itself meanwhile (strafe settling over the
    // shoulder), so the drift is measured outright (the same time, no input) and taken off.
    // The key is pressed again before each part, so it is still held for every swipe.
    let rehold = || {
        if let Some(k) = key {
            g.ui(&format!("hold 3000 {k}"));
        }
    };
    rehold();
    let d0 = g.capture(&format!("{mode}-drift-0"))?;
    secs(0.6);
    let p0 = g.capture(&format!("{mode}-pitch-0"))?;
    let drift = vshift(&d0, &p0).0;
    let mut swipes = Vec::new();
    let mut frames = Vec::new();
    for (dy, n) in [(30, 1), (-30, 2)] {
        rehold();
        let at = g.text().len();
        g.mouse(0, dy);
        secs(0.6);
        frames.push(g.capture(&format!("{mode}-pitch-{n}"))?);
        swipes.push(g.text().get(at..).unwrap_or("").to_owned());
    }
    // Per swipe: the cameras that answered with pitch. One outside this mode's (follow, when
    // the key had been let go after all) means the swipe didn't measure this mode.
    let pitched: Vec<std::collections::BTreeSet<String>> = swipes
        .iter()
        .map(|t| {
            turns_in(t)
                .into_iter()
                .filter(|t| t.2.abs() > 0.0)
                .map(|t| t.0)
                .collect()
        })
        .collect();
    let mine = |c: &String| cameras.contains(&c.as_str());
    let from_mode = pitched
        .iter()
        .all(|ps| !ps.is_empty() && ps.iter().all(mine));
    let foreign = pitched.iter().any(|ps| ps.iter().any(|c| !mine(c)));
    let (down, up) = (vshift(&p0, &frames[0]), vshift(&frames[0], &frames[1]));
    let tilt = (down.0 - drift, down.1, down.2); // mouse down's own part
    let text = g.text();
    let turned = turns_in(text.get(lines_at..).unwrap_or(""));
    let mut hooked: Vec<&str> = turned.iter().map(|t| t.0.as_str()).collect();
    hooked.sort_unstable();
    hooked.dedup();
    let yaw = turned.iter().any(|t| mine(&t.0) && t.1.abs() > 0.0);
    let pitch_hook = turns_in(text.get(mark..).unwrap_or(""))
        .iter()
        .any(|t| mine(&t.0) && t.2.abs() > 0.0);
    let pitch_moved = tilt.0.abs() >= 3 && tilt.1 < tilt.2;
    // Which way: mouse down has to tilt the picture the way the stick's down does, and where a
    // held key masks the scripted stick, the way follow's mouse did.
    let stick_tilted = key.is_none() && stick_tilt.0.abs() >= 3 && stick_tilt.1 < stick_tilt.2;
    let way_ok = if stick_tilted {
        (tilt.0 > 0) == (stick_tilt.0 > 0)
    } else {
        mode != "follow" && follow_way.is_some_and(|w| (tilt.0 > 0) == w)
    };
    if pitch_moved && mode == "follow" {
        *follow_way = Some(tilt.0 > 0);
    }
    // The stick must turn the picture too, the same way as the mouse. With a key held the
    // runtime counts a person at the pad and ignores the scripted stick (strafe).
    let stick_ok = key.is_some() || (moved(stick, still) && (stick.0 > 0) == (mouse.0 > 0));
    let mut ok = Some(
        yaw && pitch_hook && from_mode && pitch_moved && way_ok && moved(mouse, still) && stick_ok,
    );
    if !from_mode && key.is_some() && foreign {
        ok = None; // the held key ran out: not a measurement of this mode
    }
    let swipe_from: Vec<String> = pitched
        .iter()
        .map(|ps| {
            if ps.is_empty() {
                "none".into()
            } else {
                ps.iter().cloned().collect::<Vec<_>>().join("/")
            }
        })
        .collect();
    results.push((
        mode.into(),
        ok,
        format!(
            "hook {} (yaw {yaw}, pitch {pitch_hook}), swipe pitch from {}, shift: still {}, stick {}, mouse {}, pitch {} rows [down {}, up {}, drift {drift}] ({} {})",
            if hooked.is_empty() { "none".into() } else { hooked.join("/") },
            swipe_from.join(" then "),
            still.0,
            if key.is_some() { "n/a (key held)".into() } else { stick.0.to_string() },
            mouse.0,
            tilt.0,
            down.0,
            up.0,
            if stick_tilted { format!("stick {} rows", stick_tilt.0) } else { "follow mouse".into() },
            if way_ok { "same way" } else { "WRONG WAY" },
        ),
    ));
    secs(4.0); // the mode's key is let go by now (3 s after the last press)
    Ok(())
}

/// The map (SELECT) has no hooked camera: the mouse pans it through the right stick, no camera
/// turns meanwhile, and none turns after it closes. Inconclusive when SELECT showed nothing new.
fn game_map(g: &Game, results: &mut Vec<Outcome>) -> Res<()> {
    let before = g.capture("map-before")?;
    g.press(&format!("0x{SELECT:04X} 4"));
    secs(3.0);
    let m0 = g.capture("map-0")?;
    secs(0.6);
    let m1 = g.capture("map-1")?;
    let still = shift(&m0, &m1);
    let opened = shift(&before, &m0).2 > 4.0 * still.2.max(1.0); // changed, then held still
    // The scripted right stick first (before the mouse's push stands scripted input down).
    g.press("0 60 128 128 255 128");
    secs(1.5);
    let s1 = g.capture("map-stick")?;
    let by_stick = shift(&m1, &s1).2 > 4.0 * still.2.max(1.0);
    secs(0.5);
    let m1 = g.capture("map-1b")?;
    let turns_at = turn_count(&g.text());
    let at = g.text().len();
    for _ in 0..120 {
        // ~1.5 s of steady motion to the right: a held push
        g.mouse(12, 0);
        secs(0.012);
    }
    secs(0.2);
    let m2 = g.capture("map-2")?;
    let (pan, vpan) = (shift(&m1, &m2), vshift(&m1, &m2));
    let turned = turn_count(&g.text()) - turns_at;
    if g.text().get(at..).unwrap_or("").contains(PERSON) {
        secs(HUMAN_HOLD); // else the SELECT that closes the map is ignored
    }
    g.press(&format!("0x{SELECT:04X} 4"));
    secs(2.5);
    let after = turn_count(&g.text()) - turns_at - turned;
    // Moved: shifted, or changed (a zoom) more than it does by itself.
    let moved = moved(pan, still)
        || (vpan.0.abs() >= 3 && vpan.1 < vpan.2)
        || pan.2 > 4.0 * still.2.max(1.0);
    let ok = (opened && by_stick).then_some(moved && turned == 0 && after == 0);
    results.push((
        "map".into(),
        ok,
        format!(
            "{}, stick moves it {}, mouse: pan {} columns / {} rows, change {:.1} (still {:.1}), camera turns on the map {turned}, after closing {after}",
            if opened { "opened" } else { "SELECT showed no map (untested)" },
            if by_stick { "yes" } else { "no (untested)" },
            pan.0,
            vpan.0,
            pan.2,
            still.2
        ),
    ));
    Ok(())
}

/// The pause menu takes no mouse turn, and nothing turns when play resumes; the menu itself
/// doesn't move with the mouse either (no scrolling, no other entry picked).
fn menu(g: &Game, results: &mut Vec<Outcome>) -> Res<()> {
    g.press(&format!("0x{START:04X} 4"));
    secs(2.5);
    let before = turn_count(&g.text());
    let at = g.text().len();
    let q0 = g.capture("pause-0")?;
    secs(1.0);
    let q1 = g.capture("pause-1")?;
    g.mouse(300, 0);
    for (dx, dy) in [(0, 6), (6, 0), (0, -6), (-6, 0)] {
        // ~0.5 s each way: a held push
        for _ in 0..20 {
            g.mouse(dx, dy);
            secs(0.025);
        }
    }
    secs(0.5);
    let q2 = g.capture("pause-2")?;
    let (by_itself, with_mouse) = (shift(&q0, &q1).2, shift(&q1, &q2).2);
    let still = with_mouse <= 2.0 * by_itself.max(1.0);
    let paused = turn_count(&g.text()) - before;
    let pushed = g.text().get(at..).unwrap_or("").contains(PERSON);
    if pushed {
        secs(HUMAN_HOLD);
    }
    g.press(&format!("0x{START:04X} 4"));
    secs(2.5);
    let resumed = turn_count(&g.text()) - before;
    results.push((
        "pause menu".into(),
        Some(paused == 0 && resumed == 0 && still),
        format!(
            "turns while paused {paused}, after resuming {resumed}, menu change with the mouse {with_mouse:.1} (by itself {by_itself:.1}), stick push {}",
            if pushed { "yes" } else { "no" }
        ),
    ));
    Ok(())
}

fn scenes(g: &mut Game, o: &Opts, results: &mut Vec<Outcome>) -> Res<Option<i32>> {
    let menu_up = crate::drive::menu_takes_input;
    if !g.wait_for(menu_up, 300.0)? {
        return Err(format!(
            "never reached the main menu; see {}",
            g.log.display()
        ));
    }
    secs(10.0);
    g.press(&format!("0x{CROSS:04X}")); // LOAD: the save's level
    let level = |t: &str| {
        t.match_indices("levels/")
            .any(|(i, _)| !t[i + 7..].starts_with("front_end"))
    };
    if !g.wait_for(level, 120.0)? {
        return Err(format!(
            "no level loaded after LOAD; see {}",
            g.log.display()
        ));
    }
    // The clock starts once the level is in, and runs on while it is still loading.
    if !g.settle(o.level_wait, 4.0 * o.level_wait)? {
        println!(
            "INCONCLUSIVE: still loading {} s after the level started",
            4.0 * o.level_wait
        );
        return Ok(Some(2));
    }
    // The pause menu first: a held key (strafe's) counts as a person at the pad, and the
    // runtime then ignores scripted pad input (START, the stick) for 20 s.
    let mut follow_way = None;
    let (mode, key, cameras) = MODES[0];
    turns(g, mode, cameras, key, &mut follow_way, results)?;
    menu(g, results)?;
    if o.map {
        game_map(g, results)?;
    }
    for &(mode, key, cameras) in &MODES[1..] {
        turns(g, mode, cameras, key, &mut follow_way, results)?;
    }
    Ok(None)
}

/// Runs the check; the exit code (0 pass, 1 fail or refused, 2 inconclusive or a usage error).
pub fn main(args: &[String]) -> i32 {
    let o = match Opts::parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return 2; // a usage error
        }
    };
    if let Err(e) = check_inputs(&o) {
        eprintln!("{e}");
        return 1;
    }
    for name in ["acit", "acit-player"] {
        if Command::new("/usr/bin/pgrep")
            .args(["-x", name])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            eprintln!("a game is already running; not starting another");
            return 1;
        }
    }
    sys::install_handlers();
    let mut g = match Game::start(&o) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let mut results = Vec::new();
    let r = scenes(&mut g, &o, &mut results);
    g.stop();
    match r {
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
        Ok(Some(code)) => return code,
        Ok(None) => {}
    }
    for (mode, ok, note) in &results {
        let word = match ok {
            Some(true) => "PASS",
            Some(false) => "FAIL",
            None => "INCONCLUSIVE",
        };
        println!("{mode:<11} {word}  {note}");
    }
    println!("log: {}", g.log.display());
    if results.is_empty() || results.iter().any(|r| r.1 == Some(false)) {
        1
    } else if results.iter().any(|r| r.1.is_none()) {
        2
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup(name: &str) -> (Tmp, Opts) {
        let t = std::env::temp_dir().join(format!("mousecheck-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(t.join("game/PS3_GAME")).unwrap();
        fs::create_dir_all(t.join("save")).unwrap();
        fs::write(t.join("player"), "#!/bin/sh\n").unwrap();
        fs::write(t.join("EBOOT.ELF"), b"\x7fELF").unwrap();
        let o = Opts {
            player: t.join("player"),
            elf: t.join("EBOOT.ELF"),
            game: t.join("game"),
            save: t.join("save"),
            work: t.join("w"),
            level_wait: 45.0,
            ..Opts::default()
        };
        (Tmp(t), o)
    }

    // check_inputs runs before anything is cleared or started (main), so a refusal here means
    // nothing was touched.

    #[test]
    fn an_unmarked_folder_is_kept() {
        let (t, mut o) = setup("unmarked");
        o.work = t.0.join("mine");
        fs::create_dir_all(&o.work).unwrap();
        fs::write(o.work.join("keep.txt"), "x").unwrap();
        let e = check_inputs(&o).unwrap_err();
        assert!(e.contains("not made by this script"), "{e}");
        assert!(o.work.join("keep.txt").exists());
        // Marked as this tool's, it may be cleared.
        fs::write(o.work.join(MARKER), "").unwrap();
        assert!(check_inputs(&o).is_ok());
    }

    #[test]
    fn work_holding_the_save() {
        let (t, mut o) = setup("holds");
        o.work = t.0.join("w");
        o.save = o.work.join("save");
        fs::create_dir_all(&o.save).unwrap();
        let e = check_inputs(&o).unwrap_err();
        assert!(e.contains("holds --save"), "{e}");
    }

    #[test]
    fn a_missing_input() {
        let (t, mut o) = setup("missing");
        o.save = t.0.join("nope");
        let e = check_inputs(&o).unwrap_err();
        assert!(e.contains("--save"), "{e}");
    }

    #[test]
    fn a_shifted_picture_is_found() {
        let w = 64;
        let row: Vec<f64> = (0..w).map(|i| f64::from((i * 37 % 11) as u8)).collect();
        let moved: Vec<f64> = (0..w).map(|i| row[(i + w - 3) % w]).collect();
        let (s, at, none) = best_shift(&row, &moved, 10);
        assert_eq!(s, -3);
        assert!(at < none);
    }

    #[test]
    fn mouse_lines_parse() {
        let t = "x [mouse] follow turn 1.5 0\n[mouse] strafe turn 0 -2\n[mouse] look 3\n";
        assert_eq!(
            turns_in(t),
            vec![
                ("follow".to_string(), 1.5, 0.0),
                ("strafe".to_string(), 0.0, -2.0)
            ]
        );
        assert_eq!(turn_count(t), 2);
    }
}
