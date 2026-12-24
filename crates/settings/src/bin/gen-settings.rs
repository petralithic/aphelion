//! Writes the Android launcher's settings file from the shared table. `--menu desktop` or
//! `--menu android` prints the in-game menu's rows instead, for Perihelion's picture tool.

use aphelion_settings::{KOTLIN_PATH, kotlin, root};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--menu") {
        let android = args.get(1).is_some_and(|a| a == "android");
        print!("{}", aphelion_settings::menu::for_pictures(android));
        return Ok(());
    }
    std::fs::write(root().join(KOTLIN_PATH), kotlin())?;
    println!("wrote {KOTLIN_PATH}");
    Ok(())
}
