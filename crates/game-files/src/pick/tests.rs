use super::*;
use crate::update::tests::sfo;
use std::io::Cursor;

pub fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("aph-pick-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("app")).unwrap();
    d
}

pub fn write(at: &Path, bytes: &[u8]) {
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    fs::write(at, bytes).unwrap();
}

fn disc() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        (
            "PARAM.SFO",
            sfo(&[("APP_VER", "01.00"), ("TITLE_ID", "BCUS98124")]),
        ),
        ("USRDIR/EBOOT.BIN", b"SCE\0program".to_vec()),
        ("USRDIR/packed/a.psarc", b"PSARarchive".to_vec()),
        ("USRDIR/built/b.dat", b"built".to_vec()),
    ]
}

pub fn make_game(dir: &Path) {
    for (name, bytes) in disc() {
        write(&dir.join(name), &bytes);
    }
}

pub fn make_update(dir: &Path) {
    let param = sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]);
    write(&dir.join("PARAM.SFO"), &param);
    write(&dir.join("USRDIR/EBOOT.BIN"), b"SCE\0update");
}

fn bring_all(found: &Found, app: &Path) -> Result<()> {
    let hdd0 = app.join("dev_hdd0");
    bring(found, app, &hdd0, 1 << 40, &mut |_: &str, _, _| true)
}

#[test]
fn a_folder_with_everything_brings_both_parts() {
    let d = scratch("all");
    let app = d.join("app");
    make_game(&d.join("dump/ACIT/PS3_GAME"));
    write(
        &d.join("dump/ACIT/PS3_GAME/USRDIR/packed/a.psarc.001"),
        b"x",
    );
    make_update(&d.join("dump/BCUS98124"));
    let found = look(&[d.join("dump")], &app).unwrap();
    assert!(found.whole());
    let bytes = disc().iter().map(|f| f.1.len() as u64).sum::<u64>();
    assert_eq!(cost(&found, &app).unwrap().bytes, bytes);
    bring_all(&found, &app).unwrap();
    check_folder(&app.join("PS3_GAME")).unwrap();
    assert!(!app.join("PS3_GAME/USRDIR/packed/a.psarc.001").exists());
    let install = app.join("dev_hdd0").join(update::INSTALL_DIR);
    update::validate(&install).unwrap();
    assert!(d.join("dump/ACIT/PS3_GAME/PARAM.SFO").exists());
    // The app's own copy is no source, picked itself or with the folder around it.
    assert!(look(&[app.join("PS3_GAME")], &app).is_err());
    assert!(look(&[app.join("PS3_GAME/USRDIR")], &app).is_err());
    assert!(look(std::slice::from_ref(&app), &app).is_err());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_local_folder_takes_no_more_room_on_a_mac_or_an_iphone() {
    let d = scratch("room");
    let app = d.join("app");
    make_game(&d.join("PS3_GAME"));
    let found = look(&[d.join("PS3_GAME")], &app).unwrap();
    let shared = cost(&found, &app).unwrap().shared;
    if !cfg!(target_vendor = "apple") {
        assert!(!shared);
    }
    let hdd0 = app.join("dev_hdd0");
    let full = bring(&found, &app, &hdd0, 0, &mut |_: &str, _, _| true);
    assert_eq!(full.is_ok(), shared, "{full:?}");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_stop_leaves_the_game_there() {
    let d = scratch("stop");
    let app = d.join("app");
    make_game(&app.join("PS3_GAME"));
    write(&app.join("PS3_GAME/mine"), b"kept");
    make_game(&d.join("PS3_GAME"));
    let found = look(&[d.join("PS3_GAME")], &app).unwrap();
    let hdd0 = app.join("dev_hdd0");
    let stopped = bring(&found, &app, &hdd0, 1 << 40, &mut |_: &str, _, _| false);
    assert!(matches!(stopped, Err(Error::Cancelled)));
    assert!(app.join("PS3_GAME/mine").exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn zips_are_told_apart() {
    let d = scratch("zips");
    let app = d.join("app");
    let zip = |name: &str, files: &[(&str, &[u8])]| {
        let mut z = ::zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (n, b) in files {
            z.start_file(*n, ::zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(b).unwrap();
        }
        write(&d.join(name), z.finish().unwrap().get_ref());
        d.join(name)
    };
    let param = sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]);
    let update = zip(
        "update.zip",
        &[
            ("BCUS98124/PARAM.SFO", &param),
            ("BCUS98124/USRDIR/EBOOT.BIN", b"SCE\0"),
        ],
    );
    let key = zip("disc.zip", &[("disc.dkey", "11".repeat(16).as_bytes())]);
    let image = zip("image.zip", &[("disc.iso", b"x")]);
    let found = look(std::slice::from_ref(&update), &app).unwrap();
    assert_eq!(found.update, Some(Update::Zip(update.clone())));
    bring_all(&found, &app).unwrap();
    // As Sony sends it: whether it is the right one is asked elsewhere. The folder comes first.
    let pkg = d.join("UP9000.pkg");
    fs::write(&pkg, b"\x7fPKG made up").unwrap();
    let one = look(std::slice::from_ref(&pkg), &app).unwrap();
    assert_eq!((one.package.as_ref(), one.update), (Some(&pkg), None));
    let both = look(&[pkg, update], &app).unwrap();
    assert!(both.package.is_none() && both.update.is_some());
    let said = |p: &Path| look(&[p.to_path_buf()], &app).unwrap_err().to_string();
    assert!(said(&key).contains("only the key"));
    assert!(said(&image).contains("Unzip it"));
    // With an image, the small zip is its key.
    let iso = d.join("disc.iso");
    write(&iso, b"x");
    let found = look(&[key.clone(), iso.clone()], &app).unwrap();
    assert_eq!((found.game, found.keys), (Some(Game::Iso(iso)), vec![key]));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_wrong_pick_says_what_to_choose() {
    let d = scratch("wrong");
    let app = d.join("app");
    let said = |p: PathBuf| look(&[p], &app).unwrap_err().to_string();
    fs::create_dir_all(d.join("empty")).unwrap();
    assert!(said(d.join("empty")).contains("PS3_GAME"));
    write(&d.join("notes.pdf"), b"x");
    assert!(said(d.join("notes.pdf")).contains(".iso"));
    write(&d.join("EBOOT.elf"), b"SCE\0");
    assert!(said(d.join("EBOOT.elf")).contains("truncated"));
    // Another game.
    make_other(&d.join("other/PS3_GAME"));
    let found = look(&[d.join("other")], &app).unwrap();
    assert!(cost(&found, &app).unwrap_err().to_string().contains("USA"));
    fs::remove_dir_all(d).unwrap();
}

/// The game's folder, but of another disc.
pub fn make_other(dir: &Path) {
    make_game(dir);
    let sfo = sfo(&[("APP_VER", "01.00"), ("TITLE_ID", "BCUS98127")]);
    write(&dir.join("PARAM.SFO"), &sfo);
}

#[test]
fn the_game_is_found_among_others() {
    let d = scratch("among");
    let app = d.join("app");
    write(&d.join("games/Another Game.iso"), b"x");
    make_other(&d.join("games/Another/PS3_GAME"));
    let right = d.join("games/Crack in Time/PS3_GAME");
    make_game(&right);
    make_update(&d.join("games/BCUS98124"));
    let found = look(&[d.join("games")], &app).unwrap();
    assert_eq!(found.game, Some(Game::Folder(right.clone())));
    assert!(found.whole() && cost(&found, &app).is_ok());
    // Picked themselves, in any order.
    let picked = [d.join("games/Another Game.iso"), right.clone()];
    let found = look(&picked, &app).unwrap();
    assert_eq!(found.game, Some(Game::Folder(right.clone())));
    // Only others: what is wrong with one of them is said.
    fs::remove_dir_all(right).unwrap();
    let found = look(&[d.join("games")], &app).unwrap();
    assert!(cost(&found, &app).is_err());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_closed_folder_hides_no_other() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("closed");
    let (app, drive) = (d.join("app"), d.join("drive"));
    make_game(&drive.join("PS3_GAME"));
    write(&drive.join("Backups/x"), b"x");
    let close = |dir: &Path, mode| {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
    };
    close(&drive.join("Backups"), 0o000);
    let found = look(std::slice::from_ref(&drive), &app).unwrap();
    assert_eq!(found.game, Some(Game::Folder(drive.join("PS3_GAME"))));
    close(&drive.join("Backups"), 0o755);
    // The picked folder itself is another matter.
    close(&drive, 0o000);
    let shut = look(std::slice::from_ref(&drive), &app);
    assert!(matches!(shut, Err(Error::Io(_))), "{shut:?}");
    close(&drive, 0o755);
    fs::remove_dir_all(d).unwrap();
}
