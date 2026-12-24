//! `texture-pack`: makes and checks a texture pack folder (crates/engine texpack.rs).
//!
//! ```text
//! texture-pack init DIR    write DIR/pack.txt (format 1, hash rsx-content-1) if missing
//! texture-pack check DIR   check pack.txt, every PNG's name and that it decodes
//! ```

use std::path::Path;
use std::process::ExitCode;

use aphelion_engine::texpack;

const USAGE: &str = "\
texture-pack init DIR    write DIR/pack.txt (format 1, hash rsx-content-1) if it is missing
texture-pack check DIR   check pack.txt, that every PNG is named <hash>-<w>x<h>-<fmt>.png and
                         decodes; warn on sizes or formats no game texture has";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, dir) = match args.as_slice() {
        [c, d] => (c.as_str(), Path::new(d)),
        [c] if matches!(c.as_str(), "help" | "--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match cmd {
        "init" => match texpack::init(dir) {
            Ok(true) => {
                println!("wrote {}", dir.join("pack.txt").display());
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("{} is already there", dir.join("pack.txt").display());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("texture-pack init: {e}");
                ExitCode::FAILURE
            }
        },
        "check" => match texpack::check(dir) {
            Ok(r) => {
                for w in &r.warnings {
                    println!("warning: {w}");
                }
                for e in &r.errors {
                    println!("error: {e}");
                }
                println!(
                    "{} images, {} errors, {} warnings",
                    r.images,
                    r.errors.len(),
                    r.warnings.len()
                );
                if r.errors.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("texture-pack check: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
