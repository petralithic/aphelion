//! play-release: a released file on this computer as a new player uses it, up to playing.
//!
//! ```text
//! play-release Aphelion-1.1.0-macos.zip [--inputs DIR] [--work DIR] [--only setup,build,play,close]
//! ```
//!
//! - `setup`: the file unpacked into an empty folder, an empty home, then the disc, update 1.20 and
//!   the system library dropped on the launcher.
//! - `build`: Build the game, with what is in the file and nothing of the developer's.
//! - `play`: Play from Home, a copied save loaded, half a minute of moving, Stop the game. The save
//!   comes out as it went in, and save sync has its folders.
//! - `close`: the launcher closed while the game runs, which plays on, and a second launcher that
//!   knows it runs and stops it.
//!
//! Each part works on what the one before it left, so a part that failed can be run again alone.
//! Nothing is shown or heard. It runs on the system the file is for: Linux wants software Vulkan
//! named by `VK_DRIVER_FILES` where there is no graphics card.
//!
//! The inputs are `disc/`, one `.pkg`, `libsre.prx` and `save/` (a save in the Zolar Forest), in
//! `~/.config/aphelion-release/inputs/` unless `--inputs` names another folder. They are read only.
//! Pictures of every step and the logs are in the work folder's `shots/`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use acit_lift::Result;
use acit_lift::package::{output, run};
use acit_lift::release::sha256;

const USAGE: &str = "usage: play-release ARCHIVE [--inputs DIR] [--work DIR] [--only LIST]";
const PARTS: [&str; 4] = ["setup", "build", "play", "close"];
/// A folder name with everything that has broken a path before.
const FOLDER: &str = "R&C (été) 100%";
const SAVE: &str = "BCUS98124_SAVE_2";
const SAVE_FILES: [&str; 4] = ["GAME.SAV", "ICON0.PNG", "PARAM.PFD", "PARAM.SFO"];
/// The level the save is in, as the log names it.
const LEVEL: &str = "levels/zolar_forest";
const MINUTE: u64 = 60;

struct Opts {
    archive: PathBuf,
    inputs: PathBuf,
    work: PathBuf,
    only: Vec<String>,
}

fn parse(mut it: impl Iterator<Item = String>, home: &Path) -> Result<Opts> {
    let (mut archive, mut work) = (None, None);
    let mut inputs = home.join(".config/aphelion-release/inputs");
    let mut only = PARTS.map(String::from).to_vec();
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .ok_or_else(|| format!("{a} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--inputs" => inputs = val()?.into(),
            "--work" => work = Some(PathBuf::from(val()?)),
            "--only" => {
                let want = val()?;
                if let Some(bad) = want.split(',').find(|p| !PARTS.contains(p)) {
                    return Err(format!("unknown part {bad} (of {})", PARTS.join(", ")));
                }
                // Always in the order a player does them.
                only.retain(|p| want.split(',').any(|w| w == p));
            }
            _ if a.starts_with('-') || archive.is_some() => return Err(USAGE.into()),
            _ => archive = Some(PathBuf::from(a)),
        }
    }
    let archive = archive.ok_or(USAGE)?;
    let work = work.unwrap_or_else(|| env::temp_dir().join("aphelion-play-release"));
    Ok(Opts {
        archive,
        inputs,
        work,
        only,
    })
}

/// The folder in the archive, which has the archive's name.
fn folder(archive: &Path) -> Result<String> {
    let name = archive.file_name().unwrap_or_default().to_string_lossy();
    name.strip_suffix(".zip")
        .or_else(|| name.strip_suffix(".tar.gz"))
        .map(String::from)
        .ok_or_else(|| format!("{name} is not a computer's release file (.zip or .tar.gz)"))
}

/// Whether the level's sound started, which is after everything else in it.
fn in_level(log: &str) -> bool {
    log.find(LEVEL)
        .is_some_and(|at| log[at..].contains("cellKb] Init"))
}

/// Whether a film plays: a pad's START there opens the pause menu, which hears no scripted pad.
fn film(log: &str) -> bool {
    log.lines()
        .rfind(|l| l.contains("[photo] "))
        .is_some_and(|l| l.contains("movie: true"))
}

struct Player {
    /// The unpacked release, where the launcher keeps everything.
    root: PathBuf,
    home: PathBuf,
    shots: PathBuf,
    inputs: PathBuf,
    script: PathBuf,
    pad: PathBuf,
    start: Instant,
}

/// A launcher this started; it doesn't outlive the test.
struct Launcher(Child);

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Launcher {
    fn exits_within(&mut self, secs: u64) -> Result<ExitStatus> {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(s) = self.0.try_wait().map_err(|e| e.to_string())? {
                return Ok(s);
            }
            if Instant::now() > end {
                return Err(format!("the launcher was still open after {secs} s"));
            }
            sleep(Duration::from_millis(300));
        }
    }
}

impl Player {
    fn say(&self, what: &str) {
        println!("[{} s] {what}", self.start.elapsed().as_secs());
    }

    fn launcher_file(&self) -> PathBuf {
        self.root.join(if cfg!(target_os = "macos") {
            "Aphelion.app/Contents/MacOS/Aphelion"
        } else if cfg!(windows) {
            "Aphelion Launcher.exe"
        } else {
            "aphelion-launcher"
        })
    }

    fn data(&self, file: &str) -> PathBuf {
        self.root.join("data").join(file)
    }

    fn log(&self) -> String {
        String::from_utf8_lossy(&fs::read(self.data("log.txt")).unwrap_or_default()).into_owned()
    }

    /// The launcher with a player's surroundings: nothing of this computer's settings or tools.
    fn command(&self) -> Command {
        let mut c = Command::new(self.launcher_file());
        if cfg!(windows) {
            // Windows programs need most of what is there.
            for (k, _) in env::vars_os() {
                let name = k.to_string_lossy();
                if ["APH_", "PAD_", "PS3RECOMP_", "SDL_"]
                    .iter()
                    .any(|p| name.starts_with(p))
                {
                    c.env_remove(&k);
                }
            }
            c.env("APPDATA", &self.home).env("LOCALAPPDATA", &self.home);
        } else {
            c.env_clear()
                .env("HOME", &self.home)
                .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
                .env(
                    "LANG",
                    if cfg!(target_os = "macos") {
                        "en_US.UTF-8"
                    } else {
                        "C.UTF-8"
                    },
                );
            for k in ["TMPDIR", "VK_DRIVER_FILES", "LP_NUM_THREADS"] {
                if let Some(v) = env::var_os(k) {
                    c.env(k, v);
                }
            }
        }
        if cfg!(target_os = "macos") {
            // A player has Apple's command line tools, not Xcode.
            c.env("DEVELOPER_DIR", "/Library/Developer/CommandLineTools")
                .arg("--root")
                .arg(&self.root);
        }
        c.envs([
            ("SDL_VIDEODRIVER", "dummy"),
            ("PS3RECOMP_VK_WINDOW", "0"),
            ("PS3RECOMP_VK_FULLSCREEN", "0"),
            ("SDL_AUDIODRIVER", "dummy"),
            ("APH_AUDIO_NULL", "1"),
            ("PAD_IGNORE_REAL", "1"),
            ("PAD_SCRIPT_ONLY", "1"),
            ("APH_KBM", "0"),
            ("APH_SAVE_UI", "0"),
        ])
        .env("PAD_FILE", &self.pad)
        .env("APH_LAUNCHER_SCRIPT", &self.script);
        c
    }

    fn open(&self, log: &str, lines: &[String]) -> Result<Launcher> {
        self.pads("")?;
        fs::write(&self.script, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
        let at = self.shots.join(log);
        let f = fs::File::create(&at).map_err(|e| format!("{}: {e}", at.display()))?;
        self.command()
            .arg("--headless")
            .stdin(Stdio::null())
            .stdout(f.try_clone().map_err(|e| e.to_string())?)
            .stderr(f)
            .spawn()
            .map(Launcher)
            .map_err(|e| format!("{}: {e}", self.launcher_file().display()))
    }

    /// Waits until the open launcher has done every line it was given.
    fn done(&self) -> Result<()> {
        for _ in 0..200 {
            if fs::read(&self.script).is_ok_and(|t| t.trim_ascii().is_empty()) {
                return Ok(());
            }
            sleep(Duration::from_millis(300));
        }
        Err("the launcher stopped following its script".into())
    }

    /// More for the open launcher to do.
    fn then(&self, lines: &[String]) -> Result<()> {
        self.done()?;
        // It rewrites the file as it reads: never let it see half of one.
        let new = self.script.with_extension("new");
        fs::write(&new, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
        fs::rename(&new, &self.script).map_err(|e| e.to_string())?;
        self.done()
    }

    fn shot(&self, name: &str) -> String {
        format!("shot {}", self.shots.join(format!("{name}.png")).display())
    }

    fn pads(&self, what: &str) -> Result<()> {
        fs::write(&self.pad, what).map_err(|e| e.to_string())
    }

    /// The running game of this folder, and no other one.
    fn game(&self) -> Option<u32> {
        let builds = self.root.join("builds");
        running()
            .into_iter()
            .find(|(_, p)| Path::new(p).starts_with(&builds))
            .map(|(pid, _)| pid)
    }

    fn kill_game(&self) {
        if let Some(pid) = self.game() {
            let pid = pid.to_string();
            let _ = if cfg!(windows) {
                Command::new("taskkill").args(["/F", "/PID", &pid]).output()
            } else {
                Command::new("kill").args(["-KILL", &pid]).output()
            };
        }
    }

    /// Waits for `ready`, looking every other second, while the game runs.
    fn until(
        &self,
        what: &str,
        minutes: u64,
        mut ready: impl FnMut(&str) -> Result<bool>,
    ) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(minutes * MINUTE);
        while !ready(&self.log())? {
            if self.game().is_none() {
                return Err(format!("the game was gone before: {what}"));
            }
            if Instant::now() > end {
                return Err(format!("{minutes} minutes went by without: {what}"));
            }
            sleep(Duration::from_secs(2));
        }
        self.say(what);
        Ok(())
    }

    /// Waits for the game to be running (`yes`) or gone.
    fn game_is(&self, yes: bool, secs: u64) -> bool {
        for _ in 0..secs {
            if self.game().is_some() == yes {
                return true;
            }
            sleep(Duration::from_secs(1));
        }
        self.game().is_some() == yes
    }

    fn setup(&self, archive: &Path) -> Result<()> {
        // Only ever a folder this made: `main` checks that.
        let parent = self.root.parent().ok_or("no folder")?;
        for d in [parent, &self.home] {
            if d.exists() {
                fs::remove_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        // The systems' own tar reads .zip too, but for Linux's, which gets a .tar.gz.
        run(Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(parent))?;
        #[cfg(target_os = "linux")]
        for f in ["aphelion-launcher", "aphelion"] {
            let libs = output(Command::new("ldd").arg(self.root.join(f)))?;
            if let Some(l) = libs.lines().find(|l| l.contains("not found")) {
                return Err(format!(
                    "{f} needs a library a player may not have: {}",
                    l.trim()
                ));
            }
        }
        run(self.command().arg("--self-test"))?;
        let pkg = fs::read_dir(&self.inputs)
            .map_err(|e| format!("{}: {e}", self.inputs.display()))?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "pkg"))
            .ok_or("no .pkg among the inputs")?;
        let drop = |p: &Path| format!("drop {}", p.display());
        let mut l = self.open(
            "setup.txt",
            &[
                "wait 1500".into(),
                "key ENTER".into(),
                drop(&self.inputs.join("disc")),
                "wait 15000".into(),
                self.shot("setup-1-disc"),
                drop(&pkg),
                "wait 40000".into(),
                self.shot("setup-2-update"),
                drop(&self.inputs.join("libsre.prx")),
                "wait 10000".into(),
                self.shot("setup-3-library"),
                "key ESC".into(),
                "wait 1000".into(),
                self.shot("setup-4-home"),
                "quit".into(),
            ],
        )?;
        l.exits_within(10 * MINUTE)?;
        for f in ["update/EBOOT.elf", "libsre.prx"] {
            if !self.data(f).is_file() {
                return Err(format!("set-up left no data/{f}"));
            }
        }
        self.say("set up from the disc and the update");
        Ok(())
    }

    fn build(&self) -> Result<()> {
        let mut l = self.open(
            "build.txt",
            &[
                "wait 1500".into(),
                "key ENTER".into(),
                "wait 1000".into(),
                self.shot("build-done"),
                "quit".into(),
            ],
        )?;
        l.exits_within(6 * 60 * MINUTE)?;
        if !self.built() {
            let log = fs::read_to_string(self.data("logs/build.log")).unwrap_or_default();
            let lines: Vec<&str> = log.lines().collect();
            return Err(format!(
                "no game was built. The build's log ends:\n{}",
                lines[lines.len().saturating_sub(6)..].join("\n")
            ));
        }
        self.say("built the game");
        Ok(())
    }

    fn built(&self) -> bool {
        let games = fs::read_dir(self.root.join("builds"))
            .into_iter()
            .flatten()
            .flatten();
        games
            .flat_map(|v| fs::read_dir(v.path()).into_iter().flatten().flatten())
            .any(|f| {
                f.file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with("acit")
            })
    }

    /// Play pressed on Home, until the game draws.
    fn start(&self, part: &str) -> Result<Launcher> {
        if !self.built() {
            return Err("no game here yet: run setup and build first".into());
        }
        let _ = fs::remove_file(self.data("log.txt"));
        let l = self.open(
            &format!("{part}.txt"),
            &[
                "wait 1500".into(),
                self.shot(&format!("{part}-1-home")),
                "key ENTER".into(),
            ],
        )?;
        if !self.game_is(true, 120) {
            return Err("Play started nothing".into());
        }
        self.until("the game draws", 15, |log| {
            Ok(log.contains("Vulkan backend init OK"))
        })?;
        Ok(l)
    }

    fn play(&self) -> Result<()> {
        let save = self.data(&format!("dev_hdd0/home/00000001/savedata/{SAVE}"));
        fs::create_dir_all(&save).map_err(|e| e.to_string())?;
        for f in SAVE_FILES {
            let from = self.inputs.join("save").join(f);
            fs::copy(&from, save.join(f)).map_err(|e| format!("{}: {e}", from.display()))?;
        }
        let before = sha256(&save.join("GAME.SAV"))?;
        let _open = self.start("play")?;
        // With a save there, the menu behind PRESS START stands on Load.
        self.until("the title screen", 40, |log| {
            Ok(log.contains(&format!("{SAVE}' done")))
        })?;
        sleep(Duration::from_secs(25));
        let mut press = ["0x0008", "0x4000"].into_iter().cycle();
        self.until("the save loads", 40, |log| {
            if log.contains(LEVEL) {
                return Ok(true);
            }
            if !film(log) {
                self.pads(press.next().unwrap_or_default())?;
                sleep(Duration::from_secs(2));
                self.pads("0 1 128 128 128 128")?;
                sleep(Duration::from_secs(7));
            }
            Ok(false)
        })?;
        self.until("in the level", 60, |log| Ok(in_level(log)))?;
        for x in [0, 255, 0] {
            self.pads(&format!("0 24 {x} 128 128 128"))?;
            sleep(Duration::from_secs(10));
        }
        self.pads("0 1 128 128 128 128")?;
        if self.game().is_none() {
            return Err("the game was gone after moving".into());
        }
        self.say("moved for half a minute");
        let log = self.log();
        if !["sync is on", "not paired yet"]
            .iter()
            .any(|s| log.contains(&format!("[savesync] {s}")))
        {
            return Err("save sync has no folders".into());
        }
        self.stop("play")?;
        if sha256(&save.join("GAME.SAV"))? != before {
            return Err("the save changed without a save being made".into());
        }
        Ok(())
    }

    /// Stop the game on Home, which asks first and stands on Cancel.
    fn stop(&self, part: &str) -> Result<()> {
        self.then(&[
            "wait 2500".into(),
            self.shot(&format!("{part}-2-playing")),
            "key RIGHT".into(),
            "key ENTER".into(),
            "wait 500".into(),
            self.shot(&format!("{part}-3-ask")),
            "key LEFT".into(),
            "key ENTER".into(),
        ])?;
        if !self.game_is(false, 60) {
            return Err("Stop the game did nothing".into());
        }
        self.then(&["wait 3000".into(), self.shot(&format!("{part}-4-after"))])?;
        self.say("stopped from the launcher");
        Ok(())
    }

    fn close(&self) -> Result<()> {
        let mut first = self.start("close")?;
        let game = self.game();
        self.then(&["quit".into()])
            .or_else(|e| match first.0.try_wait() {
                Ok(Some(_)) => Ok(()), // gone before the script was seen empty
                _ => Err(e),
            })?;
        first.exits_within(60)?;
        sleep(Duration::from_secs(5));
        if game.is_none() || self.game() != game {
            return Err("the game went with the launcher".into());
        }
        self.say("the game plays on without the launcher");
        let _second = self.open("close-2.txt", &["wait 1500".into()])?;
        self.stop("close")
    }
}

/// Every running program this user can see, with its file.
fn running() -> Vec<(u32, String)> {
    #[cfg(target_os = "linux")]
    {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let pid = e.file_name().to_str()?.parse().ok()?;
                let file = fs::read_link(e.path().join("exe")).ok()?;
                Some((pid, file.to_string_lossy().into_owned()))
            })
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut c = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args([
                "-NoProfile",
                "-Command",
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; \
                 Get-Process ACIT -ErrorAction SilentlyContinue | % { \"$($_.Id) $($_.Path)\" }; exit 0",
            ]);
            c
        } else {
            let mut c = Command::new("ps");
            // Without it, ps spells out the bytes of an é.
            c.args(["-axo", "pid=,comm="]).env("LC_ALL", "en_US.UTF-8");
            c
        };
        programs(&output(&mut c).unwrap_or_default())
    }
}

/// Lines of a process id and a file.
#[cfg(any(test, not(target_os = "linux")))]
fn programs(text: &str) -> Vec<(u32, String)> {
    text.lines()
        .filter_map(|l| {
            let (pid, file) = l.trim().split_once(' ')?;
            Some((pid.parse().ok()?, file.trim().to_string()))
        })
        .collect()
}

/// The work folder, made here or left by an earlier run: `setup` empties it.
fn own(work: &Path) -> Result<PathBuf> {
    let mark = work.join(".play-release");
    if work.is_dir() && !mark.exists() && fs::read_dir(work).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!(
            "{} has something else in it: name another --work",
            work.display()
        ));
    }
    fs::create_dir_all(work.join("shots")).map_err(|e| format!("{}: {e}", work.display()))?;
    fs::write(&mark, "").map_err(|e| e.to_string())?;
    let real = work.canonicalize().map_err(|e| e.to_string())?;
    // Windows' own form of a full path, which few programs take.
    let text = real.to_string_lossy();
    Ok(text
        .strip_prefix(r"\\?\")
        .map_or_else(|| real.clone(), PathBuf::from))
}

fn go() -> Result<()> {
    let home = env::home_dir().ok_or("no home folder")?;
    let o = parse(env::args().skip(1), &home)?;
    let archive = o
        .archive
        .canonicalize()
        .map_err(|e| format!("{}: {e}", o.archive.display()))?;
    let inputs = o
        .inputs
        .canonicalize()
        .map_err(|e| format!("{}: {e}", o.inputs.display()))?;
    let work = own(&o.work)?;
    let p = Player {
        root: work.join(FOLDER).join(folder(&archive)?),
        home: work.join("home"),
        shots: work.join("shots"),
        script: work.join("script.txt"),
        pad: work.join("pad.txt"),
        inputs,
        start: Instant::now(),
    };
    for part in &o.only {
        let r = match part.as_str() {
            "setup" => p.setup(&archive),
            "build" => p.build(),
            "play" => p.play(),
            _ => p.close(),
        };
        if let Err(e) = r {
            p.kill_game();
            let log = p.log();
            let lines: Vec<&str> = log.lines().collect();
            return Err(format!(
                "{part}: {e}\nThe pictures and logs are in {}. The game's log ends:\n{}\n\
                 Once it is right, this part alone: --only {part}",
                p.shots.display(),
                lines[lines.len().saturating_sub(5)..].join("\n")
            ));
        }
    }
    println!("passed: {}", o.only.join(", "));
    Ok(())
}

fn main() -> ExitCode {
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("play-release: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_run_in_a_players_order() {
        let p = |a: &[&str]| parse(a.iter().map(ToString::to_string), Path::new("/h"));
        assert_eq!(p(&["a.zip"]).unwrap().only, PARTS);
        assert_eq!(
            p(&["a.zip", "--only", "close,build"]).unwrap().only,
            ["build", "close"]
        );
        for bad in [
            &[][..],
            &["a.zip", "--only", "win"],
            &["a", "b"],
            &["a", "--work"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_folder_is_the_archives() {
        assert_eq!(
            folder(Path::new("/x/Aphelion-1.1.0-linux.tar.gz")).unwrap(),
            "Aphelion-1.1.0-linux"
        );
        assert_eq!(
            folder(Path::new("Aphelion-1.1.0-macos.zip")).unwrap(),
            "Aphelion-1.1.0-macos"
        );
        assert!(folder(Path::new("Aphelion-1.1.0-android.apk")).is_err());
    }

    /// The title screen starts the keyboard too, so only one after the level's name counts.
    #[test]
    fn the_level_is_ready_only_after_it_loaded() {
        assert!(!in_level("[cellKb] Init\nopen levels/zolar_forest/a\n"));
        assert!(in_level(
            "[cellKb] Init\nopen levels/zolar_forest/a\n[cellKb] Init\n"
        ));
        assert!(!in_level("[cellKb] Init\n"));
    }

    #[test]
    fn the_last_line_says_whether_a_film_plays() {
        assert!(film("[photo] movie: false\n[photo] movie: true\nother\n"));
        assert!(!film("[photo] movie: true\n[photo] movie: false\n"));
        assert!(!film(""));
    }

    #[test]
    fn a_program_keeps_the_spaces_of_its_path() {
        assert_eq!(
            programs("  12 /a/R&C (été) 100%/ACIT\nbad\n 7 C:\\x y\\ACIT.exe\n"),
            [
                (12, "/a/R&C (été) 100%/ACIT".into()),
                (7, "C:\\x y\\ACIT.exe".into())
            ]
        );
    }

    /// What the test below runs.
    #[test]
    #[ignore = "only waits"]
    fn runs_a_while() {
        sleep(Duration::from_secs(30));
    }

    #[test]
    #[cfg(unix)]
    fn a_program_in_an_accented_folder_is_seen() {
        let d = env::temp_dir().join(format!("play-release-été-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        let d = d.canonicalize().unwrap();
        let file = d.join("ACIT");
        // This program, as macOS kills a copy of one of its own.
        fs::copy(env::current_exe().unwrap(), &file).unwrap();
        let mut child = Launcher(
            Command::new(&file)
                .args(["--ignored", "runs_a_while"])
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let pid = child.0.id();
        // A new process has its parent's file until it runs its own.
        let seen = (0..50).any(|_| {
            sleep(Duration::from_millis(100));
            running()
                .iter()
                .any(|(p, f)| *p == pid && Path::new(f) == file)
        });
        let ran = child.0.try_wait().unwrap().is_none();
        drop(child);
        fs::remove_dir_all(&d).unwrap();
        assert!(ran && seen);
    }

    #[test]
    fn a_folder_with_something_else_in_it_is_left_alone() {
        let d = env::temp_dir().join(format!("play-release-test-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        assert!(own(&d).is_ok(), "an empty one is taken");
        assert!(own(&d).is_ok(), "and taken again");
        fs::remove_file(d.join(".play-release")).unwrap();
        assert!(own(&d).is_err());
        fs::remove_dir_all(&d).unwrap();
    }
}
