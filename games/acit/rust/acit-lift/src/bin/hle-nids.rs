//! hle-nids: the firmware import table of a build from a checkout (game/CMakeLists.txt); a
//! release kit carries one the packagers made.
//!
//! `hle-nids PS3RECOMP_DIR OUT` writes OUT, a C++ source that registers every firmware function
//! the runtime at `PS3RECOMP_DIR` still defines in C under its NID (Perihelion's
//! `tools::hle_nids`); the Rust ones register themselves.

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [runtime, out] = args.as_slice() else {
        eprintln!("usage: hle-nids PS3RECOMP_DIR OUT");
        return ExitCode::from(2);
    };
    match perihelion_compiler::tools::hle_nids::run(runtime, true, &[], out) {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("hle-nids: {e}");
            ExitCode::from(1)
        }
    }
}
