use super::*;
use crate::pick::tests::{make_game, make_other, make_update, scratch, write};
use std::ffi::CStr;
use std::ptr::{null, null_mut};

#[derive(Default)]
struct Heard {
    said: Vec<String>,
    /// Stops at the first progress with this many bytes or more.
    stop_at: Option<u64>,
    last: (u64, u64),
}

extern "C" fn said(context: *mut c_void, words: *const c_char) {
    // SAFETY: the tests' own.
    let (heard, words) = unsafe { (&mut *context.cast::<Heard>(), CStr::from_ptr(words)) };
    heard.said.push(words.to_str().unwrap().to_owned());
}

extern "C" fn progress(context: *mut c_void, done: u64, total: u64) -> bool {
    // SAFETY: the tests' own.
    let heard = unsafe { &mut *context.cast::<Heard>() };
    heard.last = (done, total);
    heard.stop_at.is_none_or(|at| done < at)
}

fn c(p: &Path) -> CString {
    CString::new(p.to_str().unwrap()).unwrap()
}

fn told(heard: &mut Heard) -> Told {
    Told {
        context: (&raw mut *heard).cast(),
        progress: Some(progress),
        said: Some(said),
    }
}

fn check(part: c_int, app: &Path, heard: &mut Heard) -> c_int {
    let told = told(heard);
    // SAFETY: C strings and a context that outlive the call.
    unsafe { aph_files_check(part, c(app).as_ptr(), &raw const told) }
}

fn pick(paths: &[&Path], app: &Path, heard: &mut Heard) -> (c_int, Holds, c_int) {
    let names: Vec<CString> = paths.iter().map(|p| c(p)).collect();
    let names: Vec<*const c_char> = names.iter().map(|n| n.as_ptr()).collect();
    let (told, app, mut holds) = (told(heard), c(app), Holds::default());
    let (paths, count) = (names.as_ptr(), names.len());
    // SAFETY: as above.
    unsafe {
        let looked = aph_pick_look(paths, count, app.as_ptr(), &raw const told, &raw mut holds);
        let brought = aph_pick_bring(paths, count, app.as_ptr(), 1 << 40, &raw const told);
        (looked, holds, brought)
    }
}

#[test]
fn a_folder_is_looked_at_stopped_and_carried_on() {
    let d = scratch("ios-folder");
    let (app, disc) = (d.join("app"), d.join("disc/PS3_GAME"));
    make_game(&disc);
    let heard = &mut Heard::default();
    assert_eq!(check(1, &app, heard), NOT_YET);
    heard.stop_at = Some(1);
    let (looked, holds, brought) = pick(&[&disc], &app, heard);
    assert_eq!((looked, brought), (FINE, STOPPED));
    assert!(holds.game && !holds.update && holds.bytes > 0);
    assert_eq!(check(1, &app, heard), NOT_YET);
    let (mut done, mut total) = (0, 0);
    // SAFETY: a C string and two numbers.
    let pending = unsafe { aph_pick_pending(c(&app).as_ptr(), &raw mut done, &raw mut total) };
    assert_eq!((pending, total), (1, holds.bytes));
    assert!(done > 0 && done < total);
    heard.stop_at = None;
    // The folder around it is the same game.
    assert_eq!(pick(&[&d.join("disc")], &app, heard).2, FINE);
    assert_eq!(heard.last, (total, total));
    assert_eq!(check(1, &app, heard), FINE);
    // SAFETY: as above.
    let pending = unsafe { aph_pick_pending(c(&app).as_ptr(), null_mut(), null_mut()) };
    assert_eq!(pending, 0);
    assert!(heard.said.is_empty(), "{:?}", heard.said);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn what_is_wrong_is_said() {
    let d = scratch("ios-wrong");
    let app = d.join("app");
    let heard = &mut Heard::default();
    assert_eq!(check(0, &app, heard), NOT_YET);
    make_update(&app.join("dev_hdd0").join(update::INSTALL_DIR));
    assert_eq!(check(0, &app, heard), UNFIT);
    assert!(heard.said.pop().unwrap().contains("EBOOT.elf"));
    write(&app.join("PS3_GAME/USRDIR/other"), b"x");
    assert_eq!(check(1, &app, heard), UNFIT);
    assert!(heard.said.pop().is_some());
    write(&d.join("notes.txt"), b"hello");
    assert_eq!(pick(&[&d.join("notes.txt")], &app, heard).0, WRONG);
    assert!(
        heard
            .said
            .pop()
            .unwrap()
            .contains("no copy of A Crack in Time")
    );
    assert_eq!(pick(&[&d.join("gone")], &app, heard).2, WRONG);
    // SAFETY: nulls are allowed.
    unsafe {
        assert_eq!(aph_files_check(0, null(), null()), UNFIT);
        assert_eq!(aph_pick_look(null(), 0, null(), null(), null_mut()), WRONG);
        assert_eq!(aph_pick_bring(null(), 0, null(), 0, null()), WRONG);
        assert_eq!(aph_pick_pending(null(), null_mut(), null_mut()), 0);
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_panic_stays_inside() {
    let heard = &mut Heard::default();
    let told = told(heard);
    assert_eq!(answer(Some(&told), || panic!("on purpose")), WRONG);
    assert_eq!(heard.said, [BROKEN]);
    let key = answer(None, || Err(Error::KeyRequired));
    assert_eq!(key, KEY);
}

#[test]
fn a_drive_pulled_out_leaves_a_copy_to_carry_on_with() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("ios-drive");
    let (app, disc) = (d.join("app"), d.join("disc/PS3_GAME"));
    make_game(&disc);
    let away = disc.join("USRDIR/built/b.dat");
    let reach = |mode| fs::set_permissions(&away, fs::Permissions::from_mode(mode)).unwrap();
    reach(0o000);
    let heard = &mut Heard::default();
    let (looked, holds, brought) = pick(&[&disc], &app, heard);
    assert_eq!((looked, brought), (FINE, BROKE_OFF));
    assert!(heard.said.pop().unwrap().contains("plug it in again"));
    assert_eq!(check(1, &app, heard), NOT_YET);
    // Out altogether: it can't carry on yet, and what is kept is still known. A file cut short
    // isn't kept.
    let pending = || {
        let (mut done, mut total) = (0, 0);
        // SAFETY: a C string and two numbers.
        let on = unsafe { aph_pick_pending(c(&app).as_ptr(), &raw mut done, &raw mut total) };
        (on, done, total)
    };
    let (on, done, total) = pending();
    assert_eq!((on, total), (1, holds.bytes));
    let copied = app.join(".iso-import/PS3_GAME/USRDIR");
    write(&copied.join("whole"), &[1; 3]);
    write(&copied.join("cut.part"), &[1; 5]);
    let out = d.join("out");
    fs::rename(d.join("disc"), &out).unwrap();
    assert_eq!(pending(), (0, done + 3, total));
    assert_eq!(pick(&[&disc], &app, heard).2, WRONG);
    assert!(heard.said.pop().unwrap().contains("plug it in again"));
    fs::rename(&out, d.join("disc")).unwrap();
    fs::remove_dir_all(copied).unwrap();
    // Not back yet, then back.
    assert_eq!(pick(&[&disc], &app, heard).2, BROKE_OFF);
    reach(0o644);
    let (_, again, brought) = pick(&[&disc], &app, heard);
    assert!(again.left < holds.bytes || holds.left == 0);
    assert_eq!((brought, check(1, &app, heard)), (FINE, FINE));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn another_pick_that_fails_is_not_carried_on_with() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("ios-another");
    let (app, disc) = (d.join("app"), d.join("disc/PS3_GAME"));
    make_game(&disc);
    let heard = &mut Heard {
        stop_at: Some(1),
        ..Heard::default()
    };
    assert_eq!(pick(&[&disc], &app, heard).2, STOPPED);
    // Another game; then the right one, on a drive that fails before anything is copied.
    let other = d.join("other/PS3_GAME");
    make_other(&other);
    assert_eq!(pick(&[&other], &app, heard).2, WRONG);
    let bad = d.join("bad/PS3_GAME");
    make_game(&bad);
    let program = bad.join("USRDIR/EBOOT.BIN");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(pick(&[&bad], &app, heard).2, WRONG);
    // The first folder itself, now with another game in it: that never carries on.
    let param = fs::read(disc.join("PARAM.SFO")).unwrap();
    make_other(&disc);
    assert_eq!(pick(&[&disc], &app, heard).2, WRONG);
    write(&disc.join("PARAM.SFO"), &param);
    // Its half copy is still there.
    assert!(game_import::half_copied(
        &app,
        &fs::canonicalize(&disc).unwrap()
    ));
    heard.stop_at = None;
    assert_eq!(pick(&[&disc], &app, heard).2, FINE);
    fs::remove_dir_all(d).unwrap();
}
