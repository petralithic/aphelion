//! Prepare the version-selected host header, game_version.h, whose `APH_GAME_PROFILE_ID` names
//! the lift's game profile (game/CMakeLists.txt reads it to check the lift's hooks). The game's
//! host code is Rust now (crates/engine, which tells the versions apart at run time), so no
//! source is rewritten per version any more.
//!
//!     prepare-game-host [--root DIR] ELF OUTPUT [--profile ID|auto]

use acit_lift::{Result, default_root, profile, write_if_changed};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const UPDATE: &str = acit_lift::spu::UPDATE;

fn host_sources(profile_id: &str) -> Result<Vec<(&'static str, String)>> {
    if profile_id != UPDATE && profile_id != "BCUS98124-1.00" {
        return Err(format!("No host source implementation for {profile_id}"));
    }
    let header = format!(
        "#pragma once\n#include <stdint.h>\n#define APH_GAME_PROFILE_ID \"{profile_id}\"\n"
    );
    Ok(vec![("game_version.h", header)])
}

fn run() -> Result<()> {
    let mut root = None;
    let mut selected = "auto".to_string();
    let mut positional = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => {
                root = Some(PathBuf::from(
                    args.next().ok_or("--root needs a directory")?,
                ))
            }
            "--profile" => selected = args.next().ok_or("--profile needs an id")?,
            "-h" | "--help" => {
                println!("usage: prepare-game-host [--root DIR] ELF OUTPUT [--profile ID|auto]");
                return Ok(());
            }
            _ => positional.push(a),
        }
    }
    let [elf, output] = <[String; 2]>::try_from(positional)
        .map_err(|_| "usage: prepare-game-host [--root DIR] ELF OUTPUT [--profile ID|auto]")?;
    let root = root.unwrap_or_else(default_root);
    let profile = profile::identify(&root, Path::new(&elf), &selected, false)?;
    let prepared = host_sources(&profile.id)?;
    let out = Path::new(&output);
    fs::create_dir_all(out).map_err(|e| format!("{output}: {e}"))?;
    for (name, source) in &prepared {
        write_if_changed(&out.join(name), source.as_bytes())?;
    }
    println!("Prepared {} host sources in {output}", profile.id);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("prepare-game-host: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_names_the_profile() {
        for id in [UPDATE, "BCUS98124-1.00"] {
            let prepared = host_sources(id).unwrap();
            assert_eq!(prepared.len(), 1);
            let (name, text) = &prepared[0];
            assert_eq!(*name, "game_version.h");
            assert!(text.contains(&format!("#define APH_GAME_PROFILE_ID \"{id}\"\n")));
        }
        assert!(host_sources("BCES00726-1.00").is_err());
    }
}
