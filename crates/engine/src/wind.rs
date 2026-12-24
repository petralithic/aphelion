//! Foliage wind: a remaster effect ([`WIND`], on in the Remastered look) that sways the
//! game's plants.
//!
//! The work is Perihelion's (`perihelion_mesh::wind` and the draw engine's vertex replacement
//! hook): every vertex program gets a sway on its position input, the programs in
//! [`FOLIAGE`] mark the vertex arrays they draw (as does the mesh pack's `wind.txt`, see
//! `meshpack`), and the draw engine gives a sway only to draws of marked arrays, in every pass
//! (depth, shadow, colour), so a plant's passes still meet. Each array's sway carries its own
//! height and anchor, since most world geometry has 16-bit positions in thousands of units.
//! Every other draw gets none, which leaves its positions exactly as the game's: the Classic
//! look, or the switch off, is the game's geometry.
//!
//! [`FOLIAGE`] is curated: alpha-tested vertex programs that draw leaves, grass and hanging
//! plants, checked one by one with `rsx-gpu-replay --wind FILE --wind-strength 30` against
//! the replay captures, leaving out fences, grates, hair and effects.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use perihelion_mesh::wind::{Wind, patch};

use crate::remaster::{self, Feature};

/// The switch table's row.
pub const WIND: Feature = Feature {
    key: "wind",
    label: "Foliage wind",
    help: "Leaves, grass and hanging plants sway in a light breeze, trees' branches each with their own flutter, in every pass, so their shadows move with them. A few instructions in each vertex program; under 0.05 ms at 2x in Zolar Forest.",
    remastered: true,
};

/// The vertex programs (draw engine `vp_cache_hash`) that draw foliage in A Crack in Time.
///
/// Both draw tree canopies (leaf clusters), checked in the Zolar Forest (grcap2) and Gimlick
/// Valley captures. Left out: `8fd127e963900933` (world geometry in the grcombat arena) and the
/// Krell canyon waterfall programs `c0d09f336751478f` and `c41f86575bfb5bc3`.
pub const FOLIAGE: &[u64] = &[0x8532_86b7_8773_a387, 0xec9d_dcac_2855_f2e5];

unsafe extern "C" {
    fn rsx_draw_engine_set_vs_replace(
        f: Option<unsafe extern "C" fn(u64, u64, *const c_char, *const c_char) -> *const c_char>,
    );
    fn rsx_draw_engine_set_wind(time: f32, strength: f32);
    fn rsx_draw_engine_ps_salt_building() -> u64;
}

/// Whether a pipeline gets the sway in its vertex program: only under a remaster key (a salt
/// of the Remastered look's effects) or with the switch on. Pipelines keyed with no salt, or
/// only for Smooth edges (the Classic look), keep the game's own text, so they match what the
/// shipped shader keys build ahead and what the program list records: a rewritten vertex
/// program changes the SPIR-V the key is made of, and the draw engine records no program
/// whose text a hook changed. Patching every program in every look made the shader keys
/// build nothing a draw took (from 2026-12-16).
const fn sways(salt: u64, wind_on: bool) -> bool {
    !crate::shaders::keeps_game_programs(salt) || wind_on
}

thread_local! {
    /// The last program returned on this thread: the hook keeps it valid until that
    /// thread's next call (the draw engine copies it before returning, from one thread
    /// today; per thread, a second caller can never free another's text).
    static LAST: RefCell<Option<CString>> = const { RefCell::new(None) };
}

/// The breeze's time wraps here, seamlessly: `perihelion_mesh::wind` sways at 1.9, 4.3 and
/// 1.3 radians a second, all whole multiples of 0.1, so every wave repeats each 20π s.
const WRAP_S: f64 = 1000.0 * std::f64::consts::PI;

unsafe extern "C" fn replace(
    vp: u64,
    fp: u64,
    vs: *const c_char,
    _ps: *const c_char,
) -> *const c_char {
    // No pairing from an earlier pipeline survives into this one, whatever returns early.
    crate::fur::unpair();
    std::panic::catch_unwind(|| {
        if vs.is_null() {
            return std::ptr::null();
        }
        // SAFETY: the draw engine passes NUL-terminated text, valid for the call.
        let Ok(text) = unsafe { CStr::from_ptr(vs) }.to_str() else {
            return std::ptr::null();
        };
        // SAFETY: a plain read on the C side, on this (the RSX) thread during the call; the
        // key salt is set before the hooks run.
        let salt = unsafe { rsx_draw_engine_ps_salt_building() };
        let swayed = sways(salt, remaster::on(&WIND))
            .then(|| patch(text, Wind::default(), FOLIAGE.contains(&vp)))
            .flatten();
        // APH_VS_DUMP=DIR: each program as built, `<vp>.hlsl`, and `vp-text.txt` mapping the
        // engine's hash to the text hash a mesh dump records (to curate FOLIAGE and fur).
        if let Some(d) = std::env::var_os("APH_VS_DUMP") {
            dump(std::path::Path::new(&d), vp, text, swayed.as_deref());
        }
        // Fur after wind: it reads the texture coordinate, wind the position. It also tells
        // the pixel hook, which runs next for this pipeline, to cut the shells.
        let out = crate::fur::vs(vp, fp, text, swayed.as_deref()).or(swayed);
        let Some(c) = out.and_then(|p| CString::new(p).ok()) else {
            return std::ptr::null();
        };
        LAST.with_borrow_mut(|last| last.insert(c).as_ptr())
    })
    .unwrap_or(std::ptr::null())
}

/// `APH_VS_DUMP`: `<vp>.hlsl` (the translation) once per program, and a `vp-text.txt` line
/// `<vp> <xxh3 of the text> <xxh3 of the swayed text>` for it.
fn dump(dir: &std::path::Path, vp: u64, text: &str, swayed: Option<&str>) {
    use std::io::Write as _;
    let p = dir.join(format!("{vp:016x}.hlsl"));
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    // The first thread to create the file writes it and its line; any other (or a later
    // pipeline with the same program) finds it there and stops.
    let Ok(mut f) = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&p)
    else {
        return;
    };
    let _ = f.write_all(text.as_bytes());
    let th = perihelion_mesh::fur::text_hash;
    let line = format!(
        "{vp:016x} {:016x} {:016x}\n",
        th(text),
        swayed.map_or(0, th)
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("vp-text.txt"))
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Registers the hook (once, from the frame end). Strength stays 0 until [`frame_end`].
pub fn install() {
    // SAFETY: `replace` lives for the program; the hook is atomic on the C side.
    unsafe { rsx_draw_engine_set_vs_replace(Some(replace)) };
}

/// Once a frame: the breeze's time, and its strength from the switch (0 off).
pub fn frame_end() {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    static LAST_ON: AtomicU32 = AtomicU32::new(u32::MAX);
    let t = (START.get_or_init(Instant::now).elapsed().as_secs_f64() % WRAP_S) as f32;
    let on = u32::from(remaster::on(&WIND) && !FOLIAGE.is_empty());
    if LAST_ON.swap(on, Ordering::Relaxed) != on || on == 1 {
        // SAFETY: two floats, any thread.
        unsafe { rsx_draw_engine_set_wind(t, if on == 1 { 1.0 } else { 0.0 }) };
    }
}

#[cfg(test)]
mod tests {
    use super::{WRAP_S, sways};

    #[test]
    fn classic_pipelines_keep_the_games_vertex_programs() {
        assert!(!sways(0, false));
        assert!(sways(0x1234, false));
        // Smooth edges in Classic (FXAA, TAA) salts the keys, but only the final pass changes.
        for (bit, f, _) in crate::shaders::all_effects() {
            let edges = [crate::shaders::FXAA.key, crate::shaders::TAA.key].contains(&f.key);
            assert_eq!(sways(crate::shaders::salt(bit), false), !edges, "{}", f.key);
        }
        assert!(sways(0, true));
    }

    #[test]
    fn the_wrap_is_a_whole_period_of_every_wave() {
        for w in [1.9f64, 4.3, 1.3] {
            let turns = w * WRAP_S / std::f64::consts::TAU;
            assert!((turns - turns.round()).abs() < 1e-9, "{w}: {turns} turns");
        }
    }
}
