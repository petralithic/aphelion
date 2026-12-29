//! The PS3 system software, `PS3UPDAT.PUP`: every PS3 disc carries one, in `PS3_UPDATE` beside
//! `PS3_GAME`. A Crack in Time's USA disc has version 3.01, whose `libsre.prx` is the one
//! Aphelion's builds are made and played with ([`crate::expected::LIBRARY`]).

use crate::{Error, Result, Step, Tick, failed};
use aphelion_files::iso::IsoImage;
use aphelion_files::level_check::{self, RepairSource};
use aphelion_files::zip::GameZip;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Where a disc keeps it.
pub const ON_DISC: &str = "PS3_UPDATE/PS3UPDAT.PUP";

/// For a copy of the game made without its `PS3_UPDATE` folder.
pub const NOT_THERE: &str = "It is in PS3UPDAT.PUP, in the disc's PS3_UPDATE folder, and this copy of the game was made without that folder. Add PS3UPDAT.PUP from your own disc (version 3.01), or the whole disc's .iso.";

const MAGIC: &[u8] = b"SCEUF";

/// A `PS3UPDAT.PUP` ready to be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// The player's own file, used where it is and never changed.
    Theirs(PathBuf),
    /// Copied out of an image or a zip into Aphelion's folder; to be deleted after use.
    Copy(PathBuf),
}

impl Found {
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Theirs(p) | Self::Copy(p) => p,
        }
    }

    /// Deletes a copy; the player's own file stays.
    pub fn done(self) {
        if let Self::Copy(p) = self {
            let _ = fs::remove_file(p);
        }
    }
}

fn starts_with(path: &Path, magic: &[u8]) -> bool {
    let mut start = vec![0u8; magic.len()];
    File::open(path).is_ok_and(|mut f| f.read_exact(&mut start).is_ok()) && start == magic
}

fn is_pup(path: &Path) -> bool {
    starts_with(path, MAGIC)
}

/// Finds it for the game in `game` (the folder holding `PS3_GAME`): beside `PS3_GAME`, beside
/// what `PS3_GAME` links to, or in the image or zip the game was imported from. `None` when
/// this copy of the game has none ([`NOT_THERE`]).
pub fn of_game(game: &Path, into: &Path, tick: &mut Tick<'_>) -> Result<Option<Found>> {
    if let Some(p) = in_folder(game) {
        return Ok(Some(Found::Theirs(p)));
    }
    let Some(mut source) = level_check::recorded(game) else {
        return Ok(None);
    };
    match copy(&mut source, into, tick) {
        // An image that has since moved or gone is one more way not to have it.
        Err(Error::Failed(_)) => Ok(None),
        r => r,
    }
}

fn in_folder(game: &Path) -> Option<PathBuf> {
    let linked = fs::canonicalize(game.join("PS3_GAME"))
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    std::iter::once(game.to_path_buf())
        .chain(linked)
        .map(|d| d.join("PS3_UPDATE").join("PS3UPDAT.PUP"))
        .find(|p| is_pup(p))
}

/// Finds it in what the player picked: the file itself (or the locked `libsre.sprx` out of it, which is
/// all that is needed), a disc folder, an `.iso` (with its
/// `.dkey` when encrypted) or a `.zip`.
pub fn in_picked(
    picked: &Path,
    dkey: Option<&Path>,
    into: &Path,
    tick: &mut Tick<'_>,
) -> Result<Option<Found>> {
    if is_pup(picked) || starts_with(picked, b"SCE\0") {
        return Ok(Some(Found::Theirs(picked.to_path_buf())));
    }
    if picked.is_dir() {
        return Ok(in_folder(picked)
            .or_else(|| Some(picked.join("PS3UPDAT.PUP")).filter(|p| is_pup(p)))
            .map(Found::Theirs));
    }
    let mut start = [0u8; 4];
    let zipped = File::open(picked)?.read_exact(&mut start).is_ok() && start == *b"PK\x03\x04";
    if zipped {
        return copy(&mut GameZip::open(File::open(picked)?)?, into, tick);
    }
    let mut image = IsoImage::open(File::open(picked)?)?;
    // The USA disc's system software isn't in a locked part: the key is only asked when needed.
    let key = match (copy(&mut image, into, tick), dkey) {
        (Err(Error::Failed(_)), Some(key)) => key,
        (r, _) => return r,
    };
    let name = key.file_name().unwrap_or_default().to_string_lossy();
    let bad = |what: &str| {
        failed(format!(
            "{name} {what} Add the .dkey made with this disc image."
        ))
    };
    let text = fs::read_to_string(key).map_err(|_| bad("can't be read."))?;
    image
        .set_disc_key(&text)
        .map_err(|_| bad("isn't a disc key."))?;
    copy(&mut image, into, tick).map_err(|e| match e {
        Error::Failed(_) => failed(format!(
            "The PS3 system software on this disc image can't be read with {name}. The key may be for another disc, or the image is damaged."
        )),
        e => e,
    })
}

/// Counts what is written and stops at a cancel. An image doesn't say the size beforehand here.
struct Counted<'a, 'b> {
    out: File,
    done: u64,
    tick: &'a mut Tick<'b>,
    cancelled: bool,
}

impl Write for Counted<'_, '_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.out.write(b)?;
        self.done += n as u64;
        if !(self.tick)(Step::ReadDisc, self.done, 0) {
            self.cancelled = true;
            return Err(io::Error::other("cancelled"));
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn copy(source: &mut dyn RepairSource, into: &Path, tick: &mut Tick<'_>) -> Result<Option<Found>> {
    fs::create_dir_all(into)?;
    let to = into.join("PS3UPDAT.PUP");
    let mut out = Counted {
        out: File::create(&to)?,
        done: 0,
        tick,
        cancelled: false,
    };
    let copied = source.copy_file(ON_DISC, &mut out);
    let cancelled = out.cancelled;
    drop(out);
    let result = match copied {
        _ if cancelled => Err(Error::Cancelled),
        Ok(false) => Ok(None),
        Ok(true) if is_pup(&to) => return Ok(Some(Found::Copy(to))),
        Ok(true) => Err(failed(
            "The PS3 system software on this disc image can't be read. The image may be encrypted (add its .dkey) or damaged.",
        )),
        Err(e) => Err(e.into()),
    };
    let _ = fs::remove_file(to);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch;
    use aes::cipher::{BlockCipherEncrypt, KeyInit};

    const PUP: &[u8] = b"SCEUF\0\0\0the system software";

    const KEY: [u8; 16] = [0x24; 16];

    /// An image laid out like a PS3 disc, made-up files only: the table of unencrypted sectors
    /// in sector 0, `PS3_DISC.SFB` in the root, and `PS3_GAME` and (with `pup`) `PS3_UPDATE` as
    /// folders. `locked` encrypts the files in the folders, as a Redump image has them.
    fn disc(pup: Option<&[u8]>, locked: bool) -> Vec<u8> {
        const S: usize = 2048;
        let both32 = |v: usize| {
            let v = u32::try_from(v).unwrap();
            [v.to_le_bytes(), v.to_be_bytes()].concat()
        };
        let both16 = |v: u16| [v.to_le_bytes(), v.to_be_bytes()].concat();
        let record = |name: &[u8], sector: usize, bytes: usize, folder: bool| {
            let mut r = vec![0u8; 33 + name.len() + (name.len() + 1) % 2];
            r[0] = u8::try_from(r.len()).unwrap();
            r[2..10].copy_from_slice(&both32(sector));
            r[10..18].copy_from_slice(&both32(bytes));
            r[25] = u8::from(folder) * 2;
            r[28..32].copy_from_slice(&both16(1));
            r[32] = u8::try_from(name.len()).unwrap();
            r[33..33 + name.len()].copy_from_slice(name);
            r
        };
        // Folders in sectors 18 to 20, the clear file in 21, the folders' files from 22.
        let sfo: &[u8] = b"\0PSF made up";
        let mut folders = vec![("PS3_GAME", 19, "PARAM.SFO;1", sfo)];
        folders.extend(pup.map(|p| ("PS3_UPDATE", 20, "PS3UPDAT.PUP;1", p)));
        let end = 22 + folders.iter().map(|f| f.3.len().div_ceil(S)).sum::<usize>();
        // A disc ends with a clear sector; only what lies between clear ranges is locked.
        let sectors = end + 1;
        let mut image = vec![0u8; sectors * S];
        let mut put = |sector: usize, data: &[u8]| {
            image[sector * S..][..data.len()].copy_from_slice(data);
        };
        let start =
            |at: usize, up: usize| [record(&[0], at, S, true), record(&[1], up, S, true)].concat();
        let mut root = start(18, 18);
        root.extend(record(b"PS3_DISC.SFB;1", 21, 4, false));
        put(21, b".SFB");
        let mut at = 22;
        for (folder, sector, name, data) in &folders {
            root.extend(record(folder.as_bytes(), *sector, S, true));
            let mut inside = start(*sector, 18);
            inside.extend(record(name.as_bytes(), at, data.len(), false));
            put(*sector, &inside);
            put(at, data);
            at += data.len().div_ceil(S);
        }
        put(18, &root);
        let mut volume = vec![0u8; S];
        volume[..7].copy_from_slice(b"\x01CD001\x01");
        volume[80..88].copy_from_slice(&both32(sectors));
        volume[128..132].copy_from_slice(&both16(2048));
        volume[156..190].copy_from_slice(&record(&[0], 18, S, true));
        put(16, &volume);
        put(17, b"\xffCD001\x01");
        let sector = |s: usize| u32::try_from(s).unwrap();
        let table = if locked {
            vec![2, 0, 0, 21, sector(end), sector(end)]
        } else {
            vec![1, 0, 0, sector(end)]
        };
        put(
            0,
            &table
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        if locked {
            let cipher = aes::Aes128::new(&KEY.into());
            for sector in 22..end {
                let mut previous = [0u8; 16];
                previous[12..].copy_from_slice(&u32::try_from(sector).unwrap().to_be_bytes());
                for block in image[sector * S..][..S].as_chunks_mut::<16>().0 {
                    for (b, p) in block.iter_mut().zip(previous) {
                        *b ^= p;
                    }
                    let mut b = aes::Block::from(*block);
                    cipher.encrypt_block(&mut b);
                    block.copy_from_slice(&b);
                    previous = *block;
                }
            }
        }
        image
    }

    #[test]
    fn a_disc_image_gives_it_locked_or_not() {
        let d = scratch("iso");
        // Longer than one read of the image, and not a whole number of sectors.
        let pup: Vec<u8> = PUP.iter().copied().cycle().take(5_000_001).collect();
        let (iso, dkey, into) = (d.join("disc.iso"), d.join("disc.dkey"), d.join("into"));
        fs::write(&dkey, "24".repeat(16)).unwrap();
        let game = d.join("game");
        fs::create_dir_all(game.join("PS3_GAME")).unwrap();
        for locked in [false, true] {
            fs::write(&iso, disc(Some(&pup), locked)).unwrap();
            let key = locked.then_some(dkey.as_path());
            level_check::record_source(
                &game,
                &level_check::Recorded::Iso {
                    image: iso.clone(),
                    dkey: key.map(Path::to_path_buf),
                },
            )
            .unwrap();
            for picked in [true, false] {
                let found = if picked {
                    in_picked(&iso, key, &into, &mut |_, _, _| true)
                } else {
                    of_game(&game, &into, &mut |_, _, _| true)
                };
                let found = found.unwrap().unwrap();
                assert!(fs::read(found.path()).unwrap() == pup);
                found.done();
            }
        }
        // Without its key a locked image says what is missing.
        let e = in_picked(&iso, None, &into, &mut |_, _, _| true).unwrap_err();
        assert!(e.to_string().contains(".dkey"), "{e}");
        // A key that is missing, no key at all, or another disc's: each says so by name.
        for (text, says) in [
            (None, "disc.dkey can't be read"),
            (Some("not a key".to_owned()), "disc.dkey isn't a disc key"),
            (Some("42".repeat(16)), "for another disc"),
        ] {
            let _ = fs::remove_file(&dkey);
            if let Some(t) = text {
                fs::write(&dkey, t).unwrap();
            }
            let e = in_picked(&iso, Some(&dkey), &into, &mut |_, _, _| true).unwrap_err();
            assert!(e.to_string().contains(says), "{e}");
            // None of them matters when the file isn't locked, as on the USA disc.
            let clear = d.join("clear.iso");
            fs::write(&clear, disc(Some(&pup), false)).unwrap();
            let found = in_picked(&clear, Some(&dkey), &into, &mut |_, _, _| true);
            found.unwrap().unwrap().done();
        }
        // A dump without the folder, and an image that has gone.
        fs::write(&iso, disc(None, false)).unwrap();
        assert_eq!(
            in_picked(&iso, None, &into, &mut |_, _, _| true).unwrap(),
            None
        );
        fs::remove_file(&iso).unwrap();
        assert_eq!(of_game(&game, &into, &mut |_, _, _| true).unwrap(), None);
        assert_eq!(fs::read_dir(&into).unwrap().count(), 0);
        fs::remove_dir_all(d).unwrap();
    }

    /// The same from an image another program made.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "runs macOS's hdiutil"]
    fn an_image_made_by_the_mac_gives_it() {
        let d = scratch("hdiutil");
        for (file, data) in [("PS3_GAME/PARAM.SFO", b"\0PSF".as_slice()), (ON_DISC, PUP)] {
            fs::create_dir_all(d.join("disc").join(file).parent().unwrap()).unwrap();
            fs::write(d.join("disc").join(file), data).unwrap();
        }
        for extra in [&["-iso"][..], &["-iso", "-joliet"], &["-iso", "-udf"]] {
            let iso = d.join(format!("disc{}.iso", extra.concat()));
            let made = std::process::Command::new("hdiutil")
                .args(["makehybrid", "-quiet"])
                .args(extra)
                .arg("-o")
                .arg(&iso)
                .arg(d.join("disc"))
                .status()
                .unwrap();
            assert!(made.success());
            let found = in_picked(&iso, None, &d, &mut |_, _, _| true)
                .unwrap()
                .unwrap();
            assert_eq!(fs::read(found.path()).unwrap(), PUP, "{extra:?}");
        }
        fs::remove_dir_all(d).unwrap();
    }

    struct Image(Option<&'static [u8]>);
    impl RepairSource for Image {
        fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> aphelion_files::Result<bool> {
            assert_eq!(path, ON_DISC);
            let Some(b) = self.0 else { return Ok(false) };
            out.write_all(b)?;
            Ok(true)
        }
    }

    #[test]
    fn a_folder_is_read_where_it_is() {
        let d = scratch("folder");
        fs::create_dir_all(d.join("disc/PS3_GAME")).unwrap();
        let into = d.join("into");
        assert_eq!(
            of_game(&d.join("disc"), &into, &mut |_, _, _| true).unwrap(),
            None
        );
        let pup = d.join("disc").join("PS3_UPDATE").join("PS3UPDAT.PUP");
        fs::create_dir_all(pup.parent().unwrap()).unwrap();
        fs::write(&pup, PUP).unwrap();
        for found in [
            of_game(&d.join("disc"), &into, &mut |_, _, _| true).unwrap(),
            in_picked(&d.join("disc"), None, &into, &mut |_, _, _| true).unwrap(),
            in_picked(&pup, None, &into, &mut |_, _, _| true).unwrap(),
        ] {
            let found = found.unwrap();
            assert_eq!(found, Found::Theirs(pup.clone()));
            found.done();
            assert!(pup.is_file(), "the player's own file stays");
        }
        assert!(!into.exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_copy_is_checked_cancelled_and_cleaned_up() {
        let d = scratch("copy");
        let left = || fs::read_dir(&d).unwrap().count();
        let found = copy(&mut Image(Some(PUP)), &d, &mut |_, _, _| true)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(found.path()).unwrap(), PUP);
        found.done();
        assert_eq!(left(), 0);
        assert!(
            copy(&mut Image(None), &d, &mut |_, _, _| true)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            copy(&mut Image(Some(b"encrypted")), &d, &mut |_, _, _| true),
            Err(Error::Failed(_))
        ));
        assert!(matches!(
            copy(&mut Image(Some(PUP)), &d, &mut |_, _, _| false),
            Err(Error::Cancelled)
        ));
        assert_eq!(left(), 0);
        fs::remove_dir_all(d).unwrap();
    }
}
