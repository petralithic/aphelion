//! The translator's own tables name the same games as `crates/games`, which the launchers read.

use aphelion_games::{ACIT, GAMES};
use std::path::Path;

/// A Crack in Time's executables are in games/acit/versions/profiles.json.
#[test]
fn a_crack_in_times_profiles_are_the_launchers() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../versions/profiles.json");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let elf = |id: String| {
        let all = json["profiles"].as_array().unwrap();
        let p = all.iter().find(|p| p["id"] == id.as_str());
        p.unwrap_or_else(|| panic!("no profile {id}"))["elf_sha256"].clone()
    };
    for disc in ACIT.discs {
        assert_eq!(elf(format!("{}-1.00", disc.title_id)), disc.program_sha256);
    }
    let update = ACIT.update.unwrap();
    let id = format!("{}-1.20", update.title_id);
    assert_eq!(update.app_ver, "01.20");
    assert_eq!(id, acit_lift::spu::UPDATE);
    assert_eq!(elf(id), ACIT.program_sha256);
}

/// games/acit/game/CMakeLists.txt names a build's program after its folder, in capitals.
#[test]
fn a_program_is_named_after_its_games_folder() {
    for g in &GAMES {
        assert_eq!(g.exe, g.id.to_uppercase());
    }
}

/// The other games' are in their own games/<id>/game.toml.
#[test]
fn every_other_games_description_is_the_launchers() {
    let games = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for g in GAMES.iter().filter(|g| g.id != ACIT.id) {
        let t = acit_lift::game::Game::load(&games.join(g.id)).unwrap();
        assert_eq!(
            (t.title.as_str(), t.title_id.as_str()),
            (g.full_name, g.title_id())
        );
        assert_eq!(t.elf_sha256, g.program_sha256, "{}", g.id);
        // Each plays its disc as it is.
        assert_eq!((t.version.as_str(), g.update), ("1.00", None));
    }
}
