//! read-log: what a game log says, in short: the frame limit, the frame rate by place, heat and
//! power, the busiest threads and the worst frames (docs/logs.md).
//!
//! Usage: read-log LOG...

use aphelion_frame_profile::runlog::runs;
use std::process::ExitCode;

fn main() -> ExitCode {
    let files: Vec<_> = std::env::args_os().skip(1).collect();
    if files.is_empty() {
        eprintln!("usage: read-log LOG...");
        return ExitCode::from(2);
    }
    for f in files {
        let name = f.display();
        // A log may hold any bytes.
        let log = match std::fs::read(&f) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                eprintln!("{name}: {e}");
                return ExitCode::FAILURE;
            }
        };
        let all = runs(&log);
        if all.is_empty() {
            println!("{name}: no [perf] lines");
        }
        for (i, r) in all.iter().enumerate() {
            println!(
                "==== {name}, run {} of {}\n{}",
                i + 1,
                all.len(),
                r.report()
            );
        }
    }
    ExitCode::SUCCESS
}
