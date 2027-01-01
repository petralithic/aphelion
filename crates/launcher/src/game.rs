//! `aphelion import-game SOURCE [--game-data DIR] [--dkey FILE]`: imports the disc's game into
//! the game data's `game/PS3_GAME` from a `.zip` (the disc folder zipped, or `PS3_GAME` at its
//! root, at any depth) or a `.iso` (with its `.dkey` when encrypted). A plain folder needs no
//! import: `aphelion setup --game-data DIR` uses it where it is.
//!
//! The files are staged and checked beside the current game and swapped in only when complete
//! (crates/game-files, the same code as the Android launcher's import), so a failed or
//! interrupted import (Ctrl-C) leaves the current game as it was, and the same import carries on
//! from where it stopped.

use crate::home::Home;
use crate::os::free_bytes;
use aphelion_files::game_import::{OnStop, StageOptions};
use aphelion_files::iso::IsoImage;
use aphelion_files::level_check::{self, Recorded};
use aphelion_files::zip::{GameZip, Layout};
use aphelion_files::{Error, game_import, zip};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const USAGE: &str =
    "usage: aphelion import-game SOURCE.zip|SOURCE.iso [--game-data DIR] [--dkey FILE]";

/// Set by the SIGINT/SIGTERM handler, read by the progress callback. SeqCst: nothing else is
/// shared with the handler.
pub static STOP: AtomicBool = AtomicBool::new(false);

pub extern "C" fn stop(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

/// A zip: a local-file header (or an empty archive's end record) at offset 0, or, for a
/// self-extracting or otherwise prefixed zip, an end-of-central-directory record in the file's
/// last 64 KiB + 22 bytes (the record's size plus its longest comment) whose comment ends
/// exactly at the end of the file. A disc image (`CD001` at 0x8001) is never a zip, whatever
/// bytes its last sectors hold. The zip reader finds the prefix itself.
fn is_zip(source: &Path) -> io::Result<bool> {
    let mut file = File::open(source)?;
    let mut magic = [0u8; 4];
    // read_exact: a plain read may return fewer bytes than asked even on a large file.
    let whole = file.read_exact(&mut magic).is_ok();
    if whole && (magic == *b"PK\x03\x04" || magic == *b"PK\x05\x06") {
        return Ok(true);
    }
    let len = file.metadata()?.len();
    let mut iso = [0u8; 5];
    if len >= 0x8006 {
        file.seek(SeekFrom::Start(0x8001))?;
        file.read_exact(&mut iso)?;
        if iso == *b"CD001" {
            return Ok(false);
        }
    }
    let tail = len.min(65_535 + 22);
    file.seek(SeekFrom::Start(len - tail))?;
    let mut buf = Vec::with_capacity(usize::try_from(tail).unwrap_or(0));
    file.take(tail).read_to_end(&mut buf)?;
    Ok(buf.len() >= 22
        && (0..=buf.len() - 22).rev().any(|i| {
            buf[i..i + 4] == *b"PK\x05\x06"
                && i + 22 + usize::from(u16::from_le_bytes([buf[i + 20], buf[i + 21]])) == buf.len()
        }))
}

fn error(e: Error) -> io::Error {
    match e {
        Error::Io(e) => e,
        Error::KeyRequired => io::Error::other(
            "the ISO's game files are encrypted; pass the .dkey from your own dump with --dkey FILE",
        ),
        other => io::Error::other(other.to_string()),
    }
}

pub fn main(args: &[OsString]) -> io::Result<()> {
    let mut source = None;
    let mut game_data = None;
    let mut dkey = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("--game-data") => game_data = it.next().map(PathBuf::from),
            Some("--dkey") => dkey = it.next().map(PathBuf::from),
            Some("--help" | "-h") => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if source.is_none() => source = Some(PathBuf::from(arg)),
            _ => return Err(io::Error::other(USAGE)),
        }
    }
    let source = source.ok_or_else(|| io::Error::other(USAGE))?;
    if source.is_dir() {
        return Err(io::Error::other(
            "a folder needs no import: point Aphelion at it with `aphelion setup --game-data DIR` (DIR holds game/PS3_GAME)",
        ));
    }
    let game_data = match game_data {
        Some(dir) => dir,
        None => Home::load()?.game_data,
    };
    let base = game_data.join("game");
    fs::create_dir_all(&base)?;
    let base = crate::os::canonical(&base)?;
    let free = free_bytes(&base)?;
    crate::import::refuse_while_playing()?;

    STOP.store(false, Ordering::SeqCst);
    let handler = stop as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    let old_int = unsafe { libc::signal(libc::SIGINT, handler) };
    let old_term = unsafe { libc::signal(libc::SIGTERM, handler) };
    let started = Instant::now();
    let mut shown = u64::MAX;
    let mut progress = |path: &str, done: u64, total: u64| {
        let percent = (done * 100).checked_div(total).unwrap_or(0);
        if percent != shown {
            shown = percent;
            eprint!("\r{percent:3}%  {}  {path:.60}\x1b[K", size(done));
            let _ = io::stderr().flush();
        }
        !STOP.load(Ordering::SeqCst)
    };
    let zipped = is_zip(&source)?;
    let image = source.canonicalize()?;
    let record = if zipped {
        Recorded::Zip(image)
    } else {
        Recorded::Iso {
            image,
            dkey: dkey.as_deref().map(Path::canonicalize).transpose()?,
        }
    };
    let options = StageOptions {
        free_bytes: free,
        on_stop: OnStop::Keep,
        source: Some(&record),
    };
    let staged = (|| -> io::Result<(PathBuf, u64)> {
        if zipped {
            let mut archive = GameZip::open(File::open(&source)?).map_err(error)?;
            if archive.layout() == Layout::Update {
                return Err(io::Error::other(
                    "this zip holds update 1.20; on the desktop the update goes in the game data's update/ folder with its decrypted EBOOT.ELF",
                ));
            }
            zip::stage(
                &mut archive,
                &aphelion_games::ACIT,
                &base,
                &options,
                &mut progress,
            )
            .map_err(error)
        } else {
            let mut image = IsoImage::open(File::open(&source)?).map_err(error)?;
            if let Some(key) = &dkey {
                image
                    .set_disc_key(&fs::read_to_string(key)?)
                    .map_err(error)?;
            }
            game_import::stage(
                &image,
                &aphelion_games::ACIT,
                &base,
                &options,
                &mut progress,
            )
            .map_err(error)
        }
    })();
    // SAFETY: restores the dispositions saved above.
    unsafe {
        libc::signal(libc::SIGINT, old_int);
        libc::signal(libc::SIGTERM, old_term);
    }
    eprintln!();
    if STOP.load(Ordering::SeqCst) && staged.is_err() {
        return Err(io::Error::other(
            "stopped; the current game is as it was. Run the same import again to carry on from here.",
        ));
    }
    let (stage, copied) = staged?;
    game_import::commit(&base, &stage).map_err(error)?;
    // The game is in place by now: a level the source itself lacks or has damaged is a warning
    // here, not a failed import.
    match level_check::check_levels(&base, &level_check::DISC_LEVELS, None, &mut |l| {
        eprintln!("{l}");
    }) {
        Ok(report) => {
            for w in report.warnings {
                eprintln!("[levels] {w}: not the disc's copy");
            }
        }
        Err(e) => eprintln!("[levels] warning, the source looks damaged: {e}"),
    }
    println!(
        "Imported {} into {} in {:.0} s.",
        size(copied),
        base.join("PS3_GAME").display(),
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn size(b: u64) -> String {
    format!("{:.2} GB", b as f64 / 1e9)
}

#[cfg(test)]
mod zip_detect_tests {
    use super::is_zip;

    fn check(bytes: &[u8]) -> bool {
        let dir = std::env::temp_dir().join(format!("aph-is-zip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}.bin", bytes.len()));
        std::fs::write(&path, bytes).unwrap();
        let r = is_zip(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        r
    }

    #[test]
    fn prefixed_zip_is_found_by_its_end_record() {
        let mut eocd = b"PK\x05\x06".to_vec();
        eocd.resize(22, 0);
        assert!(check(&eocd));
        let mut sfx = vec![0x4D, 0x5A];
        sfx.resize(100_000, 0);
        sfx.extend_from_slice(&eocd);
        assert!(check(&sfx));
        assert!(!check(&vec![0u8; 100_000]));
        assert!(!check(b"PK"));
    }

    #[test]
    fn stray_end_record_bytes_are_not_a_zip() {
        // An image whose last sectors hold the signature but no end record that reaches the end.
        let mut iso = vec![0u8; 100_001];
        iso[0x8001..0x8006].copy_from_slice(b"CD001");
        iso[99_000..99_004].copy_from_slice(b"PK\x05\x06");
        assert!(!check(&iso));
        iso[0x8001..0x8006].copy_from_slice(b"XXXXX");
        assert!(!check(&iso));
    }
}
