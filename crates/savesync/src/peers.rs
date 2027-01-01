//! Save sync directly between devices over iroh, with meld (`~/Projects/meld`,
//! docs/save-sync.md "Device to device").
//!
//! Each slot is a `meld::Heads` item keyed by its folder name, whose content is the slot's files.
//! Devices pair once with a ticket, then sync whenever one of them syncs and the other (or an
//! always-on `meld-peer`) is reachable: no account, no server, no Tailscale. When two devices
//! wrote a slot concurrently, the item holds both versions until a device settles them with the
//! slot's game merge ([`crate::games::Game::merge`], else the newer play time) and writes the
//! result, which replaces both everywhere. A game whose saves can't be compared keeps both
//! until a device saves the slot again ([`crate::one_game`]).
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

use meld::home::{Home, Peers};
use meld::net::{Node, Relays, Ticket};
use meld::{Heads, Stamp, Store};

use crate::deleted::{Mark, Marks, join};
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

/// Whether [`hurry`] is on.
#[must_use]
pub fn in_a_hurry() -> bool {
    HURRY.load(Ordering::SeqCst)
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

/// What the key of a slot's mark ([`crate::deleted`]) starts with. It is no slot name, so a version
/// that knows no marks passes the item on and never takes it for a slot.
const MARK: &str = "deleted:";

/// The latest of the marks devices made of one slot apart.
fn mark_in(item: &Heads) -> Option<Mark> {
    let mut all = Marks::new();
    for content in item.contents() {
        if let Some(m) = std::str::from_utf8(content).ok().and_then(Mark::from_text) {
            join(&mut all, "", m);
        }
    }
    all.remove("")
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

/// One program at a time has the sync home: two nodes with one key take each other's
/// connections, and each would write its own store over the other's.
pub(crate) struct Turn(std::fs::File);

/// How long another program gets to give the sync home up.
const TURN: Duration = Duration::from_secs(5);

impl Turn {
    /// Asks for the turn and waits for it.
    pub(crate) fn take(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let file = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("in-use"))?;
        let wanted = dir.join(WANTED);
        let end = std::time::Instant::now() + TURN;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    let _ = fs::remove_file(&wanted);
                    return Ok(Self(file));
                }
                Err(fs::TryLockError::Error(e)) => return Err(e),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() >= end => {
                    let _ = fs::remove_file(&wanted);
                    return Err(other("another program is syncing the saves"));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    fs::write(&wanted, "")?;
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// The file another program makes while it waits for the sync home.
const WANTED: &str = "wanted";

/// Whether another program waits for the sync home `dir`: whoever has it for nothing in
/// particular should let go.
#[must_use]
pub fn wanted(dir: &Path) -> bool {
    dir.join(WANTED).exists()
}

/// Whether a program has the sync home `dir` open.
#[must_use]
pub fn in_use(dir: &Path) -> bool {
    fs::File::options()
        .write(true)
        .open(dir.join("in-use"))
        .is_ok_and(|f| matches!(f.try_lock(), Err(fs::TryLockError::WouldBlock)))
}

/// Syncs with all of `peers` at once, so those that are off don't hold the others up: who wasn't
/// reached, and why.
async fn ask(node: &Arc<Node<Heads>>, peers: &Peers) -> Vec<([u8; 32], io::Error)> {
    let round = async |peers: &Peers| {
        let mut asked = tokio::task::JoinSet::new();
        for (id, addrs) in peers {
            let (node, one) = (node.clone(), Peers::from([(*id, addrs.clone())]));
            asked.spawn(async move { node.sync_peers(&one, WAIT).await });
        }
        let (mut news, mut failed) = (false, Vec::new());
        for (changed, missed) in asked.join_all().await {
            news |= !changed.is_empty();
            failed.extend(missed);
        }
        (news, failed)
    };
    let (news, failed) = round(peers).await;
    // What one of them brought, the others may not have.
    let mut here = peers.clone();
    here.retain(|id, _| failed.iter().all(|(gone, _)| gone != id));
    if news && here.len() > 1 {
        round(&here).await;
    }
    failed
}

/// This device's end of device-to-device sync.
pub struct PeerTransport {
    home: Home,
    device: String,
    rt: tokio::runtime::Runtime,
    node: Arc<Node<Heads>>,
    around: Option<crate::around::Around>,
    store: Arc<Mutex<Store<Heads>>>,
    /// Syncs the other devices started.
    changes: Mutex<tokio::sync::broadcast::Receiver<Vec<String>>>,
    /// Whether the last exchange got to the cloud copy; none without one.
    cloud: Mutex<Option<bool>>,
    /// This device's turn with the sync home, until the end.
    _turn: Turn,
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
        let turn = Turn::take(dir)?;
        let home = Home::new(dir);
        let store = Arc::new(Mutex::new(home.store::<Heads>()?));
        let rt = runtime()?;
        let node = rt.block_on(Node::bind(
            home.key()?,
            relays(relays_setting),
            store.clone(),
            home.trusted(),
        ))?;
        let changes = Mutex::new(node.changes());
        Ok(Self {
            home,
            device: device.to_owned(),
            rt,
            node: Arc::new(node),
            around: None,
            store,
            changes,
            cloud: Mutex::new(None),
            _turn: turn,
        })
    }

    /// [`Self::open`], and finds the devices on this network too. With `auto` it pairs with them by
    /// itself ([`crate::around`]). `saves` is
    /// whether this device has some of its own: a greeting can come at once and says so.
    /// `announce` is off only in tests.
    pub fn open_around(
        dir: &Path,
        device: &str,
        relays_setting: Option<&str>,
        auto: bool,
        saves: bool,
        announce: bool,
    ) -> io::Result<Self> {
        let mut t = Self::open(dir, device, relays_setting)?;
        let within = t.rt.enter();
        let around = crate::around::Around::start(&t.node, dir, device, auto, saves);
        // A network without multicast: the paired devices are still found by their ids.
        if announce && let Err(e) = around.announce() {
            eprintln!("save sync: not looking on this network: {e}");
        }
        drop(within);
        t.around = Some(around);
        Ok(t)
    }

    /// The devices around this one, when opened with [`Self::open_around`].
    #[must_use]
    pub const fn around(&self) -> Option<&crate::around::Around> {
        self.around.as_ref()
    }

    /// Whether another device's sync brought something since the last call. It is in the store
    /// then, and the next [`Transport::slots`] lists it.
    #[must_use]
    pub fn arrived(&self) -> bool {
        use tokio::sync::broadcast::error::TryRecvError;
        let mut changes = lock(&self.changes);
        let mut any = false;
        loop {
            match changes.try_recv() {
                Ok(keys) => any |= !keys.is_empty(),
                Err(TryRecvError::Lagged(_)) => any = true,
                Err(_) => return any,
            }
        }
    }

    /// What is on this device, asking nobody: for several slots at once, with one
    /// [`Self::refresh`] after them instead of a wait for an absent device at each.
    #[must_use]
    pub const fn here(&self) -> Here<'_> {
        Here(self)
    }

    /// Writes a slot into the store.
    fn keep(&self, name: &str, from: &Path) -> io::Result<()> {
        let content = encode(from)?;
        {
            let mut store = lock(&self.store);
            let mut item = store.items.get(name).cloned().unwrap_or_default();
            item.write(content, Stamp::now(&self.device));
            store.items.insert(name.to_owned(), item);
        }
        self.save()
    }

    /// Writes marks into the store, each an item of its own.
    fn keep_marks(&self, new: &Marks) -> io::Result<()> {
        {
            let mut store = lock(&self.store);
            for (name, m) in new {
                let key = format!("{MARK}{name}");
                let mut item = store.items.get(&key).cloned().unwrap_or_default();
                // Over a later one it would hide what that one said.
                let mut all = Marks::new();
                if let Some(there) = mark_in(&item) {
                    join(&mut all, name, there);
                }
                join(&mut all, name, m.clone());
                if all.get(name) == Some(m) {
                    item.write(m.to_text().into_bytes(), Stamp::now(&self.device));
                    store.items.insert(key, item);
                }
            }
        }
        self.save()
    }

    fn marks_here(&self) -> Marks {
        let mut marks = Marks::new();
        for (key, item) in lock(&self.store).items.iter() {
            if let Some(name) = key.strip_prefix(MARK).filter(|n| games::is_slot_name(n))
                && let Some(m) = mark_in(item)
            {
                marks.insert(name.to_owned(), m);
            }
        }
        marks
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

    /// Whether the last sync got to the cloud copy; none without one.
    #[must_use]
    pub fn cloud(&self) -> Option<bool> {
        *lock(&self.cloud)
    }

    /// Exchanges items with every paired device and the cloud copy, until [`hurry`]: how many
    /// devices weren't reached. The devices first, so the copy gets what they brought.
    fn exchange(&self) -> usize {
        let missed = self.exchange_devices();
        let met = crate::cloud::path(&self.home.dir).map(|file| self.exchange_cloud(file));
        *lock(&self.cloud) = met;
        missed
    }

    /// The storage's app may have to download the file first, so this waits like for a device.
    fn exchange_cloud(&self, file: PathBuf) -> bool {
        let store = self.store.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        // A thread of its own: closing the runtime would wait for one that hangs.
        let started = std::thread::Builder::new()
            .name("savesync-cloud".to_owned())
            .spawn(move || {
                let _ = tx.send(crate::cloud::exchange(&file, &store));
            });
        if started.is_err() {
            return false;
        }
        let r = self.rt.block_on(async {
            tokio::select! {
                biased;
                r = rx => r.unwrap_or_else(|_| Err(other("it stopped"))),
                () = hurried() => Err(other("no time")),
                () = tokio::time::sleep(WAIT) => Err(other("no answer")),
            }
        });
        r.inspect_err(|e| eprintln!("save sync: the cloud copy: {e}"))
            .is_ok()
    }

    fn exchange_devices(&self) -> usize {
        let peers = self.home.peers();
        if peers.is_empty() {
            return 0;
        }
        self.rt.block_on(async {
            tokio::select! {
                biased;
                () = hurried() => peers.len(),
                failed = ask(&self.node, &peers) => {
                    for (id, e) in &failed {
                        eprintln!("save sync: device {} not reached: {e}", short(id));
                    }
                    failed.len()
                }
            }
        })
    }

    /// Merges every item holding concurrent versions and writes the result, for the games
    /// whose versions can be ([`games::settles`]).
    fn settle(&self) -> io::Result<()> {
        let conflicted: Vec<(String, Vec<Vec<u8>>)> = lock(&self.store)
            .items
            .iter()
            .filter(|(k, h)| games::settles(k) && h.settled().is_none() && !h.0.is_empty())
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
        let mut apart: Vec<(String, Vec<Vec<u8>>)> = Vec::new();
        let settled: Vec<(String, Vec<u8>)> = lock(&self.store)
            .items
            .iter()
            // Keys come from other devices and become paths here: slot names only.
            .filter(|(k, _)| games::is_slot_name(k))
            .filter_map(|(k, h)| {
                if let Some(content) = h.settled() {
                    return Some((k.clone(), content.to_vec()));
                }
                // The same one on every device.
                let all = h.contents();
                let shown = all.iter().max()?.to_vec();
                apart.push((k.clone(), all.into_iter().map(<[u8]>::to_vec).collect()));
                Some((k.clone(), shown))
            })
            .collect();
        let versions = mirror.join(crate::VERSIONS);
        if versions.exists() {
            fs::remove_dir_all(&versions)?;
        }
        for (name, contents) in &apart {
            for (n, content) in contents.iter().enumerate() {
                decode_into(content, &versions.join(n.to_string()).join(name))?;
            }
        }
        for (name, content) in &settled {
            let staged = mirror.join(format!(".incoming-{name}"));
            if staged.exists() {
                fs::remove_dir_all(&staged)?;
            }
            decode_into(content, &staged)?;
            let slot = read_slot(&staged)?;
            let target = mirror.join(name);
            if have.get(name) == Some(&slot.hash) {
                // The same save put back has the time it was put back.
                let t = slot_time(&staged)?.filter(|_| content.starts_with(TIMED));
                if t.is_some() && t != slot_time(&target)? {
                    t.map_or(Ok(()), |t| set_slot_time(&target, t))?;
                }
                fs::remove_dir_all(&staged)?;
                continue;
            }
            if target.exists() {
                fs::remove_dir_all(&target)?;
            }
            fs::rename(&staged, &target)?;
        }
        crate::deleted::set_stored(&mirror, &self.marks_here())
    }

    /// The node, for pairing.
    #[must_use]
    pub fn node(&self) -> &Node<Heads> {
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
            crate::set_later_time(&out, &acc, d)?;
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

/// The sync home alone ([`PeerTransport::here`]).
pub struct Here<'a>(&'a PeerTransport);

impl Transport for Here<'_> {
    fn slots(&self) -> io::Result<Vec<Slot>> {
        read_savedata(&self.0.mirror())
    }

    fn fetch(&self, name: &str, dest: &Path) -> io::Result<()> {
        self.0.fetch(name, dest)
    }

    fn store(&self, name: &str, from: &Path) -> io::Result<()> {
        self.0.keep(name, from)?;
        self.0.update_mirror()
    }

    fn versions(&self, name: &str) -> io::Result<Vec<(Slot, PathBuf)>> {
        self.0.versions(name)
    }

    fn place(&self) -> Option<PathBuf> {
        self.0.place()
    }

    fn marks(&self) -> io::Result<Marks> {
        self.0.marks()
    }

    fn mark(&self, new: &Marks) -> io::Result<()> {
        self.0.keep_marks(new)?;
        self.0.update_mirror()
    }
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
        self.keep(name, from)?;
        self.exchange();
        self.settle()?;
        self.save()?;
        self.update_mirror()
    }

    fn versions(&self, name: &str) -> io::Result<Vec<(Slot, PathBuf)>> {
        crate::mirror_versions(&self.mirror(), name)
    }

    fn place(&self) -> Option<PathBuf> {
        Some(self.mirror())
    }

    fn marks(&self) -> io::Result<Marks> {
        Ok(self.marks_here())
    }

    fn mark(&self, new: &Marks) -> io::Result<()> {
        self.keep_marks(new)?;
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

/// Whether the sync home has something to sync with: a paired device or a cloud copy.
#[must_use]
pub fn on(dir: &Path) -> bool {
    paired(dir) || crate::cloud::path(dir).is_some()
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

    /// Two devices play one slot of Tools of Destruction while they can't reach each other.
    #[test]
    fn versions_saved_apart_stay_until_one_is_played_on() {
        use crate::one_game::{Memory, OneGame, What};
        const SLOT: &str = "BCUS98127_SAVE_1";
        let _alone = crate::host::alone();
        let root = std::env::temp_dir().join(format!("savesync-apart-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let open =
            |d: &str| PeerTransport::open(&root.join(d).join("sync"), d, Some("off")).unwrap();
        let (a, b) = (open("a"), open("b"));
        let save = |d: &str, game: &str| {
            let dir = root.join(d).join("savedata").join(SLOT);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("GAME.SAV"), game).unwrap();
            fs::write(dir.join("PARAM.SFO"), "DETAIL=\n").unwrap();
        };
        let has = |d: &str, folder: &str| {
            fs::read_to_string(root.join(d).join(folder).join("GAME.SAV")).unwrap_or_default()
        };
        let sync = |d: &str, t: &dyn Transport, push: bool| {
            let game = OneGame {
                dir: &root.join(d).join("savedata"),
                backups: &root.join(d).join("backups"),
                ids: aphelion_games::TOD.save_ids,
            };
            let mut memory = Memory::open(&root.join(d).join("seen.txt"), "sync home");
            let done = if push {
                game.push(t, &mut memory)
            } else {
                game.pull(t, &mut memory)
            };
            done.unwrap().iter().map(|d| d.what).collect::<Vec<_>>()
        };
        // What the network does when the devices meet.
        let meet = || {
            let (mut x, mut y) = (lock(&a.store), lock(&b.store));
            let mut item = x.items.get(SLOT).cloned().unwrap_or_default();
            if let Some(other) = y.items.get(SLOT) {
                item.merge(other);
            }
            x.items.insert(SLOT.to_owned(), item.clone());
            y.items.insert(SLOT.to_owned(), item);
        };

        save("a", "1");
        assert_eq!(sync("a", &a, true), [What::Sent]);
        meet();
        assert_eq!(sync("b", &b, false), [What::Added]);
        save("a", "a2");
        save("b", "b2");
        assert_eq!(sync("a", &a, true), [What::Sent]);
        assert_eq!(sync("b", &b, true), [What::Sent]);
        meet();

        // Each keeps its own and gets the other's in the backups. The phone's way, the mirror
        // without the network, sees the same.
        b.refresh().unwrap();
        let mirror = crate::DirTransport { root: b.mirror() };
        assert_eq!(sync("a", &a, false), [What::BothChanged]);
        assert_eq!(sync("b", &mirror, false), [What::BothChanged]);
        let slot = format!("savedata/{SLOT}");
        let other = format!("backups/{SLOT}.other");
        assert_eq!(
            (has("a", &slot), has("a", &other)),
            ("a2".into(), "b2".into())
        );
        assert_eq!(
            (has("b", &slot), has("b", &other)),
            ("b2".into(), "a2".into())
        );
        assert_eq!(sync("a", &a, true), [What::Waiting]);

        // One is played on, and replaces both versions in the store.
        save("a", "a3");
        assert_eq!(sync("a", &a, true), [What::Sent]);
        meet();
        assert_eq!(sync("a", &a, false), [What::Same]);
        assert_eq!(a.versions(SLOT).unwrap().len(), 0);
        // The other device never agreed to give its copy up.
        assert_eq!(sync("b", &b, false), [What::BothChanged]);
        assert_eq!(has("b", &slot), "b2");
        drop((a, b));
        let _ = fs::remove_dir_all(&root);
    }

    /// A delete goes from store to store as an item an older app can't take for a slot.
    #[test]
    fn a_delete_goes_to_the_other_devices() {
        const SLOT: &str = "BCUS98124_SAVE_3";
        let _alone = crate::host::alone();
        let root = std::env::temp_dir().join(format!("savesync-gone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let open =
            |d: &str| PeerTransport::open(&root.join(d).join("sync"), d, Some("off")).unwrap();
        let (a, b) = (open("a"), open("b"));
        let saves = |d: &str| root.join(d).join("savedata");
        let has = |d: &str| saves(d).join(SLOT).is_dir();
        // What the network does when the devices meet.
        let meet = || {
            let (mut x, mut y) = (lock(&a.store), lock(&b.store));
            let new = x.missing_from(&y.summary());
            y.absorb(&new);
            let new = y.missing_from(&x.summary());
            x.absorb(&new);
        };
        // The phone brings saves in from the mirror, with no store open.
        let pull = |d: &str, t: &PeerTransport| {
            t.refresh().unwrap();
            let mirror = crate::DirTransport { root: t.mirror() };
            crate::pull(&saves(d), &root.join(d).join("backups"), &mirror).unwrap();
        };
        let dir = saves("a").join(SLOT);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("GAME.SAV"), crate::acit::test_save(1, 0)).unwrap();
        fs::write(dir.join("PARAM.SFO"), "DETAIL=1:00\n").unwrap();
        set_slot_time(&dir, UNIX_EPOCH + Duration::from_secs(1_700_000_000)).unwrap();
        crate::push(&saves("a"), &a.here()).unwrap();
        meet();
        pull("b", &b);
        assert!(has("b"));

        let version = crate::host::saves(&saves("a"), &["BCUS98124"]);
        let version = version.rsplit('\t').next().unwrap().to_owned();
        let backups = root.join("a").join("backups");
        let said = crate::host::delete(&saves("a"), &backups, &format!("{SLOT}\t{version}"));
        assert_eq!(said, "");
        crate::push(&saves("a"), &a.here()).unwrap();
        meet();
        pull("a", &a);
        pull("b", &b);
        assert!(!has("a") && !has("b"));

        // An older app sees the slot as it was, and an item it leaves alone and passes on.
        let keys: Vec<String> = lock(&b.store)
            .items
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        assert_eq!(keys, [SLOT, "deleted:BCUS98124_SAVE_3"]);
        assert!(!games::is_slot_name(&keys[1]) && !games::settles(&keys[1]));
        assert!(b.mirror().join(SLOT).is_dir());

        // Put back on one device, it is back on both, though it is the same save.
        let from = root.join("b/backups/deleted").join(SLOT);
        let said = crate::host::restore(&saves("b"), &root.join("b/backups"), &from);
        assert_eq!(said, "");
        crate::push(&saves("b"), &b.here()).unwrap();
        meet();
        pull("a", &a);
        pull("b", &b);
        assert!(has("a") && has("b"));

        // Both delete it before they meet: one mark is left, the later.
        for (d, t) in [("a", &a), ("b", &b)] {
            let backups = root.join(d).join("backups");
            let line = format!("{SLOT}\t{version}");
            assert_eq!(crate::host::delete(&saves(d), &backups, &line), "");
            crate::push(&saves(d), &t.here()).unwrap();
        }
        meet();
        pull("a", &a);
        pull("b", &b);
        assert!(!has("a") && !has("b"));
        assert_eq!(a.marks_here(), b.marks_here());
        assert_eq!(a.marks_here().len(), 1);
        drop((a, b));
        let _ = fs::remove_dir_all(&root);
    }

    /// A save an older app put back has only its new date to say so.
    #[test]
    fn the_mirror_has_the_latest_date_of_a_save() {
        const SLOT: &str = "BCUS98124_SAVE_3";
        let _alone = crate::host::alone();
        let root = std::env::temp_dir().join(format!("savesync-date-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let t = PeerTransport::open(&root.join("sync"), "a", Some("off")).unwrap();
        let dir = root.join(SLOT);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("GAME.SAV"), "bolts").unwrap();
        for secs in [1_700_000_000, 1_700_000_100] {
            set_slot_time(&dir, UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
            t.here().store(SLOT, &dir).unwrap();
            assert_eq!(crate::saved_ms(&t.mirror().join(SLOT)), Some(secs * 1000));
        }
        drop(t);
        let _ = fs::remove_dir_all(&root);
    }

    /// An app from before [`games::settles`] picks one of two versions by hash and writes it
    /// over both. The device whose save it didn't pick must not lose it.
    #[test]
    fn a_save_an_older_app_passed_over_is_in_the_backups() {
        use crate::one_game::{Memory, OneGame, What};
        const SLOT: &str = "BCUS98127_SAVE_1";
        let _alone = crate::host::alone();
        let root = std::env::temp_dir().join(format!("savesync-older-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let t = PeerTransport::open(&root.join("sync"), "new", Some("off")).unwrap();
        let slot = |dir: &str, game: &str| {
            let dir = root.join(dir).join(SLOT);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("GAME.SAV"), game).unwrap();
            fs::write(dir.join("PARAM.SFO"), "DETAIL=\n").unwrap();
            dir
        };
        let (dir, backups) = (root.join("savedata"), root.join("backups"));
        let game = OneGame {
            dir: &dir,
            backups: &backups,
            ids: aphelion_games::TOD.save_ids,
        };
        let mut memory = Memory::open(&root.join("seen.txt"), "sync home");
        let ours = encode(&slot("savedata", "ours")).unwrap();
        let sent = game.push(&t, &mut memory).unwrap();
        assert_eq!(sent[0].what, What::Sent);

        // The older app's save, made apart from ours: one its rule prefers.
        let theirs = (0..1000)
            .map(|n| encode(&slot("older", &format!("theirs {n}"))).unwrap())
            .find(|theirs| {
                let both = [ours.clone(), theirs.clone()];
                merge_versions(&root.join("settle"), SLOT, &both).unwrap() == *theirs
            })
            .unwrap();
        let mut older = Heads::new();
        let made = Stamp::now("older");
        older.write(theirs.clone(), made.clone());
        let mut item = lock(&t.store).items.get(SLOT).cloned().unwrap();
        item.merge(&older);
        assert_eq!(item.contents().len(), 2);
        // Later than its save: a version must not have the stamp of one it replaces.
        let picked = Stamp {
            ms: made.ms + 1,
            ..made
        };
        item.write(theirs.clone(), picked);
        assert_eq!(item.settled(), Some(theirs.as_slice()));
        lock(&t.store).items.insert(SLOT.to_owned(), item);

        let pulled = game.pull(&t, &mut memory).unwrap();
        assert_eq!(pulled[0].what, What::Took);
        let read = |dir: &Path| fs::read_to_string(dir.join(SLOT).join("GAME.SAV")).unwrap();
        assert!(read(&dir).starts_with("theirs"));
        assert_eq!(read(&backups), "ours");
        drop(t);
        let _ = fs::remove_dir_all(&root);
    }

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
