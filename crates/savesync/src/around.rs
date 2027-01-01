//! Devices around this one: pairing by itself with Aphelion on the same network, and reaching the
//! paired devices there without the internet (docs/save-sync.md "On the same network").
//!
//! It runs on the sync node's own endpoint while the store is open. The device announces its name
//! on the local network (mDNS) and hears the others. Two that don't trust each other yet greet:
//! each says its name and whether it has saves, and both work out the same answer from the two
//! greetings ([`verdict`]).
//!
//! - They pair without a question when at most one of them has saves. The other gets them.
//! - When both have saves, each asks its player once whether the other device is theirs. Two
//!   people's saves in one slot would be merged into one.
//! - A device the player said no to, or removed, stays out until it is paired by hand.
//!
//! **What this trusts.** The network: whoever is on it can say they have no saves and be paired.
//! That is the point of it at home, and why the player is told of every new device, can remove it,
//! and can turn this off. What a sync replaces is kept in the backups. A greeting only counts from
//! a device this one has itself heard on the local network: the endpoint can be reached from the
//! internet too.
//!
//! **Wire** (ALPN [`ALPN`], one bidirectional stream, frames of `u16be length || postcard`): the
//! dialer sends its [`Greeting`], the listener answers with its own, and the dialer sends one byte
//! once it has kept the listener. An empty first frame isn't a greeting: a log follows
//! ([`crate::logs`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use iroh::{Endpoint, EndpointAddr, PublicKey, TransportAddr};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use meld::Heads;
use meld::home::Home;
use meld::net::Node;
use n0_future::StreamExt;
use serde::{Deserialize, Serialize};

use crate::nearby::{clean, recv, recv_or_empty, send, shown_name};

type Id = [u8; 32];

/// The greeting's ALPN.
const ALPN: &[u8] = b"aphelion/around/1";
/// The service the devices announce, apart from the pairing page's and other iroh programs.
const SERVICE: &str = "aphelion-saves";
/// How long a greeting may take.
const GREET: Duration = Duration::from_secs(10);
/// How often the devices still to greet are looked at.
const TICK: Duration = Duration::from_millis(500);
/// How often the logs to send are looked at; each device has its own wait ([`crate::logs::EVERY`]).
const LOOK_FOR_LOGS: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
/// The wait before a device that didn't answer is greeted again; it doubles up to [`SLOWEST`].
const AGAIN: Duration = Duration::from_secs(2);
const SLOWEST: Duration = Duration::from_secs(60);
/// More than a home has; a network can be made to announce any number.
const MAX_NEAR: usize = 32;
/// Devices paired by themselves, at most: more than a player has.
const MAX_PEERS: usize = 8;
/// Devices the player is asked about in one run, at most.
const MAX_ASKED: usize = 4;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What one device tells the other.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Greeting {
    name: String,
    /// It has saves of its own.
    saves: bool,
    /// Its player says the other device is theirs (or it trusts it already).
    yes: bool,
    /// It takes no part: its player said no, turned this off, or it hasn't heard the other
    /// device on the network.
    no: bool,
}

/// What two greetings come to: the same on both devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Pair,
    /// The players are asked, those who haven't said yes.
    Ask,
    No,
}

const fn verdict(a: &Greeting, b: &Greeting) -> Verdict {
    if a.no || b.no {
        Verdict::No
    } else if (a.yes && b.yes) || !(a.saves && b.saves) {
        Verdict::Pair
    } else {
        Verdict::Ask
    }
}

struct Near {
    name: String,
    addr: EndpointAddr,
    /// When to greet it next, unless it is trusted or waits for the player.
    next: Instant,
    wait: Duration,
}

#[derive(Default)]
struct State {
    near: BTreeMap<Id, Near>,
    /// Devices being greeted now.
    busy: BTreeSet<Id>,
    /// Who the player is asked about.
    ask: Option<(Id, String)>,
    asked: BTreeSet<Id>,
    news: Vec<News>,
}

/// Something the sync's owner should act on ([`Around::news`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
    /// Paired with the device of this name.
    Paired(String),
    /// A paired device turned up on this network.
    Near,
}

struct Shared {
    home: Home,
    me: Id,
    name: String,
    endpoint: Endpoint,
    /// Trusts a device in the running node, and says whether it does.
    trust: Box<dyn Fn(Id) + Send + Sync>,
    trusts: Box<dyn Fn(&Id) -> bool + Send + Sync>,
    /// Pair by itself; else it only finds the paired devices.
    auto: bool,
    saves: AtomicBool,
    state: Mutex<State>,
}

/// The devices around this one, while the node it was started on lives.
pub struct Around(Arc<Shared>);

impl Around {
    /// Starts it on `node`, in the current tokio runtime: it hears and answers greetings.
    /// `saves` is whether this device has saves of its own; when that isn't known, a question too
    /// many is better than two players' saves merged.
    pub(crate) fn start(
        node: &Arc<Node<Heads>>,
        home: &Path,
        name: &str,
        auto: bool,
        saves: bool,
    ) -> Self {
        let (a, b) = (Arc::downgrade(node), Arc::downgrade(node));
        let shared = Arc::new(Shared {
            home: Home::new(home),
            me: node.id(),
            name: clean(name),
            endpoint: node.endpoint().clone(),
            trust: Box::new(move |id| {
                if let Some(n) = a.upgrade() {
                    n.trust(id);
                }
            }),
            trusts: Box::new(move |id| b.upgrade().is_some_and(|n| n.trusted().contains(id))),
            auto,
            saves: AtomicBool::new(saves),
            state: Mutex::default(),
        });
        let mut calls = node.accept_app(ALPN);
        let s = shared.clone();
        tokio::spawn(async move {
            while let Some(conn) = calls.recv().await {
                let s = s.clone();
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(crate::logs::PASS, s.answer(&conn)).await;
                });
            }
        });
        tokio::spawn(send_logs(shared.clone()));
        if auto {
            let s = shared.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(TICK).await;
                    s.greet_due();
                }
            });
        }
        Self(shared)
    }

    /// Announces the device on the local network and listens for the others.
    ///
    /// # Errors
    /// The network can't be opened for it.
    pub(crate) fn announce(&self) -> io::Result<()> {
        let mdns = MdnsAddressLookup::builder()
            .service_name(SERVICE)
            .build(self.0.endpoint.id())
            .map_err(io::Error::other)?;
        self.0
            .endpoint
            .address_lookup()
            .map_err(io::Error::other)?
            .add(mdns.clone());
        self.0
            .endpoint
            .set_user_data_for_address_lookup(self.0.name.parse().ok());
        let shared = self.0.clone();
        tokio::spawn(async move {
            let mut events = mdns.subscribe().await;
            while let Some(e) = events.next().await {
                match e {
                    DiscoveryEvent::Discovered { endpoint_info, .. } => {
                        let name = endpoint_info
                            .user_data()
                            .map_or_else(|| shown_name(""), |u| shown_name(u.as_ref()));
                        shared.found(name, endpoint_info.into_endpoint_addr());
                    }
                    DiscoveryEvent::Expired { endpoint_id } => {
                        shared.left(endpoint_id.as_bytes());
                    }
                    _ => {}
                }
            }
        });
        Ok(())
    }

    /// Hears `other`, as if on the local network.
    #[cfg(test)]
    pub(crate) fn hears(&self, other: &Self) {
        self.0.found(other.0.name.clone(), other.0.endpoint.addr());
    }

    /// Whether this device has saves of its own. Once it has none there is nothing to ask the
    /// player: the devices it asked about are greeted again, and pair.
    pub fn set_saves(&self, has: bool) {
        if self.0.saves.swap(has, Ordering::Relaxed) && !has {
            let mut s = lock(&self.0.state);
            s.ask = None;
            for id in std::mem::take(&mut s.asked) {
                if let Some(n) = s.near.get_mut(&id) {
                    n.next = Instant::now();
                    n.wait = AGAIN;
                }
            }
        }
    }

    /// What happened since the last call.
    #[must_use]
    pub fn news(&self) -> Vec<News> {
        std::mem::take(&mut lock(&self.0.state).news)
    }

    /// The device the player is asked about: is it theirs?
    #[must_use]
    pub fn asking(&self) -> Option<(Id, String)> {
        lock(&self.0.state).ask.clone()
    }

    /// The player's answer about the device `id`. Nothing when it isn't being asked about.
    ///
    /// # Errors
    /// A no can't be written down.
    pub fn answer(&self, id: Id, yes: bool) -> io::Result<()> {
        let mut s = lock(&self.0.state);
        if s.ask.as_ref().is_none_or(|(asked, _)| *asked != id) {
            return Ok(());
        }
        s.ask = None;
        if yes {
            change(&self.0.home.dir, MINE, |ids| ids.insert(id))?;
            if let Some(n) = s.near.get_mut(&id) {
                n.next = Instant::now();
                n.wait = AGAIN;
            }
            return Ok(());
        }
        drop(s);
        change(&self.0.home.dir, REFUSED, |ids| ids.insert(id))
    }

    /// Whether a device that isn't paired is here and still being talked to.
    #[must_use]
    pub fn settling(&self) -> bool {
        let (refused, mine) = (ids(&self.0.home.dir, REFUSED), ids(&self.0.home.dir, MINE));
        let s = lock(&self.0.state);
        self.0.auto
            && s.near.iter().any(|(id, n)| {
                n.wait == AGAIN
                    && !(self.0.trusts)(id)
                    && !refused.contains(id)
                    && !s.waits(id, &mine)
            })
    }
}

impl State {
    /// The device waits for the player here.
    fn waits(&self, id: &Id, mine: &BTreeSet<Id>) -> bool {
        self.asked.contains(id) && !mine.contains(id)
    }
}

impl Shared {
    fn found(&self, name: String, addr: EndpointAddr) {
        let id = *addr.id.as_bytes();
        if id == self.me {
            return;
        }
        let trusted = (self.trusts)(&id);
        let mut s = lock(&self.state);
        if let Some(n) = s.near.get_mut(&id) {
            (n.name, n.addr) = (name, addr);
            return;
        }
        if s.near.len() >= MAX_NEAR {
            return;
        }
        let near = Near {
            name,
            addr,
            next: Instant::now(),
            wait: AGAIN,
        };
        s.near.insert(id, near);
        if trusted {
            s.news.push(News::Near);
        }
    }

    fn left(&self, id: &Id) {
        let mut s = lock(&self.state);
        s.near.remove(id);
        if s.ask.as_ref().is_some_and(|(asked, _)| asked == id) {
            // It is asked about again when it is back.
            s.ask = None;
            s.asked.remove(id);
        }
    }

    fn greeting(&self, them: &Id) -> Greeting {
        let trusted = (self.trusts)(them);
        let refused = ids(&self.home.dir, REFUSED).contains(them);
        let mine = ids(&self.home.dir, MINE).contains(them);
        let full = !trusted && self.home.peers().len() >= MAX_PEERS;
        let s = lock(&self.state);
        Greeting {
            name: self.name.clone(),
            saves: self.saves.load(Ordering::Relaxed),
            yes: trusted || mine,
            no: !self.auto || refused || full || !(trusted || s.near.contains_key(them)),
        }
    }

    /// Greets the devices whose time has come.
    fn greet_due(self: &Arc<Self>) {
        let (refused, mine) = (ids(&self.home.dir, REFUSED), ids(&self.home.dir, MINE));
        let due: Vec<(Id, EndpointAddr)> = {
            let mut s = lock(&self.state);
            let now = Instant::now();
            let due: Vec<Id> = s
                .near
                .iter()
                .filter(|(id, n)| {
                    n.next <= now
                        && !(self.trusts)(id)
                        && !refused.contains(*id)
                        && !s.busy.contains(*id)
                        && !s.waits(id, &mine)
                })
                .map(|(id, _)| *id)
                .collect();
            s.busy.extend(&due);
            let due = due
                .into_iter()
                .filter_map(|id| Some((id, s.near.get(&id)?.addr.clone())))
                .collect();
            drop(s);
            due
        };
        for (id, addr) in due {
            let shared = self.clone();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(GREET, shared.greet(id, addr)).await;
                let mut s = lock(&shared.state);
                s.busy.remove(&id);
                if let Some(n) = s.near.get_mut(&id) {
                    n.next = Instant::now() + n.wait;
                    n.wait = (n.wait * 2).min(SLOWEST);
                }
            });
        }
    }

    async fn greet(&self, id: Id, addr: EndpointAddr) -> io::Result<Verdict> {
        let conn = self
            .endpoint
            .connect(addr, ALPN)
            .await
            .map_err(io::Error::other)?;
        let (mut tx, mut rx) = conn.open_bi().await.map_err(io::Error::other)?;
        let ours = self.greeting(&id);
        send(&mut tx, &ours).await?;
        let theirs: Greeting = recv(&mut rx).await?;
        let v = self.settle(id, &ours, &theirs)?;
        tx.write_all(&[1]).await.map_err(io::Error::other)?;
        let _ = tx.finish();
        // The listener hangs up once it has the byte.
        conn.closed().await;
        Ok(v)
    }

    async fn answer(&self, conn: &Connection) -> io::Result<()> {
        let id = *conn.remote_id().as_bytes();
        let first = async {
            let (tx, mut rx) = conn.accept_bi().await.map_err(io::Error::other)?;
            let theirs = recv_or_empty::<Greeting>(&mut rx).await?;
            io::Result::Ok((tx, rx, theirs))
        };
        let (mut tx, mut rx, theirs) = tokio::time::timeout(GREET, first)
            .await
            .map_err(io::Error::other)??;
        let Some(theirs) = theirs else {
            return self.take_logs(conn, id, (tx, rx)).await;
        };
        let ours = self.greeting(&id);
        send(&mut tx, &ours).await?;
        let mut kept = [0; 1];
        rx.read_exact(&mut kept).await.map_err(io::Error::other)?;
        self.settle(id, &ours, &theirs)?;
        conn.close(VarInt::from_u32(0), b"");
        Ok(())
    }

    /// A paired device's logs: one stream a log, the first with its empty frame read.
    async fn take_logs(
        &self,
        conn: &Connection,
        id: Id,
        (mut tx, mut rx): (SendStream, RecvStream),
    ) -> io::Result<()> {
        if !(self.trusts)(&id) {
            conn.close(VarInt::from_u32(1), b"");
            return Err(io::Error::other("logs from a device that isn't paired"));
        }
        let names = names(&self.home.dir);
        let name = names.get(&id).map_or("device", String::as_str);
        let into = crate::logs::folder(&self.home.dir, name);
        loop {
            crate::logs::take(&mut tx, &mut rx, &into).await?;
            // The next one, until the other device hangs up.
            let Ok(next) = conn.accept_bi().await else {
                return Ok(());
            };
            (tx, rx) = next;
        }
    }

    /// Offers `due` of the logs in `from` to a paired device; the ones it has now go in `sent`.
    async fn give_logs(
        &self,
        to: EndpointAddr,
        from: &Path,
        due: Vec<(String, u64)>,
        sent: &mut BTreeMap<String, u64>,
    ) -> io::Result<()> {
        let conn = tokio::time::timeout(GREET, self.endpoint.connect(to, ALPN))
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::other)?;
        let mut first = true;
        for (name, len) in due {
            let (mut tx, mut rx) = conn.open_bi().await.map_err(io::Error::other)?;
            if std::mem::take(&mut first) {
                tx.write_all(&[0, 0]).await.map_err(io::Error::other)?;
            }
            crate::logs::give(&mut tx, &mut rx, from, &name, len).await?;
            sent.insert(name, len);
        }
        conn.close(VarInt::from_u32(0), b"");
        Ok(())
    }

    /// Does what the two greetings come to.
    fn settle(&self, id: Id, ours: &Greeting, theirs: &Greeting) -> io::Result<Verdict> {
        let v = verdict(ours, theirs);
        let name = shown_name(&theirs.name);
        match v {
            Verdict::Pair if !(self.trusts)(&id) => {
                keep(&self.home, id, &name)?;
                (self.trust)(id);
                let mut s = lock(&self.state);
                if s.ask.as_ref().is_some_and(|(asked, _)| *asked == id) {
                    s.ask = None;
                }
                s.news.push(News::Paired(name));
            }
            Verdict::Ask if !ours.yes => {
                let mut s = lock(&self.state);
                // Not if the saves went while this greeting was under way (set_saves).
                if self.saves.load(Ordering::Relaxed)
                    && s.ask.is_none()
                    && s.asked.len() < MAX_ASKED
                    && s.asked.insert(id)
                {
                    s.ask = Some((id, name));
                }
            }
            _ => {}
        }
        Ok(v)
    }
}

/// Sends this device's logs to the paired ones while that is on, as long as the node lives.
async fn send_logs(s: Arc<Shared>) {
    struct To {
        sent: BTreeMap<String, u64>,
        again: Instant,
        wait: Duration,
    }
    let mut all: BTreeMap<Id, To> = BTreeMap::new();
    loop {
        tokio::time::sleep(LOOK_FOR_LOGS).await;
        let Some(from) = crate::logs::source(&s.home.dir) else {
            continue;
        };
        for (id, addrs) in s.home.peers() {
            let now = Instant::now();
            let to = all.entry(id).or_insert_with(|| To {
                sent: BTreeMap::new(),
                again: now,
                wait: crate::logs::EVERY,
            });
            if now < to.again || !(s.trusts)(&id) {
                continue;
            }
            let due = crate::logs::due(&from, &to.sent);
            let Some(key) = PublicKey::from_bytes(&id).ok().filter(|_| !due.is_empty()) else {
                continue;
            };
            let addr = EndpointAddr::from_parts(key, addrs.into_iter().map(TransportAddr::Ip));
            let gave = tokio::time::timeout(
                crate::logs::PASS,
                s.give_logs(addr, &from, due, &mut to.sent),
            );
            to.wait = match gave.await {
                Ok(Ok(())) => crate::logs::EVERY,
                _ => (to.wait * 2).min(crate::logs::SLOWEST),
            };
            to.again = Instant::now() + to.wait;
        }
    }
}

/// Writes a paired device down with its name, and forgets a no from before.
pub(crate) fn keep(home: &Home, id: Id, name: &str) -> io::Result<()> {
    let mut peers = home.peers();
    peers.entry(id).or_default();
    home.save_peers(&peers)?;
    for file in [REFUSED, MINE] {
        change(&home.dir, file, |ids| ids.remove(&id))?;
    }
    let mut names = names(&home.dir);
    names.insert(id, clean(name));
    save_names(&home.dir, &names)
}

fn hex(id: &Id) -> String {
    use std::fmt::Write;
    id.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Id> {
    let mut id = [0; 32];
    if s.len() != 64 {
        return None;
    }
    for (i, b) in id.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(id)
}

/// Replaces `dir/file` whole.
fn write(dir: &Path, file: &str, text: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let new = dir.join(format!(".{file}.new"));
    std::fs::write(&new, text)?;
    std::fs::rename(&new, dir.join(file))
}

/// The paired devices' names (`names`: a line each, id hex, a tab, the name).
#[must_use]
pub fn names(dir: &Path) -> BTreeMap<Id, String> {
    std::fs::read_to_string(dir.join("names"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (id, name) = l.split_once('\t')?;
            Some((unhex(id)?, shown_name(name)))
        })
        .collect()
}

fn save_names(dir: &Path, names: &BTreeMap<Id, String>) -> io::Result<()> {
    let mut text = String::new();
    for (id, name) in names {
        text += &hex(id);
        text += "\t";
        text += name;
        text += "\n";
    }
    write(dir, "names", &text)
}

/// The devices that don't pair by themselves any more, an id a line.
const REFUSED: &str = "refused";
/// The devices the player said are theirs, until they are paired: the other device's player may
/// answer another day.
const MINE: &str = "mine";

fn ids(dir: &Path, file: &str) -> BTreeSet<Id> {
    std::fs::read_to_string(dir.join(file))
        .unwrap_or_default()
        .lines()
        .filter_map(unhex)
        .collect()
}

/// Changes one of the lists; `f` says whether it did.
fn change(dir: &Path, file: &str, f: impl FnOnce(&mut BTreeSet<Id>) -> bool) -> io::Result<()> {
    let mut ids = ids(dir, file);
    if f(&mut ids) {
        let text: String = ids.iter().map(|id| hex(id) + "\n").collect();
        write(dir, file, &text)?;
    }
    Ok(())
}

/// Whether devices on one network pair by themselves: the player's choice, kept in the sync home so
/// the game and the launcher agree.
#[must_use]
pub fn auto(dir: &Path) -> bool {
    !dir.join(AUTO_OFF).exists()
}

/// Turns pairing by itself on or off. A store that is open keeps what it was opened with.
///
/// # Errors
/// The sync home can't be written.
pub fn set_auto(dir: &Path, on: bool) -> io::Result<()> {
    if !on {
        return write(dir, AUTO_OFF, "");
    }
    match std::fs::remove_file(dir.join(AUTO_OFF)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// There while pairing by itself is off.
const AUTO_OFF: &str = "auto-off";

/// Writes down the player's answer about the device `id` (hex), for the next time the two meet.
///
/// # Errors
/// The sync home can't be written.
pub fn answer(dir: &Path, id: &str, yes: bool) -> io::Result<()> {
    let id = unhex(id).ok_or_else(|| io::Error::other("no such device"))?;
    change(dir, if yes { MINE } else { REFUSED }, |ids| ids.insert(id))
}

/// Every paired device: id in hex and name.
#[must_use]
pub fn paired(dir: &Path) -> Vec<(String, String)> {
    let names = names(dir);
    Home::new(dir)
        .peers()
        .keys()
        .map(|id| {
            let name = names.get(id).cloned();
            (hex(id), name.unwrap_or_else(|| shown_name("")))
        })
        .collect()
}

/// Unpairs the device `id` (hex) and keeps it from pairing by itself again. The store must not be
/// open: its node trusts who it was opened with.
///
/// # Errors
/// The sync home can't be written.
pub fn remove(dir: &Path, id: &str) -> io::Result<()> {
    let id = unhex(id).ok_or_else(|| io::Error::other("no such device"))?;
    change(dir, REFUSED, |ids| ids.insert(id))?;
    let home = Home::new(dir);
    let mut peers = home.peers();
    peers.remove(&id);
    home.save_peers(&peers)?;
    let mut names = names(dir);
    names.remove(&id);
    save_names(dir, &names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Transport;
    use crate::peers::PeerTransport;
    use std::path::PathBuf;

    struct Device {
        dir: PathBuf,
        t: PeerTransport,
    }

    impl Device {
        fn new(test: &str, name: &str, saves: bool) -> Self {
            let root = std::env::temp_dir();
            let dir = root.join(format!("around-{test}-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self::open(dir, name, saves)
        }

        fn open(dir: PathBuf, name: &str, saves: bool) -> Self {
            // Not announced: tests must not pair with the Aphelion of whoever runs them.
            let t = PeerTransport::open_around(&dir, name, Some("off"), true, saves, false);
            let t = t.unwrap();
            Self { dir, t }
        }

        fn around(&self) -> &Around {
            self.t.around().unwrap()
        }

        fn hears(&self, other: &Self) {
            self.around().hears(other.around());
        }

        fn trusts(&self, other: &Self) -> bool {
            let id = other.around().0.me;
            self.t.node().trusted().contains(&id) && Home::new(&self.dir).peers().contains_key(&id)
        }

        fn asked(&self) -> Option<String> {
            self.around().asking().map(|(_, name)| name)
        }

        fn says(&self, yes: bool) {
            let (id, _) = self.around().asking().unwrap();
            self.around().answer(id, yes).unwrap();
        }
    }

    impl Drop for Device {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn until(what: &str, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f() {
            assert!(Instant::now() < end, "never: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Long enough for a greeting that shouldn't pair to have done so.
    fn a_while() {
        std::thread::sleep(Duration::from_millis(1500));
    }

    fn meet(a: &Device, b: &Device) {
        a.hears(b);
        b.hears(a);
    }

    #[test]
    fn a_phones_logs_come_to_the_computer_and_grow() {
        let _alone = crate::host::alone();
        let (mac, phone) = (
            Device::new("logs", "Mac", true),
            Device::new("logs", "One Plus/15", false),
        );
        meet(&mac, &phone);
        until("paired", || mac.trusts(&phone) && phone.trusts(&mac));
        // Addresses to dial without the network's help, as a ticket gives.
        let home = Home::new(&phone.dir);
        let addrs = mac.around().0.endpoint.addr();
        let mut peers = home.peers();
        peers.insert(mac.around().0.me, addrs.ip_addrs().copied().collect());
        home.save_peers(&peers).unwrap();

        let runs = phone.dir.join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        std::fs::write(runs.join("settings.txt"), "not a log").unwrap();
        let log = "run-20261230-171503.txt";
        // More than one part, and a start the computer already has.
        let text = "[perf] fps_avg=60.0\n".repeat(20_000);
        std::fs::write(runs.join(log), &text).unwrap();
        std::fs::write(runs.join("run-20261229-080000.txt"), "earlier").unwrap();
        let into = crate::logs::folder(&mac.dir, "One Plus/15");
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(into.join(log), &text[..1000]).unwrap();

        a_while();
        assert!(
            !into.join("run-20261229-080000.txt").exists(),
            "off, yet sent"
        );
        crate::logs::set(&phone.dir, Some(&runs)).unwrap();
        let read = |n: &str| std::fs::read_to_string(into.join(n)).unwrap_or_default();
        until("sent", || read("run-20261229-080000.txt") == "earlier");
        assert_eq!(read(log), text);
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 2);
    }

    #[test]
    fn a_new_device_pairs_by_itself_and_gets_the_saves() {
        let _alone = crate::host::alone();
        let (mac, phone) = (
            Device::new("new", "Mac", true),
            Device::new("new", "Phone", false),
        );
        let slot = mac.dir.join("saves/BCUS98127_SAVE_1");
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("GAME.SAV"), "bolts").unwrap();
        meet(&mac, &phone);
        until("paired", || mac.trusts(&phone) && phone.trusts(&mac));
        assert_eq!(mac.around().news(), [News::Paired("Phone".into())]);
        assert_eq!(mac.asked(), None);
        assert_eq!(paired(&phone.dir)[0].1, "Mac");
        mac.t.store("BCUS98127_SAVE_1", &slot).unwrap();
        assert_eq!(phone.t.slots().unwrap().len(), 1);
    }

    #[test]
    fn two_devices_with_saves_ask_and_pair_once_both_say_yes() {
        let (mac, pc) = (
            Device::new("ask", "Mac", true),
            Device::new("ask", "PC", true),
        );
        meet(&mac, &pc);
        until("both ask", || mac.asked().is_some() && pc.asked().is_some());
        assert_eq!(
            (mac.asked(), pc.asked()),
            (Some("PC".into()), Some("Mac".into()))
        );
        mac.says(true);
        a_while();
        assert!(!mac.trusts(&pc) && !pc.trusts(&mac), "one yes isn't enough");
        pc.says(true);
        until("paired", || mac.trusts(&pc) && pc.trusts(&mac));
        assert_eq!(mac.asked(), None);
    }

    /// Its saves went, or it said it had some before it knew: nobody has to answer then.
    #[test]
    fn a_question_goes_away_once_a_device_has_no_saves() {
        let (mac, phone) = (
            Device::new("late", "Mac", true),
            Device::new("late", "Phone", true),
        );
        meet(&mac, &phone);
        until("both ask", || {
            mac.asked().is_some() && phone.asked().is_some()
        });
        phone.around().set_saves(false);
        assert_eq!(phone.asked(), None);
        until("paired", || mac.trusts(&phone) && phone.trusts(&mac));
        assert_eq!(mac.asked(), None);
    }

    #[test]
    fn a_no_is_kept_and_a_removed_device_stays_out() {
        let (mac, pc) = (
            Device::new("no", "Mac", true),
            Device::new("no", "PC", true),
        );
        meet(&mac, &pc);
        until("both ask", || mac.asked().is_some() && pc.asked().is_some());
        pc.says(false);
        mac.says(true);
        a_while();
        assert!(!mac.trusts(&pc) && !pc.trusts(&mac));

        let phone = Device::new("no", "Phone", false);
        meet(&mac, &phone);
        until("paired", || mac.trusts(&phone) && phone.trusts(&mac));
        let id = hex(&phone.around().0.me);
        let dir = mac.dir.clone();
        remove(&dir, &id).unwrap();
        assert_eq!(paired(&dir), []);
        mac.t.node().forget(&phone.around().0.me);
        phone.t.node().forget(&mac.around().0.me);
        a_while();
        assert!(!mac.trusts(&phone) && !phone.t.node().trusted().contains(&mac.around().0.me));
    }

    /// The endpoint answers the internet too, where anyone can say they have no saves.
    #[test]
    fn a_device_not_heard_on_this_network_is_turned_away() {
        let (mac, far) = (
            Device::new("far", "Mac", true),
            Device::new("far", "Far", false),
        );
        far.hears(&mac);
        a_while();
        assert!(!mac.trusts(&far) && !far.trusts(&mac));
        assert_eq!(mac.asked(), None);
    }

    /// One side kept the other and the connection went before the other did.
    #[test]
    fn half_a_pairing_is_finished_by_the_next_greeting() {
        let (mac, pc) = (
            Device::new("half", "Mac", false),
            Device::new("half", "PC", false),
        );
        keep(&Home::new(&mac.dir), pc.around().0.me, "PC").unwrap();
        mac.t.node().trust(pc.around().0.me);
        meet(&mac, &pc);
        until("paired", || pc.trusts(&mac));
    }

    #[test]
    fn both_devices_come_to_the_same_answer() {
        let g = |saves, yes, no| Greeting {
            name: String::new(),
            saves,
            yes,
            no,
        };
        let all: Vec<Greeting> = (0..8)
            .map(|n| g(n & 1 != 0, n & 2 != 0, n & 4 != 0))
            .collect();
        for a in &all {
            for b in &all {
                assert_eq!(verdict(a, b), verdict(b, a));
            }
        }
        assert_eq!(
            verdict(&g(true, true, false), &g(true, false, false)),
            Verdict::Ask
        );
        assert_eq!(
            verdict(&g(true, false, false), &g(false, false, false)),
            Verdict::Pair
        );
        assert_eq!(
            verdict(&g(false, true, false), &g(false, true, true)),
            Verdict::No
        );
    }
}
