//! Runs a build tool with its output forwarded, line by line, to [`Progress`].

use super::progress::Progress;
use super::{Error, Result};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn forward(pipe: impl Read + Send + 'static, tx: mpsc::Sender<String>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        for line in BufReader::new(pipe)
            .split(b'\n')
            .map_while(std::io::Result::ok)
        {
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            if tx.send(line).is_err() {
                break;
            }
        }
    })
}

/// Runs `cmd` to completion, handing each line it prints (stdout and stderr, as they come)
/// to `on_line`. A non-zero exit is an error naming `what`.
pub fn run(
    what: &str,
    cmd: &mut Command,
    progress: &mut Progress,
    mut on_line: impl FnMut(&str, &mut Progress),
) -> Result<()> {
    run_watched(what, cmd, progress, |line, p| {
        if let Some(line) = line {
            on_line(line, p);
        }
    })
}

/// [`run`], which also calls `on_line` with `None` after each second without a line.
pub fn run_watched(
    what: &str,
    cmd: &mut Command,
    progress: &mut Progress,
    mut on_line: impl FnMut(Option<&str>, &mut Progress),
) -> Result<()> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Error::msg(format!(
                "couldn't start {what} ({:?}): {e}",
                cmd.get_program()
            ))
        })?;
    let (tx, rx) = mpsc::channel();
    let readers = [
        child.stdout.take().map(|p| forward(p, tx.clone())),
        child.stderr.take().map(|p| forward(p, tx)),
    ];
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(line) => on_line(Some(&line), progress),
            Err(mpsc::RecvTimeoutError::Timeout) => on_line(None, progress),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    for r in readers.into_iter().flatten() {
        let _ = r.join();
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::msg(format!(
            "{what} failed ({status}); its output is above"
        )))
    }
}

/// [`run`], logging every line.
pub fn logged(what: &str, cmd: &mut Command, progress: &mut Progress) -> Result<()> {
    run(what, cmd, progress, |line, p| p.log(line))
}
