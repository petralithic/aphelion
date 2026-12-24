//! The game's side of the second screen (was games/acit/game/android_companion.cpp): what the
//! pad poll reads from the game for it, the state the second screen's calls share with the pad
//! poll, and the stats snapshot it shows.
//!
//! Guest reads happen on the pad thread, outside the lock ([`sample`]); everything under the
//! lock is a bounded copy or state update: no allocation-heavy work, JNI or guest reads.

use crate::{CompanionInput, Context, IDLE, INVALID, OK, Output, ratchet_level};
use guest_addr::Version;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The game globals the second screen reads, for one game version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Globals {
    /// The level id (`func_0029A4F4` stores it; crates/engine discord.rs reads the same word).
    pub level: u32,
    /// The equipped weapon (the player record + 0x598).
    pub weapon: u32,
    /// The quick select table: 3 rings of 8 weapon ids, -1 empty (`func_0016BC80` fills it, the
    /// pause menu copies it to Flash as quickselectItems; the player record + 0x3C0).
    pub qs_table: u32,
    /// The players array's pointer.
    pub players: u32,
    /// The entity table's pointer (count at +0x18).
    pub entities: u32,
}

impl Globals {
    /// The USA disc's (BCUS98124 1.00), which every other version's are moved from.
    pub const USA100: Self = Self {
        level: 0x00EF_7C90,
        weapon: 0x00E2_4E78,
        qs_table: 0x00E2_4CA0,
        players: 0x00EE_7500,
        entities: 0x00F5_CD00,
    };

    /// `v`'s (versions/BCUS98124-1.20-host-bindings.tsv for 1.20, guest-addr's map for
    /// another disc).
    #[must_use]
    pub fn of(v: Version) -> Self {
        let u = Self::USA100;
        Self {
            level: v.addr(u.level),
            weapon: v.addr(u.weapon),
            qs_table: v.addr(u.qs_table),
            players: v.addr(u.players),
            entities: v.addr(u.entities),
        }
    }
}

/// The running version's globals, resolved once the game is in memory.
fn globals(g: &impl Guest) -> Option<Globals> {
    static G: OnceLock<Globals> = OnceLock::new();
    if let Some(&v) = G.get() {
        return Some(v);
    }
    let v = Globals::of(guest_addr::running(|a| g.word(a))?);
    Some(*G.get_or_init(|| v))
}

pub const QS_SLOTS: usize = 24;
/// `func_0016BC80` refuses ids above this.
pub const WPN_LAST: u32 = 22;
/// A weapon tapped on the second screen waits this long for a Lua thread to take it. Past it,
/// it is dropped: a tap must never equip seconds later, mid-scene.
pub const EQUIP_LIFE_US: u64 = 1_000_000;

/// Guest memory, as the pad thread reads it.
pub trait Guest {
    /// A big-endian word of a game global (always mapped).
    fn word(&self, addr: u32) -> u32;
    /// `out.len()` bytes a pointer read from the game leads to; false where the memory isn't
    /// there (stale pointers between levels must not fault the game).
    fn read(&self, addr: u32, out: &mut [u8]) -> bool;
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Where the player stands: the words of x, y (up), z and the facing's x and z. As get_hero
/// (`func_0021B3A0` -> `func_0016ACA4` -> `func_001E1964`) finds the entity: the players array at
/// [`Globals::players`]; player 0's handle at +8+0x20+slot*8 (slot at +8+0x4C), its low 16 bits
/// indexing the entity table at [`Globals::entities`] (0x180 bytes each, count at +0x18), the
/// entity's +0x44 the handle's low word again. The entity starts with its 4x4 world matrix:
/// forward at +0x20, position at +0x30, y up. Every pointer is checked: between levels they
/// are stale.
pub fn hero(g: &impl Guest, at: &Globals) -> Option<[u32; 5]> {
    let mut b = [0u8; 0x48];
    let players = g.word(at.players);
    if players == 0 || players >= 0x4000_0000 - 0x100 || !g.read(players + 8 + 0x4C, &mut b[..4]) {
        return None;
    }
    let slot = be32(&b);
    if slot >= 16 || !g.read(players + 8 + 0x20 + slot * 8 + 4, &mut b[..4]) {
        return None;
    }
    let handle = be32(&b);
    let (table, count) = (g.word(at.entities), g.word(at.entities + 0x18));
    if table == 0 || table >= 0x4000_0000 || count > 0x10000 || (handle & 0xFFFF) >= count {
        return None;
    }
    let entity = u64::from(table) + u64::from(handle & 0xFFFF) * 0x180;
    let entity = u32::try_from(entity)
        .ok()
        .filter(|&e| e < 0x4000_0000 - 0x180)?;
    if !g.read(entity, &mut b) || be32(&b[0x44..]) != handle {
        return None;
    }
    Some([
        be32(&b[0x30..]),
        be32(&b[0x34..]),
        be32(&b[0x38..]),
        be32(&b[0x20..]),
        be32(&b[0x28..]),
    ])
}

/// The level folders under `/packed/levels/`, by the level word's ids (LevelMap.kt FOLDERS).
const FOLDERS: [&str; 22] = [
    "",
    "great_clock_a",
    "zolar_forest",
    "space_sector_1",
    "galacton_ship",
    "great_clock_b",
    "space_sector_2",
    "molonoth",
    "axiom_city",
    "great_clock_c",
    "space_sector_3",
    "krell_canyon",
    "agorian_arena",
    "tombli",
    "great_clock_d",
    "space_sector_4",
    "valkyrie_fleet",
    "nefarious_station",
    "space_sector_5",
    "gimlick_valley",
    "great_clock_e",
    "insomniac_museum",
];

/// The level whose archive a path opens (`.../packed/levels/<folder>/...`): Some(0) for a
/// level folder it doesn't know, None for a path that isn't a level's.
pub fn level_of_path(path: &str) -> Option<i32> {
    let (_, rest) = path.split_once("/packed/levels/")?;
    let (folder, _) = rest.split_once('/')?;
    let id = FOLDERS
        .iter()
        .skip(1)
        .position(|f| *f == folder)
        .map_or(0, |i| i + 1);
    Some(i32::try_from(id).unwrap_or(0))
}

/// The level whose archive was opened last (the runtime's level-archive hook, android.rs).
pub static FILE_LEVEL: AtomicI32 = AtomicI32::new(0);

fn space_word(level: i32) -> bool {
    matches!(level, 3 | 6 | 10 | 15 | 18)
}

/// The level to use: the word, unless it says space and the last level archive opened names a
/// Ratchet level. The word may lag a space-to-planet trip (seen in one session:
/// back on Nefarious Station from Space Sector 4, the wheel stayed empty until the next level),
/// but the game opens the NEXT level's archive ahead of time (Vorselon's ship opened Space
/// Sector 1's while Ratchet stood on the ship), so the files only win in that stale case.
pub fn resolve_level(word: u32, file_level: i32) -> i32 {
    let level = if (1..=22).contains(&word) {
        i32::try_from(word).unwrap_or(-1)
    } else {
        -1
    };
    if space_word(level) && ratchet_level(file_level) {
        file_level
    } else {
        level
    }
}

/// What the pad poll read from the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub level: i32,
    pub weapon: i32,
    pub slots: [i32; QS_SLOTS],
    pub hero: Option<[u32; 5]>,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            level: -1,
            weapon: -1,
            slots: [-1; QS_SLOTS],
            hero: None,
        }
    }
}

/// The game's state for the second screen, read once guest memory is up (nothing before).
pub fn sample(g: &impl Guest, file_level: i32) -> Sample {
    globals(g).map_or_else(Sample::default, |at| sample_at(g, &at, file_level))
}

fn sample_at(g: &impl Guest, at: &Globals, file_level: i32) -> Sample {
    let word = g.word(at.level);
    let level = resolve_level(word, file_level);
    log_level(word, file_level, level != resolve_level(word, 0));
    let mut s = Sample {
        level,
        ..Sample::default()
    };
    if level > 0 && level < 22 {
        s.hero = hero(g, at);
    }
    if ratchet_level(level) {
        let w = g.word(at.weapon);
        if w < 256 {
            s.weapon = i32::try_from(w).unwrap_or(-1);
        }
        for (i, slot) in (0u32..).zip(s.slots.iter_mut()) {
            let id = g.word(at.qs_table + i * 4);
            if id <= WPN_LAST {
                *slot = i32::try_from(id).unwrap_or(-1);
            }
        }
    }
    s
}

/// Every change of the level word or the level files, for the next play test's log.
fn log_level(word: u32, file_level: i32, files_win: bool) {
    static SAID: Mutex<Option<(u32, i32)>> = Mutex::new(None);
    let mut said = SAID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *said != Some((word, file_level)) {
        *said = Some((word, file_level));
        eprintln!(
            "[companion] level word {}, level files {file_level}{}",
            word.cast_signed(),
            if files_win { " (files win)" } else { "" }
        );
    }
}

/// What the second screen and the pad poll share, behind [`lock`].
pub struct Bridge {
    pub input: CompanionInput,
    presented: u32,
    weapon: i32,
    movie_at: u64,
    movie_frames: u32,
    slots: [i32; QS_SLOTS],
    equip_at: u64,
    hero: Option<[u32; 5]>,
}

static BRIDGE: Mutex<Bridge> = Mutex::new(Bridge {
    input: CompanionInput::idle(),
    presented: 0,
    weapon: -1,
    movie_at: 0,
    movie_frames: 0,
    slots: [-1; QS_SLOTS],
    equip_at: 0,
    hero: None,
});

/// The weapon tapped on the second screen, -1 none: read without the lock on every Lua script
/// call, so the empty case costs one relaxed load. Written under the lock.
static EQUIP: AtomicI32 = AtomicI32::new(-1);

/// The shared state. A panic under the lock leaves plain data behind, so a poisoned lock is
/// used as it is.
pub fn lock() -> MutexGuard<'static, Bridge> {
    BRIDGE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The rest of one pad poll's context, read by the caller.
#[derive(Clone, Copy, Debug, Default)]
pub struct Poll {
    /// Guest flips so far.
    pub frame: u32,
    /// Level loads so far.
    pub level_epoch: u32,
    /// Frames the game has presented.
    pub presented: u32,
    /// Bink frames played so far.
    pub movie_frames: u32,
    /// A host screen has the input.
    pub modal: bool,
    /// The controller's own buttons and sticks.
    pub physical_mask: u32,
    pub physical_ax: [u8; 4],
}

impl Bridge {
    /// One pad poll: the buttons and stick to merge into port 0. `now` is read after the lock
    /// is taken, so it can't predate a newer second-screen command. Returns the quick select
    /// line to log when the slots changed.
    pub fn step(&mut self, s: &Sample, p: &Poll, now: u64) -> (Output, Option<String>) {
        let ready = p.presented > 0;
        let physical =
            p.physical_mask != 0 || p.physical_ax.iter().any(|&a| !(104..=152).contains(&a));
        if p.movie_frames != self.movie_frames {
            self.movie_frames = p.movie_frames;
            self.movie_at = now;
        }
        let context = Context {
            frame: p.frame,
            level_epoch: p.level_epoch,
            now_us: now,
            level: s.level,
            ready,
            modal: p.modal,
            physical,
            movie: self.movie_at != 0 && now - self.movie_at < 500_000,
        };
        let out = self.input.tick(&context);
        self.presented = p.presented;
        self.weapon = s.weapon;
        self.hero = s.hero;
        let line = (self.slots != s.slots).then(|| {
            self.slots = s.slots;
            let ids: Vec<String> = s.slots.iter().map(i32::to_string).collect();
            format!("[companion] quick select: {}", ids.join(" "))
        });
        (out, line)
    }

    /// Equips a weapon that is on the quick select (the game's own hero_equip, run by the engine's acit hooks
    /// on a Lua thread). Not refused while the controller is held, as the wheel is: tapping
    /// with a thumb on the stick is the normal way to use this.
    pub fn equip(&mut self, weapon: i32, now: u64) -> i32 {
        let allowed = self.input.equip_gate(now);
        if allowed != OK {
            return allowed;
        }
        if weapon >= 0 && self.slots.contains(&weapon) {
            self.equip_at = now;
            EQUIP.store(weapon, Ordering::Relaxed);
            return OK;
        }
        INVALID
    }

    /// The second screen's stats (the contract is in NativeBridge.kt): frame, presented,
    /// now, weapon, flags, level, phase, status, generation, sample age, transaction frames,
    /// two unused, then the quick select slots, then the hero (known, five words), then the
    /// main thread's SPU wait (us) and its id, then the core swap A/B.
    pub fn stats(
        &self,
        now: u64,
        main_wait_ticks: u64,
        main_tid: i32,
        ab: [i64; 6],
    ) -> [i64; STATS] {
        let mut v = [0i64; STATS];
        v[3] = -1;
        v[5] = -1;
        v[9] = -1;
        v[11] = -1;
        v[12] = -1;
        v[13..HERO].fill(-1);
        let i = &self.input;
        let c = &i.context;
        let fresh = i.fresh(now);
        v[0] = i64::from(c.frame);
        v[1] = i64::from(self.presented);
        v[2] = i64::try_from(now).unwrap_or(i64::MAX);
        v[3] = if fresh { i64::from(self.weapon) } else { -1 };
        v[4] = i64::from(i.enabled)
            | i64::from(fresh) << 1
            | i64::from(c.modal) << 2
            | i64::from(ratchet_level(c.level)) << 3
            | i64::from(c.physical) << 4
            | i64::from(c.movie) << 5
            | i64::from(c.ready) << 6;
        v[5] = if fresh { i64::from(c.level) } else { -1 };
        v[6] = i64::from(i.phase);
        v[7] = i64::from(i.status);
        v[8] = i64::from(i.generation);
        v[9] = if i.sampled {
            i64::try_from(now.wrapping_sub(c.now_us)).unwrap_or(i64::MAX)
        } else {
            -1
        };
        v[10] = if i.phase == IDLE {
            0
        } else {
            i64::from(c.frame.wrapping_sub(i.start_frame))
        };
        if fresh {
            for (d, &s) in v[13..HERO].iter_mut().zip(&self.slots) {
                *d = i64::from(s);
            }
        }
        v[HERO] = i64::from(fresh && self.hero.is_some());
        for (d, &w) in v[HERO + 1..MAIN_WAIT]
            .iter_mut()
            .zip(&self.hero.unwrap_or_default())
        {
            *d = i64::from(w);
        }
        v[MAIN_WAIT] = i64::try_from(main_wait_ticks.saturating_mul(10) / 798).unwrap_or(i64::MAX);
        v[MAIN_WAIT + 1] = i64::from(main_tid);
        v[AB..].copy_from_slice(&ab);
        v
    }
}

const HERO: usize = 13 + QS_SLOTS;
const MAIN_WAIT: usize = HERO + 6;
const AB: usize = MAIN_WAIT + 2;
/// The stats snapshot's length.
pub const STATS: usize = AB + 6;

/// For the engine's acit hooks, on a Lua thread: the weapon to equip now, or -1.
pub fn take_equip(now: impl FnOnce() -> u64) -> i32 {
    if EQUIP.load(Ordering::Relaxed) < 0 {
        return -1;
    }
    let b = lock();
    let weapon = EQUIP.swap(-1, Ordering::Relaxed);
    if now().wrapping_sub(b.equip_at) <= EQUIP_LIFE_US {
        weapon
    } else {
        -1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const U: Globals = Globals::USA100;

    /// Before the game is in memory nothing is read: no version, no sample.
    #[test]
    fn nothing_before_the_game_is_in_memory() {
        assert_eq!(sample(&Mem::default(), 0), Sample::default());
    }

    /// The second screen's globals on 1.20, settled by the static cross-reference in
    /// versions/BCUS98124-1.20-host-bindings.tsv.
    #[test]
    fn update_120_globals() {
        assert_eq!(
            Globals::of(Version::Usa120),
            Globals {
                level: 0x00EF_7E90,
                weapon: 0x00E2_4FF8,
                qs_table: 0x00E2_4E20,
                players: 0x00EE_76C0,
                entities: 0x00F5_CF00,
            }
        );
        assert_eq!(Globals::of(Version::Usa100), U);
    }

    #[derive(Default)]
    struct Mem(HashMap<u32, u8>);
    impl Mem {
        fn put(&mut self, a: u32, w: u32) {
            for (i, b) in (0..).zip(w.to_be_bytes()) {
                self.0.insert(a + i, b);
            }
        }
    }
    impl Guest for Mem {
        fn word(&self, a: u32) -> u32 {
            let mut b = [0u8; 4];
            for (i, d) in (0..).zip(&mut b) {
                *d = self.0.get(&(a + i)).copied().unwrap_or(0);
            }
            u32::from_be_bytes(b)
        }
        fn read(&self, a: u32, out: &mut [u8]) -> bool {
            for (i, d) in (0..).zip(out.iter_mut()) {
                match self.0.get(&(a + i)) {
                    Some(&b) => *d = b,
                    None => return false,
                }
            }
            true
        }
    }

    #[test]
    fn level_folders() {
        assert_eq!(
            level_of_path("/x/packed/levels/zolar_forest/level_cached.psarc"),
            Some(2)
        );
        assert_eq!(
            level_of_path("/x/packed/levels/insomniac_museum/a"),
            Some(21)
        );
        assert_eq!(level_of_path("/x/packed/levels/unknown/a"), Some(0));
        assert_eq!(level_of_path("/x/packed/levels/zolar_forest"), None);
        assert_eq!(level_of_path("/x/packed/game/a"), None);
    }

    #[test]
    fn files_win_only_over_a_space_word() {
        assert_eq!(resolve_level(15, 17), 17); // space word, Ratchet files: the stale trip
        assert_eq!(resolve_level(4, 3), 4); // the next level's archive opened early
        assert_eq!(resolve_level(15, 0), 15);
        assert_eq!(resolve_level(0, 2), -1);
        assert_eq!(resolve_level(23, 2), -1);
    }

    fn hero_mem() -> Mem {
        let mut m = Mem::default();
        m.put(U.players, 0x0100_0000);
        m.put(0x0100_0000 + 8 + 0x4C, 1); // slot 1
        m.put(0x0100_0000 + 8 + 0x20 + 8 + 4, 0x0005_0002); // handle, entity 2
        m.put(U.entities, 0x0200_0000);
        m.put(U.entities + 0x18, 10);
        let e = 0x0200_0000 + 2 * 0x180;
        for k in (0..0x48).step_by(4) {
            m.put(e + k, k);
        }
        m.put(e + 0x44, 0x0005_0002);
        m
    }

    #[test]
    fn hero_follows_the_checked_pointers() {
        let m = hero_mem();
        assert_eq!(hero(&m, &U), Some([0x30, 0x34, 0x38, 0x20, 0x28]));
        let mut stale = hero_mem();
        stale.put(0x0200_0000 + 2 * 0x180 + 0x44, 7);
        assert_eq!(hero(&stale, &U), None);
        let mut far = hero_mem();
        far.put(U.entities + 0x18, 2);
        assert_eq!(hero(&far, &U), None);
        assert_eq!(hero(&Mem::default(), &U), None);
    }

    #[test]
    fn sample_reads_ratchet_levels_only() {
        let mut m = hero_mem();
        m.put(U.level, 2);
        m.put(U.weapon, 7);
        for i in 0..24 {
            m.put(U.qs_table + i * 4, if i == 3 { 30 } else { i });
        }
        let s = sample_at(&m, &U, 0);
        assert_eq!((s.level, s.weapon), (2, 7));
        assert_eq!(s.slots[2], 2);
        assert_eq!(s.slots[3], -1);
        assert!(s.hero.is_some());
        m.put(U.level, 1); // Clank
        let s = sample_at(&m, &U, 0);
        assert_eq!((s.level, s.weapon, s.slots[2]), (1, -1, -1));
    }

    #[test]
    fn step_and_stats() {
        let mut b = Bridge {
            input: CompanionInput::idle(),
            presented: 0,
            weapon: -1,
            movie_at: 0,
            movie_frames: 0,
            slots: [-1; QS_SLOTS],
            equip_at: 0,
            hero: None,
        };
        b.input.set_active(true);
        let mut s = Sample {
            level: 2,
            weapon: 5,
            ..Sample::default()
        };
        s.slots[0] = 5;
        let p = Poll {
            frame: 10,
            presented: 3,
            physical_ax: [128; 4],
            ..Poll::default()
        };
        let (out, line) = b.step(&s, &p, 1_000);
        assert_eq!(out, Output::default());
        assert_eq!(
            line.as_deref()
                .map(|l| l.starts_with("[companion] quick select: 5 -1")),
            Some(true)
        );
        assert_eq!(b.step(&s, &p, 2_000).1, None);
        let v = b.stats(2_000, 798, 9, [1, 2, 3, 4, 5, 6]);
        assert_eq!(v.len(), 51);
        assert_eq!((v[0], v[1], v[3], v[5]), (10, 3, 5, 2));
        assert_eq!(v[4] & 0b100_1011, 0b100_1011);
        assert_eq!((v[11], v[12], v[13], v[14]), (-1, -1, 5, -1));
        assert_eq!((v[MAIN_WAIT], v[MAIN_WAIT + 1]), (10, 9));
        assert_eq!(&v[AB..], &[1, 2, 3, 4, 5, 6]);
        // A tilted stick is the controller taking over.
        let held = Poll {
            physical_ax: [128, 160, 128, 128],
            ..p
        };
        b.step(&s, &held, 3_000);
        assert!(b.input.context.physical);
        // Equip: only weapons on the quick select.
        let p = Poll {
            physical_ax: [128; 4],
            ..p
        };
        b.step(&s, &p, 4_000);
        assert_eq!(b.equip(9, 4_000), INVALID);
        assert_eq!(b.equip(5, 4_000), OK);
        assert_eq!(EQUIP.swap(-1, Ordering::Relaxed), 5);
    }

    #[test]
    fn equip_expires() {
        lock().equip_at = 100;
        EQUIP.store(4, Ordering::Relaxed);
        assert_eq!(take_equip(|| 100 + EQUIP_LIFE_US + 1), -1);
        assert_eq!(take_equip(|| 0), -1); // taken already
        EQUIP.store(4, Ordering::Relaxed);
        assert_eq!(take_equip(|| 200), 4);
    }
}
