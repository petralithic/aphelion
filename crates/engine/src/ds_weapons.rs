//! Which DualSense trigger feel each of A Crack in Time's weapons gets, and the events that drive
//! it (Perihelion's `ds_trigger.rs` sends them).
//!
//! Ported from `crates/engine/src/acit` (RACiT's sound-driven design, MIT), which reads the
//! sound names and the equipped weapon id and calls [`acit_dsw_event`]. The feel comes from the
//! weapon id first, the way Rift Apart gives each gun its own trigger:
//! - shotguns and launchers a tight, maximum-force wall that snaps hard (Rift Apart's Enforcer
//!   and Warmonger);
//! - the Plasma Striker, a sniper, a long take-up and a crisp, maximum-force break at the very
//!   end (the Headhunter);
//! - automatic weapons (RYNO V, Constructo Pistol) real-amplitude machine-gun vibration right in
//!   the trigger, reinforced by a full-amplitude kick per shot;
//! - thrown weapons a firm mid-travel wall and deep release thump; placed gadgets an early
//!   tactile detent; sprays and beams firm continuous resistance;
//! - the Sonic Eruptor a pull that follows its meter across a wide contrast: a light, early wall
//!   while empty, stiffening and shifting deeper as the cheeks puff, and at high charge a
//!   maximum-force, late, sharp wall with a snap;
//! - the wrench, gadgets and nothing in hand (`0xFFFFFFFF`) completely free.
//!
//! Ids past the table (and sounds of weapons the table hasn't seen) still learn a family from the
//! sound names, as before.

use std::ffi::{CStr, c_char};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

/// Perihelion's `ds_trigger` presets.
pub mod preset {
    pub const MEDIUM: i32 = 0;
    pub const LIGHT: i32 = 1;
    pub const HEAVY: i32 = 2;
    pub const THROW: i32 = 3;
    pub const BEAM: i32 = 4;
    pub const DEPLOY: i32 = 5;
    pub const AUTO: i32 = 6;
    pub const SNIPER: i32 = 7;
    pub const CHARGE: i32 = 8;
    pub const NONE: i32 = 9;
    pub const COUNT: i32 = 10;
}

/// The Sonic Eruptor's weapon id.
pub const ERUPTOR: u32 = 5;

/// Minimum resting force (`1..=8`) for heavy weapons (`HEAVY`, `SNIPER`, full `CHARGE`).
pub const HEAVY_FORCE_FLOOR: u8 = 8;
/// Minimum resting vibration amplitude (`1..=8`) for machine-gun (`AUTO`) triggers.
pub const AUTO_AMP_FLOOR: u8 = 7;
/// Charge permille (`0..=1000`) at or above which the Sonic Eruptor reaches its full, sharp wall.
pub const CHARGE_FULL: i32 = 800;
/// Charge permille below which the Sonic Eruptor stays on its light, early wall.
pub const CHARGE_LOW_MAX: i32 = 250;

/// DualSense adaptive trigger effect mode and parameters matching Perihelion's `ds_trigger.rs`
/// valid ranges: zones `0..=9` (`Weapon`: `start` `2..=7`, `end` `(start + 1)..=8`), strength or
/// amplitude `1..=8` (wire `0..=7`), frequency `1..=255` Hz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerEffect {
    /// Mode `0x05`: trigger moves freely.
    Off,
    /// Mode `0x21`: continuous resistance from `start` (`0..=9`) to the end, `strength` `1..=8`.
    Feedback { start: u8, strength: u8 },
    /// Mode `0x25`: resistance wall from `start` (`2..=7`) that snaps at `end`
    /// (`(start + 1)..=8`), `strength` `1..=8`.
    Weapon { start: u8, end: u8, strength: u8 },
    /// Mode `0x26`: vibration from `start` (`0..=9`), `amplitude` `1..=8`, `frequency` Hz
    /// (`1..=255`; DualSense motor tactile band is ~14–36 Hz).
    Vibration {
        start: u8,
        amplitude: u8,
        frequency: u8,
    },
}

fn encode_zoned(mode: u8, from: u8, value: u8) -> [u8; 11] {
    let mut d = [0u8; 11];
    let (mut active, mut zones) = (0u16, 0u64);
    for i in usize::from(from.min(10))..10 {
        zones |= u64::from(value & 7) << (3 * i);
        active |= 1 << i;
    }
    d[0] = mode;
    d[1..3].copy_from_slice(&active.to_le_bytes());
    d[3..7].copy_from_slice(&(zones as u32).to_le_bytes());
    d
}

impl TriggerEffect {
    /// The effect's force / strength / amplitude (`0` when [`Self::Off`], `1..=8` otherwise).
    #[must_use]
    pub const fn force(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Feedback { strength, .. } | Self::Weapon { strength, .. } => strength,
            Self::Vibration { amplitude, .. } => amplitude,
        }
    }

    /// Start zone (`0..=9`), or `None` when [`Self::Off`].
    #[must_use]
    pub const fn start_zone(self) -> Option<u8> {
        match self {
            Self::Off => None,
            Self::Feedback { start, .. }
            | Self::Weapon { start, .. }
            | Self::Vibration { start, .. } => Some(start),
        }
    }

    /// End zone (`0..=9`), or `None` when [`Self::Off`].
    #[must_use]
    pub const fn end_zone(self) -> Option<u8> {
        match self {
            Self::Off => None,
            Self::Feedback { .. } | Self::Vibration { .. } => Some(9),
            Self::Weapon { end, .. } => Some(end),
        }
    }

    /// Vibration frequency in Hz, or `None` for non-vibrating modes.
    #[must_use]
    pub const fn frequency(self) -> Option<u8> {
        match self {
            Self::Vibration { frequency, .. } => Some(frequency),
            _ => None,
        }
    }

    /// Whether every field lies inside the DualSense firmware's valid range without wrapping or
    /// rejection.
    #[must_use]
    pub fn is_valid(self) -> bool {
        match self {
            Self::Off => true,
            Self::Feedback { start, strength } => start <= 9 && (1..=8).contains(&strength),
            Self::Weapon {
                start,
                end,
                strength,
            } => {
                (2..=7).contains(&start)
                    && (start + 1..=8).contains(&end)
                    && (1..=8).contains(&strength)
            }
            Self::Vibration {
                start,
                amplitude,
                frequency,
            } => start <= 9 && (1..=8).contains(&amplitude) && frequency >= 1,
        }
    }

    /// Encodes this effect into the 11-byte DualSense trigger report block (same wire layout as
    /// Perihelion's `ds_trigger.rs`, clamping strengths to `1..=8` so values never wrap).
    #[must_use]
    pub fn encode(self) -> [u8; 11] {
        match self {
            Self::Off => {
                let mut d = [0u8; 11];
                d[0] = 0x05;
                d
            }
            Self::Feedback { start, strength } => {
                if strength == 0 {
                    return Self::Off.encode();
                }
                encode_zoned(0x21, start.min(9), strength.clamp(1, 8) - 1)
            }
            Self::Weapon {
                start,
                end,
                strength,
            } => {
                let s = start.clamp(2, 7);
                let e = end.clamp(s + 1, 8);
                let mut d = [0u8; 11];
                let zones: u16 = (1 << s) | (1 << e);
                d[0] = 0x25;
                d[1..3].copy_from_slice(&zones.to_le_bytes());
                d[3] = strength.clamp(1, 8) - 1;
                d
            }
            Self::Vibration {
                start,
                amplitude,
                frequency,
            } => {
                if amplitude == 0 || frequency == 0 {
                    return Self::Off.encode();
                }
                let mut d = encode_zoned(0x26, start.min(9), amplitude.clamp(1, 8) - 1);
                d[9] = frequency;
                d
            }
        }
    }
}

/// Per-shot recoil kick (`0x26` vibration burst).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kick {
    pub start: u8,
    pub amplitude: u8,
    pub frequency: u8,
    pub duration_ms: u64,
}

impl Kick {
    /// The `0x26` vibration effect sent during this kick.
    #[must_use]
    pub const fn effect(self) -> TriggerEffect {
        TriggerEffect::Vibration {
            start: self.start,
            amplitude: self.amplitude,
            frequency: self.frequency,
        }
    }
}

/// The complete trigger feel for a preset: its resting resistance and its per-shot kick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Feel {
    pub rest: TriggerEffect,
    pub kick: Option<Kick>,
}

/// The Sonic Eruptor's resting effect for a charge reading (`permille` in `0..=1000`, or `< 0`
/// when unknown).
///
/// - Low (`0..250`): light, early wall (`start=2, end=4, strength=2`).
/// - Mid-low (`250..550`): ramping wall (`start=3, end=5, strength=4`).
/// - Mid-high (`550..800`): stiffer, deeper wall (`start=4, end=7, strength=6`).
/// - High / full (`>= 800`, or unknown `< 0`): maximum, later, sharp wall with a snap
///   (`start=5, end=8, strength=8`).
#[must_use]
pub const fn charge_rest(permille: i32) -> TriggerEffect {
    if permille < 0 || permille >= CHARGE_FULL {
        TriggerEffect::Weapon {
            start: 5,
            end: 8,
            strength: 8,
        }
    } else if permille < CHARGE_LOW_MAX {
        TriggerEffect::Weapon {
            start: 2,
            end: 4,
            strength: 2,
        }
    } else if permille < 550 {
        TriggerEffect::Weapon {
            start: 3,
            end: 5,
            strength: 4,
        }
    } else {
        TriggerEffect::Weapon {
            start: 4,
            end: 7,
            strength: 6,
        }
    }
}

/// The resting effect and shot kick for `preset` (`charge` is permille for [`preset::CHARGE`],
/// `-1` when unknown).
#[must_use]
pub const fn feel_for(p: i32, charge: i32) -> Feel {
    match p {
        preset::LIGHT => Feel {
            rest: TriggerEffect::Weapon {
                start: 3,
                end: 5,
                strength: 5,
            },
            kick: Some(Kick {
                start: 2,
                amplitude: 7,
                frequency: 32,
                duration_ms: 75,
            }),
        },
        preset::HEAVY => Feel {
            rest: TriggerEffect::Weapon {
                start: 4,
                end: 7,
                strength: 8,
            },
            kick: Some(Kick {
                start: 1,
                amplitude: 8,
                frequency: 16,
                duration_ms: 180,
            }),
        },
        preset::THROW => Feel {
            rest: TriggerEffect::Weapon {
                start: 3,
                end: 6,
                strength: 7,
            },
            kick: Some(Kick {
                start: 1,
                amplitude: 8,
                frequency: 20,
                duration_ms: 125,
            }),
        },
        preset::BEAM => Feel {
            rest: TriggerEffect::Feedback {
                start: 1,
                strength: 7,
            },
            kick: Some(Kick {
                start: 1,
                amplitude: 7,
                frequency: 30,
                duration_ms: 120,
            }),
        },
        preset::DEPLOY => Feel {
            rest: TriggerEffect::Weapon {
                start: 2,
                end: 5,
                strength: 7,
            },
            kick: Some(Kick {
                start: 2,
                amplitude: 7,
                frequency: 28,
                duration_ms: 85,
            }),
        },
        preset::AUTO => Feel {
            rest: TriggerEffect::Vibration {
                start: 4,
                amplitude: 7,
                frequency: 26,
            },
            kick: Some(Kick {
                start: 1,
                amplitude: 8,
                frequency: 24,
                duration_ms: 95,
            }),
        },
        preset::SNIPER => Feel {
            rest: TriggerEffect::Weapon {
                start: 6,
                end: 8,
                strength: 8,
            },
            kick: Some(Kick {
                start: 1,
                amplitude: 8,
                frequency: 18,
                duration_ms: 160,
            }),
        },
        preset::CHARGE => Feel {
            rest: charge_rest(charge),
            kick: Some(Kick {
                start: 1,
                amplitude: 8,
                frequency: 15,
                duration_ms: 200,
            }),
        },
        preset::NONE => Feel {
            rest: TriggerEffect::Off,
            kick: None,
        },
        _ => Feel {
            rest: TriggerEffect::Weapon {
                start: 3,
                end: 6,
                strength: 7,
            },
            kick: Some(Kick {
                start: 2,
                amplitude: 7,
                frequency: 24,
                duration_ms: 100,
            }),
        },
    }
}

/// Weapon id (the game's WPN_* order, `WeaponIcons.kt`) -> preset.
const BY_ID: [i32; 23] = [
    preset::NONE,   // 0 Omniwrench
    preset::NONE,   // 1 Time Bomb (Clank's)
    preset::DEPLOY, // 2 Mr. Zurkon
    preset::LIGHT,  // 3 Buzz Blades
    preset::HEAVY,  // 4 Negotiator
    preset::CHARGE, // 5 Sonic Eruptor
    preset::HEAVY,  // 6 Mag-Net Launcher
    preset::THROW,  // 7 Cryomine Glove
    preset::SNIPER, // 8 Plasma Striker
    preset::THROW,  // 9 Dynamo of Doom
    preset::HEAVY,  // 10 Rift Inducer 5000
    preset::THROW,  // 11 Tesla Spikes
    preset::DEPLOY, // 12 Groovitron Glove
    preset::BEAM,   // 13 Chimp-o-Matic (continuous morph ray)
    preset::AUTO,   // 14 RYNO V
    preset::HEAVY,  // 15 Spiral of Death (heavy energy disc launcher)
    preset::AUTO,   // 16 Constructo Pistol
    preset::THROW,  // 17 Constructo Bomb
    preset::HEAVY,  // 18 Constructo Shotgun
    preset::NONE,   // 19 Swingshot
    preset::BEAM,   // 20 Omnisoaker
    preset::NONE,   // 21 Hoverboots
    preset::MEDIUM, // 22 Booper
];

/// A family from a sound name, for weapons the table doesn't cover.
pub fn family(name: &str) -> Option<i32> {
    const T: [(&str, i32); 34] = [
        ("zurkon", preset::DEPLOY),
        ("groovitron", preset::DEPLOY),
        ("turret", preset::DEPLOY),
        ("chimp", preset::BEAM),
        ("beam", preset::BEAM),
        ("torch", preset::BEAM),
        ("flame", preset::BEAM),
        ("cryomine", preset::THROW),
        ("cryo", preset::BEAM),
        ("dynamo", preset::THROW),
        ("bomb", preset::THROW),
        ("grenade", preset::THROW),
        ("mine", preset::THROW),
        ("spike", preset::THROW),
        ("tesla", preset::THROW),
        ("throw", preset::THROW),
        ("eruptor", preset::CHARGE),
        ("sonic", preset::CHARGE),
        ("striker", preset::SNIPER),
        ("plasma", preset::SNIPER),
        ("ryno", preset::AUTO),
        ("pistol", preset::AUTO),
        ("spiral", preset::HEAVY),
        ("shotgun", preset::HEAVY),
        ("sub_new", preset::HEAVY),
        ("launch", preset::HEAVY),
        ("cannon", preset::HEAVY),
        ("rift", preset::HEAVY),
        ("magnet", preset::HEAVY),
        ("mag_", preset::HEAVY),
        ("blaster", preset::LIGHT),
        ("combust", preset::LIGHT),
        ("rifle", preset::LIGHT),
        ("laser", preset::LIGHT),
    ];
    if name.contains("gun") && !T.iter().any(|(k, _)| name.contains(k)) {
        return Some(preset::LIGHT);
    }
    T.iter().find(|(k, _)| name.contains(k)).map(|&(_, f)| f)
}

/// What one sound start means for the triggers.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// The ship's blasters: light profile once, then a shot.
    ShipShot,
    Empty,
    /// One of the player's shots; `learned` is a family the sound taught for an id past the table.
    Shot {
        learned: Option<i32>,
    },
}

/// Classifies a sound start. `mine` is whether fire is held or was pressed within 250 ms.
pub fn classify(name: &str, mine: bool) -> Event {
    if name.starts_with("veh_aphelion_fire") {
        return Event::ShipShot;
    }
    if name.starts_with("veh_aphelion_missile") {
        return Event::None; // missiles are on L1 since v70
    }
    if !(name.starts_with("wep_") || name.starts_with("mag_net_") || name.starts_with("sub_new_")) {
        return Event::None;
    }
    if name.contains("gen_emptied") {
        return Event::Empty;
    }
    if name.starts_with("wep_gen_") {
        return Event::None; // equip, ammo and the like
    }
    const NOT_SHOT: [&str; 20] = [
        "explode",
        "impact",
        "_hit",
        "hit_",
        "damage",
        "death",
        "_vox",
        "vocal",
        "flyby",
        "ricochet",
        "debris",
        "reload",
        "pickup",
        "idle",
        "upgrade",
        "equip",
        "flying",
        "projectile",
        "out_of_ammo",
        "hover",
    ];
    if NOT_SHOT.iter().any(|k| name.contains(k)) {
        return Event::None;
    }
    // Mr. Zurkon fires on his own and enemies' guns are wep_* too.
    const NOT_MINE: [&str; 7] = [
        "wep_mrzurkon_fire",
        "wep_turret_",
        "wep_krell",
        "wep_pirateturret_",
        "wep_vis_",
        "wep_nef_",
        "wep_thrown_",
    ];
    if NOT_MINE.iter().any(|k| name.starts_with(k)) || !mine {
        return Event::None;
    }
    Event::Shot {
        learned: family(name),
    }
}

/// The preset for weapon `id`, or `learned` (a family from its sounds) past the table.
/// `u32::MAX` (`0xFFFFFFFF`, nothing in hand in guest memory) always gets [`preset::NONE`].
pub fn preset_for(id: u32, learned: Option<i32>) -> i32 {
    if id == u32::MAX {
        return preset::NONE;
    }
    BY_ID
        .get(id as usize)
        .copied()
        .or(learned)
        .unwrap_or(preset::MEDIUM)
}

unsafe extern "C" {
    fn aph_ds_weapon_profile(p: i32);
    fn aph_ds_weapon_shot();
    fn aph_ds_weapon_empty();
    fn aph_ds_weapon_charge(permille: i32);
}

/// How long the ship's light trigger stays active past its last blaster shot (landing makes no
/// sound of its own, so after this window or on any on-foot weapon shot the equipped weapon gets
/// its preset back).
const SHIP_MS: u64 = 2_000;

/// Tracks the weapon preset, ship-blaster override and charge state sent to Perihelion. Kept
/// under one lock so the frame thread and sound thread never race, double-send, or wipe charge
/// with redundant `aph_ds_weapon_profile` calls.
#[derive(Debug)]
struct Tracker {
    /// Equipped weapon id currently active on the controller (`None` before first send or while
    /// overridden by the ship's blaster preset). Uses `Option<u32>` so `u32::MAX` (`0xFFFFFFFF`,
    /// nothing in hand) never collides with the "resend" sentinel.
    weapon_id: Option<u32>,
    /// Last preset sent to `aph_ds_weapon_profile`.
    preset: Option<i32>,
    /// Timestamp (ms on [`now_ms`]) of the last ship blaster shot, `0` when not in ship mode.
    ship_ms: u64,
    /// Last Eruptor charge permille sent (`-1` unknown).
    charge: i32,
}

impl Tracker {
    const fn new() -> Self {
        Self {
            weapon_id: None,
            preset: None,
            ship_ms: 0,
            charge: -1,
        }
    }

    /// Leaves ship mode so the next weapon check restores the equipped weapon's preset.
    fn leave_ship(&mut self) {
        if self.ship_ms != 0 {
            self.ship_ms = 0;
            self.weapon_id = None;
        }
    }

    /// Applies an equipped weapon `id` at `now` ms. Returns `Some(preset)` only when a new
    /// profile must be sent (never on repeated polls of the same weapon).
    fn on_weapon(&mut self, id: u32, learned: Option<i32>, now: u64) -> Option<i32> {
        if self.ship_ms != 0 {
            if now.saturating_sub(self.ship_ms) < SHIP_MS {
                return None;
            }
            self.leave_ship();
        }
        if self.weapon_id == Some(id) {
            return None;
        }
        let p = preset_for(id, learned);
        self.weapon_id = Some(id);
        self.preset = Some(p);
        self.charge = -1;
        Some(p)
    }

    /// Enters or extends ship-blaster mode. Returns `Some(preset::LIGHT)` only when the active
    /// preset was not already `LIGHT`, so repeated ship shots never reset or double-send.
    fn on_ship_shot(&mut self, now: u64) -> Option<i32> {
        self.ship_ms = now.max(1);
        self.weapon_id = None;
        if self.preset != Some(preset::LIGHT) {
            self.preset = Some(preset::LIGHT);
            self.charge = -1;
            Some(preset::LIGHT)
        } else {
            None
        }
    }

    /// Applies a newly learned family for an unmapped weapon id if it is currently active.
    fn on_learned(&mut self, id: u32, f: i32) -> Option<i32> {
        if self.weapon_id == Some(id) && self.preset != Some(f) {
            self.preset = Some(f);
            Some(f)
        } else {
            None
        }
    }

    /// Clamps and deduplicates a charge reading (`-1..=1000`).
    fn on_charge(&mut self, permille: i32) -> Option<i32> {
        let clamped = permille.clamp(-1, 1000);
        if self.charge != clamped {
            self.charge = clamped;
            Some(clamped)
        } else {
            None
        }
    }
}

static TRACKER: Mutex<Tracker> = Mutex::new(Tracker::new());
static LEARNED: [AtomicI32; 256] = [const { AtomicI32::new(-1) }; 256];

fn now_ms() -> u64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    u64::try_from(
        T0.get_or_init(std::time::Instant::now)
            .elapsed()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
    .max(1)
}

fn tracker() -> std::sync::MutexGuard<'static, Tracker> {
    TRACKER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn send(p: i32) {
    // SAFETY: Perihelion's ds_trigger entry, linked into the game.
    unsafe { aph_ds_weapon_profile(p) };
}

fn learned(id: u32) -> Option<i32> {
    LEARNED
        .get(id as usize)
        .map(|a| a.load(Ordering::Relaxed))
        .filter(|&f| f >= 0)
}

/// `void acit_dsw_weapon(uint32_t id)`: the equipped weapon id, read each frame (and at each
/// sound start).
#[unsafe(no_mangle)]
pub extern "C" fn acit_dsw_weapon(id: u32) {
    let mut t = tracker();
    if let Some(p) = t.on_weapon(id, learned(id), now_ms()) {
        send(p);
    }
}

/// The equipped weapon id (u32, 0xFFFFFFFF with nothing in hand): the player record + 0x598,
/// written as the USA disc's address; the running version's is [`weapon_ea`] (1.20 0xE24FF8,
/// versions/BCUS98124-1.20-host-bindings.tsv). 2026-12-14's 1.20 snapshots read the disc
/// address and saw 0xFFFFFFFF through a `hero_equip`: the wrong word, not an empty hand. The
/// Sonic Eruptor's meter is not found yet: the floats at 0xE1FC38/0xE1FC3C pulse 0 to 1, but
/// they do so with nothing in hand too, so they are some other pulse. Finding it needs a save
/// with the Eruptor in hand.
const WEAPON_EA: u32 = 0x00E2_4E78;

/// The running version's weapon word, resolved once the game is in memory.
///
/// # Safety
/// `vm_base` is the guest memory base.
unsafe fn weapon_ea(vm_base: *const u8) -> Option<u32> {
    static W: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    if let Some(&w) = W.get() {
        return Some(w);
    }
    // SAFETY: the version's signature words are game data in the mapped guest space.
    let v = guest_addr::running(|a| unsafe { be_u32(vm_base.add(a as usize)) })?;
    Some(*W.get_or_init(|| v.addr(WEAPON_EA)))
}

/// # Safety
/// `p` points at four readable bytes.
unsafe fn be_u32(p: *const u8) -> u32 {
    // SAFETY: the caller's contract.
    u32::from_be_bytes(unsafe { p.cast::<[u8; 4]>().read_unaligned() })
}

/// `void acit_dsw_frame(const uint8_t* vm_base)`: once a frame, the equipped weapon, so the
/// trigger follows a switch at once, for every input, and weapon fire light has its weapon
/// ([`crate::fx_params::set_weapon`]).
///
/// # Safety
/// `vm_base` is the guest memory base.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_dsw_frame(vm_base: *const u8) {
    if vm_base.is_null() {
        return;
    }
    // SAFETY: the caller's contract.
    let Some(ea) = (unsafe { weapon_ea(vm_base) }) else {
        return;
    };
    // SAFETY: the weapon word is a game global in the mapped guest space.
    let id = unsafe { be_u32(vm_base.add(ea as usize)) };
    crate::fx_params::set_weapon(id);
    acit_dsw_weapon(id);
}

/// `void acit_dsw_charge(int permille)`: the Sonic Eruptor's meter while it's in hand, -1 when
/// unknown.
#[unsafe(no_mangle)]
pub extern "C" fn acit_dsw_charge(permille: i32) {
    let mut t = tracker();
    if let Some(c) = t.on_charge(permille) {
        // SAFETY: Perihelion's ds_trigger entry, linked into the game.
        unsafe { aph_ds_weapon_charge(c) };
    }
}

/// `void acit_dsw_event(const char* name, uint32_t id, int mine)`: a sound start, the equipped
/// weapon id, and whether the player's fire is held or was just pressed.
///
/// # Safety
/// `name` is a NUL-terminated string.
pub unsafe fn acit_dsw_event(name: *const c_char, id: u32, mine: i32) {
    if name.is_null() {
        return;
    }
    // SAFETY: the caller's contract.
    let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let event = classify(&name, mine != 0);
    let now = now_ms();
    match event {
        Event::None => {
            let mut t = tracker();
            if let Some(p) = t.on_weapon(id, learned(id), now) {
                send(p);
            }
        }
        Event::ShipShot => {
            {
                let mut t = tracker();
                if let Some(p) = t.on_ship_shot(now) {
                    send(p);
                }
            }
            // SAFETY: Perihelion's ds_trigger entry, linked into the game.
            unsafe { aph_ds_weapon_shot() };
        }
        Event::Empty => {
            {
                let mut t = tracker();
                if let Some(p) = t.on_weapon(id, learned(id), now) {
                    send(p);
                }
            }
            // SAFETY: as above.
            unsafe { aph_ds_weapon_empty() };
        }
        Event::Shot { learned: f } => {
            {
                let mut t = tracker();
                t.leave_ship();
                let first = t.on_weapon(id, learned(id), now);
                let mut second = None;
                if let (Some(f), Some(slot)) = (f, LEARNED.get(id as usize))
                    && BY_ID.get(id as usize).is_none()
                    && slot.swap(f, Ordering::Relaxed) != f
                {
                    second = t.on_learned(id, f);
                    eprintln!("[ds-trigger] weapon {id} plays {name}: profile {f}");
                }
                if let Some(p) = second.or(first) {
                    send(p);
                }
            }
            // SAFETY: as above.
            unsafe { aph_ds_weapon_shot() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eruptor_and_weapons_map_to_expected_presets() {
        assert_eq!(preset_for(ERUPTOR, None), preset::CHARGE);
        assert_eq!(preset_for(4, None), preset::HEAVY); // Negotiator
        assert_eq!(preset_for(6, None), preset::HEAVY); // Mag-Net Launcher
        assert_eq!(preset_for(8, None), preset::SNIPER); // Plasma Striker
        assert_eq!(preset_for(10, None), preset::HEAVY); // Rift Inducer 5000
        assert_eq!(preset_for(13, None), preset::BEAM); // Chimp-o-Matic
        assert_eq!(preset_for(14, None), preset::AUTO); // RYNO V
        assert_eq!(preset_for(15, None), preset::HEAVY); // Spiral of Death
        assert_eq!(preset_for(16, None), preset::AUTO); // Constructo Pistol
        assert_eq!(preset_for(18, None), preset::HEAVY); // Constructo Shotgun
        assert_eq!(preset_for(20, None), preset::BEAM); // Omnisoaker
        assert_eq!(preset_for(0, None), preset::NONE); // Omniwrench
        assert_eq!(preset_for(u32::MAX, None), preset::NONE); // nothing in hand
    }

    #[test]
    fn ids_past_the_table_use_what_their_sounds_taught() {
        assert_eq!(preset_for(40, Some(preset::BEAM)), preset::BEAM);
        assert_eq!(preset_for(40, None), preset::MEDIUM);
        assert_eq!(preset_for(u32::MAX, Some(preset::HEAVY)), preset::NONE);
    }

    #[test]
    fn sounds_classify_consistently_with_weapon_table() {
        assert_eq!(
            classify("wep_constructo_pistol_fire", true),
            Event::Shot {
                learned: Some(preset::AUTO)
            }
        );
        assert_eq!(classify("wep_constructo_pistol_fire", false), Event::None);
        assert_eq!(
            classify("sub_new_fire", true),
            Event::Shot {
                learned: Some(preset::HEAVY)
            }
        );
        assert_eq!(
            classify("wep_sonic_eruptor_fire", true),
            Event::Shot {
                learned: Some(preset::CHARGE)
            }
        );
        assert_eq!(
            classify("wep_plasma_striker_fire", true),
            Event::Shot {
                learned: Some(preset::SNIPER)
            }
        );
        assert_eq!(
            classify("wep_cryomine_fire", true),
            Event::Shot {
                learned: Some(preset::THROW)
            }
        );
        assert_eq!(classify("wep_gen_emptied", true), Event::Empty);
        assert_eq!(classify("wep_gen_equip", true), Event::None);
        assert_eq!(classify("wep_mrzurkon_fire", true), Event::None);
        assert_eq!(classify("wep_negotiator_impact", true), Event::None);
        assert_eq!(classify("veh_aphelion_fire_l", true), Event::ShipShot);
        assert_eq!(classify("cha_ratchet_jump", true), Event::None);
    }

    #[test]
    fn gun_is_light_only_without_a_better_match() {
        assert_eq!(family("wep_gun_x"), Some(preset::LIGHT));
        assert_eq!(family("wep_ryno_gun"), Some(preset::AUTO));
        assert_eq!(family("wep_shotgun_gun"), Some(preset::HEAVY));
    }

    #[test]
    fn every_preset_and_charge_step_is_valid() {
        for p in 0..preset::COUNT {
            let feel = feel_for(p, -1);
            assert!(feel.rest.is_valid(), "preset {p} rest invalid");
            if p == preset::NONE {
                assert_eq!(feel.rest, TriggerEffect::Off);
                assert!(feel.kick.is_none());
            } else {
                let kick = feel.kick.expect("active preset must have a shot kick");
                assert!(kick.effect().is_valid(), "preset {p} kick invalid");
                assert!(
                    (14..=36).contains(&kick.frequency),
                    "preset {p} kick frequency {} Hz outside tactile band",
                    kick.frequency
                );
            }
        }
        for c in [-1, 0, 100, 249, 250, 400, 549, 550, 799, 800, 950, 1000] {
            assert!(charge_rest(c).is_valid(), "charge {c} invalid");
        }
    }

    #[test]
    fn eruptor_low_and_high_states_are_sharply_distinct() {
        let low = feel_for(preset::CHARGE, 0).rest;
        let mid_low = feel_for(preset::CHARGE, 400).rest;
        let mid_high = feel_for(preset::CHARGE, 650).rest;
        let high = feel_for(preset::CHARGE, CHARGE_FULL).rest;
        let full = feel_for(preset::CHARGE, 1000).rest;
        let unknown = feel_for(preset::CHARGE, -1).rest;

        assert!(matches!(low, TriggerEffect::Weapon { .. }));
        assert!(matches!(high, TriggerEffect::Weapon { .. }));
        assert_eq!(high, full);
        assert_eq!(high, unknown);

        // Wide force margin: light early wall vs maximum late snap wall.
        assert!(low.force() <= 2, "eruptor low should be light: {low:?}");
        assert!(
            high.force() >= HEAVY_FORCE_FLOOR,
            "eruptor high must hit heavy floor: {high:?}"
        );
        assert!(
            high.force() - low.force() >= 6,
            "eruptor high ({}) must exceed low ({}) by at least 6",
            high.force(),
            low.force()
        );

        // Strict ramp across the meter.
        assert!(low.force() < mid_low.force());
        assert!(mid_low.force() < mid_high.force());
        assert!(mid_high.force() < high.force());

        // High wall starts later and snaps later than low wall.
        assert!(high.start_zone() > low.start_zone());
        assert!(high.end_zone() > low.end_zone());
    }

    #[test]
    fn heavy_weapons_meet_the_new_floor() {
        for id in [4u32, 6, 8, 10, 15, 18] {
            let p = preset_for(id, None);
            let feel = feel_for(p, -1);
            assert!(
                feel.rest.force() >= HEAVY_FORCE_FLOOR,
                "weapon {id} (preset {p}) force {} below floor {}",
                feel.rest.force(),
                HEAVY_FORCE_FLOOR
            );
            assert!(
                matches!(feel.rest, TriggerEffect::Weapon { .. }),
                "weapon {id} should have a sharp click wall"
            );
            let kick = feel.kick.expect("heavy weapon must kick");
            assert_eq!(kick.amplitude, 8);
            assert!(kick.frequency <= 20);
        }
    }

    #[test]
    fn machine_gun_weapons_vibrate_with_real_amplitude() {
        for id in [14u32, 16] {
            let p = preset_for(id, None);
            assert_eq!(p, preset::AUTO);
            let feel = feel_for(p, -1);
            assert!(
                matches!(
                    feel.rest,
                    TriggerEffect::Vibration {
                        amplitude,
                        frequency,
                        ..
                    } if amplitude >= AUTO_AMP_FLOOR && (15..=35).contains(&frequency)
                ),
                "weapon {id} should use strong machine-gun vibration: {:?}",
                feel.rest
            );
            let kick = feel.kick.expect("auto weapon must kick");
            assert_eq!(kick.amplitude, 8);
            assert!((15..=35).contains(&kick.frequency));
            assert!(kick.duration_ms >= 80);
        }
    }

    #[test]
    fn beam_weapons_use_firm_continuous_resistance() {
        for id in [13u32, 20] {
            let p = preset_for(id, None);
            assert_eq!(p, preset::BEAM);
            let feel = feel_for(p, -1);
            assert!(matches!(
                feel.rest,
                TriggerEffect::Feedback { strength, .. } if strength >= 7
            ));
        }
    }

    #[test]
    fn encoder_matches_perihelion_wire_layout_and_clamps_without_wrapping() {
        assert_eq!(
            TriggerEffect::Weapon {
                start: 3,
                end: 6,
                strength: 8,
            }
            .encode(),
            [0x25, 0x48, 0, 7, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            TriggerEffect::Feedback {
                start: 2,
                strength: 5,
            }
            .encode(),
            [0x21, 0xFC, 0x03, 0x00, 0x49, 0x92, 0x24, 0, 0, 0, 0]
        );
        let vib = TriggerEffect::Vibration {
            start: 2,
            amplitude: 8,
            frequency: 22,
        }
        .encode();
        assert_eq!(vib[..3], [0x26, 0xFC, 0x03]);
        assert_eq!(vib[9], 22);
        assert_eq!(TriggerEffect::Off.encode()[0], 0x05);

        // Over-range strength must clamp to 8 (wire 7), never wrap to 0.
        assert_eq!(
            TriggerEffect::Feedback {
                start: 2,
                strength: 9,
            }
            .encode(),
            TriggerEffect::Feedback {
                start: 2,
                strength: 8,
            }
            .encode()
        );
    }

    #[test]
    fn tracker_preserves_charge_and_suppresses_redundant_sends() {
        let mut t = Tracker::new();
        assert_eq!(t.on_weapon(ERUPTOR, None, 100), Some(preset::CHARGE));
        assert_eq!(t.on_charge(0), Some(0));
        assert_eq!(t.on_charge(0), None);
        // Repeated frame polls for the same weapon must not resend profile (would wipe charge).
        assert_eq!(t.on_weapon(ERUPTOR, None, 116), None);
        assert_eq!(t.charge, 0);
        assert_eq!(t.on_charge(850), Some(850));
        assert_eq!(t.on_weapon(ERUPTOR, None, 132), None);
        assert_eq!(t.charge, 850);
        // Switching weapons sends once and resets charge.
        assert_eq!(t.on_weapon(18, None, 150), Some(preset::HEAVY));
        assert_eq!(t.charge, -1);
    }

    #[test]
    fn tracker_ship_mode_never_double_sends_and_clears_unequipped_id() {
        let mut t = Tracker::new();
        assert_eq!(t.on_weapon(4, None, 100), Some(preset::HEAVY));
        assert_eq!(t.on_ship_shot(1_000), Some(preset::LIGHT));
        // Repeated ship shots (even past SHIP_MS) must not resend LIGHT.
        assert_eq!(t.on_ship_shot(1_500), None);
        assert_eq!(t.on_ship_shot(5_000), None);
        // Frame polls during SHIP_MS stay on the ship's LIGHT preset.
        assert_eq!(t.on_weapon(4, None, 6_500), None);
        // Once SHIP_MS passes, the on-foot weapon restores once.
        assert_eq!(t.on_weapon(4, None, 7_100), Some(preset::HEAVY));
        assert_eq!(t.on_weapon(4, None, 7_116), None);

        // Leaving the ship with nothing in hand (0xFFFFFFFF) must clear LIGHT to NONE.
        assert_eq!(t.on_ship_shot(8_000), Some(preset::LIGHT));
        assert_eq!(t.on_weapon(u32::MAX, None, 10_500), Some(preset::NONE));
        assert_eq!(t.on_weapon(u32::MAX, None, 10_516), None);

        // Firing an on-foot weapon before SHIP_MS expires restores it immediately.
        assert_eq!(t.on_ship_shot(12_000), Some(preset::LIGHT));
        t.leave_ship();
        assert_eq!(t.on_weapon(18, None, 12_100), Some(preset::HEAVY));
    }
}
