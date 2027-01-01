//! What the whole-job kernels share: bytes and halfwords of the local store, single-lane
//! compares, a sphere against the frustum's planes, and lock-line commands.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc};

use super::lanes::{Lanes, run};
use super::simd::map;
use super::spu_ops::{Regs, W, fcgt};

/// 0.5.
pub const HALF: u32 = 0x3F00_0000;
/// The 1 the jobs' square roots refine with, one step above it.
pub const NEAR_ONE: u32 = 0x3F80_0001;

/// `x` in all four words.
pub const fn all(x: u32) -> W {
    [x; 4]
}

pub fn gt(a: u32, b: u32) -> bool {
    float::fcgt(a, b) != 0
}

/// Two halfwords as the word they make.
pub const fn pair(hi: u32, lo: u32) -> u32 {
    hi << 16 | lo & 0xFFFF
}

pub fn byte(ls: &Ls, a: u32) -> u32 {
    ls.w(a) >> (24 - 8 * (a & 3)) & 0xFF
}

pub fn half(ls: &Ls, a: u32) -> u32 {
    u32::from(ls.h(a))
}

fn set_part(ls: &mut Ls, a: u32, v: u32, mask: u32, shift: u32) {
    let keep = ls.w(a) & !(mask << shift);
    ls.set_w(a, keep | (v & mask) << shift);
}

pub fn set_byte(ls: &mut Ls, a: u32, v: u32) {
    set_part(ls, a, v, 0xFF, 24 - 8 * (a & 3));
}

pub fn set_half(ls: &mut Ls, a: u32, v: u32) {
    set_part(ls, a, v, 0xFFFF, 16 - 8 * (a & 2));
}

/// cfltu: `x` times 2^`up` as an unsigned word, truncated and saturated; negative gives 0.
pub fn to_uint(x: u32, up: i32) -> u32 {
    let e = (x >> 23 & 0xFF) as i32;
    if x >> 31 != 0 || e == 0 {
        return 0;
    }
    let m = x & 0x7F_FFFF | 0x80_0000;
    match e - 127 + up {
        ..0 => 0,
        t @ 0..=23 => m >> (23 - t),
        t @ 24..=31 => m << (t - 23),
        _ => u32::MAX,
    }
}

/// cflts: `x` times 2^`up` as a signed word, truncated and saturated.
pub fn to_int(x: u32, up: i32) -> u32 {
    let m = to_uint(x & 0x7FFF_FFFF, up);
    if x >> 31 != 0 {
        m.min(1 << 31).wrapping_neg()
    } else {
        m.min(i32::MAX as u32)
    }
}

/// cuflt: the word as a float, its bits past the 24th dropped.
pub fn from_uint(x: u32) -> u32 {
    let dropped = 8u32.saturating_sub(x.leading_zeros());
    ((x >> dropped << dropped) as f32).to_bits()
}

/// csflt: [`from_uint`] of a signed word.
pub fn from_int(x: u32) -> u32 {
    from_uint((x as i32).unsigned_abs()) | x & 0x8000_0000
}

/// Eight planes, four to a block, each block the planes' x, y, z and w.
pub type Planes = [[W; 4]; 2];

/// The eight planes at `at`.
pub fn planes(ls: &Ls, at: u32) -> Planes {
    [0, 0x40].map(|b| std::array::from_fn(|i| ls.q(at + b + 16 * i as u32).0))
}

/// A point's distances from the planes, a block at a time.
pub fn distances(f: Fpu, p: &Planes, s: W) -> [W; 2] {
    run!(f, |o| plane_lanes(o, p, s))
}

#[inline(always)]
fn plane_lanes<L: Lanes>(o: &mut L, p: &Planes, s: W) -> [W; 2] {
    map!(*p, |[x, y, z, w]| {
        let a = o.fma(L::dup(s[0]), L::v(x), L::v(w));
        let a = o.fma(L::dup(s[1]), L::v(y), a);
        let a = o.fma(L::dup(s[2]), L::v(z), a);
        L::w(L::flush(a))
    })
}

/// `a > b` picks `b`: the lower of each lane.
pub fn lower(a: W, b: W) -> W {
    let m = fcgt(a, b);
    std::array::from_fn(|i| if m[i] != 0 { b[i] } else { a[i] })
}

/// Whether every lane of `a` is over `b`.
pub fn all_over(a: W, b: W) -> bool {
    fcgt(a, b) == [!0; 4]
}

/// GETLLAR and PUTLLC: a 128-byte line with a reservation, and the write that holds only if
/// nobody else wrote the line since.
pub use perihelion_runtime::spu::private::mfc::{GETLLAR, PUTLLC};

/// The MFC of a job that uses lock lines or the clock.
pub trait LockMfc: Mfc {
    /// The last lock-line command's result: after a PUTLLC, 0 when the line was written; after
    /// a GETLLAR, not 0.
    fn atomic_stat(&mut self) -> u32;
    /// The SPU's clock, which counts down.
    fn clock(&mut self) -> u32;
}

/// Brings the 128 bytes of main memory round `ea` to `line`, to change them.
pub fn line_get(ls: &mut Ls, mfc: &mut dyn LockMfc, ea: u32, line: u32) {
    loop {
        mfc.dma(ls, line, ea & !127, 128, 0, GETLLAR);
        if mfc.atomic_stat() != 0 {
            return;
        }
    }
}

/// Puts them back; whether nothing else wrote them since. If something did, waits a little.
pub fn line_put(ls: &mut Ls, mfc: &mut dyn LockMfc, ea: u32, line: u32) -> bool {
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    mfc.dma(ls, line, ea & !127, 128, 0, PUTLLC);
    let put = mfc.atomic_stat() == 0;
    if !put {
        for _ in 0..64 {
            std::hint::spin_loop();
        }
    }
    put
}

/// How far a shared heap's top stays above its bottom.
const HEAP_KEPT: u32 = 0x2_0000;

/// Zeroes `size` bytes, whole quadwords, from the one `from` is in, round local store's end.
pub fn clear(ls: &mut Ls, from: u32, size: u32) {
    let from = from as usize & (LS_SIZE - 16);
    let size = size as usize;
    if from + size <= LS_SIZE {
        // SAFETY: inside local store, which `ls` has to itself.
        unsafe { ls.as_ptr().cast_mut().add(from).write_bytes(0, size) };
    } else {
        for at in (from..from + size).step_by(16) {
            ls.set_q(at as u32, Q([0; 4]));
        }
    }
}

/// Moves `size` bytes between local store and main memory, 16 KiB, the most one transfer does, at a
/// time.
#[inline]
pub fn pieces(
    ls: &Ls,
    mfc: &mut (impl Mfc + ?Sized),
    [mut lsa, mut ea, mut size]: [u32; 3],
    tag: u32,
    c: u32,
) {
    while size != 0 {
        let n = size.min(0x4000);
        mfc.dma(ls, lsa, ea, n, tag, c);
        (lsa, ea, size) = (lsa.wrapping_add(n), ea.wrapping_add(n), size - n);
    }
}

/// Saves registers 80 to `last` below the stack pointer, and the link, as a lifted function's start
/// does.
pub fn save(ls: &mut Ls, gpr: &Regs, last: u32) {
    let sp = gpr[1][0];
    for k in 80..=last {
        ls.set_q(sp.wrapping_sub((k - 79) * 16), Q(gpr[k as usize]));
    }
    ls.set_q(sp.wrapping_add(0x10), Q(gpr[0]));
}

/// Takes `size` bytes off the top of the heap whose bottom and top addresses are at `ea` in
/// main memory, `align`ed (a power of two), and returns where they are. A full heap gives its
/// lowest address again. `line` is 128 bytes of local store to work in.
pub fn heap_take(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    ea: u32,
    size: u32,
    align: u32,
    line: u32,
) -> u32 {
    let at = line + (ea & 0x70);
    loop {
        line_get(ls, mfc, ea, line);
        let top = ls.w(at + 4).wrapping_sub(size.wrapping_add(3) & !3) & align.wrapping_neg();
        let top = top.max(ls.w(at).wrapping_add(HEAP_KEPT));
        ls.set_w(at + 4, top);
        if line_put(ls, mfc, ea, line) {
            return top;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_truncate_and_saturate() {
        let bits = f32::to_bits;
        assert_eq!(to_int(bits(1.5), 6), 96);
        assert_eq!(to_int(bits(-1.5), 0), !0);
        assert_eq!(to_int(bits(-0.99), 0), 0);
        assert_eq!(to_int(0x7FC0_0000, 0), 0x7FFF_FFFF);
        assert_eq!(to_int(0xFFC0_0000, 0), 0x8000_0000);
        assert_eq!(from_int(-3i32 as u32), bits(-3.0));
        assert_eq!(from_int(0x8000_0000), bits(-2_147_483_648.0));
        assert_eq!(from_uint(!0), 0x4F7F_FFFF);
        assert_eq!(from_uint(0), 0);
    }
}
