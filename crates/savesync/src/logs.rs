//! The game's logs, sent to the player's own paired devices, so a slow or broken run on a phone can
//! be read on their computer (docs/save-sync.md "Logs").
//!
//! Off until the device whose logs they are turns it on ([`set`]). While its store is open, which it
//! is as long as a game runs, it offers its newest logs to every paired device each [`EVERY`]. A
//! device writes what it gets to `logs/<name>/` in its sync home ([`folder`]).
//!
//! A log's name says when its run began, and a log only grows, so a device answers an offer with how
//! much of that log it has and gets the rest. Nothing is sent twice, and one cut short goes on later.
//!
//! **Wire** (on [`crate::around`]'s connection, after an empty frame, which no greeting is): the
//! dialer sends an [`Offer`], the listener a `u64be` with the bytes it has, the dialer the bytes from
//! there to the offered length, the listener one byte once they are written. Only a trusted device is
//! answered.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};

use crate::nearby::{clean, recv, send};

/// How often a device offers its logs.
pub(crate) const EVERY: Duration = Duration::from_secs(60);
/// The longest wait after a device that wasn't reached: a phone's radio costs power.
pub(crate) const SLOWEST: Duration = Duration::from_mins(15);
/// How long one device may take in one pass; the rest goes in the next.
pub(crate) const PASS: Duration = Duration::from_secs(50);
/// The newest logs a device offers.
const OFFERED: usize = 3;
/// What is taken of one log, and how many logs of one device are kept.
const MAX_LOG: u64 = 32 << 20;
const KEPT: usize = 20;

/// Which folder's logs this device sends, a line in its sync home; not there, none.
const FROM: &str = "send-logs";

/// A log as it is now.
#[derive(Serialize, Deserialize)]
struct Offer {
    name: String,
    len: u64,
}

/// Sends the logs in `from` to the paired devices from now on, or with None no more.
///
/// # Errors
/// The sync home `dir` can't be written.
pub fn set(dir: &Path, from: Option<&Path>) -> io::Result<()> {
    let file = dir.join(FROM);
    match from {
        Some(from) => {
            fs::create_dir_all(dir)?;
            fs::write(file, from.to_string_lossy().as_bytes())
        }
        None => match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

/// The folder whose logs this device sends.
#[must_use]
pub fn source(dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dir.join(FROM)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.into())
}

/// Where the logs of the device called `name` go.
#[must_use]
pub fn folder(dir: &Path, name: &str) -> PathBuf {
    // A name is another device's word: no path of its own.
    let safe: String = clean(name)
        .chars()
        .map(|c| match c {
            c if c.is_alphanumeric() => c,
            ' ' | '-' | '_' => c,
            _ => '_',
        })
        .collect();
    dir.join("logs")
        .join(if safe.is_empty() { "device" } else { &safe })
}

/// Whether `name` is a run's log: `run-20261230-171503.txt`.
fn is_log(name: &str) -> bool {
    name.strip_prefix("run-")
        .and_then(|n| n.strip_suffix(".txt"))
        .is_some_and(|n| {
            n.len() == 15
                && n.bytes().enumerate().all(|(i, b)| {
                    if i == 8 {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                })
        })
}

/// The logs in `dir`, newest first.
fn logs(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| is_log(n))
        .collect();
    all.sort_unstable_by(|a, b| b.cmp(a));
    all
}

/// What there is to offer from `from`: the logs that grew since `sent` (names and lengths).
pub(crate) fn due(from: &Path, sent: &BTreeMap<String, u64>) -> Vec<(String, u64)> {
    logs(from)
        .into_iter()
        .take(OFFERED)
        .filter_map(|n| {
            let len = fs::metadata(from.join(&n)).ok()?.len().min(MAX_LOG);
            (len > 0 && sent.get(&n) != Some(&len)).then_some((n, len))
        })
        .collect()
}

fn other(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::other(e)
}

/// The dialer's side: offers one log, already past the empty frame.
pub(crate) async fn give(
    tx: &mut SendStream,
    rx: &mut RecvStream,
    from: &Path,
    name: &str,
    len: u64,
) -> io::Result<()> {
    send(
        tx,
        &Offer {
            name: name.to_owned(),
            len,
        },
    )
    .await?;
    let mut have = [0; 8];
    rx.read_exact(&mut have).await.map_err(other)?;
    let mut at = u64::from_be_bytes(have).min(len);
    let mut file = fs::File::open(from.join(name))?;
    file.seek(SeekFrom::Start(at))?;
    let mut part = vec![0; 64 << 10];
    while at < len {
        let want = usize::try_from(len - at).map_or(part.len(), |n| n.min(part.len()));
        file.read_exact(&mut part[..want])?;
        tx.write_all(&part[..want]).await.map_err(other)?;
        at += want as u64;
    }
    let mut done = [0; 1];
    rx.read_exact(&mut done).await.map_err(other)
}

/// The listener's side, for a device it trusts: writes the log to `into`.
pub(crate) async fn take(tx: &mut SendStream, rx: &mut RecvStream, into: &Path) -> io::Result<()> {
    let Offer { name, len } = recv(rx).await?;
    if !is_log(&name) || len > MAX_LOG {
        return Err(other("not a log"));
    }
    fs::create_dir_all(into)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(into.join(&name))?;
    let mut have = file.metadata()?.len();
    tx.write_all(&have.to_be_bytes()).await.map_err(other)?;
    let mut part = vec![0; 64 << 10];
    while have < len {
        let want = usize::try_from(len - have).map_or(part.len(), |n| n.min(part.len()));
        rx.read_exact(&mut part[..want]).await.map_err(other)?;
        file.write_all(&part[..want])?;
        have += want as u64;
    }
    for old in logs(into).iter().skip(KEPT) {
        let _ = fs::remove_file(into.join(old));
    }
    tx.write_all(&[1]).await.map_err(other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_runs_log_is_a_log() {
        assert!(is_log("run-20261230-171503.txt"));
        for no in [
            "run-20261230-171503.txt.bak",
            "run-../../../../x.txt",
            "run-20261230_171503.txt",
            "settings.txt",
            "",
        ] {
            assert!(!is_log(no), "{no}");
        }
    }

    #[test]
    fn a_devices_name_is_no_path() {
        let dir = Path::new("/home/sync");
        for name in ["../../etc", "/etc", "a\\b", "", ".."] {
            let f = folder(dir, name);
            assert_eq!(f.parent().unwrap(), dir.join("logs"), "{name}");
            assert!(!f.ends_with(".."), "{name}");
        }
    }
}
