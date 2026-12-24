//! Save sync directly between devices over iroh, with meld (`~/Projects/meld`,
//! docs/save-sync.md "Device to device").
//!
//! Each slot is a `meld::Heads` item keyed by its folder name, whose content is the slot's files.
//! Devices pair once with a ticket, then sync whenever one of them syncs and the other (or an
//! always-on `meld-peer`) is reachable: no account, no server, no Tailscale. When two devices
//! wrote a slot concurrently, the item holds both versions until a device settles them with the
//! slot's game merge ([`crate::games::Game::merge`], else the newer play time) and writes the
//! result, which replaces both everywhere.
//!
//! The sync home (`APH_SAVESYNC_HOME`) keeps this device's key, its paired devices, the meld
//! store, and `mirror/`: the settled slots as folders, which [`Transport::slots`] and
//! [`Transport::fetch`] read so the rest of savesync treats it like any other store.

#![allow(
    clippy::missing_errors_doc,
    reason = "every error is an io::Error with its message"
)]

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use meld::home::Home;
use meld::net::{Node, Relays, Ticket};
use meld::{Heads, Stamp, Store};

use crate::{
    Slot, Transport, copy_slot_files, games, read_savedata, read_slot, set_slot_time, slot_files,
    slot_time,
};

/// How long one device gets to answer a sync.
const WAIT: Duration = Duration::from_secs(8);

/// Set while a game is about to start: no network wait in this process outlasts it ([`hurry`]).
static HURRY: AtomicBool = AtomicBool::new(false);
static HURRIED: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// `true` ends every network wait in this process now and lets none start, so a sync in progress
/// finishes with what it has (the devices it didn't reach get it at the next sync); `false`
/// allows them again.
pub fn hurry(on: bool) {
    HURRY.store(on, Ordering::SeqCst);
    if on {
        HURRIED.notify_waiters();
    }
}

/// Resolves once [`hurry`] is on.
async fn hurried() {
    loop {
        let woken = HURRIED.notified();
        if HURRY.load(Ordering::SeqCst) {
            return;
        }
        woken.await;
    }
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// Marks an item content that carries the slot's write time. Older contents are the bare file
/// list, which starts with its length as a varint and never with these bytes in practice.
const TIMED: &[u8; 4] = b"\xffST1";

/// A slot's files as one item content: [`TIMED`], then (write time in ms since the Unix epoch,
/// files as (name, bytes) sorted by name). The write time is the newest of its files', so a
/// pulled slot keeps the time it was saved and the game lists saves newest first.
fn encode(dir: &Path) -> io::Result<Vec<u8>> {
    let mut files = Vec::new();
    for (name, path) in slot_files(dir)? {
        files.push((name, fs::read(path)?));
    }
    let ms = slot_time(dir)?
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    postcard::to_extend(&(ms, files), TIMED.to_vec()).map_err(other)
}

fn decode_into(content: &[u8], dest: &Path) -> io::Result<()> {
    let (ms, files): (Option<u64>, Vec<(String, Vec<u8>)>) =
        if let Some(rest) = content.strip_prefix(TIMED) {
            let (ms, files) = postcard::from_bytes(rest).map_err(other)?;
            (Some(ms), files)
        } else {
            (None, postcard::from_bytes(content).map_err(other)?)
        };
    fs::create_dir_all(dest)?;
    for (name, bytes) in files {
        if name.contains(['/', '\\']) || name.starts_with('.') {
            return Err(other(format!("bad file name {name}")));
        }
        fs::write(dest.join(name), bytes)?;
    }
    ms.filter(|&ms| ms > 0).map_or(Ok(()), |ms| {
        set_slot_time(dest, UNIX_EPOCH + Duration::from_millis(ms))
    })
}

fn relays(setting: Option<&str>) -> Relays {
    if setting == Some("off") {
        Relays::Disabled
    } else {
        Relays::Default
    }
}

/// This device's end of device-to-device sync.
pub struct PeerTransport {
    home: Home,
    device: String,
    rt: tokio::runtime::Runtime,
    node: Node<Heads>,
    store: Arc<Mutex<Store<Heads>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
}

impl PeerTransport {
    /// Opens the sync home `dir` as `device`. `relays` is the `APH_SAVESYNC_RELAYS` setting
    /// (`off`: direct addresses only).
    pub fn open(dir: &Path, device: &str, relays_setting: Option<&str>) -> io::Result<Self> {
        let home = Home::new(dir);
        let store = Arc::new(Mutex::new(home.store::<Heads>()?));
        let rt = runtime()?;
        let node = rt.block_on(Node::bind(
            home.key()?,
            relays(relays_setting),
            store.clone(),
            home.trusted(),
        ))?;
        Ok(Self {
            home,
            device: device.to_owned(),
            rt,
            node,
            store,
        })
    }

    fn mirror(&self) -> PathBuf {
        mirror(&self.home.dir)
    }

    fn save(&self) -> io::Result<()> {
        self.home.save_store(&lock(&self.store))
    }

    /// Syncs with every paired device that answers, settles concurrent versions, and brings
    /// the mirror up to date.
    ///
    /// Returns how many paired devices weren't reached.
    pub fn refresh(&self) -> io::Result<usize> {
        let missed = self.exchange();
        self.settle()?;
        self.save()?;
        self.update_mirror()?;
        Ok(missed)
    }

    /// Exchanges items with every paired device, until [`hurry`]: how many weren't reached.
    fn exchange(&self) -> usize {
        let peers = self.home.peers();
        if peers.is_empty() {
            return 0;
        }
        self.rt.block_on(async {
            tokio::select! {
                biased;
                () = hurried() => peers.len(),
                (_, failed) = self.node.sync_peers(&peers, WAIT) => {
                    for (id, e) in &failed {
                        eprintln!("save sync: device {} not reached: {e}", short(id));
                    }
                    failed.len()
                }
            }
        })
    }

    /// Merges every item holding concurrent versions and writes the result.
    fn settle(&self) -> io::Result<()> {
        let conflicted: Vec<(String, Vec<Vec<u8>>)> = lock(&self.store)
            .items
            .iter()
            .filter(|(k, h)| games::is_slot_name(k) && h.settled().is_none() && !h.0.is_empty())
            .map(|(k, h)| {
                (
                    k.clone(),
                    h.contents().into_iter().map(<[u8]>::to_vec).collect(),
                )
            })
            .collect();
        for (name, contents) in conflicted {
            let merged = merge_versions(&self.home.dir.join("settle"), &name, &contents)?;
            let mut store = lock(&self.store);
            if let Some(h) = store.items.get_mut(&name) {
                h.write(merged, Stamp::now(&self.device));
            }
        }
        Ok(())
    }

    fn update_mirror(&self) -> io::Result<()> {
        let mirror = self.mirror();
        fs::create_dir_all(&mirror)?;
        let have: std::collections::HashMap<String, [u8; 32]> = read_savedata(&mirror)?
            .into_iter()
            .map(|s| (s.name, s.hash))
            .collect();
        let settled: Vec<(String, Vec<u8>)> = lock(&self.store)
            .items
            .iter()
            // Keys come from other devices and become paths here: slot names only.
            .filter(|(k, _)| games::is_slot_name(k))
            .filter_map(|(k, h)| Some((k.clone(), h.settled()?.to_vec())))
            .collect();
        for (name, content) in &settled {
            let staged = mirror.join(format!(".incoming-{name}"));
            if staged.exists() {
                fs::remove_dir_all(&staged)?;
            }
            decode_into(content, &staged)?;
            let slot = read_slot(&staged)?;
            if have.get(name) == Some(&slot.hash) {
                fs::remove_dir_all(&staged)?;
                continue;
            }
            let target = mirror.join(name);
            if target.exists() {
                fs::remove_dir_all(&target)?;
            }
            fs::rename(&staged, &target)?;
        }
        Ok(())
    }

    /// The node, for pairing.
    #[must_use]
    pub const fn node(&self) -> &Node<Heads> {
        &self.node
    }
}

/// The settled slots of the sync home `dir`, as folders: what the last sync brought, readable
/// with no network and no store open.
#[must_use]
pub fn mirror(dir: &Path) -> PathBuf {
    dir.join("mirror")
}

fn short(id: &[u8; 32]) -> String {
    use std::fmt::Write;
    id[..4].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Merges concurrent versions of slot `name` in `scratch`: the game's field merge, folded in
/// order, else the version with the most play time (then the greater content), so every
/// device that settles the same versions writes the same slot.
fn merge_versions(scratch: &Path, name: &str, contents: &[Vec<u8>]) -> io::Result<Vec<u8>> {
    if scratch.exists() {
        fs::remove_dir_all(scratch)?;
    }
    let dirs: Vec<PathBuf> = (0..contents.len())
        .map(|i| scratch.join(format!("v{i}")).join(name))
        .collect();
    for (c, d) in contents.iter().zip(&dirs) {
        decode_into(c, d)?;
    }
    let game = games::game_for(name);
    let mut acc = dirs[0].clone();
    for (i, d) in dirs.iter().enumerate().skip(1) {
        let out = scratch.join(format!("m{i}")).join(name);
        acc = if let Some(m) = game.merge(&acc, d) {
            copy_slot_files(if m.base_is_b { d } else { &acc }, &out)?;
            for (f, bytes) in &m.files {
                fs::write(out.join(f), bytes)?;
            }
            out
        } else {
            let (a, b) = (read_slot(&acc)?, read_slot(d)?);
            if (b.play_minutes, b.hash) > (a.play_minutes, a.hash) {
                d.clone()
            } else {
                acc
            }
        };
    }
    let merged = encode(&acc)?;
    fs::remove_dir_all(scratch)?;
    Ok(merged)
}

impl Transport for PeerTransport {
    fn slots(&self) -> io::Result<Vec<Slot>> {
        self.refresh()?;
        read_savedata(&self.mirror())
    }

    fn fetch(&self, name: &str, dest: &Path) -> io::Result<()> {
        copy_slot_files(&self.mirror().join(name), dest)
    }

    fn store(&self, name: &str, from: &Path) -> io::Result<()> {
        let content = encode(from)?;
        {
            let mut store = lock(&self.store);
            let mut item = store.items.get(name).cloned().unwrap_or_default();
            item.write(content, Stamp::now(&self.device));
            store.items.insert(name.to_owned(), item);
        }
        self.save()?;
        self.exchange();
        self.settle()?;
        self.save()?;
        self.update_mirror()
    }
}

/// A pairing offer: this device's ticket, waiting for the other device to use it.
pub struct Offer {
    t: PeerTransport,
    before: std::collections::BTreeSet<[u8; 32]>,
    changes: tokio::sync::broadcast::Receiver<Vec<String>>,
    /// The one-time ticket to enter on the other device.
    pub ticket: String,
}

impl Offer {
    /// Opens the sync home and makes a ticket.
    pub fn start(dir: &Path, relays_setting: Option<&str>) -> io::Result<Self> {
        let t = PeerTransport::open(dir, "pairing", relays_setting)?;
        let before = t.node.trusted();
        let changes = t.node.changes();
        let ticket = t.node.ticket().to_text();
        Ok(Self {
            t,
            before,
            changes,
            ticket,
        })
    }

    /// Waits up to `wait` for the ticket to be used, then keeps the new device.
    pub fn wait(mut self, wait: Duration) -> io::Result<()> {
        if self.poll(wait)? {
            Ok(())
        } else {
            Err(other("nobody used the ticket in time"))
        }
    }

    /// Waits up to `wait` for the ticket to be used: true once it was (the new device is
    /// kept), false while it is still waiting, so it can be asked again (the in-game menu waits
    /// in short slices so Cancel answers at once).
    pub fn poll(&mut self, wait: Duration) -> io::Result<bool> {
        let (node, before, changes) = (&self.t.node, &self.before, &mut self.changes);
        let used = node.trusted() != *before
            || self.t.rt.block_on(async {
                // A broadcast receive is cancel-safe: a timed-out slice loses no change.
                tokio::time::timeout(wait, async {
                    while changes.recv().await.is_ok() {
                        if node.trusted() != *before {
                            return Ok(());
                        }
                    }
                    Err(other("pairing stopped"))
                })
                .await
                .map_or(Ok(false), |r| r.map(|()| true))
            })?;
        if !used {
            return Ok(false);
        }
        let mut peers = self.t.home.peers();
        for id in self.t.node.trusted() {
            peers.entry(id).or_default();
        }
        // The peer list only: the offer's copy of the store is from when it opened (up to
        // ten minutes ago), and saving it would undo a sync made meanwhile.
        self.t.home.save_peers(&peers)?;
        Ok(true)
    }
}

/// Pairs with the device that showed `ticket` and keeps it; the next pull or push syncs.
pub fn accept(
    dir: &Path,
    device: &str,
    relays_setting: Option<&str>,
    ticket: &str,
) -> io::Result<()> {
    let ticket = Ticket::from_text(ticket)?;
    let t = PeerTransport::open(dir, device, relays_setting)?;
    t.rt.block_on(t.node.pair(&ticket))?;
    let mut peers = t.home.peers();
    peers.insert(ticket.id, ticket.addrs);
    t.home.save_peers(&peers)?;
    t.save()
}

/// Whether the sync home has a paired device.
#[must_use]
pub fn paired(dir: &Path) -> bool {
    !Home::new(dir).peers().is_empty()
}

/// Keeps this device reachable for `duration`, saving what other devices' syncs bring.
pub fn serve(dir: &Path, relays_setting: Option<&str>, duration: Duration) -> io::Result<()> {
    let t = PeerTransport::open(dir, "serve", relays_setting)?;
    let mut changes = t.node.changes();
    t.rt.block_on(async {
        let _ = tokio::time::timeout(duration, async {
            while let Ok(keys) = changes.recv().await {
                if t.save().is_err() {
                    break;
                }
                if !keys.is_empty() {
                    println!("synced {} slot(s)", keys.len());
                }
            }
        })
        .await;
    });
    t.save()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn an_item_carries_its_slot_time_and_old_items_still_read() {
        let root = std::env::temp_dir().join(format!("savesync-peers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (src, new, old) = (root.join("src"), root.join("new"), root.join("old"));
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("GAME.SAV"), b"bolts").unwrap();
        let saved = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        set_slot_time(&src, saved).unwrap();

        decode_into(&encode(&src).unwrap(), &new).unwrap();
        assert_eq!(fs::metadata(&new).unwrap().modified().unwrap(), saved);
        assert_eq!(fs::read(new.join("GAME.SAV")).unwrap(), b"bolts");

        let bare = postcard::to_allocvec(&vec![(String::from("GAME.SAV"), b"bolts".to_vec())]);
        decode_into(&bare.unwrap(), &old).unwrap();
        assert_eq!(fs::read(old.join("GAME.SAV")).unwrap(), b"bolts");
        let _ = fs::remove_dir_all(&root);
    }
}
