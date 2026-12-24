//! `cargo run --example fill_missing -- IMAGE.iso KEYFILE DEST`: copies the image's `PS3_GAME`
//! files that `DEST` lacks (a partial game folder) into it, decrypting with the disc key in
//! `KEYFILE` (a .dkey's text). Existing files are left alone; each file lands through a `.part`.
use aphelion_files::iso::IsoImage;
use std::fs::{self, File};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let [_, iso, key, dest] = a.as_slice() else {
        eprintln!("usage: fill_missing IMAGE.iso KEYFILE DEST");
        std::process::exit(2);
    };
    let mut image = IsoImage::open(File::open(iso).expect("open image")).expect("read image");
    let text = fs::read_to_string(key).expect("read key file");
    // Redump's key text may carry a name around the 32 hex digits; keep only the hex run.
    let hex: String = text
        .split(|c: char| !c.is_ascii_hexdigit())
        .find(|w| w.len() == 32)
        .unwrap_or("")
        .to_string();
    image.set_disc_key(&hex).expect("disc key");
    let dest = Path::new(dest);
    let (mut n, mut bytes, mut kept) = (0u64, 0u64, 0u64);
    let files: Vec<_> = image
        .files()
        .iter()
        .filter(|e| e.path.starts_with("PS3_GAME/"))
        .cloned()
        .collect();
    for e in &files {
        // APFS is case-insensitive by default, so the existing mixed-case tree matches.
        if dest.join(&e.path).exists() {
            kept += 1;
            continue;
        }
        image
            .extract_to(e, dest, None)
            .unwrap_or_else(|err| panic!("{}: {err}", e.path));
        n += 1;
        bytes += e.size;
        if n % 200 == 0 {
            println!("{n} files, {:.1} GB", bytes as f64 / 1e9);
        }
    }
    println!(
        "done: {n} files added ({:.2} GB), {kept} already there",
        bytes as f64 / 1e9
    );
}
