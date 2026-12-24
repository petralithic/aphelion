//! The game's own options (sound, subtitles, camera, difficulty) for the Settings menu.
//!
//! The game keeps them in one record: in the save being played while in a level, in the profile
//! at the main menu. They are read from there. A change goes through the game's own command,
//! `ChangeOption name:value`, as its Options screen sends it, so the game applies it and saves it
//! as it always did. The pause menu's command handler does that in a level, the main menu's at
//! the main menu.
//!
//! A command runs guest code, so it waits for the main thread's end of frame ([`run`]), after
//! the menu's pause. Until then the menu shows the value that waits.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::{Saved, call, log, mem, profile, push_frame};
use crate::discord;
use crate::ppu_native::Ctx;

/// The profile (disc address); its options are at [`PROFILE_AT`].
const PROFILE: u32 = 0x00EF_2320;
const PROFILE_AT: u32 = 0x90;
/// And in the player's record, in a level.
const PLAYER_AT: u32 = 0x1_3D3C;
/// The pause menu's and the main menu's command handlers (disc addresses).
const F_PAUSE: u32 = 0x004A_27F8;
const F_MAIN: u32 = 0x004C_9608;

/// How the game stores an option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A level from 0 to 1.
    Level,
    /// A whole number: which choice.
    Choice,
    Switch,
}

/// One of the game's options: its name in `ChangeOption`, and where the record has it.
#[derive(Debug, PartialEq, Eq)]
pub struct GameOption {
    pub name: &'static str,
    at: u32,
    kind: Kind,
}

const fn o(name: &'static str, at: u32, kind: Kind) -> GameOption {
    GameOption { name, at, kind }
}

/// Every option the game's own Options screen changes.
pub static OPTIONS: [GameOption; 17] = [
    o("sfxVolume", 0x24, Kind::Level),
    o("musicVolume", 0x28, Kind::Level),
    o("speechVolume", 0x20, Kind::Level),
    o("movieVolume", 0x2C, Kind::Level),
    o("surroundSound", 0x40, Kind::Choice),
    o("helpTextOn", 0x39, Kind::Switch),
    o("subtitlesOn", 0x3A, Kind::Switch),
    o("weaponUpgrade", 0x3E, Kind::Switch),
    o("quickselectPause", 0x3B, Kind::Switch),
    o("difficulty", 0x34, Kind::Choice),
    o("brightness", 0x30, Kind::Level),
    o("controlLayout", 0x14, Kind::Choice),
    o("cameraSpeed", 0x08, Kind::Level),
    o("followCamInvertX", 0x00, Kind::Choice),
    o("followCamInvertY", 0x04, Kind::Choice),
    o("lockStrafeCamInvertX", 0x0C, Kind::Choice),
    o("lockStrafeCamInvertY", 0x10, Kind::Choice),
];

/// Where the player is, which decides the record and the handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    MainMenu,
    Level,
}

impl Place {
    /// `None` between levels and before the game is up: nothing to read or change.
    const fn of(level: u32) -> Option<Self> {
        match level {
            0 => None,
            l if l as usize == discord::MAIN_MENU => Some(Self::MainMenu),
            _ => Some(Self::Level),
        }
    }

    /// The difficulty is the save's: the main menu's own screen has no row for it either.
    fn has(self, o: &GameOption) -> bool {
        self == Self::Level || o.name != "difficulty"
    }

    fn record(self) -> u32 {
        let a = profile::addrs();
        match self {
            Self::MainMenu => a.version.addr(PROFILE) + PROFILE_AT,
            Self::Level => a.player + PLAYER_AT,
        }
    }
}

fn find(name: &str) -> Option<&'static GameOption> {
    OPTIONS.iter().find(|o| o.name == name)
}

impl GameOption {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap,
        reason = "a handful of choices"
    )]
    fn read(&self, record: u32, r8: impl Fn(u32) -> u8, r32: impl Fn(u32) -> u32) -> f32 {
        let ea = record + self.at;
        match self.kind {
            Kind::Level => f32::from_bits(r32(ea)),
            Kind::Choice => r32(ea) as i32 as f32,
            Kind::Switch => f32::from(u8::from(r8(ea) != 0)),
        }
    }

    /// `name:value`, as the game's Options screen writes it; `None` for a value it never sends.
    fn command(&self, v: f32) -> Option<String> {
        let ok = match self.kind {
            Kind::Level => (0.0..=1.0).contains(&v),
            Kind::Choice => (0.0..=8.0).contains(&v) && v.fract() == 0.0,
            Kind::Switch => v == 0.0 || v == 1.0,
        };
        ok.then(|| match self.kind {
            Kind::Switch => format!("{}:{}", self.name, v != 0.0),
            Kind::Level | Kind::Choice => format!("{}:{v}", self.name),
        })
    }
}

/// The option's value: the one waiting to go to the game, else the game's own now. A level from
/// 0 to 1, a choice's number, or 0 and 1.
/// `None` when the game has none to show (between levels, or an unknown name).
#[must_use]
pub fn get(name: &str) -> Option<f32> {
    let o = find(name)?;
    let waiting = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, v)) = waiting.iter().find(|(p, _)| *p == o) {
        return Some(*v);
    }
    drop(waiting);
    let place = Place::of(discord::current_level())?;
    if !place.has(o) {
        return None;
    }
    let record = place.record();
    Some(o.read(record, mem::r8, mem::r32))
}

/// Commands waiting for the main thread, the last one for each option.
static WAITING: Mutex<Vec<(&'static GameOption, f32)>> = Mutex::new(Vec::new());
static ANY: AtomicBool = AtomicBool::new(false);

/// Changes an option at the main thread's next end of frame; false for a value or a name the
/// game doesn't know.
pub fn set(name: &str, v: f32) -> bool {
    let Some(o) = find(name).filter(|o| o.command(v).is_some()) else {
        return false;
    };
    let mut w = WAITING.lock().unwrap_or_else(PoisonError::into_inner);
    match w.iter_mut().find(|(p, _)| *p == o) {
        Some(p) => p.1 = v,
        None => w.push((o, v)),
    }
    ANY.store(true, Ordering::Release);
    true
}

/// The main thread at its end of frame, once the menu's pause lets it go: sends the game what
/// [`set`] left. Not in the pause: a command may wait on a clock that stands still. Between levels they wait for the next one.
pub fn run(ctx: &mut Ctx) {
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    let Some(place) = Place::of(discord::current_level()) else {
        return;
    };
    ANY.store(false, Ordering::Release);
    let waiting = std::mem::take(&mut *WAITING.lock().unwrap_or_else(PoisonError::into_inner));
    for (o, v) in waiting {
        if let Some(arg) = o.command(v) {
            send(ctx, place, &arg);
            log!(
                "[options] {arg}: the game has {}",
                o.read(place.record(), mem::r8, mem::r32)
            );
        }
    }
}

/// `ChangeOption arg` to the menu handler of `place`, its strings on the guest stack.
fn send(ctx: &mut Ctx, place: Place, arg: &str) {
    const COMMAND: &str = "ChangeOption";
    /// Above the frame's own link area.
    const TEXT: u32 = 0x100;
    let saved = Saved::of(ctx);
    push_frame(ctx, 0x1400);
    let text = super::low32(ctx.gpr[1]) + TEXT;
    let put = |at: u32, s: &str| {
        for (i, b) in (0u32..).zip(s.bytes().chain([0])) {
            mem::w8(at + i, b);
        }
        u64::from(at)
    };
    let (cmd, arg) = (put(text, COMMAND), put(text + 0x20, arg));
    // The pause menu's: the menu and its movie, the command, its argument. The main menu's:
    // the menu, the command, its argument. Neither looks at the menu for this command.
    let (f, args) = match place {
        Place::Level => (F_PAUSE, [0, 0, cmd, arg]),
        Place::MainMenu => (F_MAIN, [0, cmd, arg, 0]),
    };
    ctx.gpr[3..7].copy_from_slice(&args);
    call(ctx, profile::addrs().version.addr(f));
    saved.restore(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_written_as_the_games_own_screen_writes_them() {
        let cmd = |n: &str, v| find(n).unwrap().command(v);
        assert_eq!(cmd("sfxVolume", 0.5).as_deref(), Some("sfxVolume:0.5"));
        assert_eq!(cmd("musicVolume", 0.0).as_deref(), Some("musicVolume:0"));
        assert_eq!(cmd("subtitlesOn", 1.0).as_deref(), Some("subtitlesOn:true"));
        assert_eq!(
            cmd("subtitlesOn", 0.0).as_deref(),
            Some("subtitlesOn:false")
        );
        assert_eq!(cmd("difficulty", 2.0).as_deref(), Some("difficulty:2"));
        for (n, v) in [
            ("sfxVolume", 1.5),
            ("sfxVolume", f32::NAN),
            ("subtitlesOn", 0.5),
            ("difficulty", -1.0),
            ("controlLayout", 0.5),
        ] {
            assert_eq!(cmd(n, v), None, "{n} {v}");
        }
        assert!(!set("noSuchOption", 1.0) && !set("sfxVolume", 2.0));
    }

    #[test]
    fn values_read_back_by_kind() {
        let words = |ea: u32| match ea {
            0x1024 => 0.75f32.to_bits(),
            0x1034 => 3,
            _ => 0,
        };
        let bytes = |ea: u32| u8::from(ea == 0x103A);
        let get = |n: &str| find(n).unwrap().read(0x1000, bytes, words);
        assert_eq!(get("sfxVolume"), 0.75);
        assert_eq!(get("difficulty"), 3.0);
        assert_eq!((get("subtitlesOn"), get("helpTextOn")), (1.0, 0.0));
    }

    #[test]
    fn options_are_apart_and_only_where_there_are_any() {
        for (i, a) in OPTIONS.iter().enumerate() {
            for b in &OPTIONS[i + 1..] {
                assert!(a.name != b.name && a.at != b.at, "{} {}", a.name, b.name);
            }
        }
        assert_eq!(Place::of(0), None);
        #[allow(clippy::cast_possible_truncation, reason = "a level's number")]
        let menu = discord::MAIN_MENU as u32;
        assert_eq!(Place::of(menu), Some(Place::MainMenu));
        assert_eq!(Place::of(2), Some(Place::Level));
        let difficulty = find("difficulty").unwrap();
        assert!(Place::Level.has(difficulty) && !Place::MainMenu.has(difficulty));
        // Update 1.20's profile, from its own binding.
        assert_eq!(guest_addr::Version::Usa120.addr(PROFILE), 0x00EF_2520);
        assert_eq!(guest_addr::Version::Usa120.addr(F_PAUSE), 0x004A_2DF4);
        assert_eq!(guest_addr::Version::Usa120.addr(F_MAIN), 0x004C_9D88);
    }
}
