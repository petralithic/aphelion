//! Unpacks a PS3 game disc's `PS3_GAME` folder and opens its program, for looking at a game
//! Aphelion doesn't play yet:
//!
//! `cargo run --release -p aphelion-game-prep --example open_disc -- DISC.iso KEY.dkey OUT`
//!
//! `OUT` gets the files and `EBOOT.ELF`. The key is read from its file and never printed.

use aphelion_files::iso::IsoImage;
use game_prep::{keys, prepare};
use std::error::Error;
use std::fs::{self, File};
use std::path::Path;

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [iso, key, out] = args.as_slice() else {
        return Err("usage: open_disc DISC.iso KEY.dkey OUT".into());
    };
    let out = Path::new(out);
    let mut disc = IsoImage::open(File::open(iso)?)?;
    disc.set_disc_key(&fs::read_to_string(key).map_err(|_| "the key file isn't text")?)?;

    let program = disc
        .find("PS3_GAME/USRDIR/EBOOT.BIN")
        .ok_or("the disc has no PS3_GAME/USRDIR/EBOOT.BIN")?;
    let program = disc.read(program, 64 << 20)?;
    // A wrong key shows here, before anything is written.
    if !program.starts_with(b"SCE\0") {
        return Err("the key doesn't open this disc".into());
    }
    let (mut files, mut bytes) = (0, 0);
    for entry in disc.files() {
        if entry.path.to_ascii_uppercase().starts_with("PS3_GAME/") {
            disc.extract_to(entry, out, None)?;
            files += 1;
            bytes += entry.size;
        }
    }
    println!("{files} files, {bytes} bytes");

    let list = keys::fetch(&mut |_| true)?;
    let elf = prepare::disc_program(&program, &list, &mut |_, _, _| true)?;
    fs::write(out.join("EBOOT.ELF"), &elf)?;
    println!("EBOOT.ELF: {} bytes", elf.len());
    Ok(())
}
