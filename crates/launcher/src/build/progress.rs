//! What `aphelion build` tells the player, or the program driving it.
//!
//! Plain mode prints a line per stage, a percentage when it moves by a whole percent, and the
//! tools' own output indented. `--progress-json` prints one JSON object per line on stdout
//! instead, for a GUI to read:
//!
//! ```text
//! {"event":"stage","stage":"lift","index":3,"total":6,"title":"Lifting the game's code"}
//! {"event":"progress","stage":"lift","percent":42.5,"overall":51.3}
//! {"event":"log","stage":"lift","line":"..."}
//! {"event":"skipped","stage":"lift","reason":"unchanged since the last build"}
//! {"event":"done","binary":"/.../builds/latest/acit","seconds":1234.5}
//! {"event":"error","stage":"compile","code":"disk-full","message":"..."}
//! ```
//!
//! `message` is for people and may change; `code` doesn't ([`super::Code`]).
//!
//! `overall` weighs each stage by how long it usually takes ([`Stage::weight`]).

use std::io::Write;
use std::time::{Duration, Instant};

/// The build's stages, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Check,
    Toolchain,
    Lift,
    Compile,
    Verify,
    Install,
}

impl Stage {
    pub const ALL: [Self; 6] = [
        Self::Check,
        Self::Toolchain,
        Self::Lift,
        Self::Compile,
        Self::Verify,
        Self::Install,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Toolchain => "toolchain",
            Self::Lift => "lift",
            Self::Compile => "compile",
            Self::Verify => "verify",
            Self::Install => "install",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Check => "Checking the game data",
            Self::Toolchain => "Getting the compiler tools",
            Self::Lift => "Lifting the game's code",
            Self::Compile => "Compiling the game",
            Self::Verify => "Checking the build",
            Self::Install => "Installing the build",
        }
    }

    /// Share of a whole build's time, in percent (a first build on an M1 Pro).
    const fn weight(self) -> f64 {
        match self {
            Self::Check | Self::Verify | Self::Install => 1.0,
            Self::Toolchain => 2.0,
            Self::Lift => 7.0,
            Self::Compile => 88.0,
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }
}

pub struct Progress {
    json: bool,
    stage: Stage,
    shown: f64,
    start: Instant,
}

/// The launcher reading this can end without a word, and one big file compiles for minutes with
/// nothing to say: an empty line now and then finds out.
pub fn end_with_the_launcher(every: Duration) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(every);
            let mut out = std::io::stdout().lock();
            let told = out.write_all(b"\n").and_then(|()| out.flush());
            drop(out);
            if told.is_err() {
                stop_everything();
            }
        }
    });
}

/// Ends this build with every tool it started. What is done stays for the next one.
fn stop_everything() -> ! {
    #[cfg(unix)]
    // SAFETY: plain calls. The launcher starts a build as its own group's leader, and only then
    // is the group ours to end.
    unsafe {
        if libc::getpgrp() == libc::getpid() {
            libc::killpg(0, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &std::process::id().to_string()])
            .status();
    }
    std::process::exit(1);
}

/// `s` as a JSON string literal.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

impl Progress {
    pub fn new(json: bool) -> Self {
        Self {
            json,
            stage: Stage::Check,
            shown: -1.0,
            start: Instant::now(),
        }
    }

    fn emit(&self, line: &str) {
        let mut out = std::io::stdout().lock();
        let told = writeln!(out, "{line}").and_then(|()| out.flush());
        if told.is_err() && self.json {
            // The launcher that reads this is gone, and nobody could stop the build any more.
            stop_everything();
        }
    }

    fn overall(&self, percent: f64) -> f64 {
        let done: f64 = Stage::ALL[..self.stage.index()]
            .iter()
            .map(|s| s.weight())
            .sum();
        let total: f64 = Stage::ALL.iter().map(|s| s.weight()).sum();
        (done + self.stage.weight() * percent / 100.0) * 100.0 / total
    }

    pub fn stage(&mut self, stage: Stage) {
        self.stage = stage;
        self.shown = -1.0;
        let (index, total) = (stage.index() + 1, Stage::ALL.len());
        if self.json {
            self.emit(&format!(
                "{{\"event\":\"stage\",\"stage\":\"{}\",\"index\":{index},\"total\":{total},\"title\":{}}}",
                stage.id(),
                json_string(stage.title())
            ));
        } else {
            self.emit(&format!("== {index}/{total} {}", stage.title()));
        }
    }

    /// The current stage is `percent` done (0 to 100).
    pub fn percent(&mut self, percent: f64) {
        let percent = percent.clamp(0.0, 100.0);
        if (percent - self.shown).abs() < 1.0 && percent < 100.0 {
            return;
        }
        self.shown = percent;
        if self.json {
            self.emit(&format!(
                "{{\"event\":\"progress\",\"stage\":\"{}\",\"percent\":{percent:.1},\"overall\":{:.1}}}",
                self.stage.id(),
                self.overall(percent)
            ));
        } else {
            self.emit(&format!("   {percent:.0}%"));
        }
    }

    pub fn log(&self, line: &str) {
        if self.json {
            self.emit(&format!(
                "{{\"event\":\"log\",\"stage\":\"{}\",\"line\":{}}}",
                self.stage.id(),
                json_string(line)
            ));
        } else {
            self.emit(&format!("   {line}"));
        }
    }

    pub fn skipped(&mut self, reason: &str) {
        if self.json {
            self.emit(&format!(
                "{{\"event\":\"skipped\",\"stage\":\"{}\",\"reason\":{}}}",
                self.stage.id(),
                json_string(reason)
            ));
        } else {
            self.emit(&format!("   skipped: {reason}"));
        }
        self.percent(100.0);
    }

    pub fn done(&self, binary: &str) {
        self.finish(
            binary,
            "Built and installed {binary} in {min} min; play it with `aphelion play`.",
        );
    }

    /// `done` for a build the player installs themselves (iOS), with what to do next.
    pub fn built(&self, binary: &str, next: &str) {
        self.finish(binary, &format!("Built {{binary}} in {{min}} min; {next}"));
    }

    fn finish(&self, binary: &str, text: &str) {
        let seconds = self.start.elapsed().as_secs_f64();
        if self.json {
            self.emit(&format!(
                "{{\"event\":\"done\",\"binary\":{},\"seconds\":{seconds:.1}}}",
                json_string(binary)
            ));
        } else {
            self.emit(
                &text
                    .replace("{binary}", binary)
                    .replace("{min}", &format!("{:.0}", seconds / 60.0)),
            );
        }
    }

    pub fn error(&self, error: &super::Error) {
        if self.json {
            self.emit(&format!(
                "{{\"event\":\"error\",\"stage\":\"{}\",\"code\":\"{}\",\"message\":{}}}",
                self.stage.id(),
                error.code().id(),
                json_string(&error.to_string())
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This test starts itself again as a build with nothing to say, then stops listening.
    #[test]
    fn a_silent_build_ends_with_its_launcher() {
        const CHILD: &str = "APH_TEST_SILENT_BUILD";
        if std::env::var_os(CHILD).is_some() {
            end_with_the_launcher(Duration::from_millis(50));
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "--nocapture"])
            .arg("build::progress::tests::a_silent_build_ends_with_its_launcher")
            .env(CHILD, "1")
            .stdout(std::process::Stdio::piped());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut child, 0);
        let mut child = child.spawn().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(child.try_wait().unwrap().is_none(), "it ended while read");
        drop(child.stdout.take());
        let since = Instant::now();
        while child.try_wait().unwrap().is_none() {
            if since.elapsed() > Duration::from_secs(20) {
                let _ = child.kill();
                panic!("it went on with nobody reading");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn escapes_json() {
        assert_eq!(json_string("a\"b\\c\nd\u{1}"), "\"a\\\"b\\\\c\\nd\\u0001\"");
    }

    #[test]
    fn overall_weighs_stages() {
        let mut p = Progress::new(true);
        p.stage = Stage::Lift;
        let start = p.overall(0.0);
        let end = p.overall(100.0);
        assert!((start - 3.0).abs() < 1e-9, "{start}");
        assert!((end - 10.0).abs() < 1e-9, "{end}");
        p.stage = Stage::Install;
        assert!((p.overall(100.0) - 100.0).abs() < 1e-9);
    }
}
