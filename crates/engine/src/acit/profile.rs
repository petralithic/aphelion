//! Which game version is running, and where its functions and data are.
//!
//! Every address here is written as the USA disc's (BCUS98124 1.00, [`USA100`]). Update 1.20
//! moves code and globals: its table is [`UPDATE120`], checked against
//! games/acit/versions/BCUS98124-1.20-host-functions.tsv and -host-bindings.tsv. Another disc
//! (the European BCES00511) gets the USA table moved through guest-addr. The version comes from
//! guest-addr ([`guest_addr::running`]) once the game is in memory; before that a lift is 1.20
//! when its function table has 1.20's script runner and movie invoke and not the disc's.

use guest_addr::Version;
use std::sync::OnceLock;

use crate::bridge;

/// The running lift's addresses for what the hooks reach.
#[derive(Debug, PartialEq, Eq)]
pub struct Addrs {
    pub version: Version,
    /// The player record (`[pool 0xC97940 - 0x7FC4]` on the disc).
    pub player: u32,
    /// The equipped weapon's id.
    pub weapon_id: u32,
    /// The camera rotation the bounds job uses (x y z w).
    pub cam_quat: u32,
    /// The main game thread's per-frame wait on MobyPreRender (its return address).
    pub main_wait_lr: u32,
    /// func_00929FFC's return into itself, and func_004E7D60's into it.
    pub resolve_lr: u32,
    pub wrap_lr: u32,
    /// func_002A7E88's 6 ms wait.
    pub spin_lr: u32,
    /// The main thread's wait on the collision job's command (its return address).
    pub coll_wait_lr: u32,
    /// The return address the skin list's calls get (inside func_004A3DB4).
    pub skin_lr: u32,
    /// skinNames .. skinValues: their names' pool offsets (r2-relative, not addresses).
    pub skin_vars: [u32; 6],
    /// The movie from its handle (func_004C64C8).
    pub f_movie: u32,
    /// The movie's Invoke helper (func_0094EF08).
    pub f_invoke: u32,
    /// Text tag -> entry (func_00937A90).
    pub f_text: u32,
    /// A Flash array's entries (func_0095D30C).
    pub f_flash_array: u32,
    /// Load-and-pcall a Lua chunk (func_005004BC).
    pub f_lua_run: u32,
    /// A weapon's top level, config, set experience, max out, name, ammo capacity.
    pub f_wpn_top: u32,
    pub f_wpn_cfg: u32,
    pub f_wpn_xp: u32,
    pub f_wpn_max: u32,
    pub f_wpn_name: u32,
    pub f_wpn_ammo: u32,
}

pub const USA100: Addrs = Addrs {
    version: Version::Usa100,
    player: 0x00E2_48E0,
    weapon_id: 0x00E2_4E78,
    cam_quat: 0x00F5_D690,
    main_wait_lr: 0x0064_59D0,
    resolve_lr: 0x0092_A018,
    wrap_lr: 0x004E_7D70,
    spin_lr: 0x002A_7F1C,
    coll_wait_lr: 0x002A_887C,
    skin_lr: 0x004A_4EE8,
    skin_vars: [0x7E60, 0x7E5C, 0x7E58, 0x7E54, 0x7E50, 0x7E4C],
    f_movie: 0x004C_64C8,
    f_invoke: 0x0094_EF08,
    f_text: 0x0093_7A90,
    f_flash_array: 0x0095_D30C,
    f_lua_run: 0x0050_04BC,
    f_wpn_top: 0x0046_7A58,
    f_wpn_cfg: 0x0046_72EC,
    f_wpn_xp: 0x0046_7C30,
    f_wpn_max: 0x0046_7D98,
    f_wpn_name: 0x0046_724C,
    f_wpn_ammo: 0x0046_6D7C,
};

pub const UPDATE120: Addrs = Addrs {
    version: Version::Usa120,
    player: 0x00E2_4A60,
    weapon_id: 0x00E2_4FF8,
    cam_quat: 0x00F5_D890,
    main_wait_lr: 0x0064_62D0,
    resolve_lr: 0x0092_9E08,
    wrap_lr: 0x004E_8610,
    spin_lr: 0x002A_7FA4,
    coll_wait_lr: 0x002A_8904,
    skin_lr: 0x004A_5F70,
    skin_vars: [0x7DF0, 0x7DEC, 0x7DE8, 0x7DE4, 0x7DE0, 0x7DDC],
    f_movie: 0x004C_6C2C,
    f_invoke: 0x0094_ECF8,
    f_text: 0x0093_7880,
    f_flash_array: 0x0095_D0FC,
    f_lua_run: 0x0050_0D5C,
    f_wpn_top: 0x0046_7DA0,
    f_wpn_cfg: 0x0046_7634,
    f_wpn_xp: 0x0046_7F78,
    f_wpn_max: 0x0046_80E0,
    f_wpn_name: 0x0046_7594,
    f_wpn_ammo: 0x0046_70C4,
};

impl Addrs {
    /// `version`'s table: the USA ones as they are, another disc's moved from the USA disc's.
    pub fn of(version: Version) -> Self {
        match version {
            Version::Usa100 => USA100,
            Version::Usa120 => UPDATE120,
            v @ Version::Eu100 => {
                let a = |x: u32| v.addr(x);
                let u = &USA100;
                Self {
                    version: v,
                    player: a(u.player),
                    weapon_id: a(u.weapon_id),
                    cam_quat: a(u.cam_quat),
                    main_wait_lr: a(u.main_wait_lr),
                    resolve_lr: a(u.resolve_lr),
                    wrap_lr: a(u.wrap_lr),
                    spin_lr: a(u.spin_lr),
                    coll_wait_lr: a(u.coll_wait_lr),
                    skin_lr: a(u.skin_lr),
                    skin_vars: u.skin_vars,
                    f_movie: a(u.f_movie),
                    f_invoke: a(u.f_invoke),
                    f_text: a(u.f_text),
                    f_flash_array: a(u.f_flash_array),
                    f_lua_run: a(u.f_lua_run),
                    f_wpn_top: a(u.f_wpn_top),
                    f_wpn_cfg: a(u.f_wpn_cfg),
                    f_wpn_xp: a(u.f_wpn_xp),
                    f_wpn_max: a(u.f_wpn_max),
                    f_wpn_name: a(u.f_wpn_name),
                    f_wpn_ammo: a(u.f_wpn_ammo),
                }
            }
        }
    }
}

/// The USA version from which functions a lift has (before the game is in memory).
pub fn pick(has: impl Fn(u32) -> bool) -> Version {
    let all = |a: &Addrs| has(a.f_lua_run) && has(a.f_invoke);
    if all(&UPDATE120) && !all(&USA100) {
        Version::Usa120
    } else {
        Version::Usa100
    }
}

/// The running version's addresses, resolved once: from guest-addr when the game is in
/// memory, else from the lift's functions (the European build always knows itself).
pub fn addrs() -> &'static Addrs {
    static A: OnceLock<Addrs> = OnceLock::new();
    A.get_or_init(|| {
        let v = guest_addr::running(super::mem::r32).unwrap_or_else(|| {
            if option_env!("APH_GAME_PROFILE") == Some(Version::Eu100.profile()) {
                Version::Eu100
            } else {
                pick(|a| bridge::lifted(a).is_some())
            }
        });
        Addrs::of(v)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../games/acit/versions/");

    fn tsv(name: &str) -> Vec<(u32, u32)> {
        let text = std::fs::read_to_string(format!("{ROOT}{name}")).unwrap();
        text.lines()
            .skip(1)
            .filter_map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                let (a, b) = if f.len() == 4 && f[0].len() > 8 {
                    (f[1], f[2])
                } else {
                    (f[0], f[1])
                };
                Some((
                    u32::from_str_radix(a, 16).ok()?,
                    u32::from_str_radix(b, 16).ok()?,
                ))
            })
            .collect()
    }

    /// Every disc/1.20 pair the tables hold is the one prepare-game-host rewrote stubs.cpp
    /// with.
    #[test]
    fn the_pairs_are_the_versions_tables() {
        let mut pairs = tsv("BCUS98124-1.20-host-functions.tsv");
        pairs.extend(tsv("BCUS98124-1.20-host-bindings.tsv"));
        let get = |disc: u32| pairs.iter().find(|p| p.0 == disc).map(|p| p.1);
        let d = &USA100;
        let u = &UPDATE120;
        for (a, b) in [
            (d.player, u.player),
            (d.weapon_id, u.weapon_id),
            (d.cam_quat, u.cam_quat),
            (d.main_wait_lr, u.main_wait_lr),
            (d.resolve_lr, u.resolve_lr),
            (d.wrap_lr, u.wrap_lr),
            (d.spin_lr, u.spin_lr),
            (d.coll_wait_lr, u.coll_wait_lr),
            (d.skin_lr, u.skin_lr),
            (d.f_movie, u.f_movie),
            (d.f_invoke, u.f_invoke),
            (d.f_text, u.f_text),
            (d.f_flash_array, u.f_flash_array),
            (d.f_lua_run, u.f_lua_run),
            (d.f_wpn_top, u.f_wpn_top),
            (d.f_wpn_cfg, u.f_wpn_cfg),
            (d.f_wpn_xp, u.f_wpn_xp),
            (d.f_wpn_max, u.f_wpn_max),
            (d.f_wpn_name, u.f_wpn_name),
            (d.f_wpn_ammo, u.f_wpn_ammo),
        ] {
            assert_eq!(get(a), Some(b), "{a:08X}");
        }
    }

    #[test]
    fn a_lift_is_picked_by_its_functions() {
        let disc = [USA100.f_lua_run, USA100.f_invoke];
        let upd = [UPDATE120.f_lua_run, UPDATE120.f_invoke];
        assert_eq!(pick(|a| disc.contains(&a)), Version::Usa100);
        assert_eq!(pick(|a| upd.contains(&a)), Version::Usa120);
        assert_eq!(pick(|_| false), Version::Usa100);
        assert_eq!(pick(|_| true), Version::Usa100);
    }

    /// The collision wait is keyed on the return from the `bl` into func_004E7D60's wrapper:
    /// 1.20's 002A8904 (in every [frame-waits] line) is 1.00's 002A887C.
    /// 1.00's 002A8904 is the next function's prologue, which no wait ever returns to.
    #[test]
    fn the_collision_wait_is_the_measured_one() {
        assert_eq!(UPDATE120.coll_wait_lr, 0x002A_8904);
        assert_eq!(USA100.coll_wait_lr, 0x002A_887C);
        assert_eq!(Version::Usa120.addr(0x002A_887C), 0x002A_8904);
    }

    /// guest-addr moves the data words the table names to 1.20's as the table has them.
    #[test]
    fn guest_addr_agrees_on_1_20_data() {
        for (a, b) in [
            (USA100.player, UPDATE120.player),
            (USA100.weapon_id, UPDATE120.weapon_id),
            (USA100.cam_quat, UPDATE120.cam_quat),
            (USA100.coll_wait_lr, UPDATE120.coll_wait_lr),
            (USA100.main_wait_lr, UPDATE120.main_wait_lr),
        ] {
            assert_eq!(Version::Usa120.addr(a), b, "{a:08X}");
        }
        assert_eq!(Addrs::of(Version::Usa100), USA100);
        assert_eq!(Addrs::of(Version::Usa120), UPDATE120);
    }
}
