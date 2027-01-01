//! A launcher starting the game while save sync still waits for a device that is off. In its own
//! test binary: [`host::hurry`] is for the whole process.
#![cfg(feature = "net")]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use aphelion_savesync::{host, peers};

fn write_slot(dir: &Path, time: &str, save: &[u8]) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("GAME.SAV"), save).unwrap();
    fs::write(
        dir.join("PARAM.SFO"),
        format!("TITLE=Test\nDETAIL={time} Time Played\n"),
    )
    .unwrap();
}

#[test]
fn play_ends_the_wait_and_what_was_fetched_still_applies() {
    let root = std::env::temp_dir().join(format!("savesync-hurry-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (home, saves, backups) = (root.join("sync"), root.join("saves"), root.join("backups"));
    fs::create_dir_all(&home).unwrap();
    // Alone: it must not meet the Aphelion of whoever runs this.
    let settings = format!(
        "APH_SAVESYNC_HOME={}\nAPH_SAVESYNC_DEVICE=phone\nAPH_SAVESYNC_RELAYS=off\nAPH_SAVESYNC_ALONE=1\n",
        home.display()
    );
    assert_eq!(host::fetch(&settings), "off", "nothing paired");
    assert_eq!(host::apply(&saves, &backups, &settings), "");

    // Paired with a device that is off (a valid key nobody answers for, at a dead address).
    fs::write(
        home.join("peers"),
        "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a 192.0.2.1:9\n",
    )
    .unwrap();
    let waiting = {
        let settings = settings.clone();
        std::thread::spawn(move || host::fetch(&settings))
    };
    std::thread::sleep(Duration::from_millis(500));
    assert!(!waiting.is_finished(), "still waiting for the device");
    let t = Instant::now();
    host::hurry(true);
    assert_eq!(waiting.join().unwrap(), "missed 1");
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "took {:?}",
        t.elapsed()
    );
    // While a start is under way nothing waits, and an unsent save is kept for later.
    let t = Instant::now();
    let slot = saves.join("BCUS98124_SAVE_1");
    write_slot(&slot, "1:00", b"ours");
    assert!(host::push(&saves, &settings).contains("BCUS98124_SAVE_1"));
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "took {:?}",
        t.elapsed()
    );
    host::hurry(false);

    // What the last sync brought (here a further save) comes in with no network.
    write_slot(
        &peers::mirror(&home).join("BCUS98124_SAVE_1"),
        "2:00",
        b"theirs",
    );
    let said = host::apply(&saves, &backups, &settings);
    assert!(said.contains("BCUS98124_SAVE_1"), "{said}");
    assert_eq!(fs::read(slot.join("GAME.SAV")).unwrap(), b"theirs");
    assert!(backups.exists(), "the replaced slot is kept");
    let _ = fs::remove_dir_all(&root);
}
