//! The games the launcher plays, and the file names that differ between systems.
//!
//! Windows: `<folder>\Aphelion Launcher.exe`, `builds\vNN\ACIT.exe`.
//! macOS: `<folder>/Aphelion.app`, `builds/vNN/ACIT`. Linux: `<folder>/aphelion-launcher`,
//! `builds/vNN/ACIT`. `<folder>` holds data, game, builds, mods and backups on all of them.

pub const EXE: &str = if cfg!(windows) { ".exe" } else { "" };

/// The game's program in `builds/vNN`.
pub const GAME_EXE: &str = if cfg!(windows) { "ACIT.exe" } else { "ACIT" };

/// The launcher itself, as a release ships it.
pub const LAUNCHER_FILE: &str = if cfg!(windows) {
    "Aphelion Launcher.exe"
} else if cfg!(target_os = "macos") {
    "Aphelion.app"
} else {
    "aphelion-launcher"
};

pub const NEXUS_EXE: &str = if cfg!(windows) {
    "RaCNexus.exe"
} else {
    "RaCNexus"
};

/// One disc a build is made from.
#[derive(Debug)]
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
#[derive(Debug)]
pub struct GameProfile {
    pub name: &'static str,
    pub full_name: &'static str,
    /// Under the launcher folder: "" = the launcher folder itself.
    pub folder: &'static str,
    pub discs: &'static [GameDisc],
    /// Save folder name prefixes.
    pub save_ids: &'static [&'static str],
}

pub static ACIT: GameProfile = GameProfile {
    name: "A Crack in Time",
    full_name: "Ratchet & Clank Future: A Crack in Time",
    folder: "",
    discs: &[GameDisc {
        id: "BCUS98124",
        exe: GAME_EXE,
        compat_exe: Some("ACIT_compat.exe"),
        elf_sha256: "406bded328d9dbdfa9684ed392554ca34c76f4ed95aa21685f622d3ab2b04592",
    }],
    save_ids: &["BCUS98124", "BCES00511"],
};

pub static NEXUS: GameProfile = GameProfile {
    name: "Into the Nexus",
    full_name: "Ratchet & Clank: Into the Nexus",
    folder: "nexus",
    discs: &[GameDisc {
        id: "BCUS99245",
        exe: NEXUS_EXE,
        compat_exe: None,
        elf_sha256: "ca1a1a293d211095fc834eaaa10cd5fa9248b0e0328919fdeadeed1675c52c3f",
    }],
    save_ids: &["BCUS99245", "NPUA80908"],
};

/// The launcher's own version (the Updates screen compares release tags with it).
pub const LAUNCHER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Update 1.20's decrypted EBOOT.elf (USA).
#[cfg(not(test))]
pub const ELF_120_SHA256: &str = "dd304912f85cb9afc344f4a0d4e071d05a08b2af8de216d458b26060417549ad";
/// The tests' own program, [`ELF_120`], stands for it.
#[cfg(test)]
pub const ELF_120_SHA256: &str = "adf19882c06a4c1374af8c09be55ba6a3896a69b5165610a7d53b14786b608a7";
#[cfg(test)]
pub const ELF_120: &[u8] = b"\x7fELF made up, 1.20";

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
