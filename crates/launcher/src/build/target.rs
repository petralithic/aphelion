//! What `aphelion build` makes. Targets are chosen here only: a new one adds its variant, its
//! flag and name below, and its arm in `build::run`; everything before (the game data check,
//! the toolchain, the lift) is shared.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Target {
    /// The game for this computer, installed as builds/latest.
    #[default]
    Desktop,
    /// The Android APK, saved to share or installed over USB.
    Android,
    /// The web version, for `aphelion serve`.
    Web,
    /// The iPhone and iPad app, to sign and install yourself.
    Ios,
    /// The same app for the iOS Simulator.
    IosSimulator,
}

impl Target {
    pub const ALL: [Self; 5] = [
        Self::Desktop,
        Self::Android,
        Self::Web,
        Self::Ios,
        Self::IosSimulator,
    ];

    /// The `aphelion build` flag that picks it (the desktop build is the default).
    pub const fn flag(self) -> Option<&'static str> {
        match self {
            Self::Desktop => None,
            Self::Android => Some("--android"),
            Self::Web => Some("--web"),
            Self::Ios => Some("--ios"),
            Self::IosSimulator => Some("--ios-simulator"),
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Android => "Android",
            Self::Web => "web",
            Self::Ios => "iOS",
            Self::IosSimulator => "iOS Simulator",
        }
    }

    pub fn from_flag(flag: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.flag() == Some(flag))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_round_trip() {
        for t in Target::ALL {
            if let Some(f) = t.flag() {
                assert_eq!(Target::from_flag(f), Some(t));
            }
        }
        assert_eq!(Target::from_flag("--what"), None);
    }
}
