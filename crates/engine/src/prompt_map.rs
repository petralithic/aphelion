//! Shoulder-button prompt mapping across `APH_DS_SWAP` ("Fire button") and
//! `APH_SWAP_SHOULDERS` ("Bumpers and triggers").
//!
//! `cellPad.c` (`pad_map`) applies the two settings in order:
//! 1. `swap_shoulders`: trades L1 <-> L2 and R1 <-> R2 before the Rift Apart layout.
//! 2. `fire_on_r2` (`APH_DS_SWAP`): trades R1 <-> R2 on top, and adds two left-side
//!    context rules (Quick Select lets both L1 and L2 page left; hoverboots lets L2 boost
//!    as game R2 alongside R1).
//!
//! Every on-screen prompt surface (font glyphs, the HUD "R2 + square" tether texture, the
//! Quick Select ring badges, Scaleform menu keycaps, and the Settings hold/toggle labels)
//! derives its button swap flags from this module so prompts stay aligned with the physical
//! button the player presses.

/// PlayStation `CELL_PAD_CTRL_*` bit positions for the four shoulder buttons.
pub const BTN_L2: u32 = 1 << 8;
pub const BTN_R2: u32 = 1 << 9;
pub const BTN_L1: u32 = 1 << 10;
pub const BTN_R1: u32 = 1 << 11;

/// One of the four PlayStation shoulder buttons (physical or logical game button).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shoulder {
    L1,
    L2,
    R1,
    R2,
}

impl Shoulder {
    /// PlayStation button name shown in menus and settings.
    #[must_use]
    pub const fn ps_name(self) -> &'static str {
        match self {
            Self::L1 => "L1",
            Self::L2 => "L2",
            Self::R1 => "R1",
            Self::R2 => "R2",
        }
    }

    /// The `CELL_PAD_CTRL_*` bit for this shoulder button.
    #[must_use]
    pub const fn bit(self) -> u32 {
        match self {
            Self::L1 => BTN_L1,
            Self::L2 => BTN_L2,
            Self::R1 => BTN_R1,
            Self::R2 => BTN_R2,
        }
    }

    /// Decode a `CELL_PAD_CTRL_*` bit into a shoulder button.
    #[must_use]
    pub const fn from_bit(btn: u32) -> Option<Self> {
        match btn {
            BTN_L1 => Some(Self::L1),
            BTN_L2 => Some(Self::L2),
            BTN_R1 => Some(Self::R1),
            BTN_R2 => Some(Self::R2),
            _ => None,
        }
    }
}

/// Active controller shoulder swap settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapConfig {
    /// `APH_DS_SWAP` ("Fire button": R2 Rift Apart layout vs R1 PS3 layout).
    pub fire_on_r2: bool,
    /// `APH_SWAP_SHOULDERS` ("Bumpers and triggers": triggers on L1/R1, bumpers on L2/R2).
    pub swap_shoulders: bool,
}

/// Gameplay context that alters shoulder routing in `cellPad.c` (`pad_map`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PadContext {
    /// Quick Select weapon ring is open (`g_aph_ctx_quickselect`, Triangle held).
    pub quickselect: bool,
    /// Ratchet is riding the hoverboots (`g_aph_ctx_hoverboots`).
    pub hoverboots: bool,
}

/// Which prompt surfaces should swap their shoulder art for a PlayStation controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShoulderPrompts {
    /// Swap font glyph records `E007` (L1) <-> `E008` (L2).
    pub swap_l: bool,
    /// Swap font glyph records `E00B` (R1) <-> `E00C` (R2).
    pub swap_r: bool,
    /// Redraw the HUD "R2 + square" tether / ship-module picture as "R1 + square".
    pub swap_hud_r2: bool,
    /// Redraw the Quick Select "L1" ring badge as "L2".
    pub swap_badge_l: bool,
    /// Redraw the Quick Select "R1" ring badge as "R2".
    pub swap_badge_r: bool,
}

impl ShoulderPrompts {
    /// Compute all PlayStation prompt swap flags for `cfg` and `ctx`.
    #[must_use]
    pub const fn for_state(cfg: SwapConfig, ctx: PadContext) -> Self {
        let swap_r = cfg.fire_on_r2 ^ cfg.swap_shoulders;
        let swap_l = (cfg.fire_on_r2 && ctx.quickselect) ^ cfg.swap_shoulders;
        let swap_badge_l = cfg.fire_on_r2 ^ cfg.swap_shoulders;
        let swap_badge_r = swap_r;
        Self {
            swap_l,
            swap_r,
            swap_hud_r2: swap_r,
            swap_badge_l,
            swap_badge_r,
        }
    }
}

/// Model of `cellPad.c` `pad_map` for a single physical shoulder press with default
/// `APH_PAD_*` bindings: returns the game shoulder button it triggers in `cfg` and `ctx`.
#[must_use]
pub const fn physical_press_triggers(phys: Shoulder, cfg: SwapConfig, ctx: PadContext) -> Shoulder {
    let stage1 = if cfg.swap_shoulders {
        match phys {
            Shoulder::L1 => Shoulder::L2,
            Shoulder::L2 => Shoulder::L1,
            Shoulder::R1 => Shoulder::R2,
            Shoulder::R2 => Shoulder::R1,
        }
    } else {
        phys
    };
    if !cfg.fire_on_r2 {
        return stage1;
    }
    match stage1 {
        Shoulder::L1 => Shoulder::L1,
        Shoulder::L2 => {
            if ctx.quickselect {
                Shoulder::L1
            } else if ctx.hoverboots {
                Shoulder::R2
            } else {
                Shoulder::L2
            }
        }
        Shoulder::R1 => Shoulder::R2,
        Shoulder::R2 => Shoulder::R1,
    }
}

/// The physical shoulder button that should be shown in prompts for the game's `game` button.
///
/// In Quick Select with `fire_on_r2` active, both L1 and L2 send game L1; this returns the
/// trigger-aligned button (`L2` when `!swap_shoulders`, `L1` when `swap_shoulders`) so the
/// left page button pairs symmetrically with the right page button (`R2` / `R1`).
#[must_use]
pub const fn physical_for_game(game: Shoulder, cfg: SwapConfig, ctx: PadContext) -> Shoulder {
    let p = ShoulderPrompts::for_state(cfg, ctx);
    match game {
        Shoulder::L1 => {
            if p.swap_l {
                Shoulder::L2
            } else {
                Shoulder::L1
            }
        }
        Shoulder::L2 => {
            if p.swap_l {
                Shoulder::L1
            } else {
                Shoulder::L2
            }
        }
        Shoulder::R1 => {
            if p.swap_r {
                Shoulder::R2
            } else {
                Shoulder::R1
            }
        }
        Shoulder::R2 => {
            if p.swap_r {
                Shoulder::R1
            } else {
                Shoulder::R2
            }
        }
    }
}

/// Scaleform menu keycap label for a PlayStation controller (`family == 0`): returns the
/// physical button name only when `game` moved to a different physical shoulder button, or
/// `None` so Scaleform keeps its native PS3 icon.
#[must_use]
pub const fn ps_menu_label(game: Shoulder, cfg: SwapConfig) -> Option<&'static str> {
    let phys = physical_for_game(
        game,
        cfg,
        PadContext {
            quickselect: false,
            hoverboots: false,
        },
    );
    if phys as u8 == game as u8 {
        None
    } else {
        Some(phys.ps_name())
    }
}

/// Whether physical R2 (the right trigger) currently fires (game R1) — governs DualSense
/// weapon-trigger resistance, trigger kick, half-pull fire, and Xbox impulse triggers.
#[must_use]
pub const fn fire_on_r2_trigger(cfg: SwapConfig) -> bool {
    cfg.fire_on_r2 ^ cfg.swap_shoulders
}

/// Physical button name for the four hold/toggle settings (`APH_AIM_MODE`, `APH_L1_MODE`,
/// `APH_R1_MODE`, `APH_R2_MODE`) after `cfg` is applied.
#[must_use]
pub const fn hold_setting_physical(game: Shoulder, cfg: SwapConfig) -> &'static str {
    let phys = physical_for_game(
        game,
        cfg,
        PadContext {
            quickselect: false,
            hoverboots: false,
        },
    );
    match phys {
        Shoulder::L1 => "L1",
        Shoulder::L2 => "L2",
        Shoulder::R1 => "R1",
        Shoulder::R2 => "R2",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_CONFIGS: [SwapConfig; 4] = [
        SwapConfig {
            fire_on_r2: false,
            swap_shoulders: false,
        },
        SwapConfig {
            fire_on_r2: true,
            swap_shoulders: false,
        },
        SwapConfig {
            fire_on_r2: false,
            swap_shoulders: true,
        },
        SwapConfig {
            fire_on_r2: true,
            swap_shoulders: true,
        },
    ];

    const ALL_SHOULDERS: [Shoulder; 4] = [Shoulder::L1, Shoulder::L2, Shoulder::R1, Shoulder::R2];

    #[test]
    fn normal_play_prompt_always_triggers_the_expected_game_button() {
        let normal = PadContext::default();
        for cfg in ALL_CONFIGS {
            for game in ALL_SHOULDERS {
                let shown = physical_for_game(game, cfg, normal);
                assert_eq!(
                    physical_press_triggers(shown, cfg, normal),
                    game,
                    "cfg={cfg:?} game={game:?} shown={shown:?}"
                );
            }
        }
    }

    #[test]
    fn quick_select_badges_and_prompts_trigger_ring_paging_symmetrically() {
        let qs = PadContext {
            quickselect: true,
            hoverboots: false,
        };
        for cfg in ALL_CONFIGS {
            let shown_l = physical_for_game(Shoulder::L1, cfg, qs);
            let shown_r = physical_for_game(Shoulder::R1, cfg, qs);
            assert_eq!(
                physical_press_triggers(shown_l, cfg, qs),
                Shoulder::L1,
                "cfg={cfg:?} left quick select"
            );
            assert_eq!(
                physical_press_triggers(shown_r, cfg, qs),
                Shoulder::R1,
                "cfg={cfg:?} right quick select"
            );
            // Left and right Quick Select badges are always on matching rows (L1/R1 or L2/R2).
            let flags = ShoulderPrompts::for_state(cfg, qs);
            assert_eq!(flags.swap_badge_l, flags.swap_badge_r);
            assert_eq!(flags.swap_l, flags.swap_badge_l);
            assert_eq!(flags.swap_r, flags.swap_badge_r);
        }
    }

    #[test]
    fn hoverboots_boost_and_fire_prompts_trigger_the_right_game_buttons() {
        let hb = PadContext {
            quickselect: false,
            hoverboots: true,
        };
        for cfg in ALL_CONFIGS {
            let fire = physical_for_game(Shoulder::R1, cfg, hb);
            let boost = physical_for_game(Shoulder::R2, cfg, hb);
            let look = physical_for_game(Shoulder::L1, cfg, hb);
            assert_eq!(physical_press_triggers(fire, cfg, hb), Shoulder::R1);
            assert_eq!(physical_press_triggers(boost, cfg, hb), Shoulder::R2);
            assert_eq!(physical_press_triggers(look, cfg, hb), Shoulder::L1);
            // When fire_on_r2 is on, the left trigger (or bumper if shoulders swapped) also boosts.
            if cfg.fire_on_r2 {
                let extra_boost = if cfg.swap_shoulders {
                    Shoulder::L1
                } else {
                    Shoulder::L2
                };
                assert_eq!(physical_press_triggers(extra_boost, cfg, hb), Shoulder::R2);
            }
        }
    }

    #[test]
    fn tether_and_ship_module_hud_picture_matches_r2_across_all_swaps() {
        // Owner report: Kinetic Tether / removing spaceship modules is game R2 + Square.
        let cases = [
            // (fire_on_r2, swap_shoulders, expected_hud_shows_r1, expected_physical_button)
            (false, false, false, Shoulder::R2),
            (true, false, true, Shoulder::R1),
            (false, true, true, Shoulder::R1),
            (true, true, false, Shoulder::R2),
        ];
        for (fire_on_r2, swap_shoulders, want_r1, phys) in cases {
            let cfg = SwapConfig {
                fire_on_r2,
                swap_shoulders,
            };
            let flags = ShoulderPrompts::for_state(cfg, PadContext::default());
            assert_eq!(flags.swap_hud_r2, want_r1);
            assert_eq!(
                physical_for_game(Shoulder::R2, cfg, PadContext::default()),
                phys
            );
            assert_eq!(
                physical_press_triggers(phys, cfg, PadContext::default()),
                Shoulder::R2
            );
        }
    }

    #[test]
    fn scaleform_ps_menu_labels_name_only_moved_shoulders() {
        // (0, 0): nothing moved.
        for btn in ALL_SHOULDERS {
            assert_eq!(ps_menu_label(btn, ALL_CONFIGS[0]), None);
        }
        // (1, 0): R1 <-> R2 moved, L1/L2 keep native PS3 icons.
        assert_eq!(ps_menu_label(Shoulder::L1, ALL_CONFIGS[1]), None);
        assert_eq!(ps_menu_label(Shoulder::L2, ALL_CONFIGS[1]), None);
        assert_eq!(ps_menu_label(Shoulder::R1, ALL_CONFIGS[1]), Some("R2"));
        assert_eq!(ps_menu_label(Shoulder::R2, ALL_CONFIGS[1]), Some("R1"));
        // (0, 1): all four moved.
        assert_eq!(ps_menu_label(Shoulder::L1, ALL_CONFIGS[2]), Some("L2"));
        assert_eq!(ps_menu_label(Shoulder::L2, ALL_CONFIGS[2]), Some("L1"));
        assert_eq!(ps_menu_label(Shoulder::R1, ALL_CONFIGS[2]), Some("R2"));
        assert_eq!(ps_menu_label(Shoulder::R2, ALL_CONFIGS[2]), Some("R1"));
        // (1, 1): L1 <-> L2 moved, R1/R2 cancelled back to native PS3 icons.
        assert_eq!(ps_menu_label(Shoulder::L1, ALL_CONFIGS[3]), Some("L2"));
        assert_eq!(ps_menu_label(Shoulder::L2, ALL_CONFIGS[3]), Some("L1"));
        assert_eq!(ps_menu_label(Shoulder::R1, ALL_CONFIGS[3]), None);
        assert_eq!(ps_menu_label(Shoulder::R2, ALL_CONFIGS[3]), None);
    }

    #[test]
    fn hold_toggle_settings_name_physical_buttons_after_swaps() {
        // (fire_on_r2, swap_shoulders) -> (Aim/L2, L1, R1/Fire, R2/Wrench)
        let expected = [
            (ALL_CONFIGS[0], ("L2", "L1", "R1", "R2")),
            (ALL_CONFIGS[1], ("L2", "L1", "R2", "R1")),
            (ALL_CONFIGS[2], ("L1", "L2", "R2", "R1")),
            (ALL_CONFIGS[3], ("L1", "L2", "R1", "R2")),
        ];
        for (cfg, (aim, l1, r1, r2)) in expected {
            assert_eq!(hold_setting_physical(Shoulder::L2, cfg), aim);
            assert_eq!(hold_setting_physical(Shoulder::L1, cfg), l1);
            assert_eq!(hold_setting_physical(Shoulder::R1, cfg), r1);
            assert_eq!(hold_setting_physical(Shoulder::R2, cfg), r2);
            assert_eq!(fire_on_r2_trigger(cfg), r1 == "R2");
        }
    }
}
