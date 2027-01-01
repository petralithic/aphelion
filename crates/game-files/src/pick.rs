//! What the player picked, whatever it is: a disc image with its key, a zip, a folder with some or
//! all of the game in it, the update's folder or its program. [`look`] says what is there and
//! [`bring`] puts it in the app's folders. The iPhone and iPad app calls it (`ios_game.rs`).

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use aphelion_games::ACIT;

use crate::disc_key::{self, DiscKey};
use crate::game_import::{self, OnStop, StageOptions};
use crate::iso::IsoImage;
use crate::level_check::Recorded;
use crate::zip::{GameZip, Layout};
use crate::{Error, Progress, Result, eboot, invalid, update};

/// How far below a picked folder it looks, and at how many entries at most.
const DEPTH: usize = 3;
const ENTRIES: usize = 20_000;
/// How many images, zips and folders it opens to find the one that is this game.
const TRIES: usize = 32;

/// The disc's game, in one of the forms players have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Game {
    Iso(PathBuf),
    Zip(PathBuf),
    /// The folder that holds `PARAM.SFO` and `USRDIR`, usually named `PS3_GAME`.
    Folder(PathBuf),
}

impl Game {
    /// The image, zip or folder itself.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Iso(path) | Self::Zip(path) | Self::Folder(path) => path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Zip(PathBuf),
    Folder(PathBuf),
}

/// How near what was found comes to being the game, best last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    /// Another game, or a damaged copy.
    Wrong,
    Unread,
    Locked,
    Right,
}

/// What a pick holds.
#[derive(Default, Debug)]
pub struct Found {
    /// The first that is A Crack in Time; without one, what came nearest, for [`cost`] to say why
    /// it won't do.
    pub game: Option<Game>,
    fit: Option<Fit>,
    tries: usize,
    pub update: Option<Update>,
    /// The update's decrypted program, outside an update's folder.
    pub program: Option<PathBuf>,
    /// A package as Sony sends the update (`.pkg`), when there is no other form of it. It is opened
    /// elsewhere (`crates/get-update`), which also says whether it is the right one.
    pub package: Option<PathBuf>,
    /// Files picked with the image that hold keys.
    keys: Vec<PathBuf>,
}

fn has_extension(path: &Path, want: &str) -> bool {
    path.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case(want))
}

fn hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// `global_uncached.psarc.001`: a piece of a split transfer, not a game file.
/// The size of update 1.20's package, to tell it from others in a folder.
const PACKAGE_SIZE: u64 = aphelion_games::ACIT_UPDATE.package_size;

fn is_package(path: &Path) -> bool {
    let mut start = [0; 4];
    File::open(path).is_ok_and(|mut f| f.read_exact(&mut start).is_ok()) && start == *b"\x7fPKG"
}

fn split_piece(name: &str) -> bool {
    name.rsplit_once(".psarc.")
        .is_some_and(|(_, n)| n.len() == 3 && n.bytes().all(|c| c.is_ascii_digit()))
}

/// EIO, ENXIO, ENODEV and ESTALE: what reading from a drive that was pulled out gives.
pub(crate) fn drive_is_gone(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 6 | 19 | 70))
}

fn list(dir: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(dir)?.map(|e| Ok(e?.path())).collect()
}

fn same(a: &Path, b: &Path) -> bool {
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

impl Found {
    fn whole(&self) -> bool {
        self.fit == Some(Fit::Right) && self.update.is_some()
    }

    /// Takes `game` when it comes nearer than the one found before.
    fn offer(&mut self, game: Game) {
        if self.fit == Some(Fit::Right) || self.tries == TRIES {
            return;
        }
        self.tries += 1;
        let fit = Some(match check(&game, &self.keys) {
            Ok(()) => Fit::Right,
            Err(Error::KeyRequired) => Fit::Locked,
            Err(Error::Io(_)) => Fit::Unread,
            Err(_) => Fit::Wrong,
        });
        if fit > self.fit {
            (self.game, self.fit) = (Some(game), fit);
        }
    }

    /// Takes `dir` when it is the game's folder or the update's; false when it has to be searched.
    fn take_folder(&mut self, dir: &Path) -> bool {
        if !dir.join("PARAM.SFO").is_file() || !dir.join("USRDIR").is_dir() {
            return false;
        }
        // Both have a PARAM.SFO; only the disc has the archives.
        if dir.join("USRDIR/packed").is_dir() || dir.ends_with("PS3_GAME") {
            self.offer(Game::Folder(dir.into()));
        } else if update::validate(dir).is_ok() {
            self.update
                .get_or_insert_with(|| Update::Folder(dir.into()));
        }
        true
    }

    fn take_zip(&mut self, file: &Path) -> Result<()> {
        match GameZip::open(File::open(file)?)?.layout() {
            Layout::Disc => self.offer(Game::Zip(file.into())),
            Layout::Update => {
                self.update.get_or_insert_with(|| Update::Zip(file.into()));
            }
        }
        Ok(())
    }

    /// Looks below `root`, nearest first. `own`: the app's own folders, which are no source.
    fn search(&mut self, root: &Path, own: &[PathBuf]) -> Result<()> {
        let mut left = VecDeque::from([(root.to_path_buf(), 0)]);
        let (mut zips, mut seen) = (Vec::new(), 0);
        while let Some((dir, depth)) = left.pop_front() {
            if own.iter().any(|o| same(o, &dir)) || self.take_folder(&dir) {
                continue;
            }
            let mut here = match list(&dir) {
                Ok(here) => here,
                // A folder that is closed to the app says nothing of the others.
                Err(e) if depth > 0 && !drive_is_gone(&e) => continue,
                Err(e) => return Err(e.into()),
            };
            here.sort();
            for path in here.into_iter().filter(|p| !hidden(p)) {
                seen += 1;
                if seen > ENTRIES {
                    return Ok(());
                }
                if path.is_dir() {
                    if depth < DEPTH {
                        left.push_back((path, depth + 1));
                    }
                } else if has_extension(&path, "iso") {
                    self.offer(Game::Iso(path));
                } else if has_extension(&path, "zip") {
                    zips.push(path);
                } else if has_extension(&path, "pkg")
                    && path.metadata().is_ok_and(|m| m.len() == PACKAGE_SIZE)
                    && is_package(&path)
                {
                    self.package.get_or_insert(path);
                } else if has_extension(&path, "elf") && eboot::is_known(&path) {
                    self.program.get_or_insert(path);
                }
            }
        }
        // Any folder can have other zips in it: those say nothing.
        for zip in zips {
            if self.whole() {
                break;
            }
            let _ = self.take_zip(&zip);
        }
        // Pulled out on the way, a drive can look like one with nothing on it.
        if seen > 0 && list(root)?.is_empty() {
            return Err(io::Error::from(ErrorKind::NotFound).into());
        }
        Ok(())
    }
}

/// What is in `picked`. `base` is the app's folder, whose own copies of the game don't count.
pub fn look(picked: &[PathBuf], base: &Path) -> Result<Found> {
    let own = [
        base.join("PS3_GAME"),
        base.join("dev_hdd0").join(update::INSTALL_DIR),
    ];
    let inside = |p: &Path| {
        fs::canonicalize(p).is_ok_and(|p| {
            own.iter()
                .filter_map(|o| fs::canonicalize(o).ok())
                .any(|o| p.starts_with(o))
        })
    };
    // First: an image is tried with them.
    let is_key = |p: &&PathBuf| !p.is_dir() && !disc_key::read(p).is_empty();
    let mut found = Found {
        keys: picked.iter().filter(is_key).cloned().collect(),
        ..Found::default()
    };
    for path in picked {
        // On a drive that is out: nothing can be said of what it holds.
        fs::metadata(path)?;
        if inside(path) {
            return Err(invalid(
                "That is already the app's own copy. Choose the one it came from.",
            ));
        }
        if path.is_dir() {
            found.search(path, &own)?;
        } else if found.keys.contains(path) {
            // For an image picked with it.
        } else if has_extension(path, "zip") {
            if crate::zip::holds_image(path) {
                return Err(invalid(
                    "This zip has a disc image in it. Unzip it in the Files app, then choose the .iso.",
                ));
            }
            found.take_zip(path)?;
        } else if has_extension(path, "iso") {
            found.offer(Game::Iso(path.clone()));
        } else if has_extension(path, "elf") {
            if !eboot::is_known(path) {
                eboot::validate(path)?;
                return Err(invalid(
                    "This EBOOT.elf isn't update 1.20's. The disc's own is version 1.00 and doesn't work.",
                ));
            }
            found.program.get_or_insert_with(|| path.clone());
        } else if is_package(path) {
            found.package.get_or_insert_with(|| path.clone());
        }
    }
    if found.update.is_some() {
        found.package = None;
    }
    if found.game.is_none()
        && found.update.is_none()
        && found.program.is_none()
        && found.package.is_none()
    {
        return Err(invalid(if found.keys.is_empty() {
            "There is no copy of A Crack in Time in that. Choose the .iso, a .zip of the disc, or the folder with PS3_GAME in it."
        } else {
            "That is only the key. Choose the disc image (.iso) and its key together."
        }));
    }
    Ok(found)
}

/// One file of a game's folder: its path as on the disc, where it is, and its size.
struct Item {
    path: String,
    from: PathBuf,
    size: u64,
}

fn walk(dir: &Path, name: &str, out: &mut Vec<Item>) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let file = e.file_name();
        let Some(file) = file.to_str() else {
            return Err(invalid(format!(
                "{name} has a file whose name can't be read."
            )));
        };
        let kind = e.file_type()?;
        let path = format!("{name}/{file}");
        if kind.is_dir() {
            walk(&e.path(), &path, out)?;
        } else if kind.is_file() && !file.starts_with('.') && !split_piece(file) {
            out.push(Item {
                path,
                from: e.path(),
                size: e.metadata()?.len(),
            });
        }
    }
    Ok(())
}

/// The files of the game in `dir` (a `PS3_GAME`), checked to be A Crack in Time's.
fn folder_files(dir: &Path) -> Result<Vec<Item>> {
    let mut files = Vec::new();
    walk(dir, "PS3_GAME", &mut files)?;
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut head = |path: &str, n: usize| {
        let mut bytes = Vec::new();
        if let Some(f) = files.iter().find(|f| f.path == path) {
            File::open(&f.from)?
                .take(n as u64)
                .read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    };
    if game_import::check_game("folder", &ACIT, &paths, &mut head)? {
        Ok(files)
    } else {
        Err(invalid(
            "The game's files in this folder are encrypted or damaged. Dump the disc again, decrypted.",
        ))
    }
}

/// The folder at `dir` is a whole enough copy of the game to play.
pub fn check_folder(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        return Err(invalid("No game imported yet."));
    }
    folder_files(dir).map(|_| ())
}

fn unlocked(image: &Path, given: &[PathBuf]) -> Result<IsoImage<File>> {
    let mut iso = IsoImage::open(File::open(image)?)?;
    if game_import::reads_plain(&iso) {
        return Ok(iso);
    }
    if !iso.has_encryption_regions() {
        return Err(invalid(
            "This disc image can't be read. It may be damaged or cut short: dump the disc again, or choose another copy.",
        ));
    }
    let keys: Vec<DiscKey> = given
        .iter()
        .cloned()
        .chain(disc_key::beside(image))
        .flat_map(|f| disc_key::read(&f))
        .collect();
    if game_import::unlock(&mut iso, &keys).is_some() {
        Ok(iso)
    } else if given.is_empty() {
        Err(Error::KeyRequired)
    } else {
        Err(invalid(
            "That is the key of another disc: it doesn't unlock this disc image. Choose the image and its own key file (.dkey, or the small zip it came in) together.",
        ))
    }
}

/// `game` is A Crack in Time and can be read.
fn check(game: &Game, keys: &[PathBuf]) -> Result<()> {
    match game {
        Game::Iso(image) => game_import::inspect(&unlocked(image, keys)?, &ACIT),
        Game::Zip(zip) => GameZip::open(File::open(zip)?)?.inspect(&ACIT),
        Game::Folder(dir) => check_folder(dir),
    }
}

/// What copying a found game takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Cost {
    pub bytes: u64,
    /// The copy shares its storage with the player's own, so it takes no more room.
    pub shared: bool,
}

/// Checks the game in `found` and says what bringing it in takes. An encrypted image without
/// its key gives [`Error::KeyRequired`].
pub fn cost(found: &Found, base: &Path) -> Result<Cost> {
    let Some(game) = &found.game else {
        return Ok(Cost::default());
    };
    let (bytes, shared) = match game {
        Game::Iso(image) => {
            let iso = unlocked(image, &found.keys)?;
            game_import::inspect(&iso, &ACIT)?;
            let of_game = |p: &str| p.starts_with("PS3_GAME/");
            let files = iso.files().iter().filter(|e| of_game(&e.path));
            (files.map(|e| e.size).sum(), false)
        }
        Game::Zip(zip) => (GameZip::open(File::open(zip)?)?.total_bytes(), false),
        Game::Folder(dir) => {
            let files = folder_files(dir)?;
            let shared = shares(&dir.join("PARAM.SFO"), base);
            (files.iter().map(|f| f.size).sum(), shared)
        }
    };
    Ok(Cost { bytes, shared })
}

/// A copy of `file` in `base` would share its storage: both are on one APFS volume.
fn shares(file: &Path, base: &Path) -> bool {
    let probe = base.join(format!(".clone-{}", std::process::id()));
    let _ = fs::remove_file(&probe);
    let shared = clone_file(file, &probe);
    let _ = fs::remove_file(&probe);
    shared
}

#[cfg(target_vendor = "apple")]
fn clone_file(from: &Path, to: &Path) -> bool {
    use std::ffi::{CString, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn clonefile(from: *const c_char, to: *const c_char, flags: u32) -> c_int;
    }
    let c = |p: &Path| CString::new(p.as_os_str().as_bytes());
    let (Ok(from), Ok(to)) = (c(from), c(to)) else {
        return false;
    };
    // SAFETY: both are NUL-terminated paths that outlive the call.
    unsafe { clonefile(from.as_ptr(), to.as_ptr(), 0) == 0 }
}

#[cfg(not(target_vendor = "apple"))]
const fn clone_file(_from: &Path, _to: &Path) -> bool {
    false
}

/// Copies `from` to `to` through a `.part` file, as a clone where the disk can. `told` gets the
/// bytes so far and answers false to stop.
fn copy(from: &Path, to: &Path, told: &mut dyn FnMut(u64) -> bool) -> Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let _ = fs::remove_file(&part);
    if !clone_file(from, &part) {
        let (mut input, mut out) = (File::open(from)?, File::create(&part)?);
        let mut buffer = vec![0u8; 4 << 20];
        let mut done = 0;
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n])?;
            done += n as u64;
            if !told(done) {
                drop(out);
                let _ = fs::remove_file(&part);
                return Err(Error::Cancelled);
            }
        }
        out.sync_all()?;
    }
    fs::rename(&part, to)?;
    Ok(())
}

fn stage_folder(
    dir: &Path,
    base: &Path,
    options: &StageOptions<'_>,
    progress: &mut dyn Progress,
) -> Result<PathBuf> {
    let files = folder_files(dir)?;
    let total = files.iter().map(|f| f.size).sum();
    let (stage, _) = game_import::staged(base, total, files.len(), options, |stage| {
        let mut done = 0;
        for f in &files {
            if !game_import::have(stage, &f.path, f.size) {
                copy(&f.from, &stage.join(&f.path), &mut |n| {
                    progress.update(&f.path, done + n, total)
                })?;
            }
            done += f.size;
            if !progress.update(&f.path, done, total) {
                return Err(Error::Cancelled);
            }
        }
        Ok(done)
    })?;
    Ok(stage)
}

/// Copies the game in `found` into `base`, where it replaces the one there once it is whole. A
/// stopped import carries on when the same image, zip or folder is picked again.
fn bring_game(
    game: &Game,
    keys: &[PathBuf],
    base: &Path,
    free: u64,
    progress: &mut dyn Progress,
) -> Result<()> {
    let options = |source| StageOptions {
        free_bytes: free,
        on_stop: OnStop::Keep,
        source: Some(source),
    };
    let stage = match game {
        Game::Iso(image) => {
            let iso = unlocked(image, keys)?;
            // The key is not kept: it comes with the image each time.
            let source = Recorded::Iso {
                image: image.clone(),
                dkey: None,
            };
            game_import::stage(&iso, &ACIT, base, &options(&source), progress)?.0
        }
        Game::Zip(zip) => {
            let source = Recorded::Zip(zip.clone());
            let mut zip = GameZip::open(File::open(zip)?)?;
            crate::zip::stage(&mut zip, &ACIT, base, &options(&source), progress)?.0
        }
        Game::Folder(dir) => {
            let shared = shares(&dir.join("PARAM.SFO"), base);
            let source = Recorded::Folder(dir.clone());
            let mut options = options(&source);
            if shared {
                options.free_bytes = u64::MAX;
            }
            stage_folder(dir, base, &options, progress)?
        }
    };
    game_import::commit(base, &stage)
}

/// Puts the update the player picked in `hdd0`, in place of the one there. The program there
/// stays when the new folder has none.
fn bring_update(from: &Update, hdd0: &Path, free: u64, progress: &mut dyn Progress) -> Result<()> {
    let install = hdd0.join(update::INSTALL_DIR);
    let incoming = update::incoming(&install)?;
    let staged = (|| {
        match from {
            Update::Zip(zip) => {
                let mut zip = GameZip::open(File::open(zip)?)?;
                crate::zip::stage_update(&mut zip, &incoming, free, progress)?;
            }
            Update::Folder(dir) => {
                let mut files = Vec::new();
                walk(dir, "", &mut files)?;
                for f in &files {
                    let to = incoming.join(f.path.trim_start_matches('/'));
                    copy(&f.from, &to, &mut |n| progress.update(&f.path, n, f.size))?;
                }
                update::validate(&incoming)?;
            }
        }
        if update::program(&incoming).is_none_or(|p| !eboot::is_known(&p))
            && let Some(p) = update::program(&install).filter(|p| eboot::is_known(p))
        {
            update::put_program(&p, &incoming, eboot::KNOWN_SHA256)?;
        }
        Ok(())
    })();
    if let Err(e) = staged {
        let _ = fs::remove_dir_all(&incoming);
        return Err(e);
    }
    update::swap(&incoming, &install)
}

/// Puts everything in `found` in the app's folders: the game in `base`, the update and its
/// program in `hdd0`. `free`: the bytes free there.
pub fn bring(
    found: &Found,
    base: &Path,
    hdd0: &Path,
    free: u64,
    progress: &mut dyn Progress,
) -> Result<()> {
    if let Some(from) = &found.update {
        bring_update(from, hdd0, free, progress)?;
    }
    if let Some(program) = &found.program {
        let install = hdd0.join(update::INSTALL_DIR);
        update::put_program(program, &install, eboot::KNOWN_SHA256)?;
    }
    if let Some(game) = &found.game {
        bring_game(game, &found.keys, base, free, progress)?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
pub(crate) mod tests;
