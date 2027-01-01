//! Test saves: one save for every level and area of a game, made from one real save, so a test
//! can open any place directly (docs/test-saves.md).
//!
//! This is the part every game shares: which places there are, the checks before and after an
//! edit, the output folder and its manifest. A game adds a [`TestSaves`] with its own map of the
//! save and one line in [`games`].

use std::fs;
use std::path::{Component, Path, PathBuf};

/// A place a test save can open: a level, or one area (checkpoint, spawn point) of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// The game's own number for the level.
    pub level: u32,
    /// The level in file names: lower-case letters, digits and `-`.
    pub level_slug: &'static str,
    /// The level as a player knows it.
    pub level_name: &'static str,
    /// The area, spelled as `level_slug` is; empty for the level's own start.
    pub area: &'static str,
}

impl Place {
    /// The folder this place's save goes in, named as `aph-route tour` looks for it.
    #[must_use]
    pub fn folder(&self) -> String {
        let mut s = format!("warp-{:02}-{}", self.level, self.level_slug);
        if !self.area.is_empty() {
            s.push('-');
            s.push_str(self.area);
        }
        s
    }
}

/// One game's part of the test-save tool.
pub trait TestSaves: Sync {
    /// The name on the command line and in the manifest (`acit`).
    fn name(&self) -> &'static str;

    /// The save's file in its slot folder.
    fn file(&self) -> &'static str {
        "GAME.SAV"
    }

    /// Refuses everything but the exact size and version the map was made from.
    ///
    /// # Errors
    /// What is wrong with the save.
    fn check(&self, save: &[u8]) -> Result<(), String>;

    /// The mapped fields as text.
    fn dump(&self, save: &[u8]) -> String;

    /// Every place a save can be made for, each with its own [`Place::folder`].
    fn places(&self) -> Vec<Place>;

    /// Edits `save` (already checked) to open at `place`. Returns what was set, one entry per
    /// field, for the manifest.
    ///
    /// # Errors
    /// The base save can't be made to open there.
    fn make(&self, save: &mut [u8], place: &Place) -> Result<Vec<String>, String>;
}

/// The games with test saves. Add a game here.
#[must_use]
pub fn games() -> &'static [&'static dyn TestSaves] {
    &[
        &crate::warp::Acit,
        &crate::qfb::Qfb,
        &crate::nexus::Nexus,
        &crate::tod::Tod,
    ]
}

/// The game called `name`.
///
/// # Errors
/// No such game; the message names those there are.
pub fn game(name: &str) -> Result<&'static dyn TestSaves, String> {
    games()
        .iter()
        .copied()
        .find(|g| g.name() == name)
        .ok_or_else(|| {
            let known: Vec<_> = games().iter().map(|g| g.name()).collect();
            format!(
                "{name}: no test saves for this game (there are: {})",
                known.join(", ")
            )
        })
}

/// One save of a set.
#[derive(Clone, Debug)]
pub struct Made {
    pub place: Place,
    pub bytes: Vec<u8>,
    pub set: Vec<String>,
}

/// Makes the saves for every place, or only those of `level` (its number or slug), in memory.
///
/// # Errors
/// The base is not a save the game's map covers, no place matches, or an edit left something
/// the game's own check refuses.
pub fn make_all(
    game: &dyn TestSaves,
    base: &[u8],
    level: Option<&str>,
) -> Result<Vec<Made>, String> {
    game.check(base).map_err(|e| format!("base save: {e}"))?;
    let mut made: Vec<Made> = Vec::new();
    for place in game.places() {
        if level.is_some_and(|l| l != place.level_slug && l.parse() != Ok(place.level)) {
            continue;
        }
        let folder = place.folder();
        if made.iter().any(|m| m.place.folder() == folder) {
            return Err(format!("{folder}: two places with one name"));
        }
        let mut bytes = base.to_vec();
        let set = game
            .make(&mut bytes, &place)
            .and_then(|set| game.check(&bytes).map(|()| set))
            .map_err(|e| format!("{folder}: {e}"))?;
        made.push(Made { place, bytes, set });
    }
    if made.is_empty() {
        return Err(level.map_or_else(
            || "no places".to_owned(),
            |l| format!("{l}: not a level (see test-saves --list {})", game.name()),
        ));
    }
    Ok(made)
}

/// Refuses a folder a test save must never land in: a console's own savedata, or one that
/// already holds something. `out` may not exist yet, so its nearest real parent is resolved.
fn check_out(out: &Path) -> Result<(), String> {
    let full = std::path::absolute(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let real = full
        .ancestors()
        .find_map(|a| fs::canonicalize(a).ok())
        .unwrap_or_default();
    let savedata = |p: &Path| {
        p.components().any(
            |c| matches!(c, Component::Normal(n) if n.to_string_lossy().eq_ignore_ascii_case("savedata")),
        )
    };
    if savedata(&full) || savedata(&real) {
        return Err(format!(
            "{}: a savedata folder holds real saves; name another folder",
            out.display()
        ));
    }
    match fs::read_dir(out) {
        Ok(mut d) => match d.next() {
            Some(_) => Err(format!("{}: not empty", out.display())),
            None => Ok(()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", out.display())),
    }
}

/// Makes a set of test saves in the new or empty folder `out` and returns how many.
///
/// `base` is a slot folder or the save file alone. Each place gets `warp-NN-place/seed/`, with
/// the base's other files (`PARAM.SFO`, the icon) beside the save. `manifest.tsv` is written
/// last, so a set without one is unfinished.
///
/// # Errors
/// Any refusal, before anything is written; or a file error.
pub fn write_set(
    game: &dyn TestSaves,
    base: &Path,
    out: &Path,
    level: Option<&str>,
) -> Result<usize, String> {
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    check_out(out)?;
    let slot = base.is_dir();
    let file = if slot {
        base.join(game.file())
    } else {
        base.to_owned()
    };
    let save = fs::read(&file).map_err(|e| at(&file, e))?;
    let made = make_all(game, &save, level)?;
    let mut beside: Vec<PathBuf> = Vec::new();
    if slot {
        for f in fs::read_dir(base).map_err(|e| at(base, e))? {
            let p = f.map_err(|e| at(base, e))?.path();
            if p.is_file() && p != file {
                beside.push(p);
            }
        }
    }
    let mut manifest = String::from("file\tgame\tlevel\tlevel name\tarea\tset\n");
    for m in &made {
        let folder = m.place.folder();
        let dir = out.join(&folder).join("seed");
        fs::create_dir_all(&dir).map_err(|e| at(&dir, e))?;
        for p in &beside {
            let to = dir.join(p.file_name().unwrap_or_default());
            fs::copy(p, &to).map_err(|e| at(&to, e))?;
        }
        let to = dir.join(game.file());
        fs::write(&to, &m.bytes).map_err(|e| at(&to, e))?;
        manifest.push_str(&row(game, m));
    }
    let to = out.join("manifest.tsv");
    fs::write(&to, manifest).map_err(|e| at(&to, e))?;
    Ok(made.len())
}

/// A save's line in the manifest. Tabs and line ends inside a value become spaces.
fn row(game: &dyn TestSaves, m: &Made) -> String {
    let cells = [
        format!("{}/seed/{}", m.place.folder(), game.file()),
        game.name().to_owned(),
        m.place.level.to_string(),
        m.place.level_name.to_owned(),
        m.place.area.to_owned(),
        m.set.join("; "),
    ];
    cells.map(|c| c.replace(['\t', '\n', '\r'], " ")).join("\t") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up game: byte 0 is the version, 1 the level, 2 the area.
    struct Toy;

    impl TestSaves for Toy {
        fn name(&self) -> &'static str {
            "toy"
        }
        fn check(&self, b: &[u8]) -> Result<(), String> {
            (b.len() == 4 && b[0] == 7)
                .then_some(())
                .ok_or_else(|| "not a toy save".to_owned())
        }
        fn dump(&self, b: &[u8]) -> String {
            format!("{b:?}")
        }
        fn places(&self) -> Vec<Place> {
            let p = |level, level_slug, area| Place {
                level,
                level_slug,
                level_name: "A\tplace",
                area,
            };
            vec![p(1, "hill", ""), p(1, "hill", "cave"), p(12, "sea", "")]
        }
        fn make(&self, b: &mut [u8], place: &Place) -> Result<Vec<String>, String> {
            b[1] = u8::try_from(place.level).map_err(|e| e.to_string())?;
            b[2] = u8::from(!place.area.is_empty());
            Ok(vec![format!("level {}", b[1]), format!("area {}", b[2])])
        }
    }

    /// A game whose edit breaks the save.
    struct Broken;

    impl TestSaves for Broken {
        fn name(&self) -> &'static str {
            "broken"
        }
        fn check(&self, b: &[u8]) -> Result<(), String> {
            Toy.check(b)
        }
        fn dump(&self, b: &[u8]) -> String {
            Toy.dump(b)
        }
        fn places(&self) -> Vec<Place> {
            Toy.places()
        }
        fn make(&self, b: &mut [u8], _: &Place) -> Result<Vec<String>, String> {
            b[0] = 0;
            Ok(Vec::new())
        }
    }

    struct Tmp(PathBuf);

    impl Tmp {
        fn new(name: &str) -> Self {
            let d =
                std::env::temp_dir().join(format!("aph-testsave-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }

    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_set_has_a_slot_for_every_place_and_a_manifest() {
        let t = Tmp::new("set");
        let (base, out) = (t.0.join("base"), t.0.join("out"));
        fs::create_dir(&base).unwrap();
        fs::write(base.join("GAME.SAV"), [7, 0, 0, 9]).unwrap();
        fs::write(base.join("PARAM.SFO"), "sfo").unwrap();
        assert_eq!(write_set(&Toy, &base, &out, None), Ok(3));
        let cave = out.join("warp-01-hill-cave/seed");
        assert_eq!(fs::read(cave.join("GAME.SAV")).unwrap(), [7, 1, 1, 9]);
        assert_eq!(fs::read(cave.join("PARAM.SFO")).unwrap(), b"sfo");
        assert_eq!(
            fs::read(base.join("GAME.SAV")).unwrap(),
            [7, 0, 0, 9],
            "base untouched"
        );
        let m = fs::read_to_string(out.join("manifest.tsv")).unwrap();
        assert_eq!(m.lines().count(), 4);
        assert_eq!(
            m.lines().nth(2),
            Some("warp-01-hill-cave/seed/GAME.SAV\ttoy\t1\tA place\tcave\tlevel 1; area 1")
        );
        assert!(
            write_set(&Toy, &base, &out, None)
                .unwrap_err()
                .contains("not empty"),
            "a set is never written over"
        );
    }

    #[test]
    fn one_level_by_number_or_name() {
        let base = [7, 0, 0, 0];
        let n = |l| make_all(&Toy, &base, Some(l)).map(|m| m.len());
        assert_eq!(n("1"), Ok(2));
        assert_eq!(n("hill"), Ok(2));
        assert_eq!(n("12"), Ok(1));
        assert!(n("moon").unwrap_err().contains("not a level"));
    }

    #[test]
    fn refusals_write_nothing() {
        let t = Tmp::new("refuse");
        let (file, out) = (t.0.join("GAME.SAV"), t.0.join("out"));
        fs::write(&file, [8, 0, 0, 0]).unwrap();
        assert!(
            write_set(&Toy, &file, &out, None)
                .unwrap_err()
                .contains("not a toy save")
        );
        fs::write(&file, [7, 0, 0, 0]).unwrap();
        assert!(
            write_set(&Broken, &file, &out, None)
                .unwrap_err()
                .contains("not a toy save")
        );
        assert!(!out.exists());
        let real = t.0.join("home/00000001/SaveData/set");
        assert!(
            write_set(&Toy, &file, &real, None)
                .unwrap_err()
                .contains("real saves")
        );
        assert!(!real.exists());
    }

    #[test]
    fn every_game_has_plain_and_unique_folder_names() {
        for g in games() {
            assert!(game(g.name()).is_ok());
            let mut names: Vec<_> = g.places().iter().map(Place::folder).collect();
            for n in &names {
                assert!(
                    n.bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'),
                    "{n}"
                );
            }
            let all = names.len();
            names.sort();
            names.dedup();
            assert_eq!(names.len(), all, "{}", g.name());
            assert!(g.check(&[]).is_err(), "an empty file is refused");
        }
        assert!(game("nope").is_err());
    }
}
