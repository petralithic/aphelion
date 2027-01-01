//! Writes the phone launchers' copies of the game list.

use aphelion_games::tables::{FILES, root};

fn main() -> std::io::Result<()> {
    for (path, text) in FILES {
        std::fs::write(root().join(path), text())?;
        println!("wrote {path}");
    }
    Ok(())
}
