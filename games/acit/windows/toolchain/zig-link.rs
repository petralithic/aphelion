//! The linker for Rust's `x86_64-pc-windows-gnullvm` when the build runs on Windows: `zig c++`
//! with the arguments zig doesn't take changed, as the shell wrapper `zig-link` that
//! zig-windows.cmake writes on other hosts (the reasons for each are there). A program and not
//! a .cmd file, because rustc puts a long command line in an `@` file, which has to be read.
//! game/CMakeLists.txt compiles it with rustc, with `ZIG_EXE` set.
use std::process::{Command, ExitCode};

/// The argument for zig, or `None` for one to leave out.
fn arg(a: &str) -> Option<String> {
    Some(match a {
        "-lmsvcrt" => return None,
        "-lsynchronization" => "-lapi-ms-win-core-synch-l1-2-0".into(),
        "-l:libunwind.a" | "--unwindlib=libunwind" => "-lunwind".into(),
        _ if a.ends_with(".def") => return None,
        _ => match a.strip_prefix("-lwindows.") {
            Some(v) => format!("-l:libwindows.{v}.a"),
            None => a.into(),
        },
    })
}

fn run() -> Result<u8, String> {
    let mut args = Vec::new();
    for a in std::env::args().skip(1) {
        if let Some(file) = a.strip_prefix('@') {
            // One argument a line, as rustc writes it.
            let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let lines: Vec<_> = text.lines().filter_map(arg).collect();
            let new = format!("{file}.zig");
            std::fs::write(&new, lines.join("\n")).map_err(|e| format!("{new}: {e}"))?;
            args.push(format!("@{new}"));
        } else {
            args.extend(arg(&a));
        }
    }
    let zig = env!("ZIG_EXE");
    let status = Command::new(zig)
        .args(["c++", "-target", "x86_64-windows-gnu"])
        .args(args)
        .status()
        .map_err(|e| format!("{zig}: {e}"))?;
    Ok(status
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(1))
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("zig-link: {e}");
            ExitCode::FAILURE
        }
    }
}
