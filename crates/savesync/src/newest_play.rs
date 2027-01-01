//! Which copy of an A Crack in Time slot wins, over whole syncs: the owner's save that kept going
//! back to an earlier planet (docs/save-merge.md, "Which copy wins").

use crate::acit::{
    ARMOR, BOLTS, HERO_FLAGS, LEVEL_MINUTES, LEVEL_STRIDE, LEVELS, PLAY_MINUTES, SAVE_LEVEL,
    put_u32, test_save, u32_at,
};
use crate::{DirTransport, Slot, Transport, Watcher, pull, pull_quiet, push, set_slot_time};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

const SLOT: &str = "BCUS98124_SAVE_1";
const IDS: &[&str] = aphelion_games::ACIT.save_ids;

fn scratch() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("savesync-newest-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// A save as the real ones are: a story tag, `flags` story flags, the level it was made in and the
/// minutes in the first level (done before any copies parted), in this level and in all.
struct Play {
    tag: u32,
    flags: usize,
    level: u32,
    minutes: f32,
    armor: u32,
    bolts: u32,
}

/// The hoverboot section of Molonoth, in the blue armor. Real saves have tag 1965 there.
const MOLONOTH: Play = Play {
    tag: 1965,
    flags: 98,
    level: 7,
    minutes: 8096.0,
    armor: 1,
    bolts: 5000,
};
/// The next planet, in the green armor. Real saves from later in the game have tag 0.
const AXIOM: Play = Play {
    tag: 0,
    flags: 120,
    level: 8,
    minutes: 8200.0,
    armor: 2,
    bolts: 300,
};

impl Play {
    fn save(&self) -> Vec<u8> {
        let mut b = test_save(self.bolts, self.tag);
        for f in 0..self.flags {
            b[HERO_FLAGS + f / 8] |= 1 << (f % 8);
        }
        let mut minutes = |l: usize, m: f32| {
            put_u32(
                &mut b,
                LEVELS + l * LEVEL_STRIDE + LEVEL_MINUTES,
                m.to_bits(),
            );
        };
        minutes(1, 119.0);
        if self.level >= 7 {
            minutes(7, self.minutes.min(8096.0) - 7000.0);
        }
        if self.level > 7 {
            minutes(self.level as usize, self.minutes - 8096.0);
        }
        put_u32(&mut b, PLAY_MINUTES, self.minutes.to_bits());
        put_u32(&mut b, ARMOR, self.armor);
        put_u32(&mut b, SAVE_LEVEL, self.level);
        b
    }
}

/// The game saves `save` to the slot in `dir` at `secs`.
fn write(dir: &Path, save: &[u8], secs: u64) {
    let slot = dir.join(SLOT);
    fs::create_dir_all(&slot).unwrap();
    let minutes = f32::from_bits(u32_at(save, PLAY_MINUTES));
    let sfo = format!("DETAIL={:.0}:00 Time Played\n", minutes / 60.0);
    fs::write(slot.join("PARAM.SFO"), sfo).unwrap();
    fs::write(slot.join("GAME.SAV"), save).unwrap();
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_000_000 + secs);
    set_slot_time(&slot, at).unwrap();
}

fn read(dir: &Path) -> Vec<u8> {
    fs::read(dir.join(SLOT).join("GAME.SAV")).unwrap()
}

/// Equal, without printing two saves.
#[track_caller]
fn assert_same(a: &[u8], b: &[u8]) {
    assert!(a == b, "two different saves");
}

/// The level and armor of the save in `dir`.
fn at(dir: &Path) -> (u32, u32) {
    let b = read(dir);
    (u32_at(&b, SAVE_LEVEL), u32_at(&b, ARMOR))
}

struct Devices {
    phone: PathBuf,
    mac: PathBuf,
    old: PathBuf,
    store: DirTransport,
}

fn devices() -> Devices {
    let root = scratch();
    Devices {
        phone: root.join("phone"),
        mac: root.join("mac"),
        old: root.join("old"),
        store: DirTransport {
            root: root.join("store"),
        },
    }
}

impl Devices {
    fn sync(&self, dir: &Path) {
        pull(dir, &self.old, &self.store).unwrap();
        push(dir, &self.store).unwrap();
    }

    /// Both devices have the Molonoth save.
    fn in_step(&self) {
        write(&self.phone, &MOLONOTH.save(), 0);
        self.sync(&self.phone);
        self.sync(&self.mac);
        assert_eq!(at(&self.mac), (7, 1));
    }
}

/// The owner's report: one device plays on, the store still has its last copy, and the next Play
/// went back to Molonoth in the new armor.
#[test]
fn a_device_that_plays_on_is_not_put_back() {
    let d = devices();
    d.in_step();
    let mut game = Watcher::new(&d.phone, IDS, Duration::ZERO).unwrap();
    for later in 1..4u8 {
        let save = Play {
            minutes: 8200.0 + f32::from(later),
            ..AXIOM
        }
        .save();
        write(&d.phone, &save, u64::from(later));
        game.poll(&d.store).unwrap();
        assert_same(&read(&d.store.root), &save);
        d.sync(&d.phone);
        assert_eq!(at(&d.phone), (8, 2));
        assert_same(&read(&d.phone), &save);
    }
    d.sync(&d.mac);
    assert_same(&read(&d.mac), &read(&d.phone));
}

/// The same with nothing remembered (the first sync after an update, or the app's data moved).
#[test]
fn a_later_save_replaces_the_one_it_came_from_whatever_the_clocks_say() {
    for (old, new) in [(0, 9), (9, 0)] {
        let d = devices();
        write(&d.store.root, &MOLONOTH.save(), old);
        write(&d.phone, &AXIOM.save(), new);
        d.sync(&d.phone);
        assert_same(&read(&d.phone), &AXIOM.save());
        assert_same(&read(&d.store.root), &AXIOM.save());
    }
}

/// An older save the player put back on purpose is what changed: it goes everywhere.
#[test]
fn a_save_put_back_by_the_player_stays() {
    let d = devices();
    d.in_step();
    write(&d.phone, &AXIOM.save(), 1);
    d.sync(&d.phone);
    d.sync(&d.mac);
    let back = Play {
        minutes: 8000.0,
        ..MOLONOTH
    }
    .save();
    write(&d.phone, &back, 0);
    d.sync(&d.phone);
    d.sync(&d.mac);
    assert_same(&read(&d.phone), &back);
    assert_same(&read(&d.mac), &back);
}

/// A device with an older Aphelion still merges the old way and sends that.
#[test]
fn the_old_merge_of_another_device_is_not_taken() {
    let d = devices();
    d.in_step();
    write(&d.phone, &AXIOM.save(), 1);
    d.sync(&d.phone);
    let mut mixed = MOLONOTH.save();
    put_u32(&mut mixed, ARMOR, AXIOM.armor);
    put_u32(&mut mixed, PLAY_MINUTES, AXIOM.minutes.to_bits());
    write(&d.store.root, &mixed, 2);
    d.sync(&d.phone);
    assert_same(&read(&d.phone), &AXIOM.save());
    assert_same(&read(&d.store.root), &AXIOM.save());
}

/// Both played on: the last one played says where the hero is, and has the other's gains. The
/// same on both, whoever syncs first, and the other copy is kept.
#[test]
fn when_both_played_on_the_last_one_played_is_the_base() {
    let mac = Play {
        bolts: 90_000,
        armor: 3,
        flags: 99,
        minutes: 9500.0,
        ..MOLONOTH
    };
    let mut ends = Vec::new();
    for mac_first in [false, true] {
        let d = devices();
        d.in_step();
        let mut mac_save = mac.save();
        put_u32(
            &mut mac_save,
            LEVELS + 7 * LEVEL_STRIDE + LEVEL_MINUTES,
            2500f32.to_bits(),
        );
        write(&d.mac, &mac_save, 5);
        write(&d.phone, &AXIOM.save(), 9);
        let order = if mac_first {
            [&d.mac, &d.phone]
        } else {
            [&d.phone, &d.mac]
        };
        for dir in order.into_iter().chain(order) {
            d.sync(dir);
        }
        assert_eq!(at(&d.phone), (8, 3), "the phone's place, the Mac's armor");
        assert_eq!(u32_at(&read(&d.phone), BOLTS), 90_000);
        assert_same(&read(&d.phone), &read(&d.mac));
        let kept = [&d.old, &d.store.root.join(".backups")]
            .iter()
            .flat_map(|b| {
                fs::read_dir(b)
                    .unwrap()
                    .flatten()
                    .map(|e| e.path())
                    .collect::<Vec<_>>()
            })
            .any(|s| fs::read(s.join("GAME.SAV")).is_ok_and(|g| g == mac_save));
        assert!(kept, "the Mac's own save is in the backups");
        ends.push(read(&d.phone));
    }
    assert_eq!(ends[0], ends[1]);
}

/// A new game in the slot of an old one takes nothing from it.
#[test]
fn another_playthrough_is_not_mixed_in() {
    let d = devices();
    d.in_step();
    let mut other = Play {
        bolts: 90_000,
        flags: 20,
        level: 2,
        minutes: 700.0,
        ..AXIOM
    }
    .save();
    put_u32(
        &mut other,
        LEVELS + LEVEL_STRIDE + LEVEL_MINUTES,
        90f32.to_bits(),
    );
    other[HERO_FLAGS + 60] = 1; // one the first playthrough hasn't got
    write(&d.mac, &other, 9);
    write(&d.phone, &AXIOM.save(), 5);
    d.sync(&d.phone);
    d.sync(&d.mac);
    d.sync(&d.phone);
    assert_same(&read(&d.mac), &other);
    assert_same(&read(&d.phone), &other);
}

/// The game has its save in memory: what a sync brings in under it is overwritten at the next
/// save, and must not be lost to the other devices by that.
#[test]
fn the_others_gains_survive_a_save_over_them() {
    let d = devices();
    d.in_step();
    let mac = Play {
        bolts: 90_000,
        flags: 99,
        minutes: 8150.0,
        ..MOLONOTH
    }
    .save();
    write(&d.mac, &mac, 1);
    d.sync(&d.mac);
    let mut game = Watcher::new(&d.phone, IDS, Duration::ZERO).unwrap();
    for _ in 0..2 {
        let (steps, _) = pull_quiet(&d.phone, &d.old, &d.store, IDS, Duration::ZERO, true).unwrap();
        game.mark_pulled(&steps);
    }
    assert_eq!(u32_at(&read(&d.phone), BOLTS), 90_000);
    let mut save = AXIOM.save();
    // Not a flag of the Mac's: each has something of its own.
    save[HERO_FLAGS + 12] = 0b1111_1011;
    write(&d.phone, &save, 2);
    game.poll(&d.store).unwrap();
    d.sync(&d.phone);
    assert_eq!(at(&d.phone), (8, 2));
    assert_eq!(u32_at(&read(&d.phone), BOLTS), 90_000);
}

/// The app was killed after a save was sent and before that was written down.
#[test]
fn a_kill_after_sending_loses_nothing() {
    struct Dies<'a>(&'a DirTransport);
    impl Transport for Dies<'_> {
        fn slots(&self) -> io::Result<Vec<Slot>> {
            self.0.slots()
        }
        fn fetch(&self, name: &str, dest: &Path) -> io::Result<()> {
            self.0.fetch(name, dest)
        }
        fn store(&self, name: &str, from: &Path) -> io::Result<()> {
            self.0.store(name, from)?;
            Err(io::Error::other("killed"))
        }
        fn place(&self) -> Option<PathBuf> {
            self.0.place()
        }
    }
    let d = devices();
    d.in_step();
    write(&d.phone, &AXIOM.save(), 1);
    assert!(push(&d.phone, &Dies(&d.store)).is_err());
    let back = Play {
        minutes: 8000.0,
        ..MOLONOTH
    }
    .save();
    write(&d.phone, &back, 0);
    d.sync(&d.phone);
    assert_same(&read(&d.phone), &back);
    assert_same(&read(&d.store.root), &back);
}
