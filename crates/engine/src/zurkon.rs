//! Mr. Zurkon companion (`APH_ZURKON_COMPANION`, default off).
//!
//! When enabled and Ratchet owns Mr. Zurkon with remaining ammo, deploys Mr. Zurkon automatically
//! whenever an enemy enters combat range—without equipping him—and redeploys when a deployed
//! Zurkon ends. Configurable via:
//!
//! - `APH_ZURKON_COMPANION`: `"0"` Off (default), `"1"` On.
//! - `APH_ZURKON_LIFETIME`: `"game"` Game default, `"indefinite"` Indefinite.
//! - `APH_ZURKON_SHOTS`: `"game"` Game default, `"unlimited"` Unlimited (while ammo remains).
//! - `APH_ZURKON_COUNT`: `"1"` (default), `"2"`, `"3"` simultaneous companions (each uses ammo).
//!
//! ## Confirmed addresses (from this worktree)
//!
//! - **Weapon id**: `2` (`crates/engine/src/ds_weapons.rs::BY_ID`).
//! - **Inventory slot**: player record (`0x00E248E0` on 1.00, `0x00E24A60` on 1.20) `+ 0x10 +
//!   2 * 0x18 = +0x40`; ammo f32 BE at `+0x8`, owned u8 at `+0x15`, level u8 at `+0x16`
//!   (`docs/save-format.md`, `crates/engine/src/acit`).
//! - **Moby table**: global pointer `0x00C9FECC` (1.00) / `0x00C9FE18` (1.20), `0x180`-byte
//!   entries, object pointer at `+0x40`, handle at `+0x44`, health component `0x51` float at
//!   `obj + 0x17F0` (`crates/engine/src/hero_health.rs`).
//! - **Audio triggers**: `wep_mrzurkon_fire` and `mrzurkon_hover` (`acit::acit_snd_play_hook`,
//!   `00578778`/`0057B760`/`006DDA80` on 1.20).
//!
//! ## Remaining addresses to confirm in `out/BCUS98124-1.20/recomp`
//!
//! - **Deploy function**: run with `APH_SND_TRACE=1` while firing Mr. Zurkon; `acit_guest_chain`
//!   on `wep_mrzurkon_fire` / `mrzurkon_hover` prints the caller chain to Zurkon's weapon fire /
//!   moby spawn function.
//! - **Lifetime timer & shot counter**: take `APH_RAMDUMP` snapshots right after deploying
//!   Mr. Zurkon, after 5 s of hovering, and after 2 shots; run `ramdiff` to find the moby's
//!   remaining-time float and remaining-shots field, then hook its update function to freeze/reset
//!   them when [`aph_zurkon_lifetime_indefinite`] / [`aph_zurkon_shots_unlimited`] return 1.
//! - **Combat / hostile signal**: inspect `play_music` (`00285BDC` on 1.20) callers for the
//!   combat-music state flag, or filter the live moby table (`0x00C9FE18`) by hostile faction +
//!   health > 0 within combat radius around Ratchet's moby position.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

/// Mr. Zurkon's weapon id in `ds_weapons.rs::BY_ID`.
pub const WEAPON_ID: u32 = 2;
/// Offset of Mr. Zurkon's inventory entry from the player record base (`0x10 + 2 * 0x18`).
pub const INV_OFFSET: usize = 0x10 + (WEAPON_ID as usize) * 0x18;
pub const INV_ENTRY_SIZE: usize = 0x18;
pub const INV_AMMO_OFFSET: usize = 0x8;
pub const INV_OWNED_OFFSET: usize = 0x15;
pub const INV_LEVEL_OFFSET: usize = 0x16;

/// Minimum delay between automatic deployments (ms) so the newly spawned Zurkon moby registers
/// before the companion checks whether another slot is open.
pub const REDEPLOY_COOLDOWN_MS: u64 = 750;
/// Maximum simultaneous Mr. Zurkon companions supported by the setting.
pub const MAX_COMPANIONS: u32 = 3;

/// Output flag bits for [`aph_zurkon_tick`].
pub mod flag {
    pub const DEPLOY: u32 = 1 << 0;
    pub const KEEP_ALIVE: u32 = 1 << 1;
    pub const UNLIMITED_SHOTS: u32 = 1 << 2;
}

/// Lifetime option for deployed Mr. Zurkon companions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LifetimeMode {
    #[default]
    GameDefault,
    Indefinite,
}

/// Shot-count option for deployed Mr. Zurkon companions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShotsMode {
    #[default]
    GameDefault,
    Unlimited,
}

/// Parsed settings for the Mr. Zurkon companion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZurkonConfig {
    pub enabled: bool,
    pub lifetime: LifetimeMode,
    pub shots: ShotsMode,
    /// Simultaneous Mr. Zurkons (`1..=3`).
    pub max_count: u32,
}

impl Default for ZurkonConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            lifetime: LifetimeMode::GameDefault,
            shots: ShotsMode::GameDefault,
            max_count: 1,
        }
    }
}

impl ZurkonConfig {
    /// Parses the `APH_ZURKON_*` environment/settings values.
    #[must_use]
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Self {
        let enabled = get("APH_ZURKON_COMPANION").is_some_and(|s| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "1" | "on" | "true" | "yes"
            )
        });
        let lifetime = match get("APH_ZURKON_LIFETIME")
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("indefinite" | "infinite" | "1") => LifetimeMode::Indefinite,
            _ => LifetimeMode::GameDefault,
        };
        let shots = match get("APH_ZURKON_SHOTS")
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("unlimited" | "infinite" | "1") => ShotsMode::Unlimited,
            _ => ShotsMode::GameDefault,
        };
        let max_count = get("APH_ZURKON_COUNT")
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(1)
            .clamp(1, MAX_COMPANIONS);
        Self {
            enabled,
            lifetime,
            shots,
            max_count,
        }
    }
}

/// Snapshot of Mr. Zurkon's inventory slot from the player record.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZurkonInventory {
    pub owned: bool,
    pub ammo: f32,
    pub level: u8,
}

impl ZurkonInventory {
    /// Whether Ratchet owns Mr. Zurkon and has at least one unit of ammo left.
    #[must_use]
    pub fn has_ammo(self) -> bool {
        self.owned && self.ammo.is_finite() && self.ammo >= 1.0
    }
}

/// Reads Mr. Zurkon's inventory slot (`+0x40`) from a big-endian player record buffer.
#[must_use]
pub fn read_inventory(player: &[u8]) -> ZurkonInventory {
    if player.len() < INV_OFFSET + INV_ENTRY_SIZE {
        return ZurkonInventory::default();
    }
    let e = &player[INV_OFFSET..INV_OFFSET + INV_ENTRY_SIZE];
    let ammo_bits = u32::from_be_bytes([
        e[INV_AMMO_OFFSET],
        e[INV_AMMO_OFFSET + 1],
        e[INV_AMMO_OFFSET + 2],
        e[INV_AMMO_OFFSET + 3],
    ]);
    ZurkonInventory {
        owned: e[INV_OWNED_OFFSET] != 0,
        ammo: f32::from_bits(ammo_bits),
        level: e[INV_LEVEL_OFFSET],
    }
}

/// Per-frame state fed into [`ZurkonCompanion::tick`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZurkonFrameInput {
    pub now_ms: u64,
    pub level_id: u32,
    pub in_cutscene: bool,
    pub in_menu: bool,
    pub hero_alive: bool,
    pub inventory: ZurkonInventory,
    pub enemy_in_combat: bool,
    pub active_zurkons: u32,
}

/// Actions requested for this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZurkonAction {
    /// Invoke the game's Mr. Zurkon deploy function directly (consumes 1 ammo).
    pub deploy: bool,
    /// Keep active Mr. Zurkon(s) from expiring on lifetime timer.
    pub keep_alive: bool,
    /// Prevent active Mr. Zurkon(s) from expiring on shot count while ammo remains.
    pub unlimited_shots: bool,
}

impl ZurkonAction {
    #[must_use]
    pub const fn to_flags(self) -> u32 {
        (if self.deploy { flag::DEPLOY } else { 0 })
            | (if self.keep_alive { flag::KEEP_ALIVE } else { 0 })
            | (if self.unlimited_shots {
                flag::UNLIMITED_SHOTS
            } else {
                0
            })
    }
}

/// Stateful controller for automatic Mr. Zurkon deployment and redeployment.
#[derive(Clone, Debug, Default)]
pub struct ZurkonCompanion {
    last_deploy_ms: Option<u64>,
    last_level: u32,
}

impl ZurkonCompanion {
    pub fn reset(&mut self) {
        self.last_deploy_ms = None;
        self.last_level = 0;
    }

    pub fn tick(&mut self, cfg: ZurkonConfig, input: ZurkonFrameInput) -> ZurkonAction {
        if input.level_id != self.last_level {
            self.last_level = input.level_id;
            self.last_deploy_ms = None;
        }
        if !cfg.enabled {
            return ZurkonAction::default();
        }
        let non_combat_level = crate::sprint::is_non_foot_level(input.level_id);
        let playable =
            !non_combat_level && !input.in_cutscene && !input.in_menu && input.hero_alive;
        if !playable || !input.enemy_in_combat {
            if !input.enemy_in_combat {
                self.last_deploy_ms = None;
            }
            return ZurkonAction {
                deploy: false,
                keep_alive: cfg.lifetime == LifetimeMode::Indefinite && input.active_zurkons > 0,
                unlimited_shots: cfg.shots == ShotsMode::Unlimited && input.inventory.has_ammo(),
            };
        }

        let cooldown_ready = self
            .last_deploy_ms
            .is_none_or(|t| input.now_ms.saturating_sub(t) >= REDEPLOY_COOLDOWN_MS);
        let deploy =
            input.inventory.has_ammo() && input.active_zurkons < cfg.max_count && cooldown_ready;
        if deploy {
            self.last_deploy_ms = Some(input.now_ms);
        }
        ZurkonAction {
            deploy,
            keep_alive: cfg.lifetime == LifetimeMode::Indefinite
                && (input.active_zurkons > 0 || deploy),
            unlimited_shots: cfg.shots == ShotsMode::Unlimited && input.inventory.has_ammo(),
        }
    }
}

/// Packed runtime config: bit 7 = initialized, bit 0 = enabled, bit 1 = indefinite lifetime,
/// bit 2 = unlimited shots, bits 4..=5 = max_count (1..=3).
static CONFIG_PACKED: AtomicU8 = AtomicU8::new(0);
static COMPANION: Mutex<ZurkonCompanion> = Mutex::new(ZurkonCompanion {
    last_deploy_ms: None,
    last_level: 0,
});

fn pack(cfg: ZurkonConfig) -> u8 {
    0x80 | u8::from(cfg.enabled)
        | (u8::from(cfg.lifetime == LifetimeMode::Indefinite) << 1)
        | (u8::from(cfg.shots == ShotsMode::Unlimited) << 2)
        | (((cfg.max_count.clamp(1, MAX_COMPANIONS) as u8) & 0x3) << 4)
}

fn unpack(bits: u8) -> ZurkonConfig {
    ZurkonConfig {
        enabled: bits & 1 != 0,
        lifetime: if bits & (1 << 1) != 0 {
            LifetimeMode::Indefinite
        } else {
            LifetimeMode::GameDefault
        },
        shots: if bits & (1 << 2) != 0 {
            ShotsMode::Unlimited
        } else {
            ShotsMode::GameDefault
        },
        max_count: u32::from((bits >> 4) & 0x3).clamp(1, MAX_COMPANIONS),
    }
}

/// Reads the live Mr. Zurkon companion config, lazily initialized from `APH_ZURKON_*`.
#[must_use]
pub fn current_config() -> ZurkonConfig {
    let bits = CONFIG_PACKED.load(Ordering::Relaxed);
    if bits & 0x80 != 0 {
        return unpack(bits);
    }
    let cfg = ZurkonConfig::from_vars(|k| std::env::var(k).ok());
    let encoded = pack(cfg);
    let _ = CONFIG_PACKED.compare_exchange(0, encoded, Ordering::Relaxed, Ordering::Relaxed);
    unpack(CONFIG_PACKED.load(Ordering::Relaxed))
}

/// Updates the Mr. Zurkon companion config at runtime.
pub fn set_config(cfg: ZurkonConfig) {
    CONFIG_PACKED.store(pack(cfg), Ordering::Relaxed);
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_zurkon_enabled() -> i32 {
    i32::from(current_config().enabled)
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_zurkon_lifetime_indefinite() -> i32 {
    let c = current_config();
    i32::from(c.enabled && c.lifetime == LifetimeMode::Indefinite)
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_zurkon_shots_unlimited() -> i32 {
    let c = current_config();
    i32::from(c.enabled && c.shots == ShotsMode::Unlimited)
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_zurkon_max_count() -> u32 {
    current_config().max_count
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_zurkon_set_config(
    enabled: i32,
    indefinite: i32,
    unlimited_shots: i32,
    max_count: u32,
) {
    set_config(ZurkonConfig {
        enabled: enabled != 0,
        lifetime: if indefinite != 0 {
            LifetimeMode::Indefinite
        } else {
            LifetimeMode::GameDefault
        },
        shots: if unlimited_shots != 0 {
            ShotsMode::Unlimited
        } else {
            ShotsMode::GameDefault
        },
        max_count: max_count.clamp(1, MAX_COMPANIONS),
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn aph_zurkon_reset() {
    if let Ok(mut c) = COMPANION.lock() {
        c.reset();
    }
}

/// Evaluates one frame of Mr. Zurkon companion state; returns `1` when a new Mr. Zurkon should
/// be deployed directly through the game's deploy function.
///
/// # Safety
/// `player_ptr` must be null or point to at least `INV_OFFSET + INV_ENTRY_SIZE` readable bytes
/// of the player record; `out_flags` must be null or writable.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn aph_zurkon_tick(
    now_ms: u64,
    level_id: u32,
    in_cutscene: i32,
    in_menu: i32,
    hero_alive: i32,
    player_ptr: *const u8,
    enemy_in_combat: i32,
    active_zurkons: u32,
    out_flags: *mut u32,
) -> i32 {
    let inventory = if player_ptr.is_null() {
        ZurkonInventory::default()
    } else {
        // SAFETY: caller guarantees `player_ptr` covers the Zurkon inventory entry.
        let slice = unsafe { std::slice::from_raw_parts(player_ptr, INV_OFFSET + INV_ENTRY_SIZE) };
        read_inventory(slice)
    };
    let action = COMPANION
        .lock()
        .map(|mut c| {
            c.tick(
                current_config(),
                ZurkonFrameInput {
                    now_ms,
                    level_id,
                    in_cutscene: in_cutscene != 0,
                    in_menu: in_menu != 0,
                    hero_alive: hero_alive != 0,
                    inventory,
                    enemy_in_combat: enemy_in_combat != 0,
                    active_zurkons,
                },
            )
        })
        .unwrap_or_default();
    if !out_flags.is_null() {
        // SAFETY: caller's contract.
        unsafe { out_flags.write(action.to_flags()) };
    }
    i32::from(action.deploy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_defaults_and_options() {
        let d = ZurkonConfig::from_vars(|_| None);
        assert_eq!(d, ZurkonConfig::default());
        assert!(!d.enabled && d.max_count == 1);

        let custom = ZurkonConfig::from_vars(|k| {
            match k {
                "APH_ZURKON_COMPANION" => Some("1"),
                "APH_ZURKON_LIFETIME" => Some("indefinite"),
                "APH_ZURKON_SHOTS" => Some("unlimited"),
                "APH_ZURKON_COUNT" => Some("3"),
                _ => None,
            }
            .map(String::from)
        });
        assert_eq!(
            custom,
            ZurkonConfig {
                enabled: true,
                lifetime: LifetimeMode::Indefinite,
                shots: ShotsMode::Unlimited,
                max_count: 3,
            }
        );
        assert_eq!(unpack(pack(custom)), custom);

        let clamped = ZurkonConfig::from_vars(|k| (k == "APH_ZURKON_COUNT").then(|| "9".into()));
        assert_eq!(clamped.max_count, 3);
    }

    #[test]
    fn reads_zurkon_inventory_slot() {
        let mut buf = vec![0u8; INV_OFFSET + INV_ENTRY_SIZE];
        buf[INV_OFFSET + INV_AMMO_OFFSET..INV_OFFSET + INV_AMMO_OFFSET + 4]
            .copy_from_slice(&5.0f32.to_bits().to_be_bytes());
        buf[INV_OFFSET + INV_OWNED_OFFSET] = 1;
        buf[INV_OFFSET + INV_LEVEL_OFFSET] = 4;
        let inv = read_inventory(&buf);
        assert!(inv.has_ammo());
        assert_eq!(inv.ammo, 5.0);
        assert_eq!(inv.level, 4);
    }

    #[test]
    fn deploys_redeploy_and_respects_count_ammo_and_cooldown() {
        let cfg = ZurkonConfig {
            enabled: true,
            lifetime: LifetimeMode::Indefinite,
            shots: ShotsMode::Unlimited,
            max_count: 2,
        };
        let mut comp = ZurkonCompanion::default();
        let base = ZurkonFrameInput {
            now_ms: 1000,
            level_id: 2,
            in_cutscene: false,
            in_menu: false,
            hero_alive: true,
            inventory: ZurkonInventory {
                owned: true,
                ammo: 3.0,
                level: 2,
            },
            enemy_in_combat: true,
            active_zurkons: 0,
        };

        // First enemy in combat deploys Zurkon #1.
        let a = comp.tick(cfg, base);
        assert!(a.deploy && a.keep_alive && a.unlimited_shots);

        // Cooldown prevents immediate double-deploy before moby spawns.
        let a = comp.tick(
            cfg,
            ZurkonFrameInput {
                now_ms: 1200,
                active_zurkons: 1,
                ..base
            },
        );
        assert!(!a.deploy && a.keep_alive && a.unlimited_shots);

        // After cooldown, Zurkon #2 deploys up to max_count = 2.
        let a = comp.tick(
            cfg,
            ZurkonFrameInput {
                now_ms: 1800,
                active_zurkons: 1,
                ..base
            },
        );
        assert!(a.deploy);

        // At max_count = 2, no further deployment.
        let a = comp.tick(
            cfg,
            ZurkonFrameInput {
                now_ms: 3000,
                active_zurkons: 2,
                ..base
            },
        );
        assert!(!a.deploy);

        // One expires -> redeploys automatically.
        let a = comp.tick(
            cfg,
            ZurkonFrameInput {
                now_ms: 3800,
                active_zurkons: 1,
                ..base
            },
        );
        assert!(a.deploy);

        // Out of ammo -> stops deploying and disables unlimited_shots.
        let a = comp.tick(
            cfg,
            ZurkonFrameInput {
                now_ms: 5000,
                active_zurkons: 0,
                inventory: ZurkonInventory {
                    owned: true,
                    ammo: 0.0,
                    level: 2,
                },
                ..base
            },
        );
        assert!(!a.deploy && !a.unlimited_shots);

        // Space sector or cutscene never deploys.
        let a = comp.tick(
            cfg,
            ZurkonFrameInput {
                now_ms: 6000,
                level_id: 3,
                ..base
            },
        );
        assert!(!a.deploy);
    }
}
