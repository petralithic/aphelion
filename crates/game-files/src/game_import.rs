//! Importing the game from an ISO: check it is A Crack in Time (BCUS98124) with readable headers,
//! copy every `PS3_GAME` file into a staging folder beside the app's game, and, once the caller
//! has validated the staged copy, swap it in so the previous game survives a failure or a
//! cancel. Ported from the launcher's GameIsoImport.java.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aphelion_games::Game;

use crate::disc_key::DiscKey;
use crate::iso::{IsoImage, Source};
use crate::level_check::{self, Recorded};
use crate::{Error, Progress, Result, invalid};

/// Renames in the base folder happen one at a time (an import's commit, a recovery at startup).
static COMMIT: Mutex<()> = Mutex::new(());

const PREVIOUS: &str = ".iso-previous-game";
const CURRENT: &str = "PS3_GAME";
/// The staging folder, and the start of older versions' names for it (`.iso-import-<time>`).
const STAGE: &str = ".iso-import";
/// In the staging folder: what is being copied ([`stamp`]).
const STAMP: &str = ".aphelion-import";

fn lock() -> std::sync::MutexGuard<'static, ()> {
    COMMIT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Puts back the previous game if a commit stopped between its two renames.
pub fn recover(base: &Path) -> Result<()> {
    let _guard = lock();
    let (previous, current) = (base.join(PREVIOUS), base.join(CURRENT));
    if previous.exists() && !current.exists() && fs::rename(&previous, &current).is_err() {
        return Err(invalid(format!(
            "Could not recover the previous game folder from {}",
            previous.display()
        )));
    }
    Ok(())
}

fn remove_tree(path: &Path) {
    let _ = fs::remove_dir_all(path);
}

/// What a stopped import leaves behind.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OnStop {
    /// Nothing: the half copy is removed.
    #[default]
    Remove,
    /// The files copied so far, for the next import of the same source to carry on from. Also when
    /// a read or a write failed: a drive that was pulled out, or no more room.
    Keep,
}

/// Whether the same import can work later: it was stopped, or the drive let it down. Bad data in
/// the source stays bad, and so does a file that ends too soon: a drive that is pulled out gives an
/// error of its own.
pub(crate) fn can_carry_on(e: &Error) -> bool {
    match e {
        Error::Cancelled => true,
        Error::Io(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::InvalidData
                | std::io::ErrorKind::InvalidInput
                | std::io::ErrorKind::UnexpectedEof
        ),
        Error::Invalid(_) | Error::KeyRequired => false,
    }
}

/// How [`stage`] and [`crate::zip::stage`] import.
#[derive(Default)]
pub struct StageOptions<'a> {
    pub free_bytes: u64,
    pub on_stop: OnStop,
    /// Where the game comes from. With it, an import that was stopped or killed carries on from
    /// the files it had finished, and [`commit`] records it for later repairs
    /// ([`level_check::recorded`]). Without it every import starts from the beginning.
    pub source: Option<&'a Recorded>,
}

/// An import that was stopped or killed part way ([`pending`]).
pub struct Pending {
    pub source: Recorded,
    pub done: u64,
    pub total: u64,
}

/// The source as it was when the copy started: a file that changed since is another game image,
/// so its half copy is no use. One line: total bytes, files, the source's size and time.
fn stamp(source: &Recorded, total: u64, files: usize) -> std::io::Result<String> {
    let m = fs::metadata(source.path())?;
    let mtime = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Ok(format!("{total} {files} {} {mtime}\n", m.len()))
}

fn bytes_under(dir: &Path) -> u64 {
    fs::read_dir(dir).map_or(0, |entries| {
        entries
            .flatten()
            .map(|e| match e.metadata() {
                Ok(m) if m.is_dir() => bytes_under(&e.path()),
                // A file still being written doesn't count: it is copied again.
                Ok(m) if e.path().extension().is_none_or(|x| x != "part") => m.len(),
                _ => 0,
            })
            .sum()
    })
}

/// The import in `base` that was stopped or killed part way and can carry on, if there is one.
#[must_use]
pub fn pending(base: &Path) -> Option<Pending> {
    let stage = base.join(STAGE);
    let text = fs::read_to_string(stage.join(STAMP)).ok()?;
    let source = level_check::recorded_as(&stage)?;
    let mut fields = text.split_whitespace().map(str::parse);
    let (Some(Ok(total)), Some(Ok(files))) = (fields.next(), fields.next()) else {
        return None;
    };
    let files = usize::try_from(files).ok()?;
    if stamp(&source, total, files).ok()? != text {
        return None;
    }
    let done = bytes_under(&stage.join(CURRENT)).min(total);
    Some(Pending {
        source,
        done,
        total,
    })
}

/// Whether `base` holds a half copy of `source` to carry on from, also while that can't be reached
/// (its drive is out), when [`pending`] finds none.
#[must_use]
pub fn half_copied(base: &Path, source: &Path) -> bool {
    kept(base).is_some()
        && level_check::recorded_as(&base.join(STAGE)).is_some_and(|r| r.path() == source)
}

/// The bytes of the half copy in `base` that the next import keeps, and the bytes in all. A file
/// that was cut short isn't among them, so it is less than the last progress said.
#[must_use]
pub fn kept(base: &Path) -> Option<(u64, u64)> {
    let stage = base.join(STAGE);
    let text = fs::read_to_string(stage.join(STAMP)).ok()?;
    let total = text.split_whitespace().next()?.parse().ok()?;
    Some((bytes_under(&stage.join(CURRENT)).min(total), total))
}

/// Removes every half-copied import in `base`. The current game is untouched.
pub fn discard(base: &Path) -> Result<()> {
    for e in fs::read_dir(base)?.flatten() {
        if e.file_name().to_string_lossy().starts_with(STAGE) {
            fs::remove_dir_all(e.path())?;
        }
    }
    Ok(())
}

/// Whether an earlier, interrupted import already finished this file (each is written beside
/// its place, flushed, then renamed, so a file in its place is whole).
pub(crate) fn have(stage: &Path, path: &str, size: u64) -> bool {
    fs::symlink_metadata(stage.join(path)).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// Checks the image is `game` ([`inspect`]), then [`stage_files`].
pub fn stage<S: Source>(
    image: &IsoImage<S>,
    game: &Game,
    base: &Path,
    options: &StageOptions<'_>,
    progress: &mut dyn Progress,
) -> Result<(PathBuf, u64)> {
    inspect(image, game)?;
    stage_files(image, base, options, progress)
}

/// Copies the image's `PS3_GAME` files into a staging folder in `base`, whatever game it is.
/// Returns the staged folder (holding `PS3_GAME`) and the bytes copied; the caller validates it
/// and calls [`commit`], or removes it.
pub fn stage_files<S: Source>(
    image: &IsoImage<S>,
    base: &Path,
    options: &StageOptions<'_>,
    progress: &mut dyn Progress,
) -> Result<(PathBuf, u64)> {
    let files: Vec<_> = image
        .files()
        .iter()
        .filter(|e| e.path.starts_with("PS3_GAME/"))
        .collect();
    let total: u64 = files.iter().map(|e| e.size).sum();
    if files.is_empty() {
        return Err(invalid("The image has no PS3_GAME files."));
    }
    staged(base, total, files.len(), options, |stage| {
        let mut done = 0u64;
        for entry in files {
            if !have(stage, &entry.path, entry.size) {
                let before = done;
                let mut inner = |path: &str, file_done: u64, _: u64| {
                    progress.update(path, before + file_done, total)
                };
                image.extract_to(entry, stage, Some(&mut inner))?;
            }
            done += entry.size;
            if !progress.update(&entry.path, done, total) {
                return Err(Error::Cancelled);
            }
        }
        Ok(done)
    })
}

/// The staging every import source shares: recovers an interrupted commit, clears an older
/// completed import, finds or makes the staging folder in `base` (an interrupted import of the
/// same unchanged source is carried on, any other is cleared), checks the free space for what
/// is left of `total` bytes and runs `fill` on it, which skips the files it [`have`]s. Returns
/// the folder (holding `PS3_GAME`) and what `fill` returned. Whatever goes wrong, the current
/// game is untouched, and the folder is removed unless [`OnStop::Keep`] asks to keep it and the
/// same import can carry on.
pub(crate) fn staged(
    base: &Path,
    total: u64,
    files: usize,
    options: &StageOptions<'_>,
    fill: impl FnOnce(&Path) -> Result<u64>,
) -> Result<(PathBuf, u64)> {
    recover(base)?;
    let previous = base.join(PREVIOUS);
    if previous.exists() {
        remove_tree(&previous);
        if previous.exists() {
            return Err(invalid("Could not clear an older completed game import."));
        }
    }
    let stage = base.join(STAGE);
    let stamp = options.source.map(|s| stamp(s, total, files)).transpose()?;
    let resume = stamp.as_ref().is_some_and(|s| {
        fs::read_to_string(stage.join(STAMP)).is_ok_and(|t| t == *s)
            && level_check::recorded_as(&stage)
                .is_some_and(|r| Some(r.path()) == options.source.map(Recorded::path))
    });
    let have = if resume {
        bytes_under(&stage.join(CURRENT)).min(total)
    } else {
        discard(base)?;
        0
    };
    // What a resumed import has is already off the free space.
    if total - have > options.free_bytes.saturating_sub(512 << 20) {
        return Err(invalid(format!(
            "Not enough free space: the import needs {} plus 512 MB, and {} is free. The game you have now stays until the new one is complete.",
            size(total - have),
            size(options.free_bytes)
        )));
    }
    fs::create_dir_all(&stage)?;
    if let (Some(source), Some(stamp)) = (options.source, stamp)
        && !resume
    {
        level_check::record_source(&stage, source)?;
        // Last: a folder with a stamp has its source recorded.
        fs::write(stage.join(STAMP), stamp)?;
    }
    let result = fill(&stage).and_then(|done| {
        if stage.join(CURRENT).is_dir() {
            Ok(done)
        } else {
            Err(invalid("The staged copy has no game folder."))
        }
    });
    match result {
        Ok(done) => Ok((stage, done)),
        Err(e) => {
            let keep =
                can_carry_on(&e) && options.on_stop == OnStop::Keep && options.source.is_some();
            if !keep {
                remove_tree(&stage);
            }
            Err(e)
        }
    }
}

/// Swaps a validated staged copy in as the app's game, keeping the old one until it succeeds.
/// Where the new game came from replaces what was recorded for the old one.
pub fn commit(base: &Path, stage: &Path) -> Result<()> {
    let ready = stage.join(CURRENT);
    let (previous, current) = (base.join(PREVIOUS), base.join(CURRENT));
    {
        let _guard = lock();
        if current.exists() && fs::rename(&current, &previous).is_err() {
            return Err(invalid("Could not preserve the currently imported game."));
        }
        if fs::rename(&ready, &current).is_err() {
            if previous.exists() && fs::rename(&previous, &current).is_err() {
                return Err(invalid(format!(
                    "Import interrupted. Your original game remains in {}",
                    previous.display()
                )));
            }
            return Err(invalid(
                "Could not publish the new game; the previous game was kept.",
            ));
        }
    }
    level_check::adopt_record(stage, base);
    remove_tree(&previous);
    remove_tree(stage);
    Ok(())
}

/// The image is `game` and its headers read as plain data (else it needs or has a wrong key).
pub fn inspect<S: Source>(image: &IsoImage<S>, game: &Game) -> Result<()> {
    let paths: Vec<&str> = image.files().iter().map(|e| e.path.as_str()).collect();
    let mut head = |path: &str, n: usize| {
        image
            .find(path)
            .map_or_else(|| Ok(Vec::new()), |entry| image.read(entry, n))
    };
    if check_game("ISO", game, &paths, &mut head)? {
        Ok(())
    } else {
        Err(encrypted_or_invalid(image))
    }
}

/// The game's own files read as they should: the image needs no key, or has the right one. Judged
/// by the first bytes of its program and of one archive; a file that isn't there says nothing.
pub fn reads_plain<S: Source>(image: &IsoImage<S>) -> bool {
    let archive = image.files().iter().find(|e| {
        Path::new(&e.path)
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("psarc"))
    });
    let starts = |e: Option<&crate::iso::Entry>, magics: &[&[u8]]| {
        e.is_none_or(|e| {
            image
                .read(e, 4)
                .is_ok_and(|b| magics.contains(&b.as_slice()))
        })
    };
    starts(
        image.find("PS3_GAME/USRDIR/EBOOT.BIN"),
        &[b"SCE\0", b"\x7fELF"],
    ) && starts(archive, &[b"PSAR"])
}

/// Tries `keys` on the image; the one that unlocks it stays set and is returned.
pub fn unlock<'k, S: Source>(image: &mut IsoImage<S>, keys: &'k [DiscKey]) -> Option<&'k DiscKey> {
    keys.iter()
        .find(|k| image.set_disc_key(k.text()).is_ok() && reads_plain(image))
}

/// The game's version (`PARAM.SFO`'s `APP_VER`: "01.00" for the disc as it shipped), read
/// without the disc key: PS3 discs keep `PARAM.SFO` in the unencrypted part. `None` when the
/// image has no readable `PARAM.SFO`.
pub fn app_version<S: Source>(image: &IsoImage<S>) -> Option<String> {
    version_at(image, "PS3_GAME/PARAM.SFO")
}

fn version_at<S: Source>(image: &IsoImage<S>, path: &str) -> Option<String> {
    let bytes = image.read(image.find(path)?, 65536).ok()?;
    if !bytes.starts_with(b"\0PSF") {
        return None;
    }
    sfo_field(&bytes, "APP_VER").ok().flatten()
}

/// The checks every import source shares: one of `game`'s discs in `PARAM.SFO`, an
/// EBOOT, the packed archives and built files, each header plain data. `paths` are the source's
/// files relative to the disc root (`PS3_GAME/...`); `head(path, n)` reads up to `n` bytes of one.
/// `Ok(false)`: a header did not read as plain data (encrypted or damaged); `kind` ("ISO",
/// "zip") names the source in the messages.
pub(crate) fn check_game(
    kind: &str,
    game: &Game,
    paths: &[&str],
    head: &mut dyn FnMut(&str, usize) -> Result<Vec<u8>>,
) -> Result<bool> {
    let find = |want: &str| paths.iter().copied().find(|p| p.eq_ignore_ascii_case(want));
    let sfo = find("PS3_GAME/PARAM.SFO")
        .ok_or_else(|| invalid(format!("This {kind} has no PS3_GAME/PARAM.SFO.")))?;
    let bytes = head(sfo, 65536)?;
    if !bytes.starts_with(b"\0PSF") {
        return Ok(false);
    }
    match title_id(&bytes)? {
        Some(t) if game.discs.iter().any(|d| d.title_id == t) => {}
        other => {
            let is = other.map_or_else(
                || "missing a valid title ID".to_string(),
                |t| match aphelion_games::by_title_id(&t) {
                    Some(g) => format!("{} ({t})", g.name),
                    None => t,
                },
            );
            let (name, disc) = (game.name, game.discs[0]);
            return Err(invalid(format!(
                "This {kind} is {is}; this build requires {name} {} ({}).",
                disc.region, disc.title_id
            )));
        }
    }
    let program = find("PS3_GAME/USRDIR/EBOOT.BIN")
        .or_else(|| find("PS3_GAME/USRDIR/EBOOT.elf"))
        .ok_or_else(|| invalid(format!("The {kind} has no EBOOT.BIN or EBOOT.elf.")))?;
    let magic = head(program, 4)?;
    if magic != b"SCE\0" && magic != b"\x7fELF" {
        return Ok(false);
    }
    // Every path test ignores case, as `find` does: a zip made on a case-folding filesystem
    // can spell the folders in any case.
    let under = |p: &str, dir: &str| {
        p.get(..dir.len())
            .is_some_and(|h| h.eq_ignore_ascii_case(dir))
    };
    let archive = paths.iter().copied().find(|p| {
        under(p, "PS3_GAME/USRDIR/packed/")
            && Path::new(p)
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("psarc"))
    });
    let built = paths.iter().any(|p| under(p, "PS3_GAME/USRDIR/built/"));
    let Some(archive) = archive.filter(|_| built) else {
        return Err(invalid(format!(
            "The {kind} is missing the game's packed archives or built files."
        )));
    };
    Ok(head(archive, 4)? == b"PSAR")
}

fn encrypted_or_invalid<S: Source>(image: &IsoImage<S>) -> Error {
    if image.has_encryption_regions() && !image.keyed() {
        return Error::KeyRequired;
    }
    invalid(if image.keyed() {
        "The selected disc key does not decrypt this game's expected file headers, or the image is damaged."
    } else {
        "The image's game headers are unreadable; the ISO may be encrypted, incomplete or damaged."
    })
}

/// PARAM.SFO's `TITLE_ID`, every table offset checked.
pub fn title_id(d: &[u8]) -> Result<Option<String>> {
    sfo_field(d, "TITLE_ID")
}

/// A string field of a PARAM.SFO, every table offset checked.
pub fn sfo_field(d: &[u8], key: &str) -> Result<Option<String>> {
    if d.len() < 20 {
        return Ok(None);
    }
    let le32 = |p: usize| u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]) as usize;
    let (keys, data, count) = (le32(8), le32(12), le32(16));
    if count > 4096 || keys < 20 || data < keys || data > d.len() || count * 16 + 20 > d.len() {
        return Err(invalid("Invalid PARAM.SFO table."));
    }
    for i in 0..count {
        let p = 20 + i * 16;
        let ko = keys + usize::from(u16::from_le_bytes([d[p], d[p + 1]]));
        let (len, rel) = (le32(p + 4), le32(p + 12));
        if ko >= data || data + rel + len > d.len() {
            return Err(invalid("Invalid PARAM.SFO entry."));
        }
        let end = d[ko..data]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| invalid("Unterminated PARAM.SFO key."))?;
        if &d[ko..ko + end] != key.as_bytes() {
            continue;
        }
        let value = &d[data + rel..data + rel + len];
        let z = value.iter().position(|&b| b == 0).unwrap_or(len);
        return Ok(Some(String::from_utf8_lossy(&value[..z]).into_owned()));
    }
    Ok(None)
}

/// "1.5 GB", as the launcher shows sizes.
fn size(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iso::tests::build;
    use aphelion_games::{ACIT, TOD};

    fn sfo(title: &str) -> Vec<u8> {
        let mut d = vec![0u8; 64];
        d[0..4].copy_from_slice(b"\0PSF");
        d[8..12].copy_from_slice(&36u32.to_le_bytes()); // keys
        d[12..16].copy_from_slice(&48u32.to_le_bytes()); // data
        d[16..20].copy_from_slice(&1u32.to_le_bytes());
        d[24..28].copy_from_slice(&(title.len() as u32).to_le_bytes());
        d[36..44].copy_from_slice(b"TITLE_ID");
        d[48..48 + title.len()].copy_from_slice(title.as_bytes());
        d
    }

    /// A `PARAM.SFO` with `APP_VER` 01.00 and the title, as on the disc.
    fn disc_sfo() -> Vec<u8> {
        let mut d = vec![0u8; 96];
        d[0..4].copy_from_slice(b"\0PSF");
        d[8..12].copy_from_slice(&52u32.to_le_bytes()); // keys
        d[12..16].copy_from_slice(&72u32.to_le_bytes()); // data
        d[16..20].copy_from_slice(&2u32.to_le_bytes());
        // entry 0: APP_VER, key 0, 6 bytes at data 0; entry 1: TITLE_ID, key 8, 10 bytes at data 8
        d[24..28].copy_from_slice(&6u32.to_le_bytes());
        d[36..38].copy_from_slice(&8u16.to_le_bytes());
        d[40..44].copy_from_slice(&10u32.to_le_bytes());
        d[48..52].copy_from_slice(&8u32.to_le_bytes());
        d[52..59].copy_from_slice(b"APP_VER");
        d[60..68].copy_from_slice(b"TITLE_ID");
        d[72..77].copy_from_slice(b"01.00");
        d[80..89].copy_from_slice(b"BCUS98124");
        d
    }

    #[test]
    fn reads_the_version_of_an_encrypted_disc_without_its_key() {
        // A Redump dump: PARAM.SFO (sector 20) clear, the game's data (21-22) encrypted.
        let img = build(
            &[
                ("PARAM.SFO", &disc_sfo()),
                ("GAME.DAT", &[7u8; 4096]),
                ("TAIL", b"t"),
            ],
            Some(&[(0, 20), (23, 23)]),
        );
        let iso = IsoImage::open(img).unwrap();
        assert!(iso.has_encryption_regions() && !iso.keyed());
        assert_eq!(version_at(&iso, "PARAM.SFO").as_deref(), Some("01.00"));
        assert_eq!(version_at(&iso, "GAME.DAT"), None);
        assert_eq!(
            app_version(&iso),
            None,
            "no PS3_GAME/PARAM.SFO in this image"
        );
    }

    #[test]
    fn reads_the_title_id() {
        assert_eq!(
            title_id(&sfo("BCUS98124")).unwrap().as_deref(),
            Some("BCUS98124")
        );
        let mut bad = sfo("X");
        bad[12..16].copy_from_slice(&9000u32.to_le_bytes());
        assert!(title_id(&bad).is_err());
    }

    #[test]
    fn accepts_a_listing_in_any_case() {
        let paths = [
            "ps3_game/param.sfo",
            "ps3_game/usrdir/eboot.bin",
            "ps3_game/usrdir/packed/level0.psarc",
            "ps3_game/usrdir/built/x.dat",
        ];
        let mut head = |p: &str, _: usize| -> Result<Vec<u8>> {
            Ok(if p.ends_with("sfo") {
                sfo("BCUS98124")
            } else if p.ends_with("bin") {
                b"SCE\0".to_vec()
            } else {
                b"PSAR".to_vec()
            })
        };
        assert!(check_game("zip", &ACIT, &paths, &mut head).unwrap());
        // The same files aren't another game's.
        let e = check_game("zip", &TOD, &paths, &mut head).unwrap_err();
        assert_eq!(
            e.to_string(),
            "This zip is A Crack in Time (BCUS98124); this build requires Tools of Destruction USA (BCUS98127)."
        );
    }

    #[test]
    fn rejects_another_game_and_stages_nothing() {
        let img = build(&[("PARAM.SFO", &sfo("BCES00726"))], None);
        let iso = IsoImage::open(img).unwrap();
        let e = inspect(&iso, &ACIT).unwrap_err().to_string();
        assert!(e.contains("PARAM.SFO") || e.contains("BCES00726"), "{e}");
    }

    #[test]
    fn commit_keeps_the_previous_game_until_the_swap() {
        let base = std::env::temp_dir().join(format!("aph-commit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("PS3_GAME")).unwrap();
        fs::write(base.join("PS3_GAME/old"), b"1").unwrap();
        let stage = base.join(".iso-import-x");
        fs::create_dir_all(stage.join("PS3_GAME")).unwrap();
        fs::write(stage.join("PS3_GAME/new"), b"2").unwrap();
        commit(&base, &stage).unwrap();
        assert!(base.join("PS3_GAME/new").exists());
        assert!(!base.join(PREVIOUS).exists() && !stage.exists());
        fs::rename(base.join("PS3_GAME"), base.join(PREVIOUS)).unwrap();
        recover(&base).unwrap();
        assert!(base.join("PS3_GAME/new").exists());
        let _ = fs::remove_dir_all(&base);
    }

    fn names(base: &Path) -> Vec<String> {
        let mut n: Vec<String> = fs::read_dir(base)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        n.sort();
        n
    }

    /// Runs [`staged`] over three 1000-byte files, writing those it doesn't have, and stops
    /// after `stop` of them. Returns the files written.
    fn import(
        base: &Path,
        source: &Recorded,
        free: u64,
        stop: usize,
    ) -> (Vec<u8>, Result<PathBuf>) {
        let mut wrote = Vec::new();
        let options = StageOptions {
            free_bytes: free,
            on_stop: OnStop::Keep,
            source: Some(source),
        };
        let r = staged(base, 3000, 3, &options, |stage| {
            fs::create_dir_all(stage.join(CURRENT)).unwrap();
            for i in 0..3u8 {
                if usize::from(i) == stop {
                    return Err(Error::Cancelled);
                }
                let path = format!("PS3_GAME/{i}");
                if !have(stage, &path, 1000) {
                    fs::write(stage.join(path), [i; 1000]).unwrap();
                    wrote.push(i);
                }
            }
            Ok(3000)
        });
        (wrote, r.map(|(stage, _)| stage))
    }

    #[test]
    fn a_stopped_import_keeps_the_game_and_carries_on() {
        let base = std::env::temp_dir().join(format!("aph-resume-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("PS3_GAME")).unwrap();
        fs::write(base.join("PS3_GAME/old"), b"1").unwrap();
        fs::create_dir_all(base.join(".iso-import-123/PS3_GAME")).unwrap(); // an older version's
        let image = base.join("disc.iso");
        fs::write(&image, b"image").unwrap();
        let source = Recorded::Iso { image, dkey: None };

        let (wrote, r) = import(&base, &source, u64::MAX, 2);
        assert!(matches!(r, Err(Error::Cancelled)));
        assert_eq!(wrote, [0, 1]);
        assert!(base.join("PS3_GAME/old").exists());
        assert_eq!(names(&base), [STAGE, "PS3_GAME", "disc.iso"]);
        // Killed while writing the third: its .part doesn't count.
        fs::write(base.join(STAGE).join("PS3_GAME/.x.part"), [9; 500]).unwrap();
        let p = pending(&base).unwrap();
        assert_eq!((p.done, p.total), (2000, 3000));
        assert_eq!(p.source.path(), base.join("disc.iso"));

        // Only the last file still needs room.
        let (wrote, r) = import(&base, &source, (512 << 20) + 1000, 9);
        assert_eq!(wrote, [2]);
        commit(&base, &r.unwrap()).unwrap();
        assert!(!base.join("PS3_GAME/old").exists());
        assert_eq!(fs::read(base.join("PS3_GAME/2")).unwrap(), [2; 1000]);
        assert!(pending(&base).is_none());
        assert_eq!(
            level_check::recorded_as(&base).unwrap().path(),
            base.join("disc.iso")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_changed_source_starts_again_and_too_little_room_changes_nothing() {
        let base = std::env::temp_dir().join(format!("aph-changed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("PS3_GAME")).unwrap();
        fs::write(base.join("PS3_GAME/old"), b"1").unwrap();
        let zip = base.join("game.zip");
        fs::write(&zip, b"first").unwrap();
        let source = Recorded::Zip(zip.clone());
        assert!(import(&base, &source, 1000, 9).1.is_err());
        assert_eq!(names(&base), ["PS3_GAME", "game.zip"]);
        assert_eq!(import(&base, &source, u64::MAX, 1).0, [0]);
        fs::write(&zip, b"another dump").unwrap();
        assert!(pending(&base).is_none());
        assert_eq!(import(&base, &source, u64::MAX, 9).0, [0, 1, 2]);
        discard(&base).unwrap();
        assert_eq!(names(&base), ["PS3_GAME", "game.zip"]);
        assert!(base.join("PS3_GAME/old").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_failed_read_or_write_keeps_the_half_copy_and_bad_data_does_not() {
        let base = std::env::temp_dir().join(format!("aph-broke-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let zip = base.join("game.zip");
        fs::write(&zip, b"zip").unwrap();
        let source = Recorded::Zip(zip.clone());
        let options = StageOptions {
            free_bytes: u64::MAX,
            on_stop: OnStop::Keep,
            source: Some(&source),
        };
        for (e, kept) in [
            (std::io::Error::from_raw_os_error(5).into(), true),
            (
                std::io::Error::from(std::io::ErrorKind::StorageFull).into(),
                true,
            ),
            (
                std::io::Error::from(std::io::ErrorKind::InvalidData).into(),
                false,
            ),
            // A zip's entry that is cut short.
            (
                std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into(),
                false,
            ),
            (invalid("damaged"), false),
        ] {
            let r = staged(&base, 3000, 3, &options, |stage| {
                fs::create_dir_all(stage.join(CURRENT)).unwrap();
                fs::write(stage.join(CURRENT).join("0"), [0; 1000]).unwrap();
                Err(e)
            });
            assert!(r.is_err());
            assert_eq!(half_copied(&base, &zip), kept, "{r:?}");
            assert_eq!(pending(&base).map(|p| p.done), kept.then_some(1000));
        }
        let _ = fs::remove_dir_all(&base);
    }
}
