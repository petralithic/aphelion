//! Small hooks: guest setjmp/longjmp, the end-of-frame blit's RSX sync, the shadow casters'
//! view-space boxes, skippable cutscenes and SCREAM's stream pause callback.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use super::{env_is1, env_not0, log, low32, mem, profile, switch};
use crate::ppu_native::Ctx;

// ---- guest setjmp/longjmp (Lua error handling) --------------------------------------------
//
// patch-lift puts a frame on the host stack around the guest's protected call: its `jmp_buf`
// first, filled by the lifted code's own setjmp, then registered here under the 16-byte-aligned
// guest jmp_buf address (the guest routines align it the same way). A guest longjmp to that
// buffer jumps to the host frame that registered it.

thread_local! {
    /// This thread's live frames, innermost last: the host frame and its guest buffer.
    static FRAMES: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" {
    #[cfg(target_vendor = "apple")]
    #[link_name = "_longjmp"]
    fn host_longjmp(env: *mut c_void, val: c_int) -> !;
    #[cfg(all(windows, target_env = "gnu", target_arch = "x86_64"))]
    #[link_name = "ps3_longjmp"]
    fn host_longjmp(env: *mut c_void, val: c_int) -> !;
    // Everything else uses the C library's pair, as ps3_setjmp.h does (Windows arm64 included).
    #[cfg(not(any(
        target_vendor = "apple",
        all(windows, target_env = "gnu", target_arch = "x86_64")
    )))]
    #[link_name = "longjmp"]
    fn host_longjmp(env: *mut c_void, val: c_int) -> !;
}

/// A protected guest call's host frame, `f`, starts for guest buffer `guest_buf`.
#[unsafe(no_mangle)]
pub extern "C" fn acit_jb_push(f: *mut c_void, guest_buf: u32) {
    let g = guest_buf.wrapping_add(15) & !15;
    FRAMES.with_borrow_mut(|v| v.push((f as usize, g)));
}

/// The protected frame `f` ended normally: it goes, with anything above it (which can only be
/// stale if an inner frame was skipped).
#[unsafe(no_mangle)]
pub extern "C" fn acit_jb_pop(f: *mut c_void) {
    FRAMES.with_borrow_mut(|v| {
        if let Some(i) = v.iter().rposition(|e| e.0 == f as usize) {
            v.truncate(i);
        }
    });
}

/// The guest's longjmp to `guest_buf`: unwinds to the innermost frame registered for it, or
/// aborts when there is none.
#[unsafe(no_mangle)]
pub extern "C" fn acit_longjmp(guest_buf: u32) {
    let g = guest_buf.wrapping_add(15) & !15;
    // The frames above the target are dropped; the borrow ends before the jump.
    let target = FRAMES.with_borrow_mut(|v| {
        let i = v.iter().rposition(|e| e.1 == g)?;
        v.truncate(i + 1);
        Some(v[i].0)
    });
    let Some(f) = target else {
        log!("[acit] guest longjmp to 0x{guest_buf:08X} with no live setjmp frame");
        std::process::abort();
    };
    // SAFETY: `f` is a live host frame whose first member is the jmp_buf its setjmp filled;
    // nothing in this function owns anything that needs dropping.
    unsafe { host_longjmp(f as *mut c_void, 1) }
}

// ---- end-of-frame blit -----------------------------------------------------------------------
//
// func_005F3E50 ends every level frame with a cellGcmSetTransferImage packet in scratch memory
// and a return JUMP after it, patches the RSX's parked position to jump into it, waits for idle,
// moves put to the other buffer and returns without waiting, handing the scratch to the next
// user. A real RSX takes the JUMP microseconds after the put write; our walker ran later and
// read the next tenant's data where the JUMP had been. patch-lift calls this after each of the
// two put writes: wait = 0 wakes the walker, wait = 1 blocks until it has caught up, which is
// what the hardware guarantees here.

unsafe extern "C" {
    fn cellGcm_fifo_wake();
    fn cellGcm_fifo_sync(timeout_us: u32) -> c_int;
    fn ps3_tl(ev: c_char, a: u32, b: u32);
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_gcm_put_moved(wait: c_int) {
    // SAFETY: runtime calls without preconditions.
    unsafe {
        ps3_tl(b'K' as c_char, wait.cast_unsigned(), 0);
        if wait != 0 {
            cellGcm_fifo_sync(50_000);
        } else {
            cellGcm_fifo_wake();
        }
    }
}

// ---- shadow casters' view-space boxes ---------------------------------------------------------
//
// func_005EDEE8 fits each shadow-casting moby's shadow map to the box at moby+0xA0/+0xB0, its
// bounds in camera space. The bounds job only revisits mobies that queued themselves this
// frame, so a static object kept the box of the camera it was first seen from (Zolar Forest's
// crashed ship lost its sun shadow). The world-space sphere at moby+0x70 says where the box
// must be: when the box's centre is more than a radius from the sphere's centre in today's
// camera space, the box is rebuilt around it, and from then on follows the sphere every frame
// for as long as the game leaves it untouched. A box the game keeps current is left exactly as
// computed. APH_KEEP_STALE_BOXES=1 turns it off; APH_CASTER_LOG=1 logs each rebuild.

const OWN: usize = 256;
/// The boxes this hook wrote: moby, and the low x and high z it wrote (as bits).
static OWNED: [[AtomicU32; 3]; OWN] = [const { [const { AtomicU32::new(0) }; 3] }; OWN];

/// The sphere's centre rotated by camera quaternion `q` (x y z w).
fn rotate(q: [f32; 4], s: [f32; 3]) -> [f32; 3] {
    let [x, y, z, w] = q;
    let [sx, sy, sz] = s;
    [
        (1.0 - 2.0 * (y * y + z * z)) * sx
            + 2.0 * (x * y - z * w) * sy
            + 2.0 * (x * z + y * w) * sz,
        2.0 * (x * y + z * w) * sx
            + (1.0 - 2.0 * (x * x + z * z)) * sy
            + 2.0 * (y * z - x * w) * sz,
        2.0 * (x * z - y * w) * sx
            + 2.0 * (y * z + x * w) * sy
            + (1.0 - 2.0 * (x * x + y * y)) * sz,
    ]
}

#[unsafe(no_mangle)]
pub extern "C" fn acit_caster_box(moby: u32) {
    static OFF: OnceLock<bool> = OnceLock::new();
    static LOG: OnceLock<bool> = OnceLock::new();
    static LOGGED: AtomicU32 = AtomicU32::new(0);
    if switch(&OFF, || env_is1("APH_KEEP_STALE_BOXES")) || moby == 0 {
        return;
    }
    let (sx, sy, sz, r) = (
        mem::rf(moby + 0x70),
        mem::rf(moby + 0x74),
        mem::rf(moby + 0x78),
        mem::rf(moby + 0x7C),
    );
    if r.is_nan() || r <= 0.0 || r > 1.0e4 {
        return;
    }
    let qa = profile::addrs().cam_quat;
    let q = [
        mem::rf(qa),
        mem::rf(qa + 4),
        mem::rf(qa + 8),
        mem::rf(qa + 12),
    ];
    let n2 = q.iter().map(|c| c * c).sum::<f32>();
    if n2.is_nan() || n2 <= 0.98 || n2 >= 1.02 {
        return;
    }
    let [cx, cy, cz] = rotate(q, [sx, sy, sz]);
    let bx = 0.5 * (mem::rf(moby + 0xA0) + mem::rf(moby + 0xB0));
    let by = 0.5 * (mem::rf(moby + 0xA4) + mem::rf(moby + 0xB4));
    let bz = 0.5 * (mem::rf(moby + 0xA8) + mem::rf(moby + 0xB8));
    let (dx, dy, dz) = (bx - cx, by - cy, bz - cz);
    let slot = &OWNED[((moby >> 4) as usize) & (OWN - 1)];
    // Relaxed: one thread (the main game thread) runs this.
    let ours = slot[0].load(Ordering::Relaxed) == moby
        && slot[1].load(Ordering::Relaxed) == mem::r32(moby + 0xA0)
        && slot[2].load(Ordering::Relaxed) == mem::r32(moby + 0xB8);
    if !ours && dx * dx + dy * dy + dz * dz <= r * r {
        return; // the game's current box
    }
    if switch(&LOG, || env_is1("APH_CASTER_LOG"))
        && !ours
        && LOGGED.fetch_add(1, Ordering::Relaxed) < 400
    {
        log!(
            "[caster-box] moby 0x{moby:08X} r={r:.1} old {:.1}x{:.1}x{:.1} at ({bx:.1} {by:.1} {bz:.1}) -> cube {:.1} at ({cx:.1} {cy:.1} {cz:.1})",
            mem::rf(moby + 0xB0) - mem::rf(moby + 0xA0),
            mem::rf(moby + 0xB4) - mem::rf(moby + 0xA4),
            mem::rf(moby + 0xB8) - mem::rf(moby + 0xA8),
            2.0 * r
        );
    }
    mem::wf(moby + 0xA0, cx - r);
    mem::wf(moby + 0xA4, cy - r);
    mem::wf(moby + 0xA8, cz - r);
    mem::wf(moby + 0xB0, cx + r);
    mem::wf(moby + 0xB4, cy + r);
    mem::wf(moby + 0xB8, cz + r);
    slot[0].store(moby, Ordering::Relaxed);
    slot[1].store(mem::r32(moby + 0xA0), Ordering::Relaxed);
    slot[2].store(mem::r32(moby + 0xB8), Ordering::Relaxed);
}

// ---- every cutscene skippable (APH_ALL_CUTSCENES_SKIPPABLE, default on) -------------------
//
// queue_movie / queue_cinematic / queue_scene take an options table whose `abort = true` lets
// the player skip; the parsed options reach the three queue functions as r5 with the flag at
// +0x61, false by default. patch-lift calls this at each queue function's entry.

#[unsafe(no_mangle)]
pub extern "C" fn acit_force_abort(opts: u32, kind: c_int) {
    static ON: OnceLock<bool> = OnceLock::new();
    static SAID: AtomicU32 = AtomicU32::new(0);
    if !switch(&ON, || env_not0("APH_ALL_CUTSCENES_SKIPPABLE")) || opts == 0 {
        return;
    }
    if mem::r8(opts + 0x61) == 0 {
        if SAID.fetch_add(1, Ordering::Relaxed) < 32 {
            let what = match kind {
                0 => "movie",
                1 => "cinematic",
                _ => "scene",
            };
            log!("[cutscene] {what} queued without abort -- made skippable");
        }
        mem::w8(opts + 0x61, 1);
    }
}

// ---- SCREAM's stream pause callback -----------------------------------------------------------
//
// func_0099B4E0 (r3 the stream, r4 paused), patched in by patch-lift. It fires for every stream
// at every start too, paused then resumed: only a stream that stays paused means anything
// (ds_player.c). APH_DS_DEBUG=1 logs them.

unsafe extern "C" {
    fn ds_player_stream_pause(stream: u32, on: c_int);
    fn ps3_qpc_us() -> u64;
}

/// The runtime's microsecond clock.
pub fn qpc_us() -> u64 {
    // SAFETY: no preconditions.
    unsafe { ps3_qpc_us() }
}

/// # Safety
/// `ctx` is the calling thread's context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn acit_stream_pause_hook(ctx: *mut Ctx) {
    static DBG: OnceLock<bool> = OnceLock::new();
    static N: AtomicU32 = AtomicU32::new(0);
    // SAFETY: as the caller promises.
    let ctx = unsafe { &*ctx };
    let stream = low32(ctx.gpr[3]);
    let on = low32(ctx.gpr[4]) != 0;
    if switch(&DBG, || env_is1("APH_DS_DEBUG")) && N.fetch_add(1, Ordering::Relaxed) < 2000 {
        log!(
            "[ds-pause] {} us stream {stream:08X}: {}",
            qpc_us(),
            if on { "paused" } else { "resumed" }
        );
    }
    // SAFETY: a runtime call.
    unsafe { ds_player_stream_pause(stream, c_int::from(on)) }
}

#[cfg(test)]
mod tests {
    use super::rotate;

    #[test]
    fn the_identity_rotation_keeps_the_centre() {
        assert_eq!(
            rotate([0.0, 0.0, 0.0, 1.0], [1.0, 2.0, 3.0]),
            [1.0, 2.0, 3.0]
        );
        // 90 degrees about z: x -> y.
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let [x, y, z] = rotate([0.0, 0.0, h, h], [1.0, 0.0, 0.0]);
        assert!(x.abs() < 1e-6 && (y - 1.0).abs() < 1e-6 && z == 0.0);
    }
}
