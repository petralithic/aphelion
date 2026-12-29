//! Puts a ready update 1.20 where the game reads it. It comes from the app itself (the player's own
//! build carries their update in `Aphelion.app/update`) or from [`crate::run`].

use aphelion_files::update;
use game_prep::{Error, Result, expected};
use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// The files an update has to be, by SHA-256. Tests put made-up ones here.
#[derive(Clone, Copy)]
pub struct Wanted<'a> {
    /// Beside the program. `PARAM.SFO` has to be there; the others only have to be right when they
    /// are, since a player's own copy can lack them and the game doesn't read them.
    pub files: &'a [(&'a str, &'a str)],
    pub program: &'a str,
}

/// Update 1.20's own.
pub const UPDATE_120: Wanted<'static> = Wanted {
    files: &expected::UPDATE_FILES,
    program: expected::PROGRAM,
};

/// Puts the update in `from` in place at `install` (`dev_hdd0/game/BCUS98124`).
///
/// With a good one there nothing changes and it answers false; with only the program missing or
/// wrong, only that is put. Whatever stops it, the update that was there stays, or comes back with
/// the next call.
pub fn place(from: &Path, install: &Path, wanted: Wanted<'_>) -> Result<bool> {
    // Two at once would clear away each other's copies.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    // One that was cut short.
    update::recover(install)?;
    update::forget_incoming(install)?;
    if update::is_ready(install, wanted.program) {
        return Ok(false);
    }
    let program = update::program(from).ok_or(Error::WrongFile)?;
    if update::validate(install).is_ok() {
        update::forget_staged(install);
        update::put_program(&program, install, wanted.program)?;
        return Ok(true);
    }
    let incoming = update::incoming(install)?;
    let placed = fill(from, &program, &incoming, wanted)
        .and_then(|()| update::swap(&incoming, install).map_err(Error::from));
    if placed.is_err() {
        let _ = fs::remove_dir_all(&incoming);
    }
    placed.map(|()| true)
}

/// A checked copy of the update in `from`, and of nothing else that may be in there.
fn fill(from: &Path, program: &Path, into: &Path, wanted: Wanted<'_>) -> Result<()> {
    update::put_program(program, into, wanted.program)?;
    for &(name, sha256) in wanted.files {
        let (source, copy) = (from.join(name), into.join(name));
        if name != "PARAM.SFO" && !source.exists() {
            continue;
        }
        fs::copy(&source, &copy)?;
        if !game_prep::is(&copy, sha256) {
            return Err(Error::WrongFile);
        }
    }
    update::validate(into)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;

    /// A made-up `PARAM.SFO` of the game at this version.
    fn sfo(version: &str) -> Vec<u8> {
        let keys = b"APP_VER\0TITLE_ID\0";
        let values = format!("{version}\0BCUS98124\0");
        let start = u32::try_from(20 + 2 * 16).unwrap();
        let mut d = b"\0PSF\x01\x01\0\0".to_vec();
        for n in [start, start + 17, 2] {
            d.extend(n.to_le_bytes());
        }
        for (key, len, at) in [(0u16, 6u32, 0u32), (8, 10, 6)] {
            d.extend(key.to_le_bytes());
            d.extend([4, 2]);
            for n in [len, len, at] {
                d.extend(n.to_le_bytes());
            }
        }
        d.extend(keys);
        d.extend(values.as_bytes());
        d
    }

    /// The smallest program that passes for a PS3 one, ending in `mark`.
    fn elf(mark: u8) -> Vec<u8> {
        let mut d = vec![0u8; 0x100];
        d[..7].copy_from_slice(b"\x7fELF\x02\x02\x01");
        // Type, machine, header sizes and count; then the load segment's type, offset, address, sizes.
        for (at, byte) in [(17, 2), (19, 21), (39, 64), (53, 64), (55, 56), (57, 1)] {
            d[at] = byte;
        }
        for (at, byte) in [(67, 1), (79, 0x80), (85, 1), (103, 0x40), (111, 0x40)] {
            d[at] = byte;
        }
        d[0xff] = mark;
        d
    }

    fn hash(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        Sha256::digest(bytes)
            .iter()
            .fold(String::new(), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            })
    }

    /// A made-up update in a folder of its own, beside where it goes.
    struct Made {
        dir: PathBuf,
        from: PathBuf,
        install: PathBuf,
        files: Vec<(&'static str, String)>,
        program: String,
    }

    impl Made {
        fn new(name: &str) -> Self {
            let dir = crate::tests::scratch(name);
            let (from, install) = (dir.join("ready"), dir.join("dev_hdd0/game/BCUS98124"));
            fs::create_dir_all(from.join("USRDIR")).unwrap();
            let bytes = [
                ("PARAM.SFO", sfo("01.20")),
                ("ICON0.PNG", b"icon".to_vec()),
                ("USRDIR/EBOOT.BIN", b"locked".to_vec()),
            ];
            for (name, bytes) in &bytes {
                fs::write(from.join(name), bytes).unwrap();
            }
            // As get-update leaves it.
            fs::write(from.join("USRDIR/EBOOT.elf"), elf(1)).unwrap();
            Self {
                files: bytes.map(|(n, b)| (n, hash(&b))).to_vec(),
                program: hash(&elf(1)),
                dir,
                from,
                install,
            }
        }
        fn place(&self) -> Result<bool> {
            let files: Vec<_> = self.files.iter().map(|(n, h)| (*n, h.as_str())).collect();
            let wanted = Wanted {
                files: &files,
                program: &self.program,
            };
            place(&self.from, &self.install, wanted)
        }
        fn good(&self) -> bool {
            let game = self.install.parent().unwrap();
            let left = fs::read_dir(game).is_ok_and(|d| d.count() == 1);
            let staged = fs::read_dir(self.install.join("USRDIR")).is_ok_and(|d| {
                d.flatten()
                    .any(|e| e.file_name().to_string_lossy().ends_with(".pending"))
            });
            left && !staged && update::is_ready(&self.install, &self.program)
        }
        /// An update of this version at `at`.
        fn put(&self, at: &str, version: &str, program: Option<u8>) {
            let at = self.install.with_file_name(at);
            fs::create_dir_all(at.join("USRDIR")).unwrap();
            fs::write(at.join("PARAM.SFO"), sfo(version)).unwrap();
            if let Some(mark) = program {
                fs::write(at.join("USRDIR/EBOOT.elf"), elf(mark)).unwrap();
            }
        }
    }

    impl Drop for Made {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const HERE: &str = "BCUS98124";

    #[test]
    fn it_goes_where_there_is_nothing_and_then_stays() {
        let made = Made::new("place-nothing");
        fs::write(made.from.join("other"), b"not the update's").unwrap();
        assert!(made.place().unwrap());
        assert!(made.good());
        assert_eq!(fs::read(made.install.join("ICON0.PNG")).unwrap(), b"icon");
        assert!(made.install.join("USRDIR/EBOOT.ELF").is_file());
        assert!(!made.install.join("other").exists());
        // A good one is left alone, whatever is offered.
        fs::write(made.install.join("mine"), b"kept").unwrap();
        fs::remove_dir_all(&made.from).unwrap();
        assert!(!made.place().unwrap());
        assert!(made.good() && made.install.join("mine").exists());
    }

    #[test]
    fn an_older_or_broken_one_is_replaced_whole() {
        let made = Made::new("place-older");
        made.put(HERE, "01.10", Some(1));
        fs::write(made.install.join("old"), b"1.10's").unwrap();
        assert!(made.place().unwrap());
        assert!(made.good() && !made.install.join("old").exists());
        fs::write(made.install.join("PARAM.SFO"), b"half").unwrap();
        assert!(made.place().unwrap());
        assert!(made.good());
    }

    #[test]
    fn only_the_program_is_put_when_only_it_is_wrong() {
        for program in [None, Some(2)] {
            let made = Made::new("place-program");
            made.put(HERE, "01.20", program);
            fs::write(made.install.join("mine"), b"kept").unwrap();
            assert!(made.place().unwrap());
            assert!(made.good() && made.install.join("mine").exists());
        }
    }

    #[test]
    fn a_wrong_update_changes_nothing() {
        for (name, bytes) in [
            ("PARAM.SFO", sfo("01.10")),
            ("ICON0.PNG", b"another".to_vec()),
            ("USRDIR/EBOOT.elf", elf(3)),
        ] {
            let made = Made::new("place-wrong");
            made.put(HERE, "01.10", Some(4));
            fs::write(made.from.join(name), bytes).unwrap();
            assert!(made.place().is_err(), "{name}");
            assert_eq!(
                fs::read(made.install.join("PARAM.SFO")).unwrap(),
                sfo("01.10")
            );
            assert_eq!(
                fs::read_dir(made.install.parent().unwrap())
                    .unwrap()
                    .count(),
                1
            );
        }
        // A player's own copy without the picture will do; without PARAM.SFO it is no update.
        let made = Made::new("place-lacks");
        fs::remove_file(made.from.join("ICON0.PNG")).unwrap();
        assert!(made.place().unwrap() && made.good());
        fs::remove_dir_all(&made.install).unwrap();
        fs::remove_file(made.from.join("PARAM.SFO")).unwrap();
        assert!(made.place().is_err() && !made.install.exists());
    }

    #[test]
    fn stopped_at_any_step_the_next_call_ends_it() {
        // While copying: part of the new one beside the older one.
        let made = Made::new("place-stopped");
        made.put(HERE, "01.10", Some(4));
        made.put(".BCUS98124.incoming", "01.20", None);
        assert!(made.place().unwrap() && made.good());
        // Between the two renames: nothing in place, the older one set aside, the new one whole.
        fs::rename(
            &made.install,
            made.install.with_file_name(".BCUS98124.incoming"),
        )
        .unwrap();
        made.put(".BCUS98124.old", "01.10", Some(4));
        assert!(made.place().unwrap() && made.good());
        // Before the older one was deleted.
        made.put(".BCUS98124.old", "01.10", Some(4));
        assert!(!made.place().unwrap() && made.good());
        // While the program alone was put: the wrong one gone, the new one not yet named.
        let program = made.install.join("USRDIR/EBOOT.ELF");
        fs::rename(&program, made.install.join("USRDIR/.eboot-1-2.pending")).unwrap();
        assert!(made.place().unwrap() && made.good());
    }
}
