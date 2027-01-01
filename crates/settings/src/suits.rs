//! The graphics preset that suits a device, from what the device says of itself.

use std::fmt::Write as _;

/// What is known of the device. Nothing known is `None`, and decides nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    /// A phone or a tablet: it has no fan, so it starts no higher than Medium.
    pub phone: bool,
    pub memory_mb: Option<u64>,
    /// Cores at least half as fast as the fastest.
    pub fast_cores: Option<usize>,
    /// The graphics chip as its driver names it.
    pub gpu: Option<String>,
    pub kind: Kind,
    /// The graphics card's own memory.
    pub video_mb: Option<u64>,
    /// The screen's height in real pixels, and its refresh rate.
    pub screen: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// A card with memory of its own.
    Discrete,
    /// Part of the processor.
    Integrated,
    /// Drawn by the processor.
    Software,
    #[default]
    Unknown,
}

/// From the lightest to the heaviest; the names are the preset row's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Preset {
    Minimum,
    Low,
    Medium,
    High,
    Ultra,
}

impl Preset {
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Minimum => "minimum",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
        }
    }

    /// The settings it makes, from the menu's own row.
    #[must_use]
    pub fn sets(self) -> &'static [(&'static str, &'static str)] {
        crate::menu::MENU
            .iter()
            .filter(|r| r.key == "preset")
            .flat_map(|r| r.bundle)
            .find(|b| b.0 == self.id())
            .map_or(&[], |b| b.1)
    }
}

/// The preset for `d`: what its graphics chip carries, no more than its memory, processor and
/// screen have a use for. None for a computer whose graphics chip isn't known.
#[must_use]
pub fn preset(d: &Device) -> Option<Preset> {
    let name = d.gpu.as_deref().unwrap_or_default().to_ascii_lowercase();
    let chip = match d.kind {
        Kind::Software => Some(Preset::Minimum),
        _ if d.phone => Some(phone_chip(&name).unwrap_or(Preset::Medium)),
        _ if name.contains("apple") => Some(apple_chip(&name)),
        Kind::Discrete => Some(match d.video_mb {
            Some(7000..) => Preset::Ultra,
            Some(3500..) | None => Preset::High,
            Some(1800..) => Preset::Medium,
            Some(_) => Preset::Low,
        }),
        Kind::Integrated => Some(
            if ["hd graphics", "uhd", "vega 3"]
                .iter()
                .any(|n| name.contains(n))
            {
                Preset::Low
            } else {
                Preset::Medium
            },
        ),
        Kind::Unknown => None,
    }?;
    let mut most = vec![chip];
    if d.phone {
        most.push(Preset::Medium);
        // Two fast cores are a small phone chip's, such as the Helio G99, whatever its memory.
        most.extend(d.fast_cores.filter(|n| *n < 4).map(|_| Preset::Minimum));
        most.extend(d.memory_mb.filter(|m| *m < 5500).map(|_| Preset::Low));
    } else {
        most.extend(d.memory_mb.filter(|m| *m < 7000).map(|_| Preset::Medium));
        most.extend(d.fast_cores.filter(|n| *n < 4).map(|_| Preset::Medium));
    }
    if let Some((height, hz)) = d.screen {
        // Ultra draws 1408 lines and High 1056: more than the screen has is thrown away.
        most.push(match height {
            1200.. => Preset::Ultra,
            900.. => Preset::High,
            _ => Preset::Medium,
        });
        // A fast screen is there for frames. Only a large card or chip has both.
        let large = d.video_mb.map_or_else(
            || name.contains("max") || name.contains("ultra"),
            |m| m >= 11_000,
        );
        if hz >= 120 && !large {
            most.push(Preset::High);
        }
    }
    most.into_iter().min()
}

/// A name's first number after `word`.
fn number(name: &str, word: &str) -> Option<u32> {
    let rest = name.split_once(word)?.1;
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// A phone's chip. None for one that isn't known: a new one, more likely than an old one.
fn phone_chip(name: &str) -> Option<Preset> {
    use Preset::{Low, Medium, Minimum};
    if name.contains("adreno") {
        return Some(match number(name, "adreno")? {
            ..=619 => Minimum,
            620..=659 | 700..=719 => Low,
            _ => Medium,
        });
    }
    if name.contains("immortalis") {
        return Some(Medium);
    }
    if name.contains("mali") {
        let Some((_, after)) = name.split_once("-g") else {
            return Some(Minimum); // Mali-T and older
        };
        return Some(match number(after, "")? {
            31 | 51 | 52 | 57 | 68 | 71 | 72 | 310 => Minimum,
            76 | 77 | 78 | 510 | 610 | 615 | 710 => Low,
            _ => Medium,
        });
    }
    if name.contains("powervr") || name.contains("img") {
        return Some(Minimum);
    }
    name.contains("xclipse")
        .then(|| match number(name, "xclipse") {
            Some(..=929) => Low,
            _ => Medium,
        })
}

/// A Mac's: `Apple M2 Pro`.
fn apple_chip(name: &str) -> Preset {
    if ["pro", "max", "ultra"].iter().any(|w| name.contains(w)) {
        Preset::Ultra
    } else {
        Preset::High
    }
}

/// What `text` (settings.txt) needs added for `preset`, and why it is there. None when the player,
/// or an earlier start, has set any of it.
#[must_use]
pub fn lines(text: &str, preset: Preset, why: &str) -> Option<String> {
    let sets = preset.sets();
    let key = |l: &str| {
        let k = l.split_once('=')?.0.trim().to_ascii_uppercase();
        Some(k.replacen("RACACIT_", "APH_", 1))
    };
    let set = text
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(key)
        .any(|k| sets.iter().any(|s| s.0 == k));
    if set || sets.is_empty() {
        return None;
    }
    let mut add = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        add.push('\n');
    }
    let _ = writeln!(add, "# Graphics picked for this device ({why})");
    for (k, v) in sets {
        let _ = writeln!(add, "{k}={v}");
    }
    Some(add)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone(gpu: &str, gb: u64, fast: Option<usize>) -> Option<Preset> {
        preset(&Device {
            phone: true,
            memory_mb: Some(gb * 1000),
            fast_cores: fast,
            gpu: Some(gpu.into()),
            kind: Kind::Integrated,
            ..Device::default()
        })
    }

    fn pc(gpu: &str, kind: Kind, video_mb: u64, screen: (u32, u32)) -> Option<Preset> {
        preset(&Device {
            memory_mb: Some(16_000),
            fast_cores: Some(8),
            gpu: Some(gpu.into()),
            kind,
            video_mb: (kind == Kind::Discrete).then_some(video_mb),
            screen: Some(screen),
            ..Device::default()
        })
    }

    #[test]
    fn phones_start_on_what_they_carry_without_a_fan() {
        use Preset::{Low, Medium, Minimum};
        assert_eq!(phone("Mali-G57 MC2", 8, Some(2)), Some(Minimum)); // a Helio G99
        assert_eq!(phone("Mali-G57", 8, None), Some(Minimum));
        assert_eq!(phone("Mali-T880", 4, None), Some(Minimum));
        assert_eq!(phone("Mali-G78", 8, Some(4)), Some(Low));
        assert_eq!(
            phone("Mali-G715-Immortalis MC11", 12, Some(5)),
            Some(Medium)
        );
        assert_eq!(phone("Adreno (TM) 840", 16, Some(8)), Some(Medium)); // a OnePlus 15
        assert_eq!(phone("Adreno (TM) 740", 4, Some(5)), Some(Low)); // little memory
        assert_eq!(phone("Adreno (TM) 618", 6, Some(2)), Some(Minimum));
        assert_eq!(phone("Samsung Xclipse 920", 8, Some(4)), Some(Low));
        assert_eq!(phone("Something New", 12, Some(8)), Some(Medium));
    }

    #[test]
    fn computers_start_on_what_the_chip_and_the_screen_have_a_use_for() {
        use Preset::{High, Low, Medium, Ultra};
        let big = (2160, 60);
        assert_eq!(pc("Apple M1", Kind::Integrated, 0, (1600, 60)), Some(High));
        assert_eq!(
            pc("Apple M4 Max", Kind::Integrated, 0, (2234, 60)),
            Some(Ultra)
        );
        assert_eq!(
            pc("NVIDIA GeForce RTX 4070", Kind::Discrete, 12_000, big),
            Some(Ultra)
        );
        assert_eq!(
            pc(
                "NVIDIA GeForce RTX 4070",
                Kind::Discrete,
                12_000,
                (1080, 60)
            ),
            Some(High)
        );
        assert_eq!(
            pc("AMD Radeon RX 6600", Kind::Discrete, 8_000, (1440, 165)),
            Some(High)
        );
        assert_eq!(
            pc("NVIDIA GeForce GTX 1050", Kind::Discrete, 2_000, big),
            Some(Medium)
        );
        assert_eq!(
            pc("Intel(R) UHD Graphics 620", Kind::Integrated, 0, big),
            Some(Low)
        );
        assert_eq!(
            pc("AMD Radeon 780M", Kind::Integrated, 0, (800, 60)),
            Some(Medium)
        );
        assert_eq!(
            pc("llvmpipe", Kind::Software, 0, big),
            Some(Preset::Minimum)
        );
        assert_eq!(preset(&Device::default()), None);
    }

    #[test]
    fn what_the_player_set_is_never_changed() {
        let add = lines("APH_KBM=1", Preset::High, "Apple M1").unwrap();
        assert!(add.starts_with("\n# Graphics picked for this device (Apple M1)\n"));
        assert!(add.contains("APH_RES_SCALE=1.5\n"));
        for had in ["APH_RES_SCALE=1\n", " racacit_aniso = 4\n", &add] {
            assert_eq!(lines(had, Preset::High, ""), None, "{had}");
        }
        assert!(lines("# APH_RES_SCALE=1\n", Preset::Low, "").is_some());
    }

    #[test]
    fn every_preset_is_a_choice_of_the_menus() {
        use Preset::{High, Low, Medium, Minimum, Ultra};
        for p in [Minimum, Low, Medium, High, Ultra] {
            assert!(!p.sets().is_empty(), "{p:?}");
        }
    }
}
