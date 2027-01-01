//! What set up still needs, worked out from the files every time it is asked: each step is
//! done, missing or wrong, and the first that isn't done is the one the player does next.

use crate::profile::{ACIT, GameProfile};
use crate::store::{Store, read_bytes, read_sfo, sfo_get};
use crate::util::{format_size, name_of};
use aphelion_files::disc_key;
use aphelion_files::level_check::level_file;
use std::path::{Path, PathBuf};

/// A Crack in Time's disc: the one with an update.
pub const DISC: &str = aphelion_games::ACIT.title_id();

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Game,
    Update,
    Program,
    Library,
    /// Another game's own program, opened.
    DiscProgram,
    /// Update 1.20 and the two after it as one: what "Get the files" gets.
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
        let mut steps = vec![(Step::Game, game(s))];
        // Only what this game needs.
        if s.prof.game.update.is_some() {
            steps.push((Step::Update, update(s)));
            steps.push((Step::Program, program(s)));
        }
        if s.prof.game.update.is_none() {
            steps.push((Step::DiscProgram, disc_program(s)));
        }
        if s.prof.game.system_library {
            steps.push((Step::Library, library(&s.libsre())));
        }
        let built = s.current_build().version != 0;
        let makes = crate::build_step::makes(s.prof);
        // Only a build needs them: a game already built plays without.
        if !built && makes && !crate::sys::system_tools() {
            steps.push((Step::SystemTools, State::Missing));
        }
        steps.push((
            Step::Build,
            if built {
                State::Done("Ready to play".into())
            } else if makes {
                State::Missing
            } else {
                State::Wrong(cannot_build(s.prof))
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

/// Why this Aphelion doesn't build `p`.
pub fn cannot_build(p: &GameProfile) -> String {
    crate::build_step::cannot_make(p)
}

/// Why `folder` (it holds `PS3_GAME`) isn't `game`; `None` when it is.
pub fn game_problem(folder: &Path, game: &'static GameProfile) -> Option<String> {
    let sfo = read_sfo(&folder.join("PS3_GAME").join("PARAM.SFO"));
    let id = sfo_get(&sfo, "TITLE_ID");
    if !game.supported(&id) {
        return Some(other_game(&[game], &id, &sfo_get(&sfo, "TITLE")));
    }
    let levels = game.game.levels;
    let missing = levels
        .iter()
        .filter(|l| !level_file(folder, l.name).is_file())
        .count();
    (missing > 0).then(|| {
        format!(
            "This copy isn't whole: {missing} of the game's {} levels aren't in it. Dump the disc again, or choose another copy.",
            levels.len()
        )
    })
}

/// The discs `games` need, as a sentence.
fn needs(games: &[&'static GameProfile]) -> String {
    match games {
        [one] => format!(
            "Aphelion 1.0 plays the {} ({}).",
            one.disc_name(),
            one.disc_list()
        ),
        more => {
            let list: Vec<_> = more
                .iter()
                .map(|p| format!("{} ({}, {})", p.name, p.disc_name(), p.disc_list()))
                .collect();
            let (end, rest) = list.split_last().map_or(("", &[][..]), |(e, r)| (e, r));
            format!("Aphelion plays {} and {end}.", rest.join(", "))
        }
    }
}

/// A disc or folder that isn't one of `games`' own.
pub fn other_game(games: &[&'static GameProfile], id: &str, title: &str) -> String {
    let needs = needs(games);
    match id {
        "" => format!("This isn't a PS3 game Aphelion can read. {needs}"),
        "BCES00511" => format!("This is the European disc (BCES00511). {needs}"),
        _ if title.is_empty() => format!("This is another game ({id}). {needs}"),
        _ => format!("This is {title} ({id}). {needs}"),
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
    game_problem(&g.root, s.prof).map_or_else(
        || {
            let disc = s.prof.disc_name();
            State::Done(if g.picked {
                format!("{disc}, in the folder {}", name_of(&g.root))
            } else {
                format!("{disc}, copied into Aphelion")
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

fn disc_program(s: &Store) -> State {
    if s.disc_program_ok() {
        State::Done("EBOOT.elf, checked".into())
    } else if s.disc_elf().exists() {
        State::Wrong(format!(
            "The EBOOT.elf here isn't the one of {}'s {}, or it is still locked.",
            s.prof.name,
            s.prof.disc_name()
        ))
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
    /// The game in it.
    pub folder_game: Option<&'static GameProfile>,
    /// A disc image or a zipped disc.
    pub game_file: Option<PathBuf>,
    /// The game in that, where its disc number can be read and there is more than one game.
    pub file_game: Option<&'static GameProfile>,
    /// Files holding a disc's key. Which disc's, only the disc tells.
    pub keys: Vec<PathBuf>,
    /// Update 1.20's installed folder.
    pub update: Option<PathBuf>,
    pub update_zip: Option<PathBuf>,
    pub program: Option<PathBuf>,
    /// Another game's own program, opened, and which game's.
    pub disc_program: Option<(PathBuf, &'static GameProfile)>,
    pub library: Option<PathBuf>,
    /// Update 1.20 as Sony sends it, or what looks like it.
    pub package: Option<PathBuf>,
    /// The PS3 system software, `PS3UPDAT.PUP`, or the locked library out of it.
    pub system: Option<PathBuf>,
    /// Other games that were there too: one is added at a time.
    pub also: Vec<&'static GameProfile>,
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
            && self.disc_program.is_none()
            && self.library.is_none()
            && self.package.is_none()
            && self.system.is_none()
            && self.keys.is_empty()
    }

    /// Which game these files are for; `None` when they don't say.
    pub fn game(&self) -> Option<&'static GameProfile> {
        if self.game_folder.is_some() {
            self.folder_game
        } else if self.game_file.is_some() {
            self.file_game
        } else if let Some((_, game)) = self.disc_program {
            Some(game)
        } else {
            self.for_acit().then_some(&ACIT)
        }
    }

    /// Something only A Crack in Time uses.
    const fn for_acit(&self) -> bool {
        self.update.is_some()
            || self.update_zip.is_some()
            || self.program.is_some()
            || self.library.is_some()
            || self.package.is_some()
            || self.system.is_some()
    }

    /// Leaves the files that are only another game's out when these are put in for `game`.
    pub fn keep_for(&mut self, game: &'static GameProfile) {
        if let Some((_, other)) = self.disc_program.take_if(|(_, g)| *g != game) {
            self.not_these(other);
        }
        if game.is_acit() || !self.for_acit() {
            return;
        }
        self.update = None;
        self.update_zip = None;
        self.program = None;
        self.library = None;
        self.package = None;
        self.system = None;
        self.not_these(&ACIT);
    }

    fn not_these(&mut self, game: &GameProfile) {
        self.note(
            Step::Game,
            format!(
                "There were files for {} too. Add those on their own.",
                game.name
            ),
        );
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
            Step::DiscProgram => self.disc_program.is_some(),
            Step::Files | Step::SystemTools | Step::Build => false,
        }
    }
}

/// How deep to look, and at how much: a whole RPCS3 folder is fine, a whole drive isn't.
const DEPTH: u32 = 7;
const ENTRIES: u32 = 60_000;

/// Recognises every file and folder in `picked`, by what it holds rather than its name.
/// `games`: the ones offered, the one on screen first.
pub fn sort(picked: &[PathBuf], games: &[&'static GameProfile], stop: &dyn Fn() -> bool) -> Found {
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
        visit(above.unwrap_or(p), 0, &mut left, &mut f, games, stop);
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

/// A folder holding `PS3_GAME`: the game its disc number names, or what is wrong with it.
fn game_folder(p: &Path, f: &mut Found, games: &[&'static GameProfile]) {
    let sfo = read_sfo(&p.join("PS3_GAME").join("PARAM.SFO"));
    let id = sfo_get(&sfo, "TITLE_ID");
    let Some(game) = games.iter().find(|g| g.supported(&id)) else {
        f.note(Step::Game, other_game(games, &id, &sfo_get(&sfo, "TITLE")));
        return;
    };
    if let Some(why) = game_problem(p, game) {
        f.note(Step::Game, why);
    } else if f.game_folder.is_none() {
        f.game_folder = Some(p.to_path_buf());
        f.folder_game = Some(game);
    } else if f.folder_game != Some(game) {
        // `note` is dropped once a game is found, and this one is worth saying.
        f.also.push(game);
    }
}

fn visit(
    p: &Path,
    depth: u32,
    left: &mut u32,
    f: &mut Found,
    games: &[&'static GameProfile],
    stop: &dyn Fn() -> bool,
) {
    if *left == 0 || stop() {
        return;
    }
    *left -= 1;
    if !p.is_dir() {
        file(p, f, games);
        return;
    }
    if p.join("PS3_GAME").is_dir() {
        game_folder(p, f, games);
        return;
    }
    if is_update(p) {
        f.update.get_or_insert_with(|| p.to_path_buf());
        // RPCS3 writes EBOOT.elf beside EBOOT.BIN.
        for d in [p.to_path_buf(), p.join("USRDIR")] {
            for name in ["EBOOT.elf", "EBOOT.ELF"] {
                if d.join(name).is_file() {
                    file(&d.join(name), f, games);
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
        visit(&q, depth + 1, left, f, games, stop);
    }
}

/// The disc number and title in a disc image or a zipped disc, where they can be read.
fn disc_in(p: &Path) -> Option<(String, String)> {
    let f = std::fs::File::open(p).ok()?;
    let sfo = if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        let mut out = Vec::new();
        let mut z = aphelion_files::zip::GameZip::open(f).ok()?;
        z.copy_file("PS3_GAME/PARAM.SFO", &mut out).ok()?;
        out
    } else {
        let img = aphelion_files::iso::IsoImage::open(f).ok()?;
        img.read(img.find("PS3_GAME/PARAM.SFO")?, 1 << 20).ok()?
    };
    let info = sfo
        .starts_with(b"\0PSF")
        .then(|| crate::store::parse_sfo(&sfo))?;
    Some((sfo_get(&info, "TITLE_ID"), sfo_get(&info, "TITLE")))
}

/// A disc image or a zipped disc. With one game its import says what is wrong with it; with
/// more, its disc number says which game it is for.
fn game_file(p: &Path, f: &mut Found, games: &[&'static GameProfile]) {
    let disc = (games.len() > 1).then(|| disc_in(p)).flatten();
    let game = disc
        .as_ref()
        .and_then(|(id, _)| games.iter().copied().find(|g| g.supported(id)));
    if let (Some((id, title)), None) = (&disc, game) {
        f.note(Step::Game, other_game(games, id, title));
    } else if f.game_file.is_none() {
        f.game_file = Some(p.to_path_buf());
        f.file_game = game;
    } else if let Some(game) = game.filter(|g| f.file_game != Some(*g)) {
        f.also.push(game);
    }
}

fn file(p: &Path, f: &mut Found, games: &[&'static GameProfile]) {
    let name = name_of(p);
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    let sce = || read_bytes(p, 4).as_slice() == b"SCE\0";
    match ext {
        "iso" => game_file(p, f, games),
        "dkey" | "key" | "txt" if !disc_key::read(p).is_empty() => f.keys.push(p.to_path_buf()),
        "dkey" => f.note(
            Step::Game,
            format!("{name} can't be read as a disc key. A key is 32 letters and digits, 0 to 9 and A to F."),
        ),
        "zip" => zip(p, f, games),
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
            Some(_) => match crate::store::program_game(p).filter(|g| games.contains(g)) {
                Some(game) => {
                    f.disc_program.get_or_insert_with(|| (p.to_path_buf(), game));
                }
                None => f.note(Step::Program, format!(
                    "{name} is the disc's own program (version 1.00). Aphelion needs update 1.20's."
                )),
            },
            None if sce() => locked(&name, f, games),
            None => {}
        },
        "bin" if lower == "eboot.bin" && sce() => locked(&name, f, games),
        _ => {}
    }
}

/// A locked program on its own. It doesn't say whose it is: taken for the game on screen's.
fn locked(name: &str, f: &mut Found, games: &[&'static GameProfile]) {
    if games.first().is_some_and(|g| g.game.update.is_none()) {
        f.note(
            Step::DiscProgram,
            format!("{name} is still locked. Aphelion opens the one that is with the game: add the whole disc. Or add it opened, as EBOOT.elf."),
        );
    } else {
        f.note(
            Step::Program,
            format!(
                "{name} is locked, and on its own it doesn't say which version it is. Add the update's .pkg instead, or the whole BCUS98124 folder: Aphelion opens either."
            ),
        );
    }
}

fn zip(p: &Path, f: &mut Found, games: &[&'static GameProfile]) {
    use aphelion_files::zip::{GameZip, Layout};
    let Ok(z) = std::fs::File::open(p) else {
        return;
    };
    match GameZip::open(z).map(|z| z.layout()) {
        Ok(Layout::Disc) => game_file(p, f, games),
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

    const ONE: &[&GameProfile] = &[&ACIT];

    /// A disc folder with every level's archive (empty).
    pub fn disc(at: &Path, id: &str) {
        disc_of(at, id, &ACIT);
    }

    /// Another game's, with its levels.
    pub fn disc_of(at: &Path, id: &str, game: &GameProfile) {
        write(
            &at.join("PS3_GAME/PARAM.SFO"),
            &sfo(&[("APP_VER", "01.00"), ("TITLE_ID", id)]),
        );
        for l in game.game.levels {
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
        let f = sort(std::slice::from_ref(&t), ONE, &|| false);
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
        assert!(sort(&[usrdir], ONE, &|| false).game_folder.is_some());
        let usrdir = t.join("rpcs3/dev_hdd0/game/BCUS98124/USRDIR");
        assert!(sort(&[usrdir], ONE, &|| false).update.is_some());
        assert!(sort(&[t.join("notes.txt")], ONE, &|| false).is_empty());
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn says_what_is_wrong_with_a_near_miss() {
        let t = tmp("near");
        disc(&t.join("eu"), "BCES00511");
        let f = sort(&[t.join("eu")], ONE, &|| false);
        assert!(f.is_empty() && f.notes[0].1.contains("European disc"));
        disc(&t.join("cut"), DISC);
        fs::remove_dir_all(t.join("cut/PS3_GAME/USRDIR/packed/levels/axiom_city")).unwrap();
        let f = sort(&[t.join("cut")], ONE, &|| false);
        assert!(f.is_empty() && f.notes[0].1.contains("1 of the game's 22 levels"));
        write(&t.join("EBOOT.BIN"), b"SCE\0");
        let f = sort(&[t.join("EBOOT.BIN")], ONE, &|| false);
        assert!(f.notes[0].1.contains("Add the update's .pkg instead"));
        write(&t.join("html.pkg"), b"<html>");
        let f = sort(&[t.join("html.pkg")], ONE, &|| false);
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
            ONE,
            &|| false,
        );
        assert_eq!((f.package, f.system), (Some(t.join("UP9000.pkg")), None));
        assert!(f.notes.len() == 1 && f.notes[0].1.contains("another version"));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn the_disc_number_says_which_game_it_is() {
        use crate::profile::{ALL, NEXUS, TOD};
        let t = tmp("which");
        disc_of(&t.join("nexus"), "BCUS99245", &NEXUS);
        let go = |p: &str, games: &[&'static GameProfile]| sort(&[t.join(p)], games, &|| false);
        assert_eq!(go("nexus", &ALL).game(), Some(&NEXUS));
        // With one game offered, any other is refused by name, as it always was.
        let f = go("nexus", ONE);
        assert!(f.is_empty() && f.notes[0].1.contains("another game (BCUS99245)"));
        assert!(
            f.notes[0]
                .1
                .ends_with("Aphelion 1.0 plays the USA disc (BCUS98124).")
        );
        disc(&t.join("eu"), "BCES00511");
        let f = go("eu", &ALL);
        assert!(
            f.is_empty()
                && f.notes[0]
                    .1
                    .contains("Quest for Booty (European disc, BCES00301)")
        );
        // An image says it too, without its key.
        crate::store::tests::locked_iso(&t.join("tod.iso"), "BCUS98127");
        let f = go("tod.iso", &ALL);
        assert_eq!(
            (f.game(), f.game_file),
            (Some(&TOD), Some(t.join("tod.iso")))
        );
        // The update is A Crack in Time's, whichever game is on screen. Beside another game's
        // disc it isn't put in, and that is said.
        update_folder(&t.join("update"));
        assert_eq!(go("update", &[&NEXUS, &ACIT]).game(), Some(&ACIT));
        let mut f = sort(&[t.join("nexus"), t.join("update")], &ALL, &|| false);
        assert_eq!(f.game(), Some(&NEXUS));
        f.keep_for(&NEXUS);
        assert!(f.update.is_none() && f.notes[0].1.contains("files for A Crack in Time"));
        // Two games at once: the first, and the other is named.
        disc(&t.join("acit"), DISC);
        let f = sort(&[t.join("nexus"), t.join("acit")], &ALL, &|| false);
        assert_eq!((f.game(), f.also), (Some(&NEXUS), vec![&ACIT]));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn another_game_needs_only_its_disc() {
        use crate::profile::NEXUS;
        let t = tmp("two-steps");
        let mut s = Store::new(t.join("Aphelion/nexus"), &NEXUS);
        assert_eq!(Setup::read(&s).count(), (0, 3));
        disc_of(&t.join("dump"), "BCUS99245", &NEXUS);
        s.use_game_in_place(&t.join("dump")).unwrap();
        // Its program is asked for until it is there, opened, and stays listed then.
        assert_eq!(Setup::read(&s).count(), (1, 3));
        let program = |s: &Store| Setup::read(s).state(Step::DiscProgram).cloned();
        assert_eq!(program(&s), Some(State::Missing));
        assert_eq!(Setup::read(&s).next(), Some(Step::DiscProgram));
        let elf = t.join("dump/PS3_GAME/USRDIR/EBOOT.elf");
        write(&elf, b"\x7fELF another");
        assert!(matches!(program(&s), Some(State::Wrong(_))));
        write(&elf, crate::profile::NEXUS_ELF);
        let set = Setup::read(&s);
        assert_eq!(set.count(), (2, 3));
        assert_eq!(set.next(), Some(Step::Build));
        assert_eq!(
            set.state(Step::Build),
            Some(&State::Wrong(cannot_build(&NEXUS)))
        );
        // A kit that makes it.
        crate::build_step::tests::kit_makes(&["acit", "nexus"]);
        let set = Setup::read(&s);
        assert_eq!(set.state(Step::Build), Some(&State::Missing));
        if crate::sys::system_tools() {
            assert!(set.can_build());
        }
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn an_opened_program_says_whose_it_is() {
        use crate::profile::{ALL, NEXUS, NEXUS_ELF};
        let t = tmp("program");
        let elf = t.join("EBOOT.elf");
        write(&elf, NEXUS_ELF);
        let go =
            |games: &[&'static GameProfile]| sort(std::slice::from_ref(&elf), games, &|| false);
        let mut f = go(&ALL);
        assert_eq!(f.game(), Some(&NEXUS));
        f.keep_for(&NEXUS);
        assert!(f.disc_program.is_some() && f.notes.is_empty());
        f.keep_for(&ACIT);
        assert!(f.is_empty() && f.notes[0].1.contains("files for Into the Nexus"));
        // Not offered: as before.
        assert!(go(ONE).notes[0].1.contains("needs update 1.20's"));
        // Locked, it says what to do for the game on screen.
        let bin = t.join("EBOOT.BIN");
        write(&bin, b"SCE\0");
        let f = sort(&[bin], &[&NEXUS, &ACIT], &|| false);
        assert!(f.notes[0].1.contains("still locked"));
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
