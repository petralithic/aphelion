//! Discord Rich Presence, and the level id the game is in (was games/acit/game/discord_rpc.cpp).
//!
//! It works the way it does for any PC game: with the Discord app running and signed in, the
//! player's profile shows "Playing Ratchet & Clank: A Crack in Time" with the level, what
//! Ratchet or Clank is doing, the level's artwork and the time played. Nothing to set up; the
//! Settings menu's "Discord status" (`APH_DISCORD`, on by default) switches it. When Discord is
//! not running the game looks again every 10 s, so starting Discord later also works.
//!
//! It talks to the Discord client's local IPC endpoint, the channel Discord's own SDKs use: the
//! pipe `\\.\pipe\discord-ipc-N` on Windows, the socket `discord-ipc-N` in the runtime or temp
//! folder on macOS and Linux (the C++ only had Windows). Nothing leaves the machine except
//! through the Discord app. Each frame is an opcode and a length (little-endian `u32`s) and
//! JSON; opcode 0 is the handshake, 1 a command, and Discord answers every command.
//!
//! Discord identifies the game by an Application ID registered once at
//! <https://discord.com/developers/applications>; every copy uses the same public ID
//! ([`APP_ID`]), or `APH_DISCORD_APP_ID` (at build or run time) for another application. Its
//! name is what Discord prints after "Playing"; the artwork is uploaded there under the keys in
//! [`LEVELS`] and the badges, plus "logo".

use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The Aphelion application (A Crack in Time).
pub const APP_ID: &str = "1564760311637213254";

/// Guest address of the current level id (the global `func_0029A4F4` stores it in), on the USA
/// disc; [`level_word`] is the running version's.
const LEVEL_WORD: u32 = 0x00EF_7C90;

/// Who the player is in a level: the status line and the small badge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Who {
    Nobody,
    Ratchet,
    Clank,
    Aphelion,
}

impl Who {
    /// The badge's art key and its hover text.
    const fn badge(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Nobody => None,
            Self::Ratchet => Some(("ratchet", "Ratchet")),
            Self::Clank => Some(("clank", "Clank")),
            Self::Aphelion => Some(("aphelion", "Aphelion")),
        }
    }
}

/// A level by its id (the title's table at guest 0xDE1820): name, art key, who plays it.
pub struct Level {
    pub name: Option<&'static str>,
    pub art: &'static str,
    pub who: Who,
}

const fn lv(name: &'static str, art: &'static str, who: Who) -> Level {
    Level {
        name: Some(name),
        art,
        who,
    }
}

/// The levels by id; 22 is the front end.
pub const LEVELS: [Level; 23] = [
    Level {
        name: None,
        art: "logo",
        who: Who::Nobody,
    },
    lv("The Great Clock", "great_clock", Who::Clank), // 1 great_clock_a
    lv("Zolar Forest", "zolar_forest", Who::Ratchet),
    lv("Space", "space", Who::Aphelion), // 3 space_sector_1
    lv("Vorselon's Ship", "vorselons_ship", Who::Ratchet), // 4 galacton_ship
    lv("The Great Clock", "great_clock", Who::Clank), // 5 great_clock_b
    lv("Space", "space", Who::Aphelion),
    lv("Molonoth Fields", "molonoth_fields", Who::Ratchet),
    lv("Axiom City", "axiom_city", Who::Ratchet),
    lv("The Great Clock", "great_clock", Who::Clank), // 9 great_clock_c
    lv("Space", "space", Who::Aphelion),
    lv("Krell Canyon", "krell_canyon", Who::Ratchet),
    lv("Agorian Battleplex", "agorian_battleplex", Who::Ratchet),
    lv("Tombli Outpost", "tombli_outpost", Who::Ratchet),
    lv("The Great Clock", "great_clock", Who::Clank), // 14 great_clock_d
    lv("Space", "space", Who::Aphelion),
    lv("Valkyrie Fleet", "valkyrie_fleet", Who::Ratchet),
    lv("Nefarious Station", "nefarious_station", Who::Ratchet),
    lv("Space", "space", Who::Aphelion),
    lv("Gimlick Valley", "gimlick_valley", Who::Ratchet),
    lv("The Great Clock", "great_clock", Who::Clank), // 20 great_clock_e
    lv("Insomniac Museum", "insomniac_museum", Who::Ratchet),
    lv("Main menu", "logo", Who::Nobody), // 22 front_end
];

/// The front end's level id.
pub const MAIN_MENU: usize = 22;

/// A raw level word as a level id: itself when it names a level, else 0.
pub fn level_of_word(word: u32) -> u32 {
    usize::try_from(word)
        .ok()
        .and_then(|i| LEVELS.get(i))
        .filter(|l| l.name.is_some())
        .map_or(0, |_| word)
}

unsafe extern "C" {
    /// The guest space's host address, set by the port before guest code runs.
    static vm_base: *mut u8;
}

/// A big-endian guest word at `ea`.
///
/// # Safety
/// `base` is the guest space's host address and `ea` a game global in it.
unsafe fn word(base: *const u8, ea: u32) -> u32 {
    // SAFETY: the caller's promise; a racing store only gives a stale value.
    u32::from_be_bytes(unsafe { std::ptr::read_volatile(base.add(ea as usize).cast::<[u8; 4]>()) })
}

/// The running version's level word, resolved once the game is in memory.
fn level_word(base: *const u8) -> Option<u32> {
    static W: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    if let Some(&w) = W.get() {
        return Some(w);
    }
    // SAFETY: the version's signature words are game data in the mapped guest space.
    let v = guest_addr::running(|a| unsafe { word(base, a) })?;
    Some(*W.get_or_init(|| v.addr(LEVEL_WORD)))
}

/// The level version `v` is in, its words read with `read` (0 between levels).
pub fn level_in(v: guest_addr::Version, read: impl Fn(u32) -> u32) -> u32 {
    level_of_word(read(v.addr(LEVEL_WORD)))
}

/// The level the game is in now (0 before guest memory is up or between levels).
pub fn current_level() -> u32 {
    // SAFETY: a pointer the port writes once before any guest code runs.
    let base = unsafe { std::ptr::read_volatile(&raw const vm_base) }.cast_const();
    if base.is_null() {
        return 0;
    }
    let Some(ea) = level_word(base) else {
        return 0;
    };
    // SAFETY: the level word is a game global in the 4 GiB guest space, mapped and readable
    // from the start.
    level_of_word(unsafe { word(base, ea) })
}

/// `uint32_t acit_current_level()` with C++ linkage, as main.cpp and mods.cpp
/// declare it: the level id for code mods and the HUD.
#[unsafe(export_name = "_Z18acit_current_levelv")]
pub extern "C" fn acit_current_level() -> u32 {
    current_level()
}

/// The `SET_ACTIVITY` arguments for `level` (`None`: clear the status), with the play session
/// started at `start` (Unix seconds).
pub fn activity(level: Option<usize>, movie: bool, start: u64, pid: u32, nonce: u64) -> Value {
    let Some(level) = level else {
        return json!({ "cmd": "SET_ACTIVITY", "nonce": nonce.to_string(), "args": { "pid": pid } });
    };
    let l = &LEVELS[level];
    let name = l.name.unwrap_or("");
    let details = if level == 0 { "Starting up" } else { name };
    let state = if movie {
        "Watching a cutscene"
    } else if level == MAIN_MENU {
        "In the menus"
    } else if level == 0 {
        "Loading"
    } else {
        match l.who {
            Who::Clank => "Playing as Clank",
            Who::Aphelion => "Flying the Aphelion",
            Who::Ratchet | Who::Nobody => "Playing as Ratchet",
        }
    };
    let large_text = if level != 0 && level != MAIN_MENU {
        name
    } else {
        "Ratchet & Clank Future: A Crack in Time"
    };
    let mut assets = json!({ "large_image": l.art, "large_text": large_text });
    if let (Some((art, who)), false) = (l.who.badge(), movie) {
        assets["small_image"] = art.into();
        assets["small_text"] = who.into();
    }
    json!({
        "cmd": "SET_ACTIVITY",
        "nonce": nonce.to_string(),
        "args": {
            "pid": pid,
            "activity": {
                "details": details,
                "state": state,
                "timestamps": { "start": start },
                "assets": assets,
            }
        }
    })
}

/// One frame: opcode, length, JSON.
pub fn frame(op: u32, json: &[u8]) -> Vec<u8> {
    let len = u32::try_from(json.len()).unwrap_or(u32::MAX);
    let mut f = Vec::with_capacity(8 + json.len());
    f.extend_from_slice(&op.to_le_bytes());
    f.extend_from_slice(&len.to_le_bytes());
    f.extend_from_slice(json);
    f
}

/// Reads one whole frame's JSON (at most 1 MiB).
pub fn read_frame(r: &mut (impl Read + ?Sized)) -> io::Result<Vec<u8>> {
    let mut hdr = [0u8; 8];
    r.read_exact(&mut hdr)?;
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    if len > 1 << 20 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too long"));
    }
    let mut body = vec![0u8; len as usize];
    r.read_exact(&mut body)?;
    Ok(body)
}

/// A connection to the Discord client.
pub trait Pipe: Read + Write + Send {}
impl<T: Read + Write + Send> Pipe for T {}

/// Sends one command and takes Discord's answer to it.
pub fn command(p: &mut dyn Pipe, op: u32, json: &Value) -> io::Result<Vec<u8>> {
    p.write_all(&frame(op, json.to_string().as_bytes()))?;
    p.flush()?;
    read_frame(p)
}

/// Says hello as `app_id`: true when Discord answers READY.
pub fn handshake(p: &mut dyn Pipe, app_id: &str) -> io::Result<bool> {
    let reply = command(p, 0, &json!({ "v": 1, "client_id": app_id }))?;
    if contains(&reply, b"\"READY\"") {
        return Ok(true);
    }
    static TOLD: std::sync::Once = std::sync::Once::new();
    TOLD.call_once(|| {
        let shown = &reply[..reply.len().min(200)];
        eprintln!(
            "[discord] the Discord app refused the connection: {}",
            String::from_utf8_lossy(shown)
        );
    });
    Ok(false)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The places a Discord client listens, in the order to try.
#[cfg(windows)]
fn endpoints() -> Vec<std::path::PathBuf> {
    (0..10)
        .map(|i| format!(r"\\.\pipe\discord-ipc-{i}").into())
        .collect()
}

/// The places a Discord client listens, in the order to try: the runtime or temp folder, and
/// the Flatpak and Snap clients' folders under it.
#[cfg(unix)]
fn endpoints() -> Vec<std::path::PathBuf> {
    let base = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(|k| std::env::var_os(k).filter(|v| !v.is_empty()))
        .map_or_else(|| "/tmp".into(), std::path::PathBuf::from);
    let dirs = [
        base.clone(),
        base.join("app/com.discordapp.Discord"),
        base.join("snap.discord"),
    ];
    dirs.iter()
        .flat_map(|d| (0..10).map(move |i| d.join(format!("discord-ipc-{i}"))))
        .collect()
}

/// A pipe whose reads give up when nothing arrives within `limit`. A blocking read on a Windows
/// named pipe has no timeout of its own, so a Discord client that stopped answering would hold
/// the presence thread for the rest of the run.
#[cfg(any(windows, test))]
struct Patient<T> {
    pipe: T,
    /// How many bytes a read can take right now.
    ready: fn(&T) -> io::Result<usize>,
    limit: Duration,
}

#[cfg(any(windows, test))]
impl<T: Read> Read for Patient<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = Instant::now() + self.limit;
        loop {
            let n = (self.ready)(&self.pipe)?;
            if n > 0 {
                let n = n.min(buf.len());
                return self.pipe.read(&mut buf[..n]);
            }
            if Instant::now() >= end {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(any(windows, test))]
impl<T: Write> Write for Patient<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pipe.write(buf)
    }

    /// Nothing to flush: `write` hands the bytes to the pipe, and `FlushFileBuffers` on a pipe
    /// waits until the other side has read them, however long that takes.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The bytes waiting in a named pipe; an error once the client has closed it.
#[cfg(windows)]
fn waiting(pipe: &std::fs::File) -> io::Result<usize> {
    use std::os::windows::io::AsRawHandle;
    let mut n = 0u32;
    // SAFETY: an open pipe handle; every out pointer but the count is null, which is allowed.
    let ok = unsafe {
        windows_sys::Win32::System::Pipes::PeekNamedPipe(
            pipe.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &raw mut n,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(n as usize)
}

#[cfg(windows)]
fn open(path: &std::path::Path) -> io::Result<Box<dyn Pipe>> {
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    // As the Unix socket's timeout below.
    Ok(Box::new(Patient {
        pipe,
        ready: waiting,
        limit: Duration::from_secs(3),
    }))
}

#[cfg(unix)]
fn open(path: &std::path::Path) -> io::Result<Box<dyn Pipe>> {
    let s = std::os::unix::net::UnixStream::connect(path)?;
    // Discord answers within milliseconds; a client that doesn't is treated as gone.
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    Ok(Box::new(s))
}

/// The first Discord client that takes `app_id`.
fn connect(app_id: &str) -> Option<Box<dyn Pipe>> {
    for path in endpoints() {
        let Ok(mut p) = open(&path) else { continue };
        if handshake(p.as_mut(), app_id).unwrap_or(false) {
            eprintln!("[discord] connected ({})", path.display());
            return Some(p);
        }
    }
    None
}

fn movie_frames() -> u32 {
    // Relaxed: a stale read only delays the change.
    crate::acit::movies::g_acit_movie_frames.load(std::sync::atomic::Ordering::Relaxed)
}

fn discord_on() -> bool {
    perihelion_runtime::host_ui::options().discord != 0
}

/// The presence loop: every 2 s, the status follows the level, cutscenes and the setting. The
/// same status goes out again every 20 s, which is how a closed Discord is noticed (Discord
/// allows five updates per 20 s).
fn presence(app_id: &str) {
    const RESEND: Duration = Duration::from_secs(20);
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let pid = std::process::id();
    let mut nonce = 0u64;
    let mut pipe: Option<Box<dyn Pipe>> = None;
    let mut next_try = Instant::now();
    let mut shown: Option<(usize, bool, Instant)> = None;
    let mut shown_on = true;
    let mut last_frames = movie_frames();
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let on = discord_on();
        let frames = movie_frames();
        let movie = frames != last_frames;
        last_frames = frames;
        let level = current_level() as usize;
        if pipe.is_none() {
            if !on || Instant::now() < next_try {
                continue;
            }
            next_try = Instant::now() + Duration::from_secs(10);
            pipe = connect(app_id);
            shown = None; // a new connection: show it afresh
        }
        let Some(p) = pipe.as_mut() else { continue };
        if !on {
            // Switched off in the menu: clear the status once and let go.
            if shown_on {
                nonce += 1;
                let _ = command(p.as_mut(), 1, &activity(None, false, 0, pid, nonce));
                shown_on = false;
            }
            pipe = None;
            continue;
        }
        shown_on = true;
        if shown.is_some_and(|(l, m, at)| l == level && m == movie && at.elapsed() < RESEND) {
            continue;
        }
        nonce += 1;
        if command(
            p.as_mut(),
            1,
            &activity(Some(level), movie, start, pid, nonce),
        )
        .is_err()
        {
            pipe = None;
            continue;
        }
        shown = Some((level, movie, Instant::now()));
    }
}

/// The Application ID to use: `APH_DISCORD_APP_ID` at run time, then at build time, then
/// [`APP_ID`]. `None` (with the reason logged) when it is empty or not a number.
pub fn app_id(run: Option<String>) -> Option<String> {
    let id = run
        .filter(|s| !s.is_empty())
        .or_else(|| {
            option_env!("APH_DISCORD_APP_ID")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| APP_ID.to_owned());
    if !id.bytes().all(|b| b.is_ascii_digit()) {
        eprintln!("[discord] the Application ID must be a number");
        return None;
    }
    Some(id)
}

/// `void acit_discord_start(void)`: starts the presence thread (desktop only: phones have no
/// Discord client to talk to).
#[unsafe(no_mangle)]
pub extern "C" fn acit_discord_start() {
    if cfg!(any(
        target_os = "android",
        target_os = "ios",
        target_family = "wasm"
    )) {
        return;
    }
    let Some(id) = app_id(std::env::var("APH_DISCORD_APP_ID").ok()) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("discord".into())
        .spawn(move || presence(&id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_word_names_only_known_levels() {
        assert_eq!(level_of_word(2), 2);
        assert_eq!(level_of_word(22), 22);
        assert_eq!(level_of_word(0), 0);
        assert_eq!(level_of_word(23), 0);
        assert_eq!(level_of_word(0xFFFF_FFFF), 0);
    }

    #[test]
    fn activity_matches_the_cpp_status() {
        let a = activity(Some(9), false, 1000, 42, 7);
        let act = &a["args"]["activity"];
        assert_eq!(a["nonce"], "7");
        assert_eq!(a["args"]["pid"], 42);
        assert_eq!(act["details"], "The Great Clock");
        assert_eq!(act["state"], "Playing as Clank");
        assert_eq!(act["timestamps"]["start"], 1000);
        assert_eq!(act["assets"]["large_image"], "great_clock");
        assert_eq!(act["assets"]["small_image"], "clank");
        assert_eq!(act["assets"]["small_text"], "Clank");

        let menu = &activity(Some(22), false, 0, 1, 1)["args"]["activity"];
        assert_eq!(menu["state"], "In the menus");
        assert_eq!(
            menu["assets"]["large_text"],
            "Ratchet & Clank Future: A Crack in Time"
        );
        assert!(menu["assets"].get("small_image").is_none());

        let boot = &activity(Some(0), false, 0, 1, 1)["args"]["activity"];
        assert_eq!(
            (boot["details"].as_str(), boot["state"].as_str()),
            (Some("Starting up"), Some("Loading"))
        );

        let film = &activity(Some(3), true, 0, 1, 1)["args"]["activity"];
        assert_eq!(film["state"], "Watching a cutscene");
        assert!(film["assets"].get("small_image").is_none());
        assert_eq!(
            activity(Some(3), false, 0, 1, 1)["args"]["activity"]["state"],
            "Flying the Aphelion"
        );

        let clear = activity(None, false, 0, 5, 2);
        assert!(clear["args"].get("activity").is_none());
    }

    /// A fake client: what the game wrote, and Discord's scripted answers.
    struct Fake {
        out: Vec<u8>,
        answers: io::Cursor<Vec<u8>>,
    }
    impl Read for Fake {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.answers.read(b)
        }
    }
    impl Write for Fake {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.out.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn handshake_frames_and_ready() {
        let ready = frame(1, br#"{"cmd":"DISPATCH","evt":"READY"}"#);
        let mut f = Fake {
            out: Vec::new(),
            answers: io::Cursor::new(ready),
        };
        assert!(handshake(&mut f, "123").unwrap());
        assert_eq!(&f.out[..4], &0u32.to_le_bytes());
        let len = u32::from_le_bytes(f.out[4..8].try_into().unwrap()) as usize;
        let hello: Value = serde_json::from_slice(&f.out[8..8 + len]).unwrap();
        assert_eq!(hello, json!({ "v": 1, "client_id": "123" }));

        let err = frame(1, br#"{"evt":"ERROR"}"#);
        let mut f = Fake {
            out: Vec::new(),
            answers: io::Cursor::new(err),
        };
        assert!(!handshake(&mut f, "123").unwrap());
        // A closed client is an error, not a hang.
        let mut f = Fake {
            out: Vec::new(),
            answers: io::Cursor::new(Vec::new()),
        };
        assert!(handshake(&mut f, "123").is_err());
    }

    #[test]
    fn a_client_that_never_answers_is_given_up() {
        let silent = |answers: Vec<u8>, ready: fn(&Fake) -> io::Result<usize>| Patient {
            pipe: Fake {
                out: Vec::new(),
                answers: io::Cursor::new(answers),
            },
            ready,
            limit: Duration::from_millis(30),
        };
        let e = handshake(&mut silent(Vec::new(), |_| Ok(0)), "123").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        // An answer that is there is read as before, however it is split up.
        let ready = frame(1, br#"{"evt":"READY"}"#);
        assert!(handshake(&mut silent(ready, |_| Ok(3)), "123").unwrap());
    }

    #[test]
    fn app_id_must_be_a_number() {
        assert_eq!(app_id(Some("42".into())).as_deref(), Some("42"));
        assert_eq!(app_id(Some(String::new())).as_deref(), Some(APP_ID));
        assert_eq!(app_id(Some("abc".into())), None);
    }
}
