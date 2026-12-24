//! The sun probe (debug, `APH_SUN_PROBE=1`): finds which fragment program constant carries
//! the sun direction, and where the game keeps it.
//!
//! The sun is not in the light pool. Its direction
//! reaches the GPU as a fragment program constant of the light pre-pass, so the probe watches
//! every draw's constants (Perihelion's `rsx_draw_engine_set_draw_observer`) and:
//!
//! - every [`SAMPLE`] frames logs, once per fragment program, the unit-length constants of
//!   draws that sample a render target or depth buffer (`[sun] ...`, with the target size, blend
//!   and sampled-target mask), and every constant of those draws at `APH_SUN_PROBE=all`;
//! - keeps each such constant's value from sample to sample; one that holds the same value for
//!   [`STEADY`] samples in a row (while the route turns the camera) is a world-space candidate,
//!   and its three floats are searched for, big-endian, in guest main memory (`[sun] scan`);
//! - every [`STATS`] frames logs each fragment program's draw count, blend count and sampled
//!   target mask (`[fpstat]`), which is also how the water programs are told apart.
//!
//! The sun itself (found with this probe, 2026-12-10): every lit material program, the ones
//! that sample the light pre-pass buffers on units 5 and 6, gets two world-space unit vectors
//! with w = 0 in c0 and c1, the same through a whole level while the camera turns. c0 is the
//! sun: the light pre-pass's sun program gets it again in view space (its c13, w = 2). c1 is a
//! second fixed direction (a fill or rim light). [`sun`] keeps the latest pair; the observer
//! is registered for it when the light list is wanted ([`crate::lights::wanted`]).
//!
//! Nothing here runs unless the probe variable is set or the light list is wanted.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Frames between logged samples.
pub const SAMPLE: u64 = 60;
/// Samples in a row with the same value before a constant is searched for.
pub const STEADY: u32 = 20;
/// Frames between `[fpstat]` summaries.
pub const STATS: u64 = 1800;

/// Perihelion's `rsx_draw_info`.
#[repr(C)]
pub struct DrawInfo {
    pub fp_hash: u64,
    pub fc: *const f32,
    pub n_fc: u32,
    pub rt_w: u32,
    pub rt_h: u32,
    pub blend: u32,
    pub rt_tex_mask: u32,
    /// The vertex program constants (Perihelion feat/fx-camera on).
    pub vc: *const f32,
    pub n_vc: u32,
}

unsafe extern "C" {
    fn rsx_draw_engine_set_draw_observer(f: Option<unsafe extern "C" fn(*const DrawInfo)>);
}

fn level() -> u8 {
    static L: OnceLock<u8> = OnceLock::new();
    *L.get_or_init(
        || match std::env::var("APH_SUN_PROBE").unwrap_or_default().trim() {
            "" | "0" => 0,
            "all" => 2,
            _ => 1,
        },
    )
}

#[derive(Default)]
struct Stat {
    draws: u64,
    blended: u64,
    rt_mask: u32,
    n_fc: u32,
    rt: (u32, u32),
}

#[derive(Default)]
struct State {
    /// The frame whose sample is being logged, and the programs logged in it.
    sample: u64,
    logged: HashSet<u64>,
    stats: HashMap<u64, Stat>,
    /// (program, constant) -> (value bits, samples in a row with it, last sample frame).
    steady: HashMap<(u64, u32), ([u32; 3], u32, u64)>,
    queued: HashSet<[u32; 3]>,
    to_scan: Vec<[u32; 3]>,
}

static FRAME: AtomicU64 = AtomicU64::new(0);
static SUN: Mutex<Option<([f32; 3], [f32; 3])>> = Mutex::new(None);

/// The sun direction (towards the sun, world space) and the second direction, from the last lit
/// material draw; `None` before one has drawn (or when nothing registered the observer).
#[must_use]
pub fn sun() -> Option<([f32; 3], [f32; 3])> {
    SUN.lock().ok().and_then(|s| *s)
}

/// The pair a lit material draw carries: units 5 and 6 sample targets, c0 and c1 unit with w 0.
#[must_use]
pub fn sun_pair(rt_tex_mask: u32, fc: &[[f32; 4]]) -> Option<([f32; 3], [f32; 3])> {
    let (a, b) = (fc.first()?, fc.get(1)?);
    (rt_tex_mask & 0x60 == 0x60 && is_unit(*a) && is_unit(*b) && a[3] == 0.0 && b[3] == 0.0)
        .then(|| ([a[0], a[1], a[2]], [b[0], b[1], b[2]]))
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();

fn state() -> &'static Mutex<State> {
    STATE.get_or_init(|| Mutex::new(State::default()))
}

/// Whether a constant is a direction: unit length within 2%.
#[must_use]
pub fn is_unit(v: [f32; 4]) -> bool {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (0.98..=1.02).contains(&l)
}

/// One draw (the RSX thread). Takes the state lock: a debug tool.
fn observe(d: &DrawInfo, fc: &[[f32; 4]], frame: u64) {
    let Ok(mut s) = state().lock() else { return };
    let st = s.stats.entry(d.fp_hash).or_default();
    st.draws += 1;
    st.blended += u64::from(d.blend != 0);
    st.rt_mask |= d.rt_tex_mask;
    st.n_fc = d.n_fc;
    st.rt = (d.rt_w, d.rt_h);
    if d.rt_tex_mask == 0 || !frame.is_multiple_of(SAMPLE) {
        return;
    }
    if s.sample != frame {
        s.sample = frame;
        s.logged.clear();
    }
    if !s.logged.insert(d.fp_hash) {
        return;
    }
    let mut line = format!(
        "[sun] f {frame} fp {:016x} rt {}x{} blend {} rtmask {:x}",
        d.fp_hash, d.rt_w, d.rt_h, d.blend, d.rt_tex_mask
    );
    for (i, c) in fc.iter().enumerate() {
        if level() >= 2 || is_unit(*c) {
            line += &format!(" c{i}=({:.4},{:.4},{:.4},{:.4})", c[0], c[1], c[2], c[3]);
        }
        if !is_unit(*c) {
            continue;
        }
        let bits = [c[0].to_bits(), c[1].to_bits(), c[2].to_bits()];
        let k = (d.fp_hash, i as u32);
        let prev = s.steady.get(&k).copied();
        let run = match prev {
            Some((b, n, at)) if b == bits && frame - at == SAMPLE => n + 1,
            _ => 1,
        };
        s.steady.insert(k, (bits, run, frame));
        if run == STEADY && s.queued.len() < 16 && s.queued.insert(bits) {
            s.to_scan.push(bits);
            s.to_scan.push(bits.map(|b| b ^ 0x8000_0000));
        }
    }
    drop(s);
    let _ = writeln!(std::io::stderr().lock(), "{line}");
}

unsafe extern "C" fn observer(d: *const DrawInfo) {
    // SAFETY: Perihelion passes a valid info, its constants valid during the call.
    let d = unsafe { &*d };
    let fc: &[[f32; 4]] = if d.fc.is_null() || d.n_fc == 0 {
        &[]
    } else {
        // SAFETY: n_fc float4s at fc.
        unsafe { std::slice::from_raw_parts(d.fc.cast::<[f32; 4]>(), d.n_fc as usize) }
    };
    let vc: &[[f32; 4]] = if d.vc.is_null() || d.n_vc == 0 {
        &[]
    } else {
        // SAFETY: n_vc float4s at vc.
        unsafe { std::slice::from_raw_parts(d.vc.cast::<[f32; 4]>(), d.n_vc as usize) }
    };
    crate::fx_params::observe(d.fp_hash, fc, vc);
    crate::fx_params::observe_target(d.fp_hash, d.rt_w, d.rt_h);
    if let Some(p) = sun_pair(d.rt_tex_mask, fc)
        && let Ok(mut s) = SUN.try_lock()
    {
        *s = Some(p);
    }
    if level() == 0 {
        return;
    }
    let frame = FRAME.load(Ordering::Relaxed);
    let _ = std::panic::catch_unwind(|| observe(d, fc, frame));
}

/// Registers the observer when `APH_SUN_PROBE` is set or the light list is wanted (once).
pub fn install() {
    if level() == 0 && !crate::lights::wanted() {
        return;
    }
    ensure_installed();
    if level() > 0 {
        let _ = writeln!(std::io::stderr().lock(), "[sun] probe on");
    }
}

/// Registers the observer (once; also for [`crate::fx_params`] when an effect reads it).
pub fn ensure_installed() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        // SAFETY: `observer` lives for the program; the hook is atomic on the C side.
        unsafe { rsx_draw_engine_set_draw_observer(Some(observer)) };
    });
}

/// Offsets in `mem` where the three big-endian floats `bits` sit, 4-aligned.
#[must_use]
pub fn find(mem: &[u8], bits: [u32; 3]) -> Vec<usize> {
    let mut pat = [0u8; 12];
    for (i, b) in bits.iter().enumerate() {
        pat[i * 4..i * 4 + 4].copy_from_slice(&b.to_be_bytes());
    }
    (0..mem.len().saturating_sub(11))
        .step_by(4)
        .filter(|&o| mem[o..o + 12] == pat)
        .collect()
}

/// The main thread's frame end: counts frames, logs the stats, and searches main memory for
/// one queued constant.
pub fn frame_end() {
    if level() == 0 {
        return;
    }
    let frame = FRAME.fetch_add(1, Ordering::Relaxed);
    let Ok(mut s) = state().lock() else { return };
    if frame.is_multiple_of(STATS) && frame > 0 {
        let mut v: Vec<_> = s.stats.iter().collect();
        v.sort_by_key(|(_, st)| std::cmp::Reverse(st.draws));
        let mut e = std::io::stderr().lock();
        for (h, st) in v.iter().take(120) {
            let _ = writeln!(
                e,
                "[fpstat] f {frame} fp {h:016x} draws {} blended {} rtmask {:x} nfc {} rt {}x{}",
                st.draws, st.blended, st.rt_mask, st.n_fc, st.rt.0, st.rt.1
            );
        }
    }
    let job = s.to_scan.pop();
    drop(s);
    if let Some(bits) = job {
        scan(bits);
    }
}

#[cfg(unix)]
fn scan(bits: [u32; 3]) {
    // SAFETY: a plain address computation.
    let vb = unsafe { crate::bridge::aph_vm_host(0) };
    let mut hits = Vec::new();
    for (lo, hi) in crate::guest_probe::scan_ranges(vb, 0x1_0000, 0x1000_0000) {
        // SAFETY: scan_ranges returns only readable guest ranges.
        let mem = unsafe { std::slice::from_raw_parts(vb.add(lo as usize), (hi - lo) as usize) };
        hits.extend(find(mem, bits).into_iter().map(|o| lo + o as u32));
        if hits.len() > 32 {
            break;
        }
    }
    let v: Vec<f32> = bits.iter().map(|b| f32::from_bits(*b)).collect();
    let addrs: Vec<String> = hits.iter().take(32).map(|a| format!("{a:08x}")).collect();
    let _ = writeln!(
        std::io::stderr().lock(),
        "[sun] scan ({:.4},{:.4},{:.4}): {} hits {}",
        v[0],
        v[1],
        v[2],
        hits.len(),
        addrs.join(" ")
    );
}

#[cfg(not(unix))]
fn scan(_bits: [u32; 3]) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_and_search() {
        assert!(is_unit([0.6, 0.8, 0.0, 1.0]));
        assert!(!is_unit([0.5, 0.5, 0.0, 0.0]));
        let bits = [0.6f32.to_bits(), 0.8f32.to_bits(), 0.0f32.to_bits()];
        let mut mem = vec![0u8; 64];
        for (i, b) in bits.iter().enumerate() {
            mem[20 + i * 4..24 + i * 4].copy_from_slice(&b.to_be_bytes());
        }
        assert_eq!(find(&mem, bits), vec![20]);
        assert!(find(&mem[..28], bits).is_empty());
        // Zolar Forest's pair (2026-12-10 route), and what isn't one.
        let sun = [-0.7638, 0.5610, 0.3192, 0.0];
        let second = [0.8810, 0.1954, -0.4309, 0.0];
        assert_eq!(
            sun_pair(0x60, &[sun, second, [0.0; 4]]),
            Some(([-0.7638, 0.5610, 0.3192], [0.8810, 0.1954, -0.4309]))
        );
        assert_eq!(sun_pair(0x20, &[sun, second]), None);
        assert_eq!(sun_pair(0x60, &[sun]), None);
        assert_eq!(
            sun_pair(0x60, &[[-0.3181, 0.5610, -0.7643, 2.0], second]),
            None
        );
    }
}
