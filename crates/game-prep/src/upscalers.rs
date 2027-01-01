//! The upscalers' libraries their makers give out: one version of each, from the maker's own
//! repository. They are never part of Aphelion. The player reads the maker's terms and agrees to
//! them before [`get`] is called, or gives a copy of their own ([`crate::download::given`]).

use crate::download::{self, Pinned, Sum};
use crate::{Error, Result, Step};
use std::path::{Path, PathBuf};

/// A maker's library for Windows on x86-64.
#[derive(Clone, Copy, Debug)]
pub struct Upscaler {
    /// The value of the setting [`KEY`].
    pub key: &'static str,
    pub name: &'static str,
    pub maker: &'static str,
    /// The maker's terms for this very version, for the player to read.
    pub terms: &'static str,
    /// Another site and its page to get it from by hand, for [`crate::download::given`]. That site checks that
    /// a person asks, so it is for the player's browser, not for [`get`].
    pub page: Option<(&'static str, &'static str)>,
    pub version: &'static str,
    /// Which graphics cards it is for, for the player.
    pub cards: &'static str,
    /// Our library, beside the game's program, that loads the maker's (Perihelion's `upscale-link`).
    pub ours: &'static str,
    /// The variable that tells ours where the maker's is.
    pub told: &'static str,
    pub file: Pinned,
}

/// The setting that says which one the game uses. Anything but a [`Upscaler::key`] is none.
pub const KEY: &str = "APH_UPSCALER";

pub const ALL: [&Upscaler; 3] = [&DLSS, &XESS, &FSR];

/// The one a value of [`KEY`] means.
#[must_use]
pub fn of(value: &str) -> Option<&'static Upscaler> {
    let value = value.trim();
    ALL.into_iter().find(|u| u.key.eq_ignore_ascii_case(value))
}

/// Where the makers' libraries are kept, under the player's data.
#[must_use]
pub fn dir(data: &Path) -> PathBuf {
    data.join("upscalers")
}

impl Upscaler {
    /// Whether the maker's library is in `dir`. [`get`] and `given` put only a whole and right one there.
    #[must_use]
    pub fn is_in(&self, dir: &Path) -> bool {
        dir.join(self.file.name)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() == self.file.size)
    }

    #[must_use]
    pub fn megabytes(&self) -> String {
        format!("{} MB", megabytes(self.file.size))
    }

    /// The variables that make the program in `program` use it. None when a file is missing: the game then runs
    /// without.
    #[must_use]
    pub fn told(&self, program: &Path, data: &Path) -> Option<[(&'static str, PathBuf); 2]> {
        let (ours, dir) = (program.join(self.ours), dir(data));
        (ours.is_file() && self.is_in(&dir))
            .then(|| [("PH_UPSCALER", ours), (self.told, dir.join(self.file.name))])
    }
}

const fn megabytes(bytes: u64) -> u64 {
    (bytes + 500_000) / 1_000_000
}

pub const DLSS: Upscaler = Upscaler {
    key: "dlss",
    name: "DLSS",
    maker: "NVIDIA",
    terms: "https://github.com/NVIDIA/DLSS/blob/v310.9.16/LICENSE.txt",
    page: Some((
        "TechPowerUp",
        "https://www.techpowerup.com/download/nvidia-dlss-dll/",
    )),
    version: "310.9.16",
    cards: "For GeForce RTX cards",
    ours: "aphelion_dlss.dll",
    told: "PH_DLSS",
    file: Pinned {
        url: "https://raw.githubusercontent.com/NVIDIA/DLSS/v310.9.16/lib/Windows_x86_64/rel/nvngx_dlss.dll",
        name: "nvngx_dlss.dll",
        size: 58_956_912,
        sum: Sum::Git("23c4672e4a31ef303e8f98ff4f0d146bd1718ccf"),
        redirects: 0,
    },
};

pub const XESS: Upscaler = Upscaler {
    key: "xess",
    name: "XeSS",
    maker: "Intel",
    terms: "https://github.com/intel/xess/blob/v3.0.2/LICENSE.txt",
    page: None,
    version: "3.0.2",
    cards: "For most recent cards",
    ours: "upscale_xess.dll",
    told: "PH_XESS",
    file: Pinned {
        url: "https://raw.githubusercontent.com/intel/xess/v3.0.2/bin/libxess.dll",
        name: "libxess.dll",
        size: 77_795_704,
        sum: Sum::Git("548837c12b215d189884d54db0a480cd3bf2bfd1"),
        redirects: 0,
    },
};

/// The last with a library for Vulkan of AMD's own. It works on every maker's cards.
pub const FSR: Upscaler = Upscaler {
    key: "fsr",
    name: "FSR",
    maker: "AMD",
    terms: "https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/v1.1.4/LICENSE.txt",
    page: None,
    version: "1.1.4",
    cards: "For cards of every maker",
    ours: "upscale_fsr.dll",
    told: "PH_FSR",
    file: Pinned {
        url: "https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v1.1.4/PrebuiltSignedDLL/amd_fidelityfx_vk.dll",
        name: "amd_fidelityfx_vk.dll",
        size: 9_332_432,
        sum: Sum::Git("6efacc57a9ec40aa49067535df402e371730e996"),
        redirects: 0,
    },
};

/// Gets the library into `dir` and returns its path. One already there is used as it is. `tick` is
/// told the bytes done and their total, and answers false to cancel.
pub fn get(what: &Upscaler, dir: &Path, tick: &mut dyn FnMut(u64, u64) -> bool) -> Result<PathBuf> {
    // The steps are the game update's; this download is none of them, and `tick` isn't told one.
    download::get(
        &what.file,
        dir,
        Step::DownloadUpdate,
        &mut |_, done, total| tick(done, total),
    )
}

/// Under way: `done` of `total` bytes.
#[must_use]
pub fn downloading(what: &Upscaler, done: u64, total: u64) -> String {
    format!(
        "Downloading {} from {}, {} of {} MB",
        what.name,
        what.maker,
        megabytes(done),
        megabytes(total)
    )
}

/// Why it ended early, for the player.
#[must_use]
pub fn ended(what: &Upscaler, why: &Error) -> String {
    let Upscaler { name, maker, .. } = what;
    match why {
        Error::Cancelled => crate::words::STOPPED.into(),
        Error::Offline => format!(
            "Couldn't reach GitHub, where {maker} keeps {name}. Check the connection, then try again."
        ),
        Error::Interrupted => {
            "The download kept stopping. Trying again goes on from where it was.".into()
        }
        Error::Gone => format!(
            "{maker} doesn't offer this version of {name} any more. A newer Aphelion may have another, or choose a file you have."
        ),
        Error::WrongFile => format!("That isn't the version of {name} this Aphelion works with."),
        Error::DiskFull => format!("There isn't enough free space for {name}."),
        Error::Redirected => {
            "The network answered with a page of its own. Sign in to it, then try again.".into()
        }
        Error::Http(_) | Error::Busy(_) => {
            "GitHub can't send the file right now. Try again later.".into()
        }
        Error::Failed(said) => said.clone(),
        Error::Io(e) => format!("Couldn't save {name}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Terms of another version than the file's would be the wrong ones to agree to.
    #[test]
    fn terms_and_file_are_the_makers_own_and_of_one_version() {
        for u in [DLSS, XESS, FSR] {
            let from = |url: &'static str, host: &str| -> Vec<&'static str> {
                url.strip_prefix(host).unwrap().split('/').collect()
            };
            let file = from(u.file.url, "https://raw.githubusercontent.com/");
            let terms = from(u.terms, "https://github.com/");
            assert_eq!(file[..2], terms[..2], "{}: repository", u.name);
            assert_eq!(file[2], terms[3], "{}: version", u.name);
            assert_eq!(file.last(), Some(&u.file.name));
            assert_eq!(file[2], format!("v{}", u.version));
            assert_eq!(of(u.key).map(|o| o.name), Some(u.name));
        }
    }

    #[test]
    fn the_game_is_told_only_of_files_that_are_there() {
        let t = std::env::temp_dir().join(format!("aphelion-told-{}", std::process::id()));
        let (program, data) = (t.join("build"), t.join("data"));
        std::fs::create_dir_all(&program).unwrap();
        std::fs::create_dir_all(dir(&data)).unwrap();
        std::fs::write(program.join(FSR.ours), b"").unwrap();
        let theirs = dir(&data).join(FSR.file.name);
        std::fs::write(&theirs, b"a part").unwrap();
        assert!(FSR.told(&program, &data).is_none(), "cut short");
        let whole = std::fs::File::create(&theirs).unwrap();
        whole.set_len(FSR.file.size).unwrap();
        let told = FSR.told(&program, &data).unwrap();
        assert_eq!(
            told,
            [("PH_UPSCALER", program.join(FSR.ours)), ("PH_FSR", theirs)]
        );
        assert!(XESS.told(&program, &data).is_none());
        assert!(of("off").is_none() && of("").is_none());
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn the_player_is_told_who_it_comes_from() {
        assert_eq!(
            downloading(&XESS, 38_900_000, XESS.file.size),
            "Downloading XeSS from Intel, 39 of 78 MB"
        );
        assert!(ended(&DLSS, &Error::Offline).contains("NVIDIA"));
    }

    /// Live: `cargo test -p aphelion-game-prep -- --ignored still_serve`. There is none for DLSS, since
    /// whoever runs it would have to agree to NVIDIA's terms first.
    #[test]
    #[ignore = "downloads 87 MB from GitHub"]
    fn intel_and_amd_still_serve_the_pinned_files() {
        let dir = std::env::temp_dir().join(format!("aphelion-upscalers-{}", std::process::id()));
        let got = [XESS, FSR].map(|u| get(&u, &dir, &mut |_, _| true));
        std::fs::remove_dir_all(&dir).unwrap();
        for g in got {
            g.unwrap();
        }
    }
}
