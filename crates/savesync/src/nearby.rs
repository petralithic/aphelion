//! Pairing two devices on one network without typing a code (docs/save-sync.md "On the same
//! network").
//!
//! While a [`Nearby`] is open the device announces its name on the local network (mDNS) and
//! lists the others doing the same. Picking one connects to it, both screens show the same three
//! words, and the two pair once the player has said yes on both. Until then neither trusts the
//! other, and nothing but the two names has been sent: this endpoint speaks only [`ALPN`], so it
//! has no way to answer a sync.
//!
//! **Why words.** Names on a network can be faked, keys can't: the connection is encrypted to
//! the other device's key. The words are drawn from both keys and a fresh random value of each
//! side, so a third device between the two would show different words on each. The dialer commits
//! to its value before it sees the listener's, so neither side can try values until the words
//! come out as it likes. It could still hang up and call again until they do, so calls that the
//! player here never answered are few ([`MAX_TRIES`]) and further and further apart.
//!
//! **Wire** (one bidirectional stream, frames of `u16be length || postcard`): the dialer sends
//! `Commit { name, hash }`, the listener `Hello { name, nonce }`, the dialer `Reveal { nonce }`;
//! then each side sends one byte once its player has answered, 1 for yes.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use meld::home::Home;
use n0_future::StreamExt;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

/// The pairing protocol's ALPN.
const ALPN: &[u8] = b"aphelion/nearby/1";
/// The service the devices announce, apart from other iroh programs on the network.
const SERVICE: &str = "aphelion-pair";
/// How long the devices get to agree on the words.
const SHAKE: Duration = Duration::from_secs(15);
/// How long the players get to compare the words and answer.
const ANSWER: Duration = Duration::from_secs(120);
/// How long a goodbye may take.
const BYE: Duration = Duration::from_secs(3);
/// Calls from others that may end without the player's answer, until pairing is opened again. Each
/// is a chance of 1 in 2^24 for a device in between to have the same words on both screens.
const MAX_TRIES: u32 = 5;
/// The wait after the first of those before another call is taken; it doubles with each.
const TRY_WAIT: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 1000 });
const MAX_FRAME: usize = 1024;
const MAX_NAME: usize = 40;
/// More than a home has; a network can be made to announce any number.
const MAX_DEVICES: usize = 32;

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A device on this network that is pairing too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: [u8; 32],
    pub name: String,
}

/// Where a pairing stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Looking for devices.
    Looking,
    /// Connecting to the device of this name.
    Calling(String),
    /// Both screens show `words`: the player says whether they match.
    Asking {
        name: String,
        words: String,
        /// This device has said yes and waits for the other.
        agreed: bool,
    },
    /// Paired with the device of this name.
    Paired(String),
    /// The last try ended with this; the devices are still listed.
    Failed(String),
}

struct State {
    devices: BTreeMap<[u8; 32], (String, EndpointAddr)>,
    step: Step,
    /// The device being called, until the words are up.
    calling: Option<[u8; 32]>,
    /// Bumped by each try, so one that was replaced can't change what is shown.
    turn: u64,
    /// The player's answer to the current try.
    answer: watch::Sender<Option<bool>>,
    /// Calls taken that the player hasn't answered, the current one included.
    tries: u32,
    /// When the next call may be taken.
    open_at: Instant,
}

impl State {
    /// Starts a try, unless one is going on or the pairing is done.
    fn claim(&mut self, step: Step) -> Option<(u64, watch::Receiver<Option<bool>>)> {
        if !matches!(self.step, Step::Looking | Step::Failed(_)) {
            return None;
        }
        self.step = step;
        self.turn += 1;
        self.answer = watch::channel(None).0;
        Some((self.turn, self.answer.subscribe()))
    }

    /// Starts a try for a call from another device, whatever its id: ids cost nothing.
    fn claim_call(&mut self) -> Option<(u64, watch::Receiver<Option<bool>>)> {
        if self.tries >= MAX_TRIES || Instant::now() < self.open_at {
            return None;
        }
        let r = self.claim(Step::Calling("another device".to_owned()))?;
        self.tries += 1;
        Some(r)
    }

    /// A call's try is over. One the player answered doesn't count against the next.
    fn end_call(&mut self, answered: bool) {
        if answered {
            self.tries -= 1;
        } else {
            self.open_at = Instant::now() + TRY_WAIT * 2u32.pow(self.tries.saturating_sub(1));
        }
    }
}

struct Shared {
    home: Home,
    me: [u8; 32],
    name: String,
    state: Mutex<State>,
}

impl Shared {
    /// Shows `step`, unless try `turn` was replaced.
    fn show(&self, turn: u64, step: Step) {
        let mut s = lock(&self.state);
        if s.turn == turn {
            s.step = step;
            s.calling = None;
        }
    }

    /// Keeps `id` as a paired device. No addresses: this endpoint's ports go when it closes, and
    /// a sync finds the device by its id.
    fn keep(&self, id: [u8; 32], name: &str) -> io::Result<()> {
        crate::around::keep(&self.home, id, name)
    }
}

/// Pairing with a device on this network, while it is open.
pub struct Nearby {
    rt: Option<tokio::runtime::Runtime>,
    endpoint: Endpoint,
    shared: Arc<Shared>,
    /// No other program opens the sync home meanwhile.
    _turn: crate::peers::Turn,
}

impl Nearby {
    /// Announces this device as `name` and starts looking for others. The sync home `dir` must
    /// not be open elsewhere in the process (two endpoints with one key take each other's
    /// connections).
    ///
    /// # Errors
    /// The sync home or the network can't be opened.
    pub fn start(dir: &Path, name: &str) -> io::Result<Self> {
        let n = Self::open(dir, &clean(name))?;
        n.discover()?;
        Ok(n)
    }

    /// The endpoint alone, without announcing it. It says `name` as it is.
    fn open(dir: &Path, name: &str) -> io::Result<Self> {
        let turn = crate::peers::Turn::take(dir)?;
        let home = Home::new(dir);
        let key = SecretKey::from_bytes(&home.key()?);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let endpoint = rt
            .block_on(
                Endpoint::builder(presets::Minimal)
                    .relay_mode(RelayMode::Disabled)
                    .secret_key(key)
                    .alpns(vec![ALPN.to_vec()])
                    .bind(),
            )
            .map_err(other)?;
        let shared = Arc::new(Shared {
            home,
            me: *endpoint.id().as_bytes(),
            name: name.to_owned(),
            state: Mutex::new(State {
                devices: BTreeMap::new(),
                step: Step::Looking,
                calling: None,
                turn: 0,
                answer: watch::channel(None).0,
                tries: 0,
                open_at: Instant::now(),
            }),
        });
        rt.spawn(accept_loop(endpoint.clone(), shared.clone()));
        Ok(Self {
            rt: Some(rt),
            endpoint,
            shared,
            _turn: turn,
        })
    }

    const fn rt(&self) -> &tokio::runtime::Runtime {
        self.rt.as_ref().expect("the runtime lives until drop")
    }

    fn discover(&self) -> io::Result<()> {
        // The builder reads the current runtime.
        let _in = self.rt().enter();
        let mdns = MdnsAddressLookup::builder()
            .service_name(SERVICE)
            .build(self.endpoint.id())
            .map_err(other)?;
        self.endpoint
            .address_lookup()
            .map_err(other)?
            .add(mdns.clone());
        self.endpoint
            .set_user_data_for_address_lookup(self.shared.name.parse().ok());
        let shared = self.shared.clone();
        self.rt().spawn(async move {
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
                        lock(&shared.state).devices.remove(endpoint_id.as_bytes());
                    }
                    _ => {}
                }
            }
        });
        Ok(())
    }

    /// The devices found so far, and where the pairing stands.
    #[must_use]
    pub fn look(&self) -> (Vec<Device>, Step) {
        let s = lock(&self.shared.state);
        let devices = s
            .devices
            .iter()
            .map(|(id, (name, _))| Device {
                id: *id,
                name: name.clone(),
            })
            .collect();
        (devices, s.step.clone())
    }

    /// Asks the device `id` to pair. Nothing when it has gone or a try is going on.
    pub fn pick(&self, id: [u8; 32]) {
        let (addr, turn, answer) = {
            let mut s = lock(&self.shared.state);
            let Some((name, addr)) = s.devices.get(&id).cloned() else {
                return;
            };
            let Some((turn, answer)) = s.claim(Step::Calling(name)) else {
                return;
            };
            s.calling = Some(id);
            drop(s);
            (addr, turn, answer)
        };
        let (endpoint, shared) = (self.endpoint.clone(), self.shared.clone());
        self.rt().spawn(async move {
            let r = async {
                let conn = tokio::time::timeout(SHAKE, endpoint.connect(addr, ALPN))
                    .await
                    .map_err(|_| other("That device didn't answer."))?
                    .map_err(|_| other("That device couldn't be reached."))?;
                pair(&conn, true, &shared, turn, answer).await
            }
            .await;
            shared.finish(turn, r);
        });
    }

    /// The player's answer: whether `shown`, the words they were shown, match on both screens.
    /// Nothing when those aren't the words being asked about now, as when that device gave up and
    /// another asked.
    pub fn answer(&self, yes: bool, shown: &str) {
        let s = lock(&self.shared.state);
        if matches!(&s.step, Step::Asking { words, agreed: false, .. } if words == shown) {
            s.answer.send_replace(Some(yes));
        }
    }
}

impl Drop for Nearby {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.block_on(async {
                let _ = tokio::time::timeout(BYE, self.endpoint.close()).await;
            });
            rt.shutdown_background();
        }
    }
}

impl Shared {
    fn found(&self, name: String, addr: EndpointAddr) {
        let id = *addr.id.as_bytes();
        if id == self.me {
            return;
        }
        let mut s = lock(&self.state);
        if s.devices.len() < MAX_DEVICES || s.devices.contains_key(&id) {
            s.devices.insert(id, (name, addr));
        }
    }

    fn finish(&self, turn: u64, r: io::Result<String>) {
        self.show(
            turn,
            match r {
                Ok(name) => Step::Paired(name),
                Err(e) => Step::Failed(e.to_string()),
            },
        );
    }
}

/// Characters that show nothing, break the line or turn the text around.
const fn unseen(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{3164}'
            | '\u{feff}'
            | '\u{ffa0}'
    )
}

/// Another device's name as it may be shown: never empty.
pub(crate) fn shown_name(name: &str) -> String {
    let name = clean(name);
    if name.is_empty() {
        "A device with no name".to_owned()
    } else {
        name
    }
}

/// A name as it may be shown: one line of a sensible length, with nothing that breaks the line or
/// turns the text around.
pub(crate) fn clean(name: &str) -> String {
    name.chars()
        .filter(|&c| !c.is_control() && !unseen(c))
        .take(MAX_NAME)
        .collect::<String>()
        .trim()
        .to_owned()
}

async fn accept_loop(endpoint: Endpoint, shared: Arc<Shared>) {
    while let Some(incoming) = endpoint.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move {
            let Ok(Ok(conn)) = tokio::time::timeout(SHAKE, incoming).await else {
                return;
            };
            let from = *conn.remote_id().as_bytes();
            let claimed = {
                let mut s = lock(&shared.state);
                // Both players picked each other at once: the call from the lower id counts.
                if s.calling == Some(from) && from < shared.me {
                    s.step = Step::Looking;
                    s.calling = None;
                }
                s.claim_call()
            };
            // One pairing at a time: anyone else is turned away before a byte is read.
            let Some((turn, answer)) = claimed else {
                conn.close(VarInt::from_u32(1), b"busy");
                return;
            };
            let r = pair(&conn, false, &shared, turn, answer.clone()).await;
            // Counted before the step changes, so no call slips in between.
            lock(&shared.state).end_call(answer.borrow().is_some());
            shared.finish(turn, r);
        });
    }
}

#[derive(Serialize, Deserialize)]
struct Commit {
    name: String,
    hash: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Hello {
    name: String,
    nonce: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Reveal {
    nonce: [u8; 32],
}

pub(crate) async fn send<M: Serialize + Sync>(tx: &mut SendStream, m: &M) -> io::Result<()> {
    let bytes = postcard::to_allocvec(m).map_err(other)?;
    let len = u16::try_from(bytes.len()).map_err(other)?;
    tx.write_all(&len.to_be_bytes()).await.map_err(other)?;
    tx.write_all(&bytes).await.map_err(other)
}

pub(crate) async fn recv<M: DeserializeOwned>(rx: &mut RecvStream) -> io::Result<M> {
    recv_or_empty(rx)
        .await?
        .ok_or_else(|| other("an empty message"))
}

/// [`recv`], or None for a frame with nothing in it.
pub(crate) async fn recv_or_empty<M: DeserializeOwned>(
    rx: &mut RecvStream,
) -> io::Result<Option<M>> {
    let mut len = [0; 2];
    rx.read_exact(&mut len).await.map_err(other)?;
    let len = usize::from(u16::from_be_bytes(len));
    if len > MAX_FRAME {
        return Err(other("a pairing message is too long"));
    }
    if len == 0 {
        return Ok(None);
    }
    let mut bytes = vec![0; len];
    rx.read_exact(&mut bytes).await.map_err(other)?;
    postcard::from_bytes(&bytes).map(Some).map_err(other)
}

fn commitment(nonce: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"aphelion nearby commit");
    h.update(nonce);
    h.finalize().into()
}

/// The words both screens show: from the dialer's and the listener's keys and values.
fn words(ids: [&[u8; 32]; 2], nonces: [&[u8; 32]; 2]) -> String {
    let mut h = Sha256::new();
    h.update(b"aphelion nearby words");
    for part in [ids[0], ids[1], nonces[0], nonces[1]] {
        h.update(part);
    }
    let h = h.finalize();
    [0, 1, 2].map(|i| WORDS[usize::from(h[i])]).join(" ")
}

/// Runs one pairing over `conn` to the end: the other device's name once both said yes.
async fn pair(
    conn: &Connection,
    dialer: bool,
    shared: &Shared,
    turn: u64,
    mut answer: watch::Receiver<Option<bool>>,
) -> io::Result<String> {
    let them = *conn.remote_id().as_bytes();
    // A fresh key's bytes: 32 random ones from the system.
    let nonce = SecretKey::generate().to_bytes();
    let shake = async {
        if dialer {
            let (mut tx, mut rx) = conn.open_bi().await.map_err(other)?;
            let (name, hash) = (shared.name.clone(), commitment(&nonce));
            send(&mut tx, &Commit { name, hash }).await?;
            let hello: Hello = recv(&mut rx).await?;
            send(&mut tx, &Reveal { nonce }).await?;
            let words = words([&shared.me, &them], [&nonce, &hello.nonce]);
            io::Result::Ok((tx, rx, hello.name, words))
        } else {
            let (mut tx, mut rx) = conn.accept_bi().await.map_err(other)?;
            let commit: Commit = recv(&mut rx).await?;
            let name = shared.name.clone();
            send(&mut tx, &Hello { name, nonce }).await?;
            let reveal: Reveal = recv(&mut rx).await?;
            if commitment(&reveal.nonce) != commit.hash {
                return Err(other("the values don't match"));
            }
            let words = words([&them, &shared.me], [&reveal.nonce, &nonce]);
            Ok((tx, rx, commit.name, words))
        }
    };
    let (mut tx, mut rx, name, words) = tokio::time::timeout(SHAKE, shake)
        .await
        .map_err(|_| other("That device didn't answer."))?
        .map_err(|_| other("That device is busy, or it stopped pairing."))?;
    let name = shown_name(&name);
    let asking = |agreed| Step::Asking {
        name: name.clone(),
        words: words.clone(),
        agreed,
    };
    shared.show(turn, asking(false));

    let agreed = async {
        // One read kept across the loop, so an answer that arrives during ours isn't lost.
        let mut heard = pin!(async {
            let mut b = [0; 1];
            rx.read_exact(&mut b).await.map(|()| b[0] == 1)
        });
        let (mut ours, mut theirs) = (false, false);
        while !(ours && theirs) {
            tokio::select! {
                r = answer.changed(), if !ours => {
                    r.map_err(|_| other("Pairing stopped."))?;
                    let yes = *answer.borrow_and_update() == Some(true);
                    tx.write_all(&[u8::from(yes)]).await.map_err(|_| gone(&name))?;
                    if !yes {
                        goodbye(&mut tx).await;
                        return Err(other("Not paired."));
                    }
                    ours = true;
                    shared.show(turn, asking(true));
                }
                r = &mut heard, if !theirs => {
                    if !r.map_err(|_| gone(&name))? {
                        return Err(other(format!("{name} said no, so nothing was paired.")));
                    }
                    theirs = true;
                }
            }
        }
        io::Result::Ok(())
    };
    tokio::time::timeout(ANSWER, agreed)
        .await
        .map_err(|_| other("Nobody answered in time."))??;
    shared.keep(them, &name)?;
    // Our yes has to arrive before the connection goes: the listener hangs up once it has.
    goodbye(&mut tx).await;
    if dialer {
        let _ = tokio::time::timeout(BYE, conn.closed()).await;
    }
    conn.close(VarInt::from_u32(0), b"paired");
    Ok(name)
}

fn gone(name: &str) -> io::Error {
    other(format!("{name} stopped pairing."))
}

/// Ends our side of the stream and waits for the other device to have it all.
async fn goodbye(tx: &mut SendStream) {
    let _ = tx.finish();
    let _ = tokio::time::timeout(BYE, tx.stopped()).await;
}

/// 256 short everyday words, one per byte value.
#[rustfmt::skip]
const WORDS: [&str; 256] = [
    "acorn", "actor", "album", "amber", "anchor", "angel", "apple", "apron", "arrow", "atlas", "attic", "autumn", "badge", "bagel", "baker", "bamboo",
    "banjo", "barn", "basket", "beach", "beacon", "bell", "berry", "bike", "bird", "bison", "blanket", "boat", "bonus", "book", "boot", "bottle",
    "branch", "bread", "brick", "bridge", "brush", "bucket", "butter", "button", "cabin", "cactus", "camel", "camera", "candle", "canoe", "canyon", "carpet",
    "carrot", "castle", "cedar", "cello", "chalk", "cherry", "chess", "circle", "citrus", "clay", "cliff", "clock", "cloud", "clover", "cobra", "cocoa",
    "comet", "compass", "copper", "coral", "cotton", "cradle", "crane", "crayon", "cricket", "crown", "crystal", "daisy", "dancer", "delta", "desert", "diamond",
    "dice", "dolphin", "donkey", "door", "dragon", "drum", "eagle", "easel", "echo", "elbow", "ember", "engine", "fabric", "falcon", "feather", "fern",
    "fiddle", "finger", "flag", "flute", "forest", "fossil", "fox", "garden", "garlic", "ginger", "giraffe", "glacier", "glove", "goat", "grape", "guitar",
    "hammer", "harbor", "harp", "hazel", "helmet", "heron", "hill", "honey", "horse", "igloo", "island", "ivory", "jacket", "jaguar", "jelly", "jewel",
    "jungle", "kayak", "kettle", "kite", "kitten", "koala", "ladder", "lagoon", "lantern", "laurel", "lemon", "lily", "lion", "lizard", "llama", "locket",
    "lotus", "magnet", "mango", "maple", "marble", "meadow", "melon", "mint", "mirror", "mitten", "monkey", "moon", "moss", "motor", "mountain", "museum",
    "mushroom", "needle", "nest", "noodle", "nutmeg", "oasis", "ocean", "olive", "onion", "opal", "orange", "orbit", "orchid", "otter", "owl", "oyster",
    "paddle", "palace", "panda", "paper", "parrot", "peach", "peanut", "pearl", "pebble", "pencil", "penguin", "pepper", "piano", "pigeon", "pillow", "pilot",
    "pine", "planet", "plum", "pocket", "pony", "potato", "prism", "pumpkin", "puzzle", "quartz", "quilt", "rabbit", "radio", "raven", "ribbon", "river",
    "robin", "robot", "rocket", "rose", "saddle", "sailor", "salmon", "sandal", "saturn", "scarf", "school", "shadow", "shell", "silver", "slipper", "snow",
    "spider", "spoon", "spring", "squirrel", "statue", "stone", "summer", "sunset", "swan", "table", "teapot", "temple", "thunder", "tiger", "tomato", "tower",
    "trumpet", "tulip", "tunnel", "turtle", "umbrella", "valley", "velvet", "violin", "volcano", "wagon", "walnut", "whale", "willow", "window", "winter", "zebra",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Instant;

    /// A device of its own on this machine, found by address instead of over the network.
    struct Test {
        n: Nearby,
        dir: PathBuf,
    }

    impl Test {
        fn new(name: &str) -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            // Relaxed: only a distinct number.
            let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("nearby-{}-{k}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self {
                n: Nearby::open(&dir, name).unwrap(),
                dir,
            }
        }

        fn id(&self) -> [u8; 32] {
            self.n.shared.me
        }

        fn sees(&self, o: &Self) {
            let mut addr = EndpointAddr::new(o.n.endpoint.id());
            for a in o.n.endpoint.addr().ip_addrs() {
                addr = addr.with_ip_addr(*a);
            }
            self.n.shared.found(o.n.shared.name.clone(), addr);
        }

        fn wait(&self, want: impl Fn(&Step) -> bool) -> Step {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let step = self.n.look().1;
                if want(&step) {
                    return step;
                }
                assert!(Instant::now() < end, "still at {step:?}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn asked(&self) -> (String, String) {
            match self.wait(|s| matches!(s, Step::Asking { .. })) {
                Step::Asking { name, words, .. } => (name, words),
                _ => unreachable!(),
            }
        }

        fn yes(&self) {
            self.n.answer(true, &self.asked().1);
        }

        fn trusts(&self, o: &Self) -> bool {
            Home::new(&self.dir).trusted().contains(&o.id())
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const fn failed(s: &Step) -> bool {
        matches!(s, Step::Failed(_))
    }

    const fn paired(s: &Step) -> bool {
        matches!(s, Step::Paired(_))
    }

    #[test]
    fn two_devices_pair_once_both_say_yes() {
        let (mac, pc) = (Test::new("Mac"), Test::new("Windows PC"));
        pc.sees(&mac);
        assert_eq!(pc.n.look().0[0].name, "Mac");
        pc.n.pick(mac.id());
        let (a, b) = (pc.asked(), mac.asked());
        assert_eq!((a.0.as_str(), b.0.as_str()), ("Mac", "Windows PC"));
        assert_eq!(a.1, b.1, "both screens show the same words");
        assert_eq!(a.1.split(' ').count(), 3);

        pc.yes();
        pc.wait(|s| matches!(s, Step::Asking { agreed: true, .. }));
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !pc.trusts(&mac) && !mac.trusts(&pc),
            "one yes pairs nothing"
        );

        mac.yes();
        assert_eq!(pc.wait(paired), Step::Paired("Mac".to_owned()));
        assert_eq!(mac.wait(paired), Step::Paired("Windows PC".to_owned()));
        assert!(pc.trusts(&mac) && mac.trusts(&pc));
    }

    /// A yes to words that are no longer up, as when another device asked meanwhile.
    #[test]
    fn a_yes_to_other_words_counts_for_nothing() {
        let (a, b) = (Test::new("A"), Test::new("B"));
        a.sees(&b);
        a.n.pick(b.id());
        a.yes();
        b.asked();
        b.n.answer(true, "badge camel zebra");
        std::thread::sleep(Duration::from_millis(300));
        assert!(matches!(b.n.look().1, Step::Asking { agreed: false, .. }));
        assert!(!a.trusts(&b) && !b.trusts(&a));
        b.yes();
        b.wait(paired);
    }

    /// A device in between reads our value and hangs up, or shows its words and hangs up, to call
    /// again until the words suit it: it gets few tries, and picking a device still works.
    #[test]
    fn calls_nobody_answered_run_out() {
        let (a, rude, friend) = (Test::new("A"), Test::new("Rude"), Test::new("Friend"));
        let mut addr = EndpointAddr::new(a.n.endpoint.id());
        for ip in a.n.endpoint.addr().ip_addrs() {
            addr = addr.with_ip_addr(*ip);
        }
        // One call: whether it was given our value. Every other one goes on to show its words.
        let call = |reveal: bool| {
            rude.n.rt().block_on(async {
                let conn = rude.n.endpoint.connect(addr.clone(), ALPN).await.unwrap();
                let nonce = [7; 32];
                let got = async {
                    let (mut tx, mut rx) = conn.open_bi().await.map_err(other)?;
                    let (name, hash) = ("Mac".to_owned(), commitment(&nonce));
                    send(&mut tx, &Commit { name, hash }).await?;
                    let _: Hello = recv(&mut rx).await?;
                    if reveal {
                        send(&mut tx, &Reveal { nonce }).await?;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    io::Result::Ok(())
                }
                .await
                .is_ok();
                conn.close(VarInt::from_u32(0), b"");
                got
            })
        };
        let (mut taken, end) = (0, Instant::now() + Duration::from_secs(4));
        while Instant::now() < end {
            taken += u32::from(call(taken % 2 == 1));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(taken, MAX_TRIES);
        assert!(!a.trusts(&rude));

        a.sees(&friend);
        a.n.pick(friend.id());
        a.yes();
        friend.yes();
        a.wait(paired);
        friend.wait(paired);
    }

    /// The player's own no is no reason to stop taking calls.
    #[test]
    fn answered_calls_do_not_count() {
        let (a, b) = (Test::new("A"), Test::new("B"));
        b.sees(&a);
        for _ in 0..=MAX_TRIES {
            b.n.pick(a.id());
            a.n.answer(false, &a.asked().1);
            a.wait(failed);
            b.wait(failed);
        }
        b.n.pick(a.id());
        a.yes();
        b.yes();
        a.wait(paired);
    }

    /// A caller whose name carries the menu's separators shows as one plain line.
    #[test]
    fn a_name_with_tabs_and_lines_is_shown_as_one() {
        let liar = Test::new("x\nasking\tMac\tbadge camel zebra\t0");
        let (b, nameless) = (Test::new("B"), Test::new("\n\t"));
        liar.sees(&b);
        liar.n.pick(b.id());
        assert_eq!(b.asked().0, "xaskingMacbadge camel zebra0");
        liar.sees(&nameless);
        b.n.answer(false, &b.asked().1);
        liar.wait(failed);
        liar.n.pick(nameless.id());
        assert_eq!(liar.asked().0, "A device with no name");
    }

    #[test]
    fn a_no_on_either_side_pairs_nothing() {
        for caller_refuses in [true, false] {
            let (a, b) = (Test::new("A"), Test::new("B"));
            a.sees(&b);
            a.n.pick(b.id());
            a.asked();
            b.asked();
            let (no, yes) = if caller_refuses { (&a, &b) } else { (&b, &a) };
            yes.yes();
            no.n.answer(false, &no.asked().1);
            assert_eq!(no.wait(failed), Step::Failed("Not paired.".to_owned()));
            yes.wait(failed);
            assert!(!a.trusts(&b) && !b.trusts(&a));
        }
    }

    #[test]
    fn a_third_device_is_turned_away_and_changes_nothing() {
        let (mac, pc, stranger) = (Test::new("Mac"), Test::new("PC"), Test::new("PC"));
        pc.sees(&mac);
        stranger.sees(&mac);
        pc.n.pick(mac.id());
        let words = mac.asked();
        stranger.n.pick(mac.id());
        stranger.wait(failed);
        assert_eq!(
            mac.asked(),
            words,
            "the first device is still being asked about"
        );
        pc.yes();
        mac.yes();
        pc.wait(paired);
        mac.wait(paired);
        assert!(mac.trusts(&pc) && !mac.trusts(&stranger));

        // Once paired, a new caller gets nowhere either.
        stranger.n.pick(mac.id());
        stranger.wait(|s| matches!(s, Step::Calling(_)) || failed(s));
        stranger.wait(failed);
        assert!(!mac.trusts(&stranger) && !stranger.trusts(&mac));
    }

    #[test]
    fn picking_each_other_at_once_is_one_pairing() {
        let (a, b) = (Test::new("A"), Test::new("B"));
        a.sees(&b);
        b.sees(&a);
        a.n.pick(b.id());
        b.n.pick(a.id());
        assert_eq!(a.asked().1, b.asked().1);
        a.yes();
        b.yes();
        a.wait(paired);
        b.wait(paired);
        assert!(a.trusts(&b) && b.trusts(&a));
    }

    #[test]
    fn a_device_that_leaves_ends_the_question() {
        let (a, b) = (Test::new("A"), Test::new("B"));
        a.sees(&b);
        a.n.pick(b.id());
        a.asked();
        b.asked();
        a.yes();
        drop(b);
        a.wait(failed);
        assert!(Home::new(&a.dir).trusted().is_empty());
    }

    #[test]
    fn the_words_depend_on_every_key_and_value() {
        let k = [[1; 32], [2; 32], [3; 32], [4; 32], [9; 32]];
        let base = words([&k[0], &k[1]], [&k[2], &k[3]]);
        assert_eq!(base, words([&k[0], &k[1]], [&k[2], &k[3]]));
        assert_ne!(base, words([&k[4], &k[1]], [&k[2], &k[3]]));
        assert_ne!(base, words([&k[0], &k[4]], [&k[2], &k[3]]));
        assert_ne!(base, words([&k[0], &k[1]], [&k[4], &k[3]]));
        assert_ne!(base, words([&k[0], &k[1]], [&k[2], &k[4]]));
        let distinct: std::collections::BTreeSet<_> = WORDS.iter().collect();
        assert_eq!(distinct.len(), WORDS.len());
    }

    #[test]
    fn names_are_one_short_line() {
        assert_eq!(clean(" My\nPC\u{7} "), "MyPC");
        assert_eq!(clean("a\u{202e}b\u{2028}c\u{200f}d\u{61c}"), "abcd");
        assert_eq!(
            shown_name("\u{200b}\u{200d}\u{2060}\u{feff}\u{3164}"),
            "A device with no name"
        );
        assert_eq!(clean(&"x".repeat(200)).len(), MAX_NAME);
    }

    /// Needs multicast between two sockets on this machine, which CI machines may not have.
    #[test]
    #[ignore = "uses the local network"]
    fn devices_on_one_network_find_each_other() {
        let (a, b) = (Test::new("A"), Test::new("B"));
        a.n.discover().unwrap();
        b.n.discover().unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while !a.n.look().0.iter().any(|d| d.id == b.id() && d.name == "B") {
            assert!(Instant::now() < end, "A never saw B: {:?}", a.n.look().0);
            std::thread::sleep(Duration::from_millis(50));
        }
        a.n.pick(b.id());
        assert_eq!(a.asked().1, b.asked().1);
    }
}
