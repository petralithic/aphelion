//! The rules of deleting a save (docs/save-sync.md, "Deleting a save"), each on made-up saves.

use crate::one_game::{Memory, OneGame, What};
use crate::{
    DirTransport, Step, Transport, Watcher, deleted, host, pull, pull_quiet, push, saved_ms,
    set_slot_time,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SLOT: &str = "BCUS98124_SAVE_3";
const TOD: &str = "BCUS98127_SAVE_1";
/// Long before any delete a test makes: 2023, in seconds.
const THEN: u64 = 1_700_000_000;

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("savesync-deleted-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// A save with `bolts`, made at `secs`.
fn write(savedata: &Path, slot: &str, bolts: u32, secs: u64) {
    let dir = savedata.join(slot);
    fs::create_dir_all(&dir).unwrap();
    let sfo = "SUB_TITLE=Axiom City\nDETAIL=2:05 Time Played\n";
    fs::write(dir.join("PARAM.SFO"), sfo).unwrap();
    fs::write(dir.join("GAME.SAV"), crate::acit::test_save(bolts, 0)).unwrap();
    set_slot_time(&dir, UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
}

/// The bolts of the save in `slot`; none without one.
fn bolts(savedata: &Path, slot: &str) -> Option<u32> {
    let b = fs::read(savedata.join(slot).join("GAME.SAV")).ok()?;
    let at = crate::acit::BOLTS;
    Some(u32::from_be_bytes(b[at..at + 4].try_into().unwrap()))
}

fn now() -> u64 {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    t.as_secs()
}

/// One device and the folder store it shares with the others.
struct Device {
    saves: PathBuf,
    backups: PathBuf,
    store: DirTransport,
}

impl Device {
    fn new(root: &Path, name: &str) -> Self {
        let d = Self {
            saves: root.join(name).join("savedata"),
            backups: root.join(name).join("backups"),
            store: DirTransport {
                root: root.join("store"),
            },
        };
        fs::create_dir_all(&d.saves).unwrap();
        d
    }

    fn sync(&self) -> Vec<Step> {
        let mut steps = pull(&self.saves, &self.backups, &self.store).unwrap();
        steps.extend(push(&self.saves, &self.store).unwrap());
        steps.retain(|s| !matches!(s, Step::Same(_) | Step::KeepOurs { .. }));
        steps
    }

    fn has(&self) -> Option<u32> {
        bolts(&self.saves, SLOT)
    }

    /// In a launcher.
    fn delete(&self, slot: &str) {
        let all = host::saves(&self.saves, &[&slot[..9]]);
        let line = all.lines().find(|l| l.starts_with(slot)).unwrap();
        let version = line.rsplit('\t').next().unwrap();
        let said = host::delete(&self.saves, &self.backups, &format!("{slot}\t{version}"));
        assert_eq!(said, "");
        assert!(!self.saves.join(slot).exists());
    }

    /// What the console runtime does when the player deletes in the game.
    fn delete_in_game(&self, slot: &str) {
        let to = self.saves.with_file_name("savedata_deleted");
        fs::create_dir_all(&to).unwrap();
        let n = fs::read_dir(&to).unwrap().count();
        let to = to.join(format!("{slot}_20261231_1200{n:02}"));
        fs::rename(self.saves.join(slot), to).unwrap();
    }

    fn deleted_copies(&self) -> Vec<String> {
        let all = host::replaced_of(&self.backups, &["BCUS98124", "BCUS98127"]);
        let mut rows: Vec<Vec<String>> = all
            .lines()
            .map(|l| l.split('\t').map(str::to_owned).collect())
            .collect();
        rows.retain(|r| r[5] == "deleted");
        rows.into_iter().map(|mut r| r.swap_remove(0)).collect()
    }
}

/// Two devices that both have the save.
fn two(root: &Path) -> (Device, Device) {
    let (a, b) = (Device::new(root, "a"), Device::new(root, "b"));
    write(&a.saves, SLOT, 1, THEN);
    a.sync();
    b.sync();
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    (a, b)
}

#[test]
fn a_delete_holds_on_every_device_and_is_in_the_backups() {
    let root = scratch("holds");
    let (a, b) = two(&root);
    a.delete(SLOT);
    let sent = a.sync();
    assert!(
        matches!(&sent[..], [Step::Delete(s)] if s.name == SLOT),
        "{sent:?}"
    );
    assert_eq!(a.has(), None, "not brought back");
    let went = b.sync();
    assert!(
        matches!(&went[..], [Step::Delete(s)] if s.name == SLOT),
        "{went:?}"
    );
    for d in [&a, &b] {
        assert_eq!(d.sync(), [] as [Step; 0]);
        assert_eq!(d.has(), None);
        assert_eq!(bolts(Path::new(&d.deleted_copies()[0]), ""), Some(1));
    }
    // A new device doesn't get it either.
    let c = Device::new(&root, "c");
    c.sync();
    assert_eq!(c.has(), None);
    // The store still has it, for versions that know no marks.
    assert_eq!(bolts(&a.store.root, SLOT), Some(1));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_delete_in_the_game_holds_too() {
    let root = scratch("game");
    let (a, b) = two(&root);
    a.delete_in_game(SLOT);
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (None, None));
    // The slot is used again before anything of ours ran, after a second delete.
    write(&a.saves, SLOT, 2, now());
    a.sync();
    b.sync();
    a.delete_in_game(SLOT);
    write(&a.saves, SLOT, 3, now() + 1);
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(3), Some(3)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn what_the_game_deleted_before_there_were_marks_is_left_alone() {
    let root = scratch("before");
    let a = Device::new(&root, "a");
    write(&a.saves, SLOT, 1, THEN);
    a.delete_in_game(SLOT);
    write(&a.store.root, SLOT, 1, THEN);
    a.sync();
    a.sync();
    assert_eq!(a.has(), Some(1));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn what_was_deleted_in_a_folder_brought_over_is_no_delete_here() {
    let root = scratch("over");
    let (a, b) = two(&root);
    let old = a.saves.with_file_name("savedata_deleted");
    write(&old, &format!("{SLOT}_20250101_120000"), 1, THEN);
    fs::remove_dir_all(a.saves.join(SLOT)).unwrap();
    assert_eq!(host::brought_over(&a.saves), "");
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_slot_that_is_only_missing_deletes_nothing() {
    let root = scratch("missing");
    let (a, b) = two(&root);
    // One folder, then every save and all that was remembered.
    fs::remove_dir_all(a.saves.join(SLOT)).unwrap();
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    fs::remove_dir_all(&a.saves).unwrap();
    assert_eq!(push(&a.saves, &a.store).unwrap(), [] as [Step; 0]);
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    assert!(a.store.marks().unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_save_played_on_wins_over_the_delete() {
    let root = scratch("played");
    // Before the delete was heard of, and after it: the device was off.
    for later in [false, true] {
        let (a, b) = two(&root);
        let at = if later { now() + 5 } else { THEN + 60 };
        write(&b.saves, SLOT, 2, at);
        a.delete(SLOT);
        a.sync();
        b.sync();
        assert_eq!(b.has(), Some(2), "later: {later}");
        a.sync();
        assert_eq!(a.has(), Some(2), "later: {later}");
        assert!(b.sync().is_empty() && a.sync().is_empty());
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn an_older_version_of_the_deleted_save_goes_too() {
    let root = scratch("older");
    let (a, b) = two(&root);
    write(&a.saves, SLOT, 2, THEN + 60);
    a.sync();
    a.delete(SLOT);
    a.sync();
    b.sync();
    assert_eq!(b.has(), None);
    assert_eq!(bolts(Path::new(&b.deleted_copies()[0]), ""), Some(1));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_later_version_that_already_synced_wins_over_the_delete() {
    let root = scratch("later");
    let (a, b) = two(&root);
    write(&b.saves, SLOT, 2, now());
    b.sync();
    // Deleted without having heard of it.
    a.delete(SLOT);
    a.sync();
    b.sync();
    a.sync();
    assert_eq!((a.has(), b.has()), (Some(2), Some(2)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_same_save_put_there_after_the_delete_stays() {
    let root = scratch("same");
    let (a, b) = two(&root);
    a.delete(SLOT);
    a.sync();
    write(&b.saves, SLOT, 1, now() + 5);
    b.sync();
    a.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn another_save_in_the_slot_that_never_synced_stays() {
    let root = scratch("another");
    let (a, _) = two(&root);
    a.delete(SLOT);
    a.sync();
    // Older than the deleted one, but not a version of it.
    let c = Device::new(&root, "c");
    write(&c.saves, SLOT, 7, THEN - 1000);
    c.sync();
    a.sync();
    assert_eq!((c.has(), a.has()), (Some(7), Some(7)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_slot_used_again_is_a_new_save() {
    let root = scratch("again");
    let (a, b) = two(&root);
    a.delete(SLOT);
    a.sync();
    b.sync();
    // Even with a clock that was set back.
    write(&b.saves, SLOT, 5, THEN - 5);
    b.sync();
    a.sync();
    assert_eq!((a.has(), b.has()), (Some(5), Some(5)));
    // And it can be deleted again.
    b.delete(SLOT);
    b.sync();
    a.sync();
    assert_eq!((a.has(), b.has()), (None, None));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_deleted_save_can_be_put_back_everywhere() {
    let root = scratch("back");
    // On the device that deleted it and on the one that was told.
    for here in [true, false] {
        let (a, b) = two(&root);
        a.delete(SLOT);
        a.sync();
        b.sync();
        let d = if here { &a } else { &b };
        let from = d.deleted_copies().remove(0);
        assert_eq!(host::restore(&d.saves, &d.backups, Path::new(&from)), "");
        d.sync();
        a.sync();
        b.sync();
        assert_eq!((a.has(), b.has()), (Some(1), Some(1)), "here: {here}");
        fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn an_imported_save_stays_with_its_old_date() {
    let root = scratch("import");
    let (a, b) = two(&root);
    a.delete(SLOT);
    a.sync();
    // b imports the very same save before it hears of the delete.
    std::thread::sleep(Duration::from_millis(5));
    write(&b.saves, SLOT, 1, THEN);
    assert_eq!(host::came_back(&b.saves, SLOT), "");
    b.sync();
    a.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    // a deletes it again and copies it back by hand, which nothing of ours sees.
    a.delete(SLOT);
    a.sync();
    b.sync();
    write(&a.saves, SLOT, 1, THEN);
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_running_game_keeps_its_save_until_it_ends() {
    let root = scratch("running");
    let (a, b) = two(&root);
    a.delete(SLOT);
    a.sync();
    let ids = &["BCUS98124"][..];
    let quiet = Duration::ZERO;
    let live = |playing| pull_quiet(&b.saves, &b.backups, &b.store, ids, quiet, playing).unwrap();
    assert_eq!(live(true).0, [] as [Step; 0]);
    assert_eq!(b.has(), Some(1));
    push(&b.saves, &b.store).unwrap();
    a.sync();
    assert_eq!(a.has(), None, "nor is it sent back");
    live(false);
    assert_eq!(b.has(), None);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_watcher_tells_of_a_delete_and_sends_the_save_put_back() {
    let root = scratch("watcher");
    let (a, b) = two(&root);
    let mut w = Watcher::new(&a.saves, &["BCUS98124"], Duration::ZERO).unwrap();
    assert_eq!(w.poll(&a.store).unwrap(), [] as [Step; 0]);
    a.delete_in_game(SLOT);
    assert!(matches!(&w.poll(&a.store).unwrap()[..], [Step::Delete(_)]));
    assert_eq!(w.poll(&a.store).unwrap(), [] as [Step; 0]);
    b.sync();
    assert_eq!(b.has(), None);
    write(&a.saves, SLOT, 1, THEN);
    assert_eq!(w.poll(&a.store).unwrap().len(), 1);
    b.sync();
    assert_eq!(b.has(), Some(1));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_the_version_the_player_saw_is_deleted() {
    let root = scratch("saw");
    let a = Device::new(&root, "a");
    write(&a.saves, SLOT, 1, THEN);
    let shown = host::saves(&a.saves, &["BCUS98124"]);
    let row: Vec<&str> = shown.split('\t').collect();
    assert_eq!(row[..3], [SLOT, "Axiom City", "125"]);
    assert_eq!(row[3], (THEN * 1000).to_string());
    write(&a.saves, SLOT, 2, THEN + 60);
    let said = host::delete(&a.saves, &a.backups, &format!("{SLOT}\t{}", row[4]));
    assert_eq!(said, "error: slot 3: it was saved again meanwhile");
    assert_eq!(a.has(), Some(2));
    assert!(host::delete(&a.saves, &a.backups, "../x\t00").starts_with("error"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn there_is_one_mark_for_a_slot_however_often_it_is_deleted() {
    let root = scratch("bounded");
    let (a, b) = two(&root);
    for n in 2..12 {
        write(&a.saves, SLOT, n, now());
        a.sync();
        a.delete(SLOT);
        a.sync();
        b.sync();
        assert_eq!(b.has(), None);
    }
    for file in [
        a.saves.join(".savesync.deleted"),
        b.saves.join(".savesync.deleted"),
        a.store.root.join(".deleted-saves"),
    ] {
        assert_eq!(fs::read_to_string(file).unwrap().lines().count(), 1);
    }
    fs::remove_dir_all(root).unwrap();
}

/// Marks of a clock far ahead, or of another device, still lose to what is said after them.
#[test]
fn a_clock_that_is_wrong_deletes_no_later_save() {
    let root = scratch("clock");
    let (a, b) = two(&root);
    let gone = deleted::Gone {
        hash: crate::read_slot(&a.saves.join(SLOT)).unwrap().hash,
        saved: saved_ms(&a.saves.join(SLOT)),
    };
    let ahead = deleted::Mark {
        at: (now() + 1_000_000) * 1000,
        gone: Some(gone),
    };
    a.store.mark(&[(SLOT.to_owned(), ahead)].into()).unwrap();
    a.sync();
    assert_eq!(a.has(), None);
    let from = a.deleted_copies().remove(0);
    assert_eq!(host::restore(&a.saves, &a.backups, Path::new(&from)), "");
    a.sync();
    b.sync();
    assert_eq!((a.has(), b.has()), (Some(1), Some(1)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn games_that_sync_whole_slots_follow_the_same_rules() {
    let root = scratch("whole");
    let (a, b) = (Device::new(&root, "a"), Device::new(&root, "b"));
    let sync = |d: &Device| {
        let game = OneGame {
            dir: &d.saves,
            backups: &d.backups,
            ids: aphelion_games::TOD.save_ids,
        };
        let mut memory = Memory::open(&d.backups.join("seen.txt"), "store");
        let mut done = game.push(&d.store, &mut memory).unwrap();
        done.extend(game.pull(&d.store, &mut memory).unwrap());
        done.retain(|d| d.what != What::Same);
        done.iter().map(|d| d.what).collect::<Vec<_>>()
    };
    let has = |d: &Device| bolts(&d.saves, TOD);
    write(&a.saves, TOD, 1, THEN);
    sync(&a);
    assert_eq!(sync(&b), [What::Added]);
    a.delete(TOD);
    assert_eq!(sync(&a), [What::DeleteSent]);
    assert_eq!(sync(&b), [What::Deleted]);
    assert_eq!((has(&a), has(&b)), (None, None));
    assert!(sync(&a).is_empty() && sync(&b).is_empty());
    let from = b.deleted_copies().remove(0);
    assert_eq!(host::restore(&b.saves, &b.backups, Path::new(&from)), "");
    assert_eq!(sync(&b), [What::Sent]);
    assert_eq!(sync(&a), [What::Added]);
    // Played on elsewhere meanwhile.
    write(&b.saves, TOD, 2, now() + 5);
    a.delete(TOD);
    sync(&a);
    assert_eq!(sync(&b), [What::Sent]);
    assert_eq!(sync(&a), [What::Added]);
    assert_eq!((has(&a), has(&b)), (Some(2), Some(2)));
    fs::remove_dir_all(root).unwrap();
}
