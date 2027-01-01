//! A player's 1.0.4 folder under this launcher: everything they have stays where it is, as it
//! is, and Play starts the same game the same way (docs/launcher-games.md).

use crate::app::{self, App};
use crate::gfx::Gfx;
use crate::profile::{ACIT, ALL, ELF_120, GAME_EXE, GameProfile, LAUNCHER_VERSION};
use crate::setup::{DISC, tests::disc};
use crate::store::{Store, tests::sfo};
use crate::util::u8p;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Switches this launcher knows, ones it doesn't, a line that isn't a setting, an old name, and
/// spacing of the player's own.
const SETTINGS: &str = "# my notes, keep\r\n\
APH_FPS_CAP=120\r\n\
  APH_SOMETHING_FROM_LATER = \"on, twice\"\r\n\
#APH_TRIED_ONCE=3\r\n\
MY_OWN_SWITCH=7\r\n\
RACACIT_AIM_ASSIST=125\r\n\
not a setting at all\r\n\
PS3RECOMP_ODD=a=b\r\n\
APH_MODS_ENABLED=mine\r\n";

const INI: &str = "# mine\r\ncheck_updates=0\r\nwhile_playing=stay\r\nsomething_else=1\r\n";

fn put(root: &Path, at: &str, data: impl AsRef<[u8]>) {
    let p = root.join(at);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}

/// An archive with no files in it, which is whole.
pub fn empty_archive() -> Vec<u8> {
    let mut a = b"PSAR\0\x01\0\x04zlib".to_vec();
    for n in [62_u32, 30, 1, 65536, 0] {
        a.extend_from_slice(&n.to_be_bytes());
    }
    a.resize(57, 0);
    a.extend_from_slice(&[0, 0, 0, 0, 62]);
    a
}

/// The folder as 1.0.4 leaves it after some play.
fn a_players_folder(root: &Path) {
    disc(&root.join("game"), DISC);
    for l in aphelion_games::ACIT.levels {
        put(
            &root.join("game"),
            &aphelion_files::level_check::archive_path(l.name),
            empty_archive(),
        );
    }
    let update = sfo(&[("APP_VER", "01.20"), ("TITLE_ID", DISC)]);
    put(root, "data/update/PARAM.SFO", update);
    put(root, "data/update/EBOOT.elf", ELF_120);
    put(root, "data/update/USRDIR/EBOOT.BIN", b"SCE\0");
    put(root, "data/libsre.prx", b"SCE\0 library");
    put(root, "data/settings.txt", SETTINGS);
    put(root, "launcher.ini", INI);
    for (slot, save) in [("0", "first"), ("3", "second")] {
        let slot = format!("data/dev_hdd0/home/00000001/savedata/{DISC}_SAVE_{slot}");
        put(root, &format!("{slot}/GAME.SAV"), save);
        put(root, &format!("{slot}/PARAM.SFO"), b"\0PSF");
    }
    // Pairing: this computer's identity, the devices it knows and what they last had.
    put(root, "data/sync/device.key", [7; 32]);
    put(root, "data/sync/peers/phone", b"ticket");
    put(
        root,
        &format!("data/sync/mirror/{DISC}_SAVE_3/GAME.SAV"),
        "second",
    );
    put(
        root,
        &format!("data/save-backups/{DISC}_SAVE_3/GAME.SAV"),
        "older",
    );
    put(root, "data/cache/shadercache.bin", b"shaders");
    put(root, "data/logs/log-1.txt", b"before");
    put(root, "backups/saves-1-play.zip", b"PK");
    // A release's build, and two made here; the newest plays.
    for (build, notes) in [
        ("v107-u120", "a release's"),
        ("v200-u120", "made here"),
        ("v201-u120", "made here, newer"),
    ] {
        put(root, &format!("builds/{build}/{GAME_EXE}"), build);
        put(root, &format!("builds/{build}/README.txt"), notes);
        put(root, &format!("builds/{build}/lib/more.bin"), build);
    }
    put(root, "builds/current.txt", "201\r\n");
    put(root, "builds/notes of mine.txt", "mine");
    put(
        root,
        "mods/mine/mod.json",
        r#"{"id":"mine","name":"Mine","settings":{"MY_MOD_SAYS":"5"}}"#,
    );
    put(root, "mods/mine/files/PS3_GAME/USRDIR/a.txt", "a");
}

/// Every file under `root` with its bytes, and every folder.
pub fn everything(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut all = BTreeMap::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            let name = p.strip_prefix(root).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                all.insert(name, None);
                dirs.push(p);
            } else {
                all.insert(name, Some(fs::read(&p).unwrap()));
            }
        }
    }
    all
}

fn folder(name: &str) -> PathBuf {
    let t = std::env::temp_dir().join(format!("aph-carry-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&t);
    let root = t.join("Aphelion");
    a_players_folder(&root);
    root
}

#[test]
fn opening_the_launcher_changes_nothing_of_the_players() {
    opens_untouched("open", &[&ACIT]);
}

/// Nor with every game on the list: the others' folders appear when they are added.
#[test]
fn nor_does_a_launcher_with_more_games() {
    opens_untouched("four", &ALL);
}

fn opens_untouched(name: &str, games: &[&'static GameProfile]) {
    let root = folder(name);
    let before = everything(&root);
    let games: Vec<_> = games
        .iter()
        .map(|p| Store::new(root.join(p.folder), p))
        .collect();
    games[0].clean_update_leftovers();
    let mut a = App::new(Gfx::new(1280.0, 720.0, 1.0), games, 0);
    for n in 1..a.games.len() {
        a.show_game(n);
        for screen in [
            app::home as fn(&mut App),
            app::setup_screen,
            app::help_screen,
        ] {
            a.go(screen);
            a.layout();
        }
    }
    a.show_game(0);
    for screen in [
        app::first_screen as fn(&mut App),
        app::home,
        app::setup_screen,
        app::settings_screen,
        app::saves_screen,
        app::backups_screen,
        app::updates_screen,
        app::mods_screen,
        app::logs_screen,
        app::help_screen,
        app::home,
    ] {
        a.go(screen);
        a.layout();
    }
    let s = a.s();
    assert!(s.game().ok, "{}", s.game().status);
    assert_eq!(s.save_slots().len(), 2);
    assert_eq!(s.builds().len(), 3);
    assert_eq!(s.current_build().dir, root.join("builds/v201-u120"));
    drop(a);
    let after = everything(&root);
    let changed: Vec<_> = before
        .iter()
        .filter(|(k, v)| after.get(*k) != Some(v))
        .map(|(k, _)| k)
        .collect();
    let new: Vec<_> = after.keys().filter(|k| !before.contains_key(*k)).collect();
    assert!(changed.is_empty(), "changed or gone: {changed:?}");
    assert!(new.is_empty(), "new: {new:?}");
    fs::remove_dir_all(root.parent().unwrap()).unwrap();
}

#[test]
fn play_starts_the_same_game_the_same_way() {
    let root = folder("play");
    let before = everything(&root);
    let mut s = Store::new(root.clone(), &ACIT);
    let c = s.command(false, false).unwrap();
    let build = root.join("builds/v201-u120");
    assert_eq!(c.get_program(), build.join(GAME_EXE));
    assert_eq!(c.get_current_dir(), Some(&*build));
    let args: Vec<_> = c.get_args().collect();
    assert_eq!(args, [root.join("data/update/EBOOT.elf")]);

    let got: BTreeMap<String, String> = c
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?.into(), v?.to_str()?.replace('\\', "/"))))
        .collect();
    let at = |p: &str| u8p(&root.join(p)).replace('\\', "/");
    let want: BTreeMap<String, String> = [
        // The player's own, known or not; an old name under its new one.
        ("APH_FPS_CAP", "120".into()),
        ("APH_SOMETHING_FROM_LATER", "on, twice".into()),
        ("MY_OWN_SWITCH", "7".into()),
        ("APH_AIM_ASSIST", "125".into()),
        ("PS3RECOMP_ODD", "a=b".into()),
        ("APH_MODS_ENABLED", "mine".into()),
        ("MY_MOD_SAYS", "5".into()),
        ("APH_BIND_L3", "Left Shift,V".into()),
        ("APH_BIND_R2", "Right Shift".into()),
        // The launcher's.
        ("APH_LAUNCHER", "1".into()),
        ("APH_GAME_VERSION", LAUNCHER_VERSION.into()),
        ("APH_SETTINGS_FILE", at("data/settings.txt")),
        ("APH_LOG_FILE", at("data/log.txt")),
        ("APH_MODS", at("mods/mine/files")),
        ("PS3_VFS_ROOT", at("game")),
        ("PS3_HDD0_ROOT", at("data/dev_hdd0_u120")),
        ("PS3_HDD0_HOME_ROOT", at("data/dev_hdd0/home")),
        (
            "PS3_UPDATE_PARAM_SFO",
            at("data/dev_hdd0_u120/game/BCUS98124/PARAM.SFO"),
        ),
        ("RSX_SHADER_CACHE", at("data/cache/shadercache.bin")),
        ("RSX_PIPELINE_CACHE", at("data/cache/pipelinecache.bin")),
        ("RSX_PIPELINE_LIST", at("data/cache/pipelinelist.bin")),
        // The pairing the player has.
        ("APH_SAVESYNC_HOME", at("data/sync")),
        ("APH_SAVESYNC_BACKUPS", at("data/save-backups")),
        (
            "APH_SAVESYNC_SAVEDATA",
            at("data/dev_hdd0/home/00000001/savedata"),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(got, want);

    // Play adds to the folder (a save backup, the update's own disk) and changes nothing in it.
    let after = everything(&root);
    for (k, v) in &before {
        assert!(after.get(k) == Some(v), "{k} changed");
    }
    fs::remove_dir_all(root.parent().unwrap()).unwrap();
}

#[test]
fn changing_one_setting_leaves_the_other_lines() {
    let root = folder("setting");
    let mut s = Store::new(root.clone(), &ACIT);
    s.settings.put("APH_FPS_CAP", "60");
    assert!(s.settings.save());
    let now = fs::read_to_string(root.join("data/settings.txt")).unwrap();
    assert_eq!(now, SETTINGS.replace("APH_FPS_CAP=120", "APH_FPS_CAP=60"));
    fs::remove_dir_all(root.parent().unwrap()).unwrap();
}
