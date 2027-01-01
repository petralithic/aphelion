//! The games the launcher plays, and the file names that differ between systems.
//!
//! Windows: `<folder>\Aphelion Launcher.exe`, `builds\vNN\ACIT.exe`.
//! macOS: `<folder>/Aphelion.app`, `builds/vNN/ACIT`. Linux: `<folder>/aphelion-launcher`,
//! `builds/vNN/ACIT`. `<folder>` holds data, game, builds, mods and backups on all of them.

use aphelion_games as games;

pub const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// A program's file name on this system.
macro_rules! program {
    ($name:literal) => {
        if cfg!(windows) {
            concat!($name, ".exe")
        } else {
            $name
        }
    };
}

/// A Crack in Time's program in `builds/vNN`.
pub const GAME_EXE: &str = program!("ACIT");

/// The launcher itself, as a release ships it.
pub const LAUNCHER_FILE: &str = if cfg!(windows) {
    "Aphelion Launcher.exe"
} else if cfg!(target_os = "macos") {
    "Aphelion.app"
} else {
    "aphelion-launcher"
};

/// Into the Nexus's program as Aphelion 1.0.1's releases had it. Its builds are `NEXUS` now.
pub const OLD_NEXUS_EXE: &str = program!("RaCNexus");

/// One disc a build is made from.
#[derive(Debug, PartialEq, Eq)]
pub struct GameDisc {
    pub id: &'static str,
    /// Its program in `builds/vNN`.
    pub exe: &'static str,
    /// The older-processor one (Windows builds without AVX2), if there is one.
    pub compat_exe: Option<&'static str>,
    /// The disc's 1.00 EBOOT.elf the build is made from.
    pub elf_sha256: &'static str,
}

/// One game the launcher plays. A Crack in Time lives in the launcher folder itself; another
/// game lives in a folder of its own beside it (`nexus/`) with the same layout.
#[derive(Debug, PartialEq, Eq)]
pub struct GameProfile {
    /// What every launcher knows about it.
    pub game: &'static games::Game,
    pub name: &'static str,
    pub full_name: &'static str,
    /// Under the launcher folder: "" = the launcher folder itself.
    pub folder: &'static str,
    pub discs: &'static [GameDisc],
    /// Save folder name prefixes.
    pub save_ids: &'static [&'static str],
    pub settings: games::Settings,
}

macro_rules! profile {
    ($game:path, $exe:expr, $compat:expr) => {
        profile!($game, $exe, $compat, $game.discs[0].program_sha256)
    };
    ($game:path, $exe:expr, $compat:expr, $elf:expr) => {
        GameProfile {
            game: &$game,
            name: $game.name,
            full_name: $game.full_name,
            folder: $game.folder,
            discs: &[GameDisc {
                id: $game.title_id(),
                exe: $exe,
                compat_exe: $compat,
                elf_sha256: $elf,
            }],
            save_ids: $game.save_ids,
            settings: $game.settings,
        }
    };
}

pub static ACIT: GameProfile = profile!(games::ACIT, GAME_EXE, Some("ACIT_compat.exe"));
pub static NEXUS: GameProfile = profile!(games::NEXUS, program!("NEXUS"), None, NEXUS_ELF_SHA256);
pub static TOD: GameProfile = profile!(games::TOD, program!("TOD"), None);
pub static QFB: GameProfile = profile!(games::QFB, program!("QFB"), None);

/// Every game, in the order of the game list. A Crack in Time is always the first.
pub static ALL: [&GameProfile; 4] = [&ACIT, &NEXUS, &TOD, &QFB];

/// The games to offer; `hidden` adds the ones that aren't finished, for tests.
pub fn offered(hidden: bool) -> impl Iterator<Item = &'static GameProfile> {
    ALL.into_iter()
        .filter(move |p| hidden || p.game.readiness != games::Readiness::Hidden)
}

/// The launcher's own version (the Updates screen compares release tags with it).
pub const LAUNCHER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Update 1.20's decrypted EBOOT.elf (USA).
#[cfg(not(test))]
pub const ELF_120_SHA256: &str = games::ACIT.program_sha256;
/// The tests' own program, [`ELF_120`], stands for it.
#[cfg(test)]
pub const ELF_120_SHA256: &str = "adf19882c06a4c1374af8c09be55ba6a3896a69b5165610a7d53b14786b608a7";
#[cfg(test)]
pub const ELF_120: &[u8] = b"\x7fELF made up, 1.20";

#[cfg(not(test))]
const NEXUS_ELF_SHA256: &str = games::NEXUS.program_sha256;
/// The tests' own program, [`NEXUS_ELF`], stands for it.
#[cfg(test)]
const NEXUS_ELF_SHA256: &str = "8f202ac26e33ac113e47d225e24fd4244133a4abd8ed63d22fdc0be06acaa715";
#[cfg(test)]
pub const NEXUS_ELF: &[u8] = b"\x7fELF\x02\x02\x01\0\0\0\0\0\0\0\0\0\0\x02\0\x15 made up, Nexus";

impl GameProfile {
    /// "BCUS98124", or "A, B or C" for a game with more.
    pub fn disc_list(&self) -> String {
        let n = self.discs.len();
        let mut s = String::new();
        for (i, d) in self.discs.iter().enumerate() {
            if i > 0 {
                s.push_str(if i + 1 == n { " or " } else { ", " });
            }
            s.push_str(d.id);
        }
        s
    }

    pub fn disc(&self, id: &str) -> Option<&GameDisc> {
        self.discs.iter().find(|d| d.id == id)
    }

    pub fn supported(&self, id: &str) -> bool {
        self.disc(id).is_some()
    }

    /// A Crack in Time syncs its saves while it runs; the launcher does it for the others.
    pub fn syncs_itself(&self) -> bool {
        self.game.id == games::ACIT.id
    }

    pub fn is_save_folder(&self, name: &str) -> bool {
        self.save_ids.iter().any(|id| name.starts_with(id))
    }

    /// The disc's program; an unknown id gets the first disc's. `compat` with no
    /// older-processor version: a name that doesn't exist, so Play says so.
    pub fn program(&self, id: &str, compat: bool) -> &'static str {
        let d = self.disc(id).unwrap_or(&self.discs[0]);
        if compat {
            d.compat_exe.unwrap_or("(no older-processor version)")
        } else {
            d.exe
        }
    }

    /// The game reads setting `key`.
    pub fn has_setting(&self, key: &str) -> bool {
        self.settings == games::Settings::All || aphelion_settings::shared(key)
    }

    /// The version it plays: "1.20".
    pub fn version(&self) -> &'static str {
        self.game
            .update
            .map_or("1.00", |u| u.app_ver.trim_start_matches('0'))
    }

    /// The folder `aphelion build` works in, under `work/`: "BCUS98124-1.20".
    pub fn work_name(&self) -> String {
        format!("{}-{}", self.game.title_id(), self.version())
    }

    /// Its disc in the player's words: "USA disc".
    pub fn disc_name(&self) -> String {
        match self.game.discs[0].region {
            "Europe" => "European disc".into(),
            r => format!("{r} disc"),
        }
    }

    pub fn is_acit(&self) -> bool {
        std::ptr::eq(self, &raw const ACIT)
    }
}

/// The screens' wording is written once, the Windows way (`data\settings.txt`, `ACIT.exe`,
/// "this PC", Explorer); elsewhere it reads the local way.
pub fn ui_text(s: &str) -> std::borrow::Cow<'_, str> {
    if cfg!(windows) {
        return std::borrow::Cow::Borrowed(s);
    }
    let (pc, files) = if cfg!(target_os = "macos") {
        ("this Mac", "Finder")
    } else {
        ("this computer", "the file manager")
    };
    std::borrow::Cow::Owned(
        s.replace("Aphelion Launcher.exe", LAUNCHER_FILE)
            .replace("ACIT.exe", GAME_EXE)
            .replace("tar.exe", "tar")
            .replace("this PC", pc)
            .replace("Explorer", files)
            .replace('\\', "/"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The build puts these names in `builds/vNN`; the shared list has them without `.exe`.
    #[test]
    fn programs_are_the_ones_in_the_game_list() {
        assert!(ALL.iter().map(|p| p.game).eq(games::GAMES.iter()));
        for p in ALL {
            assert_eq!(p.discs[0].exe, format!("{}{EXE}", p.game.exe));
        }
    }

    /// A Crack in Time comes first; the other three are offered as early versions.
    #[test]
    fn all_four_games_are_offered() {
        assert!(offered(false).eq(ALL));
        assert_eq!(offered(true).count(), 4);
        assert_eq!((ACIT.version(), NEXUS.version()), ("1.20", "1.00"));
        assert_eq!(QFB.disc_name(), "European disc");
    }

    #[test]
    fn disc_lists_read_naturally() {
        assert_eq!(ACIT.disc_list(), "BCUS98124");
        assert_eq!(NEXUS.disc_list(), "BCUS99245");
        assert!(ACIT.is_acit() && !NEXUS.is_acit());
        assert_eq!(
            NEXUS.program("BCUS99245", true),
            "(no older-processor version)"
        );
        assert_eq!(ACIT.program("XXXX", false), GAME_EXE);
    }

    #[cfg(not(windows))]
    #[test]
    fn ui_text_speaks_the_local_way() {
        assert_eq!(
            ui_text("data\\settings.txt in ACIT.exe"),
            "data/settings.txt in ACIT"
        );
    }
}
