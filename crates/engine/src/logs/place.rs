//! Where the game is and what is going on, for the `[perf]` line.

use std::fmt::Write as _;
use std::time::Duration;

/// The size A Crack in Time draws its scene at, before the resolution setting.
const SCENE: [f32; 2] = [960.0, 704.0];

/// What is going on. In the order a look decides, so the first that fits holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    /// Between levels, or a level that has not drawn its view yet.
    Load,
    Movie,
    /// Our own Settings menu is open.
    Settings,
    MainMenu,
    /// A cutscene the engine plays itself, or a conversation.
    Cutscene,
    /// The game's pause menu, or the world standing still.
    Menu,
    Hoverboots,
    /// Flying the ship.
    Space,
    Play,
}

impl Doing {
    const ALL: [Self; 9] = [
        Self::Load,
        Self::Movie,
        Self::Settings,
        Self::MainMenu,
        Self::Cutscene,
        Self::Menu,
        Self::Hoverboots,
        Self::Space,
        Self::Play,
    ];

    const fn text(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::Movie => "movie",
            Self::Settings => "settings",
            Self::MainMenu => "main-menu",
            Self::Cutscene => "cutscene",
            Self::Menu => "menu",
            Self::Hoverboots => "hoverboots",
            Self::Space => "space",
            Self::Play => "play",
        }
    }
}

/// One look at the game.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// 0 between levels.
    pub level: u32,
    pub movie: bool,
    pub settings: bool,
    pub cutscene: bool,
    pub menu: bool,
    pub hoverboots: bool,
    /// The level draws its own view.
    pub view: bool,
    /// The camera's position: it follows the hero, Clank or the ship alike.
    pub camera: Option<[f32; 3]>,
    /// The level's checkpoint, as the game last saved it.
    pub checkpoint: Option<u32>,
}

/// A Crack in Time's levels.
#[cfg(feature = "game-acit")]
mod levels {
    use crate::discord::{LEVELS, MAIN_MENU, Who};

    pub fn name(id: u32) -> &'static str {
        LEVELS
            .get(id as usize)
            .and_then(|l| l.name)
            .unwrap_or("none")
    }

    pub const fn main_menu(id: u32) -> bool {
        id as usize == MAIN_MENU
    }

    /// A level flown in the ship.
    pub fn space(id: u32) -> bool {
        LEVELS
            .get(id as usize)
            .is_some_and(|l| l.who == Who::Aphelion)
    }
}

/// The other games' aren't known yet, and [`see`] sees none of them.
#[cfg(not(feature = "game-acit"))]
mod levels {
    pub const fn name(_: u32) -> &'static str {
        "none"
    }

    pub const fn main_menu(_: u32) -> bool {
        false
    }

    pub const fn space(_: u32) -> bool {
        false
    }
}

impl Seen {
    pub fn doing(&self) -> Doing {
        if self.movie {
            Doing::Movie
        } else if self.settings {
            Doing::Settings
        } else if levels::main_menu(self.level) {
            Doing::MainMenu
        } else if self.level == 0 || !self.view {
            Doing::Load
        } else if self.cutscene {
            Doing::Cutscene
        } else if self.menu {
            Doing::Menu
        } else if self.hoverboots {
            Doing::Hoverboots
        } else if levels::space(self.level) {
            Doing::Space
        } else {
            Doing::Play
        }
    }
}

/// The save variable a level's scripts keep their checkpoint in. The arena's is not known.
#[cfg(any(feature = "game-acit", test))]
const fn checkpoint_name(level: u32) -> Option<&'static str> {
    Some(match level {
        1 => "GCA_SAVE_ID",
        2 => "ZOLAR_SAVE_ID",
        4 => "GALACTON_SAVE_ID",
        5 => "GCB_SAVE_ID",
        7 => "MF_SAVE_ID",
        8 => "AC_SAVE_ID",
        9 => "GCC_SAVE_ID",
        11 => "KRELL_SAVE_ID",
        13 => "TOMBLI_SAVE_ID",
        14 => "GCD_SAVE_ID",
        16 => "VAPEDIA_SAVE_ID",
        17 => "NS_SAVE_ID",
        19 => "GIMLICK_SAVE_ID",
        20 => "GCE_SAVE_ID",
        _ => return None,
    })
}

/// The checkpoint of `level` in the script variables (docs/save-format.md): each a name, a zero,
/// a type and a value (1: a byte, 3: a float, 4: a length and a text).
#[cfg(any(feature = "game-acit", test))]
fn checkpoint(mut table: &[u8], level: u32) -> Option<u32> {
    let want = checkpoint_name(level)?.as_bytes();
    loop {
        let end = table.iter().position(|b| *b == 0)?;
        let (name, rest) = (&table[..end], table.get(end + 1..)?);
        let (kind, value) = rest.split_first()?;
        let long = |v: &[u8]| Some(u32::from_be_bytes(v.get(..4)?.try_into().ok()?));
        let size = match kind {
            1 => 1,
            3 => 4,
            4 => 4 + long(value)? as usize,
            _ => return None,
        };
        if name == want {
            return (*kind == 3).then_some(f32::from_bits(long(value)?) as u32);
        }
        table = value.get(size..)?;
    }
}

/// The script variables in the game's own save record, which it writes at each save.
#[cfg(feature = "game-acit")]
fn script_variables() -> Option<Vec<u8>> {
    use crate::acit::{mem, profile};
    use guest_addr::Version;
    /// The save record: the hero's save pointer (`crate::hero_health`) is 0x10 into it.
    const RECORD: u32 = 0x00E2_48E0;
    const TABLE: u32 = 0xE111;
    const LENGTH: u32 = 0x1_1D14;
    let record = match profile::addrs().version {
        Version::Usa120 => 0x00E2_4A60,
        v => v.addr(RECORD + 0x10) - 0x10,
    };
    let n = mem::r32(record + LENGTH);
    (n > 0 && n <= LENGTH - TABLE).then(|| (0..n).map(|i| mem::r8(record + TABLE + i)).collect())
}

/// The game now; `None` while nothing of it can be read.
#[cfg(feature = "game-acit")]
pub fn see() -> Option<Seen> {
    use crate::acit;
    use perihelion_runtime::{host_ui, libs::input::pad};
    let level = crate::discord::current_level();
    let mut s = Seen {
        level,
        movie: crate::aspect::movie(),
        settings: host_ui::rsx_host_ui_capturing() != 0,
        ..Seen::default()
    };
    // The rest are places in the game's memory, known once a level is there.
    if level != 0 {
        s.cutscene = acit::cutscene::now();
        s.menu = host_ui::game_menu::up() || acit::photo::paused();
        s.hoverboots = pad::hoverboots();
        s.camera = acit::photo::camera_at();
        s.view = s.camera.is_some();
        s.checkpoint = script_variables().and_then(|v| checkpoint(&v, level));
    }
    Some(s)
}

#[cfg(not(feature = "game-acit"))]
pub const fn see() -> Option<Seen> {
    None
}

/// The looks since a `[perf]` line, one a second.
#[derive(Clone, Debug, PartialEq)]
pub struct Tally {
    looks: [u16; Doing::ALL.len()],
    last: Option<Seen>,
}

impl Tally {
    pub const NEW: Self = Self {
        looks: [0; Doing::ALL.len()],
        last: None,
    };

    pub fn add(&mut self, seen: Option<Seen>) {
        let Some(s) = seen else { return };
        self.looks[s.doing() as usize] += 1;
        self.last = Some(s);
    }

    /// ` level="Zolar Forest" level_id=2 doing=play:8,menu:2 camera=1.0,2.0,3.0`: the level at the
    /// last look, the seconds of each thing going on, most first.
    #[must_use]
    pub fn fields(&self) -> String {
        let Some(last) = &self.last else {
            return String::from(" level=unknown");
        };
        let mut doing: Vec<_> = Doing::ALL
            .iter()
            .zip(self.looks)
            .filter(|(_, n)| *n > 0)
            .collect();
        doing.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        let doing: Vec<_> = doing
            .iter()
            .map(|(d, n)| format!("{}:{n}", d.text()))
            .collect();
        let mut s = format!(
            " level=\"{}\" level_id={} doing={}",
            levels::name(last.level),
            last.level,
            doing.join(",")
        );
        if let Some([x, y, z]) = last.camera {
            let _ = write!(s, " camera={x:.1},{y:.1},{z:.1}");
        }
        if let Some(n) = last.checkpoint {
            let _ = write!(s, " checkpoint={n}");
        }
        s
    }
}

/// The `[place]` line of a new level.
#[must_use]
pub fn changed(now: u32, was: u32, after: Duration) -> String {
    format!(
        "[place] level=\"{}\" level_id={now} from=\"{}\" after_s={}",
        levels::name(now),
        levels::name(was),
        after.as_secs()
    )
}

/// The scene's size in pixels with the resolution setting.
#[must_use]
pub fn render() -> String {
    size(perihelion_runtime::host_ui::options().res_scale)
}

fn size(scale: f32) -> String {
    let [w, h] = SCENE.map(|v| (v * scale).round() as u32);
    format!("{w}x{h}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(level: u32) -> Seen {
        Seen {
            level,
            view: true,
            camera: Some([1.0, -20.25, 300.0]),
            ..Seen::default()
        }
    }

    #[test]
    fn the_seconds_of_what_went_on_most_first() {
        let mut t = Tally::NEW;
        assert_eq!(t.fields(), " level=unknown");
        t.add(None);
        t.add(Some(Seen {
            menu: true,
            ..at(2)
        }));
        for _ in 0..3 {
            t.add(Some(at(2)));
        }
        assert_eq!(
            t.fields(),
            " level=\"Zolar Forest\" level_id=2 doing=play:3,menu:1 camera=1.0,-20.2,300.0"
        );
    }

    #[test]
    fn what_is_going_on() {
        let d = |s: Seen| s.doing();
        assert_eq!(d(Seen::default()), Doing::Load);
        assert_eq!(d(at(2)), Doing::Play);
        assert_eq!(d(at(3)), Doing::Space);
        assert_eq!(d(at(22)), Doing::MainMenu);
        let boots = Seen {
            hoverboots: true,
            ..at(7)
        };
        assert_eq!(d(boots.clone()), Doing::Hoverboots);
        let paused = Seen {
            menu: true,
            ..boots.clone()
        };
        assert_eq!(d(paused), Doing::Menu);
        let loading = Seen {
            view: false,
            ..boots
        };
        assert_eq!(d(loading), Doing::Load);
        for (i, d) in Doing::ALL.iter().enumerate() {
            assert_eq!(*d as usize, i);
        }
    }

    #[test]
    fn the_checkpoint_in_the_script_variables() {
        // As the running game has them: a byte, a text, a float.
        let t = b"MF_x\0\x01\x01last\0\x04\0\0\0\x02ab\x5aOLAR_SAVE_ID\0\x03\x41\x20\0\0GCA_y\0\x01\x00";
        assert_eq!(checkpoint(t, 2), Some(10));
        assert_eq!(checkpoint(t, 1), None);
        assert_eq!(checkpoint(t, 12), None);
        assert_eq!(checkpoint(&t[..30], 2), None);
        let mut tally = Tally::NEW;
        tally.add(Some(Seen {
            checkpoint: Some(10),
            ..at(2)
        }));
        assert!(tally.fields().ends_with(" checkpoint=10"));
    }

    #[test]
    fn a_new_level_and_the_size() {
        assert_eq!(
            changed(2, 22, Duration::from_secs(31)),
            "[place] level=\"Zolar Forest\" level_id=2 from=\"Main menu\" after_s=31"
        );
        assert_eq!(size(1.0), "960x704");
        assert_eq!(size(1.5), "1440x1056");
    }
}
