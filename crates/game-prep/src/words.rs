//! What the player reads while the files are fetched and when that ends early. The desktop
//! launcher and the Android app say the same.

pub const READING_KEYS: &str = "Reading the keys from RPCS3's public source code";
pub const PREPARING_UPDATE: &str = "Preparing the update";

pub const STOPPED: &str = "Stopped. What was downloaded is kept.";
pub const SONY_OFFLINE: &str =
    "Couldn't reach Sony's servers. Check the connection, then carry on.";
pub const SONY_CUT: &str =
    "The download from Sony's servers kept stopping. Carry on goes on from where it was.";
pub const SONY_GONE: &str =
    "Sony's servers don't have update 1.20 any more. Add the files yourself.";
pub const GITHUB_OFFLINE: &str = "Couldn't reach GitHub, where RPCS3's public source code is. Check the connection, then carry on.";
pub const KEYS_CHANGED: &str = "RPCS3's public source code has changed, and this Aphelion can't read the keys from it. A newer Aphelion probably can: look for one, or add the files yourself.";
pub const CANT_PREPARE: &str =
    "The files are here, but Aphelion couldn't prepare them. Try again, or add them yourself.";

/// For a `.pkg` the player added that isn't the one Aphelion needs. `name` is the file's.
#[must_use]
pub fn another_package(name: &str) -> String {
    format!(
        "{name} isn't update 1.20 of the USA disc (BCUS98124), or it is only partly copied. That one is 14.6 MB, and its name ends in A0120-V0101-PE.pkg when it comes from Sony."
    )
}

/// Under way: `done` of `total` bytes of the update.
#[must_use]
pub fn downloading(done: u64, total: u64) -> String {
    let megabytes = |b: u64| (b + 500_000) / 1_000_000;
    format!(
        "Downloading update 1.20, {} of {} MB",
        megabytes(done),
        megabytes(total)
    )
}

/// GitHub's short pauses are sat through.
#[must_use]
pub fn short_wait(left: std::time::Duration) -> String {
    format!("GitHub asked for a short wait: {} s", left.as_secs().max(1))
}
