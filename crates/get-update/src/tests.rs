//! Made-up packages and keys only: what `game-prep` opens is tested there.

use super::*;
use std::cell::{Cell, RefCell};
use std::fs;

const SECRET: &str = "made up 0123456789abcdef";

#[derive(Default)]
struct Fake {
    download: RefCell<Option<Error>>,
    keys: RefCell<Option<Error>>,
    open: RefCell<Option<Error>>,
    asked_keys: Cell<u32>,
}

fn wanted(e: &RefCell<Option<Error>>) -> Result<()> {
    e.borrow_mut().take().map_or(Ok(()), Err)
}

impl Source for Fake {
    fn download(&self, dir: &Path, tick: &mut Tick<'_>) -> Result<PathBuf> {
        if !tick(Step::DownloadUpdate, 9_100_000, 14_615_824) {
            return Err(Error::Cancelled);
        }
        wanted(&self.download)?;
        let to = dir.join("u.pkg");
        fs::write(&to, b"package")?;
        Ok(to)
    }
    fn keys(&self, waiting: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>> {
        self.asked_keys.set(self.asked_keys.get() + 1);
        if !waiting(Duration::from_secs(5)) {
            return Err(Error::Cancelled);
        }
        wanted(&self.keys)?;
        Ok(Zeroizing::new(SECRET.into()))
    }
    fn is_installed(&self, dir: &Path) -> bool {
        dir.join("locked").is_file()
    }
    fn open(&self, pkg: &Path, keys: &str, into: &Path, tick: &mut Tick<'_>) -> Result<()> {
        assert_eq!(keys, SECRET);
        assert!(self.is_installed(pkg) || fs::read(pkg)? == b"package");
        if !tick(Step::UnlockUpdate, 0, 0) {
            return Err(Error::Cancelled);
        }
        wanted(&self.open)?;
        fs::write(into.join("PARAM.SFO"), b"sfo")?;
        Ok(())
    }
}

pub fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aph-get-update-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    d
}

const ROOM: u64 = 1 << 30;

#[test]
fn a_run_says_where_it_is_and_leaves_the_files() {
    let work = scratch("whole");
    fs::create_dir_all(work.join("ready")).unwrap();
    fs::write(work.join("ready/left"), b"from a run cut short").unwrap();
    let mut said = Vec::new();
    let ready = run(
        &work,
        Path::new(""),
        ROOM,
        &Fake::default(),
        &mut |line, at| {
            said.push((line.to_owned(), at));
            true
        },
    )
    .unwrap();
    assert_eq!(fs::read(ready.join("PARAM.SFO")).unwrap(), b"sfo");
    assert!(!ready.join("left").exists());
    assert!(work.join("u.pkg").exists(), "kept until the app has it all");
    assert_eq!(said[0].0, "Downloading update 1.20, 9 of 15 MB");
    assert!(said.is_sorted_by(|a, b| a.1 <= b.1) && said.iter().all(|s| s.1 < 1.0));
    assert!(said.iter().all(|s| !s.0.contains(SECRET)));
    fs::remove_dir_all(work).unwrap();
}

#[test]
fn an_installed_update_is_opened_without_sony() {
    let work = scratch("installed");
    let installed = work.join("BCUS98124");
    fs::create_dir_all(&installed).unwrap();
    fs::write(installed.join("locked"), b"").unwrap();
    let fake = Fake {
        download: RefCell::new(Some(Error::Offline)),
        ..Fake::default()
    };
    let ready = run(&work, &installed, ROOM, &fake, &mut |_, _| true).unwrap();
    assert!(ready.join("PARAM.SFO").exists() && installed.join("locked").exists());
    assert!(fake.download.borrow().is_some(), "Sony wasn't asked");
    fs::remove_dir_all(work).unwrap();
}

#[test]
fn a_stop_is_heard_at_every_step() {
    let work = scratch("stop");
    for last in 1..=4 {
        let mut left = last;
        let end = run(&work, Path::new(""), ROOM, &Fake::default(), &mut |_, _| {
            left -= 1;
            left > 0
        });
        assert_eq!(end, Err(End::Stopped), "at {last}");
    }
    fs::remove_dir_all(work).unwrap();
}

#[test]
fn every_ending_says_what_next() {
    let work = scratch("ends");
    let go = |fake: &Fake| run(&work, Path::new(""), ROOM, fake, &mut |_, _| true).unwrap_err();
    let sony = |e| {
        let fake = Fake {
            download: RefCell::new(Some(e)),
            ..Fake::default()
        };
        let end = go(&fake);
        assert_eq!(fake.asked_keys.get(), 0, "GitHub isn't asked for nothing");
        end
    };
    assert_eq!(sony(Error::Offline), End::Again(words::SONY_OFFLINE.into()));
    assert_eq!(sony(Error::Interrupted), End::Again(words::SONY_CUT.into()));
    assert_eq!(sony(Error::Gone), End::ByHand(words::SONY_GONE.into()));
    assert!(matches!(sony(Error::WrongFile), End::Again(_)));
    let github = |e| {
        go(&Fake {
            keys: RefCell::new(Some(e)),
            ..Fake::default()
        })
    };
    assert_eq!(
        github(Error::Offline),
        End::Again(words::GITHUB_OFFLINE.into())
    );
    assert_eq!(github(Error::Gone), End::ByHand(words::KEYS_CHANGED.into()));
    assert_eq!(
        github(Error::Busy(Some(Duration::from_mins(30)))).told(),
        "wait\n1800\n"
    );
    assert_eq!(
        github(Error::Busy(None)),
        End::Wait(Duration::from_mins(15))
    );
    // What goes wrong inside the update isn't the player's to read, and never holds a key.
    let end = go(&Fake {
        open: RefCell::new(Some(Error::Failed(format!("inner {SECRET}")))),
        ..Fake::default()
    });
    assert_eq!(end.told(), format!("again\n0\n{}", words::CANT_PREPARE));
    fs::remove_dir_all(work).unwrap();
}

#[test]
fn too_little_room_is_said_before_anything_is_fetched() {
    let work = scratch("full");
    let end = run(
        &work,
        Path::new(""),
        40_000_000,
        &Fake::default(),
        &mut |_, _| panic!("nothing should start"),
    );
    assert!(
        matches!(&end, Err(End::Again(t)) if t.contains("100 MB") && t.contains("60 MB more")),
        "{end:?}"
    );
    assert!(!work.exists());
}
