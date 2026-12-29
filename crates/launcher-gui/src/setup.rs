//! What set up still needs, worked out from the files every time it is asked: each step is
//! done, missing or wrong, and the first that isn't done is the one the player does next.

use crate::store::{Store, read_bytes, read_sfo, sfo_get};
use crate::util::{format_size, name_of};
use aphelion_files::disc_key;
use aphelion_files::level_check::DISC_LEVELS;
use std::path::{Path, PathBuf};

/// The disc 1.0 plays.
pub const DISC: &str = "BCUS98124";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Game,
    Update,
    Program,
    Library,
    /// The three above as one: what "Get the files" gets.
    Files,
    /// What a build needs from the system, listed while missing. macOS: the compiler and the
    /// SDK, which come only from Apple. Linux: SDL2's development files.
    SystemTools,
    Build,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum State {
    /// What was found.
    Done(String),
    Missing,
    /// Being fetched beside the window.
    Running,
    /// What is wrong, in the player's words.
    Wrong(String),
}

#[derive(Debug)]
pub struct Setup {
    pub steps: Vec<(Step, State)>,
}

impl Setup {
    pub fn read(s: &Store) -> Self {
        let mut steps = vec![
            (Step::Game, game(s)),
            (Step::Update, update(s)),
            (Step::Program, program(s)),
            (Step::Library, library(&s.libsre())),
        ];
        let built = s.current_build().version != 0;
        // Only a build needs them: a game already built plays without.
        if !built && !crate::sys::system_tools() {
            steps.push((Step::SystemTools, State::Missing));
        }
        steps.push((
            Step::Build,
            if built {
                State::Done("Ready to play".into())
            } else {
                State::Missing
            },
        ));
        Self { steps }
    }

    /// Everything is done, the build too.
    pub fn ready(&self) -> bool {
        self.steps
            .iter()
            .all(|(_, st)| matches!(st, State::Done(_)))
    }

    /// What the player does next: nothing while the last files are on their way.
    pub fn next(&self) -> Option<Step> {
        let running = self.running();
        self.steps
            .iter()
            .find(|(s, st)| {
                let waits = *s == Step::Build && running;
                !waits && !matches!(st, State::Done(_) | State::Running)
            })
            .map(|(s, _)| *s)
    }

    pub fn running(&self) -> bool {
        self.steps.iter().any(|(_, st)| *st == State::Running)
    }

    pub fn state(&self, step: Step) -> Option<&State> {
        self.steps
            .iter()
            .find(|(s, _)| *s == step)
            .map(|(_, st)| st)
    }

    /// Steps done, and how many there are.
    pub fn count(&self) -> (usize, usize) {
        let done = |(_, st): &&(Step, State)| matches!(st, State::Done(_));
        (self.steps.iter().filter(done).count(), self.steps.len())
    }

    /// Everything the build needs is there.
    pub fn can_build(&self) -> bool {
        self.steps.iter().all(|(s, st)| {
            matches!(st, State::Done(_))
                || *s == Step::Build
                // A Linux system may keep SDL2 somewhere this doesn't look: the build itself
                // knows for sure.
                || (*s == Step::SystemTools && cfg!(target_os = "linux"))
        })
    }
}

/// Why `folder` (it holds `PS3_GAME`) isn't the game 1.0 plays; `None` when it is.
pub fn game_problem(folder: &Path) -> Option<String> {
    let ps3 = folder.join("PS3_GAME");
    let sfo = read_sfo(&ps3.join("PARAM.SFO"));
    let id = sfo_get(&sfo, "TITLE_ID");
    if id != DISC {
        return Some(other_game(&id, &sfo_get(&sfo, "TITLE")));
    }
    let levels = ps3.join("USRDIR").join("packed").join("levels");
    let missing = DISC_LEVELS
        .iter()
        .filter(|l| !levels.join(l.name).join("level_cached.psarc").is_file())
        .count();
    (missing > 0).then(|| {
        format!(
            "This copy isn't whole: {missing} of the game's {} levels aren't in it. Dump the disc again, or choose another copy.",
            DISC_LEVELS.len()
        )
    })
}

/// A disc or folder that isn't the USA one.
pub fn other_game(id: &str, title: &str) -> String {
    const NEEDS: &str = "Aphelion 1.0 plays the USA disc (BCUS98124).";
    match id {
        "" => format!("This isn't a PS3 game Aphelion can read. {NEEDS}"),
        "BCES00511" => format!("This is the European disc (BCES00511). {NEEDS}"),
        _ if title.is_empty() => format!("This is another game ({id}). {NEEDS}"),
        _ => format!("This is {title} ({id}). {NEEDS}"),
    }
}

fn game(s: &Store) -> State {
    let g = s.game();
    if !g.root.join("PS3_GAME").is_dir() {
        // A folder played where it was, and now moved, deleted or on a drive that isn't there.
        return if g.picked {
            State::Wrong(format!(
                "The game's folder isn't there any more: {}. Connect its drive, or choose it again.",
                crate::util::u8p(&g.root)
            ))
        } else {
            State::Missing
        };
    }
    game_problem(&g.root).map_or_else(
        || {
            State::Done(if g.picked {
                format!("USA disc, in the folder {}", name_of(&g.root))
            } else {
                "USA disc, copied into Aphelion".into()
            })
        },
        State::Wrong,
    )
}

fn update(s: &Store) -> State {
    if s.update_added() {
        State::Done("Added".into())
    } else {
        State::Missing
    }
}

fn program(s: &Store) -> State {
    if s.update_program_ok() {
        State::Done("EBOOT.elf, checked".into())
    } else if s.update_elf().exists() {
        State::Wrong("The EBOOT.elf here isn't update 1.20's, or it is damaged.".into())
    } else {
        State::Missing
    }
}

/// A decrypted PRX is an ELF64 big-endian module; a .sprx still starts with SCE.
pub fn is_library(p: &Path) -> bool {
    read_bytes(p, 6).as_slice() == b"\x7fELF\x02\x02"
}

fn library(p: &Path) -> State {
    if is_library(p) {
        State::Done("libsre.prx".into())
    } else if p.exists() {
        State::Wrong("The libsre.prx here can't be read.".into())
    } else {
        State::Missing
    }
}

// ---- space ------------------------------------------------------------------------------------

/// What a build writes at its largest: the tools, the converted code, the compiled parts and
/// the finished game. On a Mac that was 1 GB; the rest is for zig and its caches and for room to
/// spare.
pub const BUILD_SPACE: u64 = 6 << 30;

/// Too little room for `need` at `dir`, in the player's words; `None` when there is enough or
/// it can't be told.
pub fn no_room(dir: &Path, need: u64, what: &str) -> Option<String> {
    let free = crate::sys::free_space(dir);
    (free != 0 && free < need).then(|| {
        format!(
            "{what} needs {} free on this drive, and {} is free. Free {} more, then try again.",
            format_size(need),
            format_size(free),
            format_size(need - free)
        )
    })
}

// ---- sorting what the player adds ---------------------------------------------------------------

/// What a drop, or a picked folder or files, turned out to hold.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Found {
    /// A folder holding `PS3_GAME`.
    pub game_folder: Option<PathBuf>,
    /// A disc image or a zipped disc.
    pub game_file: Option<PathBuf>,
    /// Files holding a disc's key. Which disc's, only the disc tells.
    pub keys: Vec<PathBuf>,
    /// Update 1.20's installed folder.
    pub update: Option<PathBuf>,
    pub update_zip: Option<PathBuf>,
    pub program: Option<PathBuf>,
    pub library: Option<PathBuf>,
    /// Update 1.20 as Sony sends it, or what looks like it.
    pub package: Option<PathBuf>,
    /// The PS3 system software, `PS3UPDAT.PUP`, or the locked library out of it.
    pub system: Option<PathBuf>,
    /// Files that are nearly right, and what to do about each: only for what wasn't found.
    pub notes: Vec<(Step, String)>,
}

impl Found {
    pub const fn is_empty(&self) -> bool {
        self.game_folder.is_none()
            && self.game_file.is_none()
            && self.update.is_none()
            && self.update_zip.is_none()
            && self.program.is_none()
            && self.library.is_none()
            && self.package.is_none()
            && self.system.is_none()
            && self.keys.is_empty()
    }

    fn note(&mut self, step: Step, n: impl Into<String>) {
        let n = (step, n.into());
        if !self.notes.contains(&n) {
            self.notes.push(n);
        }
    }

    const fn has(&self, step: Step) -> bool {
        match step {
            Step::Game => self.game_folder.is_some() || self.game_file.is_some(),
            Step::Update => {
                self.update.is_some() || self.update_zip.is_some() || self.package.is_some()
            }
            // The package holds the program too.
            Step::Program => self.program.is_some() || self.package.is_some(),
            Step::Library => self.library.is_some() || self.system.is_some(),
            Step::Files | Step::SystemTools | Step::Build => false,
        }
    }
}

/// How deep to look, and at how much: a whole RPCS3 folder is fine, a whole drive isn't.
const DEPTH: u32 = 7;
const ENTRIES: u32 = 60_000;

/// Recognises every file and folder in `picked`, by what it holds rather than its name.
pub fn sort(picked: &[PathBuf], stop: &dyn Fn() -> bool) -> Found {
    let mut f = Found::default();
    let mut left = ENTRIES;
    for p in picked {
        // A folder inside the game or the update (USRDIR, PS3_GAME) stands for all of it.
        let above = [
            Some(p.as_path()),
            p.parent(),
            p.parent().and_then(Path::parent),
        ]
        .into_iter()
        .flatten()
        .find(|d| p.is_dir() && (d.join("PS3_GAME").is_dir() || is_update(d)));
        visit(above.unwrap_or(p), 0, &mut left, &mut f, stop);
    }
    // A wrong EBOOT.elf doesn't matter once the right one turned up.
    let notes = std::mem::take(&mut f.notes);
    f.notes = notes.into_iter().filter(|(s, _)| !f.has(*s)).collect();
    f
}

fn is_update(d: &Path) -> bool {
    let sfo = read_sfo(&d.join("PARAM.SFO"));
    sfo_get(&sfo, "TITLE_ID") == DISC
        && sfo_get(&sfo, "APP_VER") == "01.20"
        && d.join("USRDIR").is_dir()
}

fn visit(p: &Path, depth: u32, left: &mut u32, f: &mut Found, stop: &dyn Fn() -> bool) {
    if *left == 0 || stop() {
        return;
    }
    *left -= 1;
    if !p.is_dir() {
        file(p, f);
        return;
    }
    if p.join("PS3_GAME").is_dir() {
        match game_problem(p) {
            None => {
                f.game_folder.get_or_insert_with(|| p.to_path_buf());
            }
            Some(why) => f.note(Step::Game, why),
        }
        return;
    }
    if is_update(p) {
        f.update.get_or_insert_with(|| p.to_path_buf());
        // RPCS3 writes EBOOT.elf beside EBOOT.BIN.
        for d in [p.to_path_buf(), p.join("USRDIR")] {
            for name in ["EBOOT.elf", "EBOOT.ELF"] {
                if d.join(name).is_file() {
                    file(&d.join(name), f);
                }
            }
        }
        return;
    }
    if depth >= DEPTH {
        return;
    }
    let mut inside: Vec<PathBuf> = std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| !name_of(p).starts_with('.'))
        .collect();
    inside.sort();
    for q in inside {
        visit(&q, depth + 1, left, f, stop);
    }
}

fn file(p: &Path, f: &mut Found) {
    let name = name_of(p);
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    let sce = || read_bytes(p, 4).as_slice() == b"SCE\0";
    match ext {
        "iso" => {
            f.game_file.get_or_insert_with(|| p.to_path_buf());
        }
        "dkey" | "key" | "txt" if !disc_key::read(p).is_empty() => f.keys.push(p.to_path_buf()),
        "dkey" => f.note(
            Step::Game,
            format!("{name} can't be read as a disc key. A key is 32 letters and digits, 0 to 9 and A to F."),
        ),
        "zip" => zip(p, f),
        "pup" if read_bytes(p, 5).as_slice() == b"SCEUF" => {
            f.system.get_or_insert_with(|| p.to_path_buf());
        }
        "pkg" if read_bytes(p, 4).as_slice() == game_prep::download::PKG_MAGIC => {
            // Of several, the one with the right size.
            let size = |p: &Path| std::fs::metadata(p).map_or(0, |m| m.len());
            if f.package.is_none() || size(p) == game_prep::download::UPDATE_120.size {
                f.package = Some(p.to_path_buf());
            }
        }
        "pkg" => f.note(Step::Update, game_prep::words::another_package(&name)),
        _ if lower == "libsre.prx" && is_library(p) => {
            f.library.get_or_insert_with(|| p.to_path_buf());
        }
        "prx" | "sprx" if lower.starts_with("libsre.") && sce() => {
            // RPCS3's folder has a newer one: it must not take the place of the disc's.
            if game_prep::is(p, game_prep::expected::LIBRARY_LOCKED) {
                f.system.get_or_insert_with(|| p.to_path_buf());
            } else {
                f.note(Step::Library, format!(
                    "{name} is from another version of the PS3's system software. Aphelion needs the one on the game's disc, 3.01: add PS3UPDAT.PUP from the disc's PS3_UPDATE folder."
                ));
            }
        }
        "elf" => match crate::store::program_version(p) {
            Some(120) => {
                f.program.get_or_insert_with(|| p.to_path_buf());
            }
            Some(_) => f.note(Step::Program, format!(
                "{name} is the disc's own program (version 1.00). Aphelion needs update 1.20's."
            )),
            None if sce() => f.note(Step::Program, encrypted(&name)),
            None => {}
        },
        "bin" if lower == "eboot.bin" && sce() => f.note(Step::Program, encrypted(&name)),
        _ => {}
    }
}

fn encrypted(name: &str) -> String {
    format!(
        "{name} is locked, and on its own it doesn't say which version it is. Add the update's .pkg instead, or the whole BCUS98124 folder: Aphelion opens either."
    )
}

fn zip(p: &Path, f: &mut Found) {
    use aphelion_files::zip::{GameZip, Layout};
    let Ok(z) = std::fs::File::open(p) else {
        return;
    };
    match GameZip::open(z).map(|z| z.layout()) {
        Ok(Layout::Disc) => {
            f.game_file.get_or_insert_with(|| p.to_path_buf());
        }
        Ok(Layout::Update) => {
            f.update_zip.get_or_insert_with(|| p.to_path_buf());
        }
        Err(_) if !disc_key::read(p).is_empty() => f.keys.push(p.to_path_buf()),
        Err(_) if aphelion_files::zip::holds_image(p) => f.note(
            Step::Game,
            format!(
                "{} has a disc image in it. Unpack it first, then add the .iso.",
                name_of(p)
            ),
        ),
        Err(_) => f.note(
            Step::Game,
            format!("{} has no game or update in it.", name_of(p)),
        ),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::store::tests::sfo;
    use std::fs;

    fn write(p: &Path, data: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }

    /// A disc folder with every level's archive (empty).
    pub fn disc(at: &Path, id: &str) {
        write(
            &at.join("PS3_GAME/PARAM.SFO"),
            &sfo(&[("APP_VER", "01.00"), ("TITLE_ID", id)]),
        );
        for l in DISC_LEVELS {
            write(
                &at.join("PS3_GAME/USRDIR/packed/levels")
                    .join(l.name)
                    .join("level_cached.psarc"),
                b"PSAR",
            );
        }
    }

    fn update_folder(at: &Path) {
        write(
            &at.join("PARAM.SFO"),
            &sfo(&[("APP_VER", "01.20"), ("TITLE_ID", DISC)]),
        );
        write(&at.join("USRDIR/EBOOT.BIN"), b"SCE\0rest");
    }

    fn tmp(name: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("aph-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        t
    }

    #[test]
    fn sorts_a_folder_of_everything() {
        let t = tmp("sort");
        disc(&t.join("Mes jeux/Crack [USA]"), DISC);
        update_folder(&t.join("rpcs3/dev_hdd0/game/BCUS98124"));
        write(
            &t.join("rpcs3/dev_flash/sys/external/libsre.sprx"),
            b"SCE\0",
        );
        write(&t.join("libsre.prx"), b"\x7fELF\x02\x02rest");
        write(&t.join("Crack.iso"), b"");
        write(&t.join("Crack.dkey"), "0f".repeat(16).as_bytes());
        write(&t.join("notes.txt"), b"hello");
        let f = sort(std::slice::from_ref(&t), &|| false);
        assert_eq!(f.game_folder, Some(t.join("Mes jeux/Crack [USA]")));
        assert_eq!(f.game_file, Some(t.join("Crack.iso")));
        assert_eq!(f.keys, [t.join("Crack.dkey")]);
        assert_eq!(f.update, Some(t.join("rpcs3/dev_hdd0/game/BCUS98124")));
        assert_eq!(f.library, Some(t.join("libsre.prx")));
        assert!(f.program.is_none());
        // libsre.sprx was there too, but so was the decrypted one; the program is missing.
        assert!(f.notes.is_empty(), "{:?}", f.notes);
        // A folder inside the game means the game; so does one inside the update.
        let usrdir = t.join("Mes jeux/Crack [USA]/PS3_GAME/USRDIR");
        assert!(sort(&[usrdir], &|| false).game_folder.is_some());
        let usrdir = t.join("rpcs3/dev_hdd0/game/BCUS98124/USRDIR");
        assert!(sort(&[usrdir], &|| false).update.is_some());
        assert!(sort(&[t.join("notes.txt")], &|| false).is_empty());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn says_what_is_wrong_with_a_near_miss() {
        let t = tmp("near");
        disc(&t.join("eu"), "BCES00511");
        let f = sort(&[t.join("eu")], &|| false);
        assert!(f.is_empty() && f.notes[0].1.contains("European disc"));
        disc(&t.join("cut"), DISC);
        fs::remove_dir_all(t.join("cut/PS3_GAME/USRDIR/packed/levels/axiom_city")).unwrap();
        let f = sort(&[t.join("cut")], &|| false);
        assert!(f.is_empty() && f.notes[0].1.contains("1 of the game's 22 levels"));
        write(&t.join("EBOOT.BIN"), b"SCE\0");
        let f = sort(&[t.join("EBOOT.BIN")], &|| false);
        assert!(f.notes[0].1.contains("Add the update's .pkg instead"));
        write(&t.join("html.pkg"), b"<html>");
        let f = sort(&[t.join("html.pkg")], &|| false);
        assert!(f.is_empty() && f.notes[0].1.contains("html.pkg isn't update 1.20"));
        // Beside the package, the locked program is no problem; RPCS3's newer library isn't the disc's.
        write(&t.join("UP9000.pkg"), b"\x7fPKG");
        write(&t.join("libsre.sprx"), b"SCE\0newer");
        let f = sort(
            &[
                t.join("EBOOT.BIN"),
                t.join("UP9000.pkg"),
                t.join("libsre.sprx"),
            ],
            &|| false,
        );
        assert_eq!((f.package, f.system), (Some(t.join("UP9000.pkg")), None));
        assert!(f.notes.len() == 1 && f.notes[0].1.contains("another version"));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn steps_follow_the_files() {
        let t = tmp("steps");
        let mut s = Store::new(t.join("Aphelion"), &crate::profile::ACIT);
        assert_eq!(Setup::read(&s).next(), Some(Step::Game));
        disc(&t.join("dump"), DISC);
        s.use_game_in_place(&t.join("dump")).unwrap();
        assert_eq!(Setup::read(&s).next(), Some(Step::Update));
        write(&s.libsre(), b"SCE\0");
        update_folder(&s.update_dir());
        let set = Setup::read(&s);
        assert_eq!(set.next(), Some(Step::Program));
        assert!(matches!(set.state(Step::Library), Some(State::Wrong(_))));
        assert!(!set.can_build());
        write(&s.update_elf(), b"\x7fELF not it");
        assert!(matches!(
            Setup::read(&s).state(Step::Program),
            Some(State::Wrong(_))
        ));
        // The folder went away: its step says so instead of asking for it as if it were new.
        fs::remove_dir_all(t.join("dump")).unwrap();
        assert!(matches!(
            Setup::read(&s).state(Step::Game),
            Some(State::Wrong(_))
        ));
        fs::remove_dir_all(&t).unwrap();
    }
}
