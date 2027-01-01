//! The broad-phase collision job (SPU job GUID 4248D602, job_B9B580): its static hierarchy
//! query, the function at local store 0x4B80.
//!
//! Every broad-phase command of kind 0 to 3 (segment, sphere, swept sphere, oriented volume)
//! runs it once (called from 0x1C50): it walks the level's static bounding volume hierarchy
//! against the query and lists the leaf items it may touch. Registers in: r3 the output EA list
//! (0xCB80), r4 the item list (0x7700, or 0 to allocate one), r5 the query (the command's
//! prepared copy), r6 the list's capacity (1024), r7 the query's box test (from the table at
//! 0xC110: 0x47E0 segment, 0x4960 sphere and oriented volume, 0x4650 swept sphere), r8 the
//! command's +0x30 filter flags. Out: r3 the number of items listed.
//!
//! 1. The top levels are in local store: from the root, each level's nodes are expanded into
//!    their two child ranges (0x3F18), the children's 32-byte boxes gathered (0x3FF0) and turned
//!    into four-box SoA blocks (0x4260), tested (the box test), and the survivors counted per
//!    range (0x3E38) and compacted (0x5FCC). The first range's survivors are kept as leaves,
//!    the second's are the next level. Scratch comes from the query's allocator at +0x70.
//! 2. The leaves' node records are fetched from main memory 128 at a time with DMA lists
//!    (0x4068 builds them, double-buffered on the query's tag), turned into boxes, items and
//!    metadata (0x43B0), tested again, filtered by the command's flags (0x5DC0), compacted, and
//!    the items' EAs appended to the output list up to its capacity.
//!
//! This is the SPU code op for op: the same float ops in the same order (SPU truncating
//! arithmetic through [`Fpu`], or a block at a time as host vector ops where those give the
//! same bits, see [`Ops`]), the same local store writes (register saves, frame
//! temporaries, every scratch buffer, the allocator state), the same DMA in the same order,
//! and all four words of the returned r3 (the caller stores the whole quadword). The callee
//! saved registers keep their values, as the SPU epilogue restores them.

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, cmd};

use super::simd;
use super::simd::map;

/// The box tests the query can name (r7).
pub const TEST_SEGMENT: u32 = 0x47E0;
pub const TEST_SPHERE: u32 = 0x4960;
pub const TEST_SWEPT: u32 = 0x4650;

// The job image's own constants (0xC180 to 0xC740 and 0x76F0). The physics groups' search program
// (`groups::search`) has the same.
/// Shuffles that turn four boxes, or four nodes' records, into blocks by lane.
const PAT_LO: Q = Q([0x0001_0203, 0x1011_1213, 0x0405_0607, 0x1415_1616]);
const PAT_HI: Q = Q([0x0809_0A0B, 0x1819_1A1B, 0x0C0D_0E0F, 0x1C1D_1E1F]);
const PAT_NODE: [Q; 10] = {
    const NONE: u32 = 0x8080_8080;
    const META: u32 = 0x0607_1617;
    const ITEM: [u32; 3] = [0x0001_0203, 0x8080_0405, NONE];
    [
        Q([META, NONE, NONE, NONE]),
        Q([NONE, META, NONE, NONE]),
        Q([NONE, NONE, META, NONE]),
        Q([NONE, NONE, NONE, META]),
        Q([0x8080_0001, 0x8080_0203, 0x8080_0405, 0x8080_0607]),
        Q([0x8080_0809, 0x8080_0A0B, 0x8080_0C0D, 0x8080_0E0F]),
        Q([0x1011_1213, ITEM[0], ITEM[1], ITEM[2]]),
        Q([0x1415_1617, ITEM[0], ITEM[1], ITEM[2]]),
        Q([0x1819_1A1B, ITEM[0], ITEM[1], ITEM[2]]),
        Q([0x1C1D_1E1F, ITEM[0], ITEM[1], ITEM[2]]),
    ]
};
/// What the segment's box test forgives.
const EPS: Q = Q([0x38D1_B717; 4]);
/// For each byte of a mask, which of eight halfwords it keeps, as a shuffle's bytes: the first four
/// in the low halves of its bytes, the rest in the high ones.
const COMPACT_TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let (mut kept, mut bit) = (0, 0);
        while bit < 8 {
            if i >> (7 - bit) & 1 != 0 {
                let high = if kept < 4 { 0 } else { 4 };
                table[i] |= (8 + bit) << (24 - 8 * (kept % 4) + high);
                kept += 1;
            }
            bit += 1;
        }
        i += 1;
    }
    table
};
/// How an entry's halves become two bytes of a halfword's place.
const COMPACT_ROT: Q = Q([0x0001_0001, 0x0001_0001, 0x0005_0005, 0x0005_0005]);
const COMPACT_SPREAD: Q = Q([0x0000_0101, 0x0202_0303, 0x0000_0101, 0x0202_0303]);
/// Puts eight more bits behind the ones there are.
const FLAG_SHIFT: Q = Q([0x0102_0313, 0x0506_0708, 0x090A_0B0C, 0x0D0E_0F00]);

const SIGN: u32 = 0x8000_0000;
const HALF: u32 = 0x3F00_0000;

// ---- The quadword ops of the float blocks, exact or four lanes at a time ----

/// The ops the box tests and the record unpacking use. [`Exact`] is the SPU's arithmetic lane
/// by lane through [`Fpu`]. `fast::Fast` runs a whole block as host vector ops, through
/// Perihelion's quadword fast path (`float::neon::Block`) on aarch64 and [`simd`]'s floats on
/// x86-64: where the thread runs at round toward zero with flush to zero (as the PS3 runtime's
/// SPU threads do, [`simd::truncates`]), a host op gives the SPU's bits whenever its result is finite
/// and below the largest single (exponent-0 results made +0), [`Fpu`]'s own fast-path rule.
/// It notes whether every result in the block was, and a block where one wasn't is run again
/// with [`Exact`]: a block writes nothing until it is done, so this is the SPU's result either way.
trait Ops {
    type V: Copy;
    fn v(&self, q: Q) -> Self::V;
    fn q(&self, v: Self::V) -> Q;
    /// A float result as the SPU has it, for one that leaves the block.
    #[inline(always)]
    fn flush(&self, v: Self::V) -> Self::V {
        v
    }
    fn fa(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn fs(&mut self, a: Self::V, b: Self::V) -> Self::V;
    fn fm(&mut self, a: Self::V, b: Self::V) -> Self::V;
    /// `a*b + c`, one rounding.
    fn fma(&mut self, a: Self::V, b: Self::V, c: Self::V) -> Self::V;
    /// `c - a*b`, one rounding.
    fn fnms(&mut self, a: Self::V, b: Self::V, c: Self::V) -> Self::V;
    /// The bits below the sign (andc with 0x80000000).
    fn abs(&self, a: Self::V) -> Self::V;
    /// cgt: signed word compare, of a result's [`Ops::abs`] and a result.
    fn cgt(&self, a: Self::V, b: Self::V) -> Self::V;
    fn nor(&self, a: Self::V, b: Self::V) -> Self::V;
    fn and(&self, a: Self::V, b: Self::V) -> Self::V;
    /// selb: bits of `b` where `m` is set, else bits of `a`.
    fn sel(&self, a: Self::V, b: Self::V, m: Self::V) -> Self::V;
    /// fcmgt: |a| > |b|, exponent 0 counting as zero, of a result and a word that a later op
    /// of the block takes too.
    fn fcmgt(&self, a: Self::V, b: Self::V) -> Self::V;
    /// fcgt: a > b, exponent 0 counting as zero.
    fn fcgt(&self, a: Self::V, b: Self::V) -> Self::V;
}

struct Exact(Fpu);

impl Ops for Exact {
    type V = Q;
    fn v(&self, q: Q) -> Q {
        q
    }
    fn q(&self, v: Q) -> Q {
        v
    }
    fn fa(&mut self, a: Q, b: Q) -> Q {
        a.fa(b, self.0)
    }
    fn fs(&mut self, a: Q, b: Q) -> Q {
        a.fs(b, self.0)
    }
    fn fm(&mut self, a: Q, b: Q) -> Q {
        a.fm(b, self.0)
    }
    fn fma(&mut self, a: Q, b: Q, c: Q) -> Q {
        a.fma(b, c, self.0)
    }
    fn fnms(&mut self, a: Q, b: Q, c: Q) -> Q {
        a.fnms(b, c, self.0)
    }
    fn abs(&self, a: Q) -> Q {
        map(a, |x| x & !SIGN)
    }
    fn cgt(&self, a: Q, b: Q) -> Q {
        zip(a, b, |a, b| if (a as i32) > (b as i32) { !0 } else { 0 })
    }
    fn nor(&self, a: Q, b: Q) -> Q {
        zip(a, b, |a, b| !(a | b))
    }
    fn and(&self, a: Q, b: Q) -> Q {
        a.and(b)
    }
    fn sel(&self, a: Q, b: Q, m: Q) -> Q {
        a.sel(b, m)
    }
    fn fcmgt(&self, a: Q, b: Q) -> Q {
        let mag = |x: u32| if float::is_zero(x) { 0 } else { x & !SIGN };
        zip(a, b, |a, b| if mag(a) > mag(b) { !0 } else { 0 })
    }
    fn fcgt(&self, a: Q, b: Q) -> Q {
        a.fcgt(b)
    }
}

#[cfg(target_arch = "aarch64")]
mod fast {
    // NEON is part of the aarch64 base ISA and none of the intrinsics below touch memory, so
    // calling them is sound; `neon!` is that one `unsafe`.
    macro_rules! neon {
        ($e:expr) => {
            // SAFETY: see above.
            unsafe { $e }
        };
    }
    use core::arch::aarch64::*;

    use perihelion_runtime::spu::float::neon::{self, Block};

    use super::{Ops, Q, SIGN};

    /// See [`Ops`]. The float ops and the note of whether they all stayed in range are
    /// Perihelion's quadword fast path, [`Block`]; the rest are the block's bit ops.
    pub(super) struct Fast(Block);

    impl Fast {
        pub(super) fn new() -> Self {
            Self(Block::new())
        }

        /// True when every result of the block was in the SPU's range.
        pub(super) fn exact(&self) -> bool {
            self.0.in_range()
        }
    }

    /// Exponent 0 made 0, then sign and magnitude as a signed order (fcgt's key).
    #[inline(always)]
    fn mag(v: uint32x4_t) -> uint32x4_t {
        let m = neon!(vandq_u32(v, vdupq_n_u32(!SIGN)));
        neon!(vandq_u32(m, vtstq_u32(v, vdupq_n_u32(0x7F80_0000))))
    }

    impl Ops for Fast {
        type V = uint32x4_t;
        #[inline(always)]
        fn v(&self, q: Q) -> uint32x4_t {
            neon::v(q.0)
        }
        #[inline(always)]
        fn q(&self, v: uint32x4_t) -> Q {
            Q(neon::q(v))
        }
        #[inline(always)]
        fn fa(&mut self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            self.0.fa(a, b)
        }
        #[inline(always)]
        fn fs(&mut self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            self.0.fs(a, b)
        }
        #[inline(always)]
        fn fm(&mut self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            self.0.fm(a, b)
        }
        #[inline(always)]
        fn fma(&mut self, a: uint32x4_t, b: uint32x4_t, c: uint32x4_t) -> uint32x4_t {
            self.0.fma(a, b, c)
        }
        #[inline(always)]
        fn fnms(&mut self, a: uint32x4_t, b: uint32x4_t, c: uint32x4_t) -> uint32x4_t {
            self.0.fnms(a, b, c)
        }
        #[inline(always)]
        fn abs(&self, a: uint32x4_t) -> uint32x4_t {
            neon!(vandq_u32(a, vdupq_n_u32(!SIGN)))
        }
        #[inline(always)]
        fn cgt(&self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            neon!(vcgtq_s32(
                vreinterpretq_s32_u32(a),
                vreinterpretq_s32_u32(b)
            ))
        }
        #[inline(always)]
        fn nor(&self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            neon!(vmvnq_u32(vorrq_u32(a, b)))
        }
        #[inline(always)]
        fn and(&self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            neon!(vandq_u32(a, b))
        }
        #[inline(always)]
        fn sel(&self, a: uint32x4_t, b: uint32x4_t, m: uint32x4_t) -> uint32x4_t {
            neon!(vbslq_u32(m, b, a))
        }
        #[inline(always)]
        fn fcmgt(&self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            neon!(vcgtq_u32(mag(a), mag(b)))
        }
        #[inline(always)]
        fn fcgt(&self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
            let key = |v: uint32x4_t| {
                let m = neon!(vreinterpretq_s32_u32(mag(v)));
                let neg = neon!(vtstq_u32(v, vdupq_n_u32(SIGN)));
                neon!(vbslq_s32(neg, vnegq_s32(m), m))
            };
            neon!(vcgtq_s32(key(a), key(b)))
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod fast {
    use super::super::simd::{self, V, and, andn, dup, fgt, or, sel};
    use super::super::spu_ops::{Loose, fcgt_v};
    use super::{Ops, Q, SIGN};

    /// See [`Ops`]. A zero result may be -0 until it leaves the block ([`Loose`]): the float ops
    /// and the host's compares take it as +0. A block with an exponent of 255 in an operand is
    /// out of range, so the host's compares only order numbers in one that is kept.
    pub(super) struct Fast(Loose);

    impl Fast {
        #[inline(always)]
        pub(super) fn new() -> Self {
            Self(Loose::new())
        }

        /// True when every result of the block was in the SPU's range.
        #[inline(always)]
        pub(super) fn exact(&self) -> bool {
            self.0.in_range()
        }
    }

    impl Ops for Fast {
        type V = V;
        #[inline(always)]
        fn v(&self, q: Q) -> V {
            simd::v(q.0)
        }
        #[inline(always)]
        fn q(&self, v: V) -> Q {
            Q(simd::w(v))
        }
        #[inline(always)]
        fn flush(&self, v: V) -> V {
            simd::flush(v)
        }
        #[inline(always)]
        fn fa(&mut self, a: V, b: V) -> V {
            self.0.fa(a, b)
        }
        #[inline(always)]
        fn fs(&mut self, a: V, b: V) -> V {
            self.0.fs(a, b)
        }
        #[inline(always)]
        fn fm(&mut self, a: V, b: V) -> V {
            self.0.fm(a, b)
        }
        #[inline(always)]
        fn fma(&mut self, a: V, b: V, c: V) -> V {
            self.0.fma(a, b, c)
        }
        #[inline(always)]
        fn fnms(&mut self, a: V, b: V, c: V) -> V {
            self.0.fnms(a, b, c)
        }
        #[inline(always)]
        fn abs(&self, a: V) -> V {
            andn(a, dup(SIGN))
        }
        #[inline(always)]
        fn cgt(&self, a: V, b: V) -> V {
            fgt(a, b)
        }
        #[inline(always)]
        fn nor(&self, a: V, b: V) -> V {
            andn(dup(!0), or(a, b))
        }
        #[inline(always)]
        fn and(&self, a: V, b: V) -> V {
            and(a, b)
        }
        #[inline(always)]
        fn sel(&self, a: V, b: V, m: V) -> V {
            sel(m, b, a)
        }
        #[inline(always)]
        fn fcmgt(&self, a: V, b: V) -> V {
            fgt(self.abs(a), self.abs(b))
        }
        #[inline(always)]
        fn fcgt(&self, a: V, b: V) -> V {
            fcgt_v(a, b)
        }
    }
}

/// The exact form of a block, kept out of the way of the fast one.
#[cold]
#[inline(never)]
fn exactly<T>(f: impl FnOnce() -> T) -> T {
    f()
}

/// Runs a float block the fast way where the thread allows it and every result is in range,
/// else exactly. The block is written once, generic over [`Ops`].
macro_rules! block {
    ($f:expr, |$o:ident| $body:expr) => {{
        let f: F = $f;
        #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
        let fast = if f.fast {
            let mut $o = fast::Fast::new();
            let r = $body;
            $o.exact().then_some(r)
        } else {
            None
        };
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        let fast = None;
        match fast {
            Some(r) => r,
            None => exactly(|| {
                let mut $o = Exact(f.f);
                $body
            }),
        }
    }};
}

/// The thread's float ops: [`Fpu`] and whether the host vector form may be tried.
#[derive(Clone, Copy)]
struct F {
    f: Fpu,
    #[cfg_attr(
        not(any(target_arch = "aarch64", target_arch = "x86_64")),
        allow(dead_code)
    )]
    fast: bool,
}

impl F {
    fn new(f: Fpu) -> Self {
        Self {
            f,
            fast: simd::truncates(),
        }
    }

    #[cfg(test)]
    fn exact() -> Self {
        Self {
            f: Fpu::exact(),
            fast: false,
        }
    }
}

// ---- SPU register ops the code needs beyond Perihelion's ----

#[inline(always)]
fn bytes(q: Q) -> [u8; 16] {
    let mut b = [0u8; 16];
    for i in 0..4 {
        b[4 * i..4 * i + 4].copy_from_slice(&q.0[i].to_be_bytes());
    }
    b
}

#[inline(always)]
fn from_bytes(b: [u8; 16]) -> Q {
    let w = |i: usize| u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
    Q([w(0), w(1), w(2), w(3)])
}

/// shufb: each control byte picks a byte of `a:b`, or 0x00 / 0xFF / 0x80.
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
#[inline(always)]
fn shufb(a: Q, b: Q, c: Q) -> Q {
    shufb_bytes(a, b, c)
}

/// [`shufb`] as table lookups.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn shufb(a: Q, b: Q, c: Q) -> Q {
    use simd::{v, w};
    Q(w(super::spu_ops::shufb_v(v(a.0), v(b.0), v(c.0))))
}

/// [`shufb`] as one table lookup: the words byte-reversed into SPU byte order, `tbl` over
/// `a:b`, the three constant codes selected in, and back.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn shufb(a: Q, b: Q, c: Q) -> Q {
    use core::arch::aarch64::*;
    use core::mem::transmute;
    // SAFETY: NEON is part of the aarch64 base ISA, and `[u32; 4]` and the 128-bit NEON
    // types are plain 16-byte values, so the transmutes only reinterpret bits.
    unsafe {
        let spu = |q: Q| vrev32q_u8(vreinterpretq_u8_u32(transmute::<[u32; 4], uint32x4_t>(q.0)));
        let s = spu(c);
        let picked = vqtbl2q_u8(uint8x16x2_t(spu(a), spu(b)), vandq_u8(s, vdupq_n_u8(0x1F)));
        let code = vbslq_u8(
            vcgeq_u8(s, vdupq_n_u8(0xE0)),
            vdupq_n_u8(0x80),
            vandq_u8(vcgeq_u8(s, vdupq_n_u8(0xC0)), vdupq_n_u8(0xFF)),
        );
        let r = vbslq_u8(vcgeq_u8(s, vdupq_n_u8(0x80)), code, picked);
        Q(transmute::<uint32x4_t, [u32; 4]>(vreinterpretq_u32_u8(
            vrev32q_u8(r),
        )))
    }
}

/// shufb byte by byte, as the SPU ISA states it.
#[cfg_attr(any(target_arch = "aarch64", target_arch = "x86_64"), allow(dead_code))]
fn shufb_bytes(a: Q, b: Q, c: Q) -> Q {
    let (a, b, c) = (bytes(a), bytes(b), bytes(c));
    let mut r = [0u8; 16];
    for t in 0..16 {
        let s = c[t];
        r[t] = if s & 0xE0 == 0xE0 {
            0x80
        } else if s & 0xC0 == 0xC0 {
            0xFF
        } else if s & 0xC0 == 0x80 {
            0
        } else {
            let i = (s & 0x1F) as usize;
            if i < 16 { a[i] } else { b[i - 16] }
        };
    }
    from_bytes(r)
}

/// The quadword as one 128-bit number, word 0 the most significant.
#[inline(always)]
fn wide(q: Q) -> u128 {
    (q.0[0] as u128) << 96 | (q.0[1] as u128) << 64 | (q.0[2] as u128) << 32 | q.0[3] as u128
}

#[inline(always)]
fn narrow(v: u128) -> Q {
    Q([
        (v >> 96) as u32,
        (v >> 64) as u32,
        (v >> 32) as u32,
        v as u32,
    ])
}

/// shlqby: shift left by `n & 31` bytes.
#[inline(always)]
fn shlqby(q: Q, n: u32) -> Q {
    let s = n & 0x1F;
    if s >= 16 {
        Q::ZERO
    } else {
        narrow(wide(q) << (8 * s))
    }
}

/// rotqmby: shift right by `-n & 31` bytes.
#[inline(always)]
fn rotqmby(q: Q, n: u32) -> Q {
    let s = n.wrapping_neg() & 0x1F;
    if s >= 16 {
        Q::ZERO
    } else {
        narrow(wide(q) >> (8 * s))
    }
}

/// rotqbi then rotqbybi by the same count: rotate left by `n & 7` bits and `(n >> 3) & 15`
/// bytes.
#[inline(always)]
fn rot_bits_bytes(q: Q, n: u32) -> Q {
    narrow(wide(q).rotate_left((n & 7) + 8 * ((n >> 3) & 15)))
}

/// Per-lane word ops.
#[inline(always)]
fn map(a: Q, f: impl Fn(u32) -> u32) -> Q {
    Q([f(a.0[0]), f(a.0[1]), f(a.0[2]), f(a.0[3])])
}

#[inline(always)]
fn zip(a: Q, b: Q, f: impl Fn(u32, u32) -> u32) -> Q {
    Q([
        f(a.0[0], b.0[0]),
        f(a.0[1], b.0[1]),
        f(a.0[2], b.0[2]),
        f(a.0[3], b.0[3]),
    ])
}

/// a: `x + y` per word.
#[inline(always)]
fn add(x: Q, y: Q) -> Q {
    zip(x, y, u32::wrapping_add)
}

/// sf: `y - x` per word.
#[inline(always)]
fn sf(x: Q, y: Q) -> Q {
    zip(x, y, |x, y| y.wrapping_sub(x))
}

#[inline(always)]
fn ai(x: Q, i: i32) -> Q {
    map(x, |x| x.wrapping_add(i as u32))
}

#[inline(always)]
fn andi(x: Q, i: i32) -> Q {
    map(x, |x| x & i as u32)
}

/// cntb: the set bits of each byte.
#[inline(always)]
fn cntb(q: Q) -> Q {
    map(q, |w| {
        let b = w.to_be_bytes().map(|b| b.count_ones() as u8);
        u32::from_be_bytes(b)
    })
}

/// roth: each halfword rotated left by its counterpart's low four bits.
#[inline(always)]
fn roth(a: Q, b: Q) -> Q {
    zip(a, b, |a, b| {
        let hi = ((a >> 16) as u16).rotate_left((b >> 16) & 15) as u32;
        let lo = (a as u16).rotate_left(b & 15) as u32;
        hi << 16 | lo
    })
}

/// gbh: the low bit of each halfword, halfword 0 in bit 7, in word 0.
#[inline(always)]
fn gbh(q: Q) -> u32 {
    let mut v = 0;
    for (i, w) in q.0.into_iter().enumerate() {
        v |= ((w >> 16) & 1) << (7 - 2 * i) | (w & 1) << (6 - 2 * i);
    }
    v
}

/// gb: the low bit of each word, word 0 in bit 3.
#[inline(always)]
fn gb(q: Q) -> u32 {
    (q.0[0] & 1) << 3 | (q.0[1] & 1) << 2 | (q.0[2] & 1) << 1 | (q.0[3] & 1)
}

/// fcmgt: |a| > |b|, exponent 0 counting as zero.
#[cfg(test)]
fn fcmgt(a: Q, b: Q) -> Q {
    let mag = |x: u32| if float::is_zero(x) { 0 } else { x & !SIGN };
    zip(a, b, |a, b| if mag(a) > mag(b) { !0 } else { 0 })
}

/// Unsigned `min` the way the code picks it (clgt then selb).
#[inline(always)]
fn umin(a: u32, b: u32) -> u32 {
    if a > b { b } else { a }
}

// ---- Local store accesses the SPU code makes: scalars inside one quadword ----

/// The byte at `a`.
#[inline(always)]
fn rd_b(ls: &Ls, a: u32) -> u32 {
    (ls.w(a) >> (24 - 8 * (a & 3))) & 0xFF
}

/// The byte `k` after `a` within `a`'s quadword (rotqby wraps there).
#[inline(always)]
fn in_quad(a: u32, k: u32) -> u32 {
    (a & !15) | (a.wrapping_add(k) & 15)
}

/// The halfword at `a` (rotqby and a mask).
#[inline(always)]
fn rd_h(ls: &Ls, a: u32) -> u32 {
    if a & 1 == 0 {
        // Both bytes in one aligned halfword.
        return ls.h(a) as u32;
    }
    rd_b(ls, a) << 8 | rd_b(ls, in_quad(a, 1))
}

/// The word at `a` (rotqby).
#[inline(always)]
fn rd_w(ls: &Ls, a: u32) -> u32 {
    if a & 3 == 0 {
        return ls.w(a);
    }
    (0..4).fold(0, |v, k| v << 8 | rd_b(ls, in_quad(a, k)))
}

/// A halfword store (chd, shufb, stqd).
#[inline(always)]
fn set_h(ls: &mut Ls, a: u32, v: u32) {
    let at = (a & (LS_SIZE as u32 - 1) & !1) as usize;
    let p = ls.as_ptr() as *mut u8;
    // SAFETY: a 2-aligned offset inside the store, which this thread owns for the kernel's
    // run (`ls` is borrowed mutably).
    unsafe { p.add(at).cast::<[u8; 2]>().write((v as u16).to_be_bytes()) }
}

/// Word `k` of the quadword at `a` replaced (cwd off the 16-aligned stack pointer).
#[inline(always)]
fn ins_w(ls: &mut Ls, a: u32, k: usize, v: u32) {
    let mut q = ls.q(a);
    q.0[k] = v;
    ls.set_q(a, q);
}

// ---- The callees ----

/// 0x3F18: each listed node's children, as u16 indices at `out`. The node table at `table`
/// has four bytes per node: two counts and a base. `first` names the range: the second count
/// from base + first count, or the first count from base. Returns how many were written.
fn expand(ls: &mut Ls, out: u32, table: u32, idx: u32, n: u32, first: bool) -> u32 {
    if n == 0 {
        return 0;
    }
    let mut o = out;
    for i in 0..n {
        let node = rd_h(ls, idx.wrapping_add(i.wrapping_mul(2)));
        let a = (node << 2).wrapping_add(table);
        let b0 = rd_b(ls, a);
        let b1 = rd_b(ls, in_quad(a, 1));
        let w = rd_w(ls, a);
        let (count, base) = if first {
            (b0, w)
        } else {
            (
                b1,
                (w & 0xFFFF0000) | (w as u16).wrapping_add(b0 as u16) as u32,
            )
        };
        for j in 0..count {
            set_h(ls, o, (base as u16).wrapping_add(j as u16) as u32);
            o = o.wrapping_add(2);
        }
    }
    (o.wrapping_sub(out) as i32 >> 1) as u32
}

/// 0x3FF0: the 32-byte boxes of the listed nodes (at most 1024), one after another.
#[inline(always)]
fn gather(ls: &mut Ls, out: u32, table: u32, idx: u32, n: u32) {
    let n = umin(n, 1024);
    let mut o = out;
    for i in 0..n {
        let node = rd_h(ls, idx.wrapping_add(i.wrapping_mul(2)));
        let src = (node << 5).wrapping_add(table);
        let lo = ls.q(src);
        ls.set_q(o, lo);
        let hi = ls.q(src.wrapping_add(0x10));
        ls.set_q(o.wrapping_add(0x10), hi);
        o = o.wrapping_add(32);
    }
}

/// 0x4260: every four 32-byte boxes made one 96-byte SoA block, in place.
#[inline(always)]
fn transpose(ls: &mut Ls, p: u32, n: u32) {
    if n == 0 {
        return;
    }
    let (lo, hi) = (PAT_LO, PAT_HI);
    let (mut src, mut dst, mut done) = (p, p, 0u32);
    loop {
        done = done.wrapping_add(4);
        let l = |k: u32| ls.q(src.wrapping_add(16 * k));
        let (l0, l1, l2, l3, l4, l5, l6, l7) = (l(0), l(1), l(2), l(3), l(4), l(5), l(6), l(7));
        let r22 = shufb(l0, l4, lo);
        let r9 = shufb(l3, l7, lo);
        let r11 = shufb(l1, l5, lo);
        let r8 = shufb(l2, l6, lo);
        let r13 = shufb(l3, l7, hi);
        let r24 = shufb(l0, l4, hi);
        let r25 = shufb(l2, l6, hi);
        let r23 = shufb(l1, l5, hi);
        ls.set_q(dst.wrapping_add(0x20), shufb(r24, r25, lo));
        ls.set_q(dst.wrapping_add(0x10), shufb(r22, r8, hi));
        ls.set_q(dst.wrapping_add(0x50), shufb(r23, r13, lo));
        ls.set_q(dst.wrapping_add(0x40), shufb(r11, r9, hi));
        ls.set_q(dst, shufb(r22, r8, lo));
        ls.set_q(dst.wrapping_add(0x30), shufb(r11, r9, lo));
        src = src.wrapping_add(128);
        dst = dst.wrapping_add(96);
        if n <= done {
            return;
        }
    }
}

/// 0x3E38: for each u16 count at `inp`, how many of the next that many bits of `mask` are
/// set, written to `out`.
#[inline(always)]
fn count_bits(ls: &mut Ls, out: u32, inp: u32, mask: u32, n: u32) {
    let mut pos = 8 * (mask & 3);
    let mask = mask & !3;
    for i in 0..n {
        let off = i.wrapping_mul(2);
        let c = rd_h(ls, off.wrapping_add(inp));
        // The bits a mask word at a time: those from `pos` on, up to `left` of them.
        let (mut set, mut left) = (0u32, c);
        while left != 0 {
            let word = ls.w((pos >> 5 << 2).wrapping_add(mask));
            let from = pos & 31;
            let take = left.min(32 - from);
            let bits = word << from >> (32 - take);
            set += bits.count_ones();
            pos = pos.wrapping_add(take);
            left -= take;
        }
        set_h(ls, off.wrapping_add(out), set);
    }
}

/// 0x4320: the 16-byte records whose bit is set, packed at `dst` (each record is stored, the
/// next one lands on it unless its bit was set).
#[inline(always)]
fn compact16(ls: &mut Ls, dst: u32, src: u32, mask: u32, n: u32) {
    let mut kept = 0u32;
    for i in 0..n {
        let r = ls.q(src.wrapping_add(16 * i));
        ls.set_q(dst.wrapping_add(kept), r);
        let byte = rd_b(ls, (i >> 3).wrapping_add(mask));
        if byte & (128 >> (i & 7)) != 0 {
            kept = kept.wrapping_add(16);
        }
    }
}

/// 0x5FCC: the u16 entries whose bit is set, packed at `dst` through the image's compaction
/// table, eight entries per mask byte. `mask` is the whole register: its other words pick the
/// bytes that the SPU code counts into the other words of the result. Returns the count (all
/// four words, as the SPU leaves them).
#[inline(always)]
fn compact_h(ls: &mut Ls, dst: Q, src: u32, mask: Q, n: u32) -> Q {
    if n == 0 {
        return Q::ZERO;
    }
    let rot = COMPACT_ROT;
    let spread = COMPACT_SPREAD;
    let sel_mask = Q::splat(0xE1E1_E1E1);
    let one = Q::splat(0x0001_0001);
    let tail = narrow(wide(Q::splat(127)) >> (n.wrapping_sub(1) & 7));
    let mut d = dst;
    let mut m = mask;
    let mut src_q = ls.q(src);
    // Clear the destination quadword from the first entry on.
    let lead = ls.q(d.0[0]);
    let keep = shlqby(Q::splat(!0), 16u32.wrapping_sub(d.0[0] & 15));
    ls.set_q(d.0[0], lead.and(keep));
    let span = n.wrapping_neg().wrapping_mul(2) & !15;
    let base = src.wrapping_sub(span);
    let mut k = span;
    let mut count = Q::ZERO;
    let mut picked;
    loop {
        let mq = ls.q(m.0[0]);
        let ctl = map(m, |w| 0x8080_8000 | (w & 15));
        picked = shufb(mq, mq, ctl);
        m = ai(m, 1);
        let entry = Q::splat(COMPACT_TABLE[picked.0[0] as usize & 0xFF]);
        let sel = roth(shufb(entry, entry, spread), rot);
        let sel = sel.sel(one, sel_mask);
        let packed = shufb(Q::ZERO, src_q, sel);
        let off = d.0[0] & 15;
        let low = rotqmby(packed, off.wrapping_neg());
        let high = shlqby(packed, 16u32.wrapping_sub(off));
        let cur = ls.q(d.0[0]);
        k = k.wrapping_add(16);
        src_q = ls.q(base.wrapping_add(k));
        ls.set_q(d.0[0], cur.or(low));
        ls.set_q(d.0[0].wrapping_add(16), high);
        let c = cntb(picked);
        d = add(add(d, c), c);
        count = add(count, c);
        if k == 0 {
            break;
        }
    }
    sf(cntb(picked.and(tail)), count)
}

/// 0x5DC0 (through 0x4318): a new mask bit per item from its u16 metadata at `meta` and the
/// command's filter flags: set when the metadata has bit 3, a bit the flags ask for (bit 22
/// of the flags: 64, bit 23: 32), and none of the bits the flags exclude (bit 16: 2, bit 18:
/// 256, bit 19: 0x600).
#[inline(always)]
fn filter(ls: &mut Ls, out: u32, flags: u32, meta: u32, n: u32) {
    let on = |bit: u32, v: u32| if flags & (1 << bit) != 0 { v } else { 0 };
    let want = on(22, 64) | on(23, 32);
    let deny = on(16, 2) | on(18, 256) | on(19, 0x600);
    let shift = FLAG_SHIFT;
    let mut chunk = n.wrapping_add(7) & !7;
    let mut quads = (chunk.wrapping_add(127) & !127) as i32 >> 7;
    let (mut o, mut p) = (out, meta);
    loop {
        let mut left = if (chunk as i32) > 128 { 128 } else { chunk };
        let turn = 32u32.wrapping_sub(left);
        let mut bits = Q::ZERO;
        loop {
            let q = ls.q(p);
            let pass = map(q, |w| {
                let ok = |h: u32| h & deny == 0 && h & 8 != 0 && h & want != 0;
                (if ok(w >> 16) { 0xFFFF_0000 } else { 0 })
                    | if ok(w & 0xFFFF) { 0xFFFF } else { 0 }
            });
            bits = shufb(bits, Q([gbh(pass), 0, 0, 0]), shift);
            p = p.wrapping_add(16);
            left = left.wrapping_sub(8);
            if left == 0 {
                break;
            }
        }
        ls.set_q(o, rot_bits_bytes(bits, turn));
        o = o.wrapping_add(16);
        chunk = chunk.wrapping_sub(left);
        quads = quads.wrapping_sub(1);
        if quads == 0 {
            return;
        }
    }
}

/// 0x4068: the next DMA list of node records, at most 128 of them (48 bytes each from `ea` +
/// 128 x node), with the nodes' indices at `dst`. The list walks the leaf ranges named by the
/// u16 nodes from the cursor (word at `cur`) to the end (word at `end`); the word at `sub` is
/// how far into the current node's range the last list stopped. Returns the entry count, with
/// the top bit set when the walk reached the end; 0 when it was already there.
#[allow(clippy::too_many_arguments)]
fn build_list(
    ls: &mut Ls,
    dst: u32,
    list: u32,
    table: u32,
    ea: u32,
    cur: u32,
    sub: u32,
    end: u32,
) -> u32 {
    let mut cursor = rd_w(ls, cur);
    let last = rd_w(ls, end);
    if cursor == last {
        return 0;
    }
    let (mut d, mut l) = (dst, list);
    let mut into = rd_w(ls, sub);
    let mut budget = 128u32;
    loop {
        let node = rd_h(ls, cursor);
        let a = (node << 2).wrapping_add(table);
        let count = rd_b(ls, in_quad(a, 1));
        let base = rd_w(ls, a) & 0xFFFF;
        let start = into.wrapping_add(base);
        let take = umin(budget, count.wrapping_sub(into));
        let stop = start.wrapping_add(take);
        if stop > start {
            let n = stop.wrapping_sub(start);
            let mut rec = (start << 7).wrapping_add(ea);
            for j in 0..n {
                set_h(ls, d.wrapping_add(2 * j), start.wrapping_add(j));
                let e = l.wrapping_add(8 * j);
                ls.set_w(e, 48);
                ls.set_w(e.wrapping_add(4), rec);
                rec = rec.wrapping_add(128);
            }
            d = d.wrapping_add(n.wrapping_mul(2));
            l = l.wrapping_add(n.wrapping_mul(8));
        }
        budget = budget.wrapping_sub(take);
        if budget == 0 {
            let base = rd_w(ls, a) & 0xFFFF;
            ls.set_w(sub, stop.wrapping_sub(base));
            ls.set_w(cur, cursor);
            return (d.wrapping_sub(dst) as i32 >> 1) as u32;
        }
        cursor = cursor.wrapping_add(2);
        into = 0;
        if cursor == last {
            ls.set_w(cur, last);
            return SIGN | (d.wrapping_sub(dst) as i32 >> 1) as u32;
        }
    }
}

/// 0x43B0: the fetched node records (48 bytes each, eight per pass) turned into SoA box blocks
/// at `boxes` (centre and half extent from the two corners), 16-byte items at `items` (record
/// words and the record's EA) and per-pass metadata at `meta`.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn nodes(
    ls: &mut Ls,
    f: F,
    boxes: u32,
    items: u32,
    meta: u32,
    src: u32,
    idx: u32,
    ea: u32,
    n: u32,
) {
    if n == 0 {
        return;
    }
    let (p29, p31) = (PAT_LO, PAT_HI);
    let [p49, p48, p47, p46, p45, p44, p43, p42, p41, p40] = PAT_NODE;
    let ea = Q::splat(ea);
    let (mut bx, mut it, mut me, mut s, mut ix, mut done) = (boxes, items, meta, src, idx, 0u32);
    loop {
        let l: [Q; 24] = std::array::from_fn(|k| ls.q(s.wrapping_add(16 * k as u32)));
        // Nodes 0 to 3: the corners gathered by lane, then centres and half extents.
        let r69 = shufb(l[0], l[6], p29);
        let r64 = shufb(l[1], l[7], p29);
        let r70 = shufb(l[3], l[9], p29);
        let r65 = shufb(l[4], l[10], p29);
        let r66 = shufb(l[0], l[6], p31);
        let r72 = shufb(l[1], l[7], p31);
        let r67 = shufb(l[3], l[9], p31);
        let r73 = shufb(l[4], l[10], p31);
        let r61 = shufb(r69, r70, p31);
        let r62 = shufb(r69, r70, p29);
        let r60 = shufb(r66, r67, p29);
        let r11 = shufb(r72, r73, p29);
        let r10 = shufb(r64, r65, p31);
        let r63 = shufb(r64, r65, p29);
        let first = [(r62, r63), (r61, r10), (r60, r11)];
        for (k, v) in block!(f, |o| centres(&mut o, first))
            .into_iter()
            .enumerate()
        {
            ls.set_q(bx.wrapping_add(16 * k as u32), v);
        }
        let r58 = shufb(l[8], l[11], p48).or(shufb(l[2], l[5], p49));
        // Nodes 4 to 7.
        let r77 = shufb(l[12], l[18], p29);
        let r75 = shufb(l[13], l[19], p29);
        let r19 = shufb(l[15], l[21], p31);
        let r20 = shufb(l[16], l[22], p31);
        let r78 = shufb(l[15], l[21], p29);
        let r76 = shufb(l[16], l[22], p29);
        let r2 = shufb(l[12], l[18], p31);
        let r79 = shufb(l[13], l[19], p31);
        let r73 = shufb(r77, r78, p31);
        let r74 = shufb(r75, r76, p31);
        let r69 = shufb(r2, r19, p29);
        let r70 = shufb(r79, r20, p29);
        let r71 = shufb(r77, r78, p29);
        let r72 = shufb(r75, r76, p29);
        let second = [(r71, r72), (r73, r74), (r69, r70)];
        for (k, v) in block!(f, |o| centres(&mut o, second))
            .into_iter()
            .enumerate()
        {
            ls.set_q(bx.wrapping_add(0x60 + 16 * k as u32), v);
        }
        let r11 = shufb(l[14], l[17], p47).or(shufb(l[20], l[23], p46));
        ls.set_q(me, r58.or(r11));
        // The items: record words and EA.
        let ixq = ls.q(ix);
        let e4 = add(map(shufb(ixq, ixq, p44), |w| w << 7), ea);
        let e0 = add(map(shufb(ixq, ixq, p45), |w| w << 7), ea);
        ls.set_q(it.wrapping_add(0x70), shufb(l[23], e4, p40));
        ls.set_q(it.wrapping_add(0x40), shufb(l[14], e4, p43));
        ls.set_q(it.wrapping_add(0x30), shufb(l[11], e0, p40));
        ls.set_q(it, shufb(l[2], e0, p43));
        ls.set_q(it.wrapping_add(0x10), shufb(l[5], e0, p42));
        ls.set_q(it.wrapping_add(0x20), shufb(l[8], e0, p41));
        ls.set_q(it.wrapping_add(0x50), shufb(l[17], e4, p42));
        ls.set_q(it.wrapping_add(0x60), shufb(l[20], e4, p41));
        bx = bx.wrapping_add(192);
        it = it.wrapping_add(128);
        me = me.wrapping_add(16);
        s = s.wrapping_add(384);
        ix = ix.wrapping_add(16);
        done = done.wrapping_add(8);
        if n <= done {
            return;
        }
    }
}

/// For three (low, high) pairs: (low + high) / 2 for each, then (high - low) / 2 for each.
#[inline(always)]
fn centres<O: Ops>(o: &mut O, pairs: [(Q, Q); 3]) -> [Q; 6] {
    let half = o.v(Q::splat(HALF));
    let mut r = [Q::ZERO; 6];
    for (i, (lo, hi)) in pairs.into_iter().enumerate() {
        let (lo, hi) = (o.v(lo), o.v(hi));
        let sum = o.fa(lo, hi);
        let diff = o.fs(hi, lo);
        let sum = o.fm(sum, half);
        let diff = o.fm(diff, half);
        r[i] = o.q(o.flush(sum));
        r[i + 3] = o.q(o.flush(diff));
    }
    r
}

/// Lays the mask quadwords out the way the box tests do: four bits per four boxes, 128 boxes
/// a quadword, each quadword rotated so box 0 is the top bit.
#[inline(always)]
fn box_test(ls: &mut Ls, out: u32, boxes: u32, n: u32, mut test: impl FnMut(&Ls, u32) -> Q) {
    let mut left = n.wrapping_add(3) & !3;
    let quads = left.wrapping_add(127) >> 7;
    if quads == 0 {
        return;
    }
    let (mut o, mut b, mut q) = (out, boxes, 0u32);
    loop {
        let chunk = umin(left, 128);
        let turn = 32u32.wrapping_sub(chunk);
        let mut bits = 0u128;
        let mut i = 0u32;
        if chunk != 0 {
            loop {
                i = i.wrapping_add(4);
                bits = bits.rotate_left(4) | (gb(test(ls, b)) as u128) << 96;
                b = b.wrapping_add(96);
                if chunk <= i {
                    break;
                }
            }
        }
        q = q.wrapping_add(1);
        ls.set_q(o, rot_bits_bytes(narrow(bits), turn));
        o = o.wrapping_add(16);
        if quads == q {
            return;
        }
        left = left.wrapping_sub(chunk);
    }
}

/// The six quadwords of one SoA block of four boxes.
#[inline(always)]
fn block_at(ls: &Ls, b: u32) -> [Q; 6] {
    std::array::from_fn(|k| ls.q(b.wrapping_add(16 * k as u32)))
}

/// 0x47E0: the segment against each box (separating axes: the box axes, then the segment's
/// direction crossed with each).
#[inline(always)]
fn test_segment(ls: &mut Ls, f: F, out: u32, q: u32, boxes: u32, n: u32) {
    let g = |k: u32| ls.q(q.wrapping_add(k));
    let k: [Q; 9] = std::array::from_fn(|i| g(0x100 + 16 * i as u32));
    let grown = block!(f, |o| {
        let e = o.v(EPS);
        map!([0x180, 0x160, 0x170], |a| {
            let x = o.v(g(a));
            let x = o.fa(x, e);
            o.q(o.flush(x))
        })
    });
    box_test(
        ls,
        out,
        boxes,
        n,
        #[cfg_attr(target_arch = "x86_64", inline(always))]
        |ls, b| {
            let l = block_at(ls, b);
            block!(f, |o| segment(&mut o, &k, &grown, &l))
        },
    );
}

/// One block of [`test_segment`]: `k` the query's +0x100..+0x180, `grown` its +0x180,
/// +0x160 and +0x170 plus the epsilon.
#[inline(always)]
fn segment<O: Ops>(o: &mut O, k: &[Q; 9], grown: &[Q; 3], l: &[Q; 6]) -> Q {
    let [r29, r27, r26, r25, r24, r23, r30, r28, r31] = k.map(|q| o.v(q));
    let [r22, r21, r20] = grown.map(|q| o.v(q));
    let [r70, r72, r71, r64, r62, r61] = l.map(|q| o.v(q));
    let r57 = o.fs(r27, r72);
    let r47 = o.fs(r26, r71);
    let r58 = o.fs(r29, r70);
    let r65 = o.fm(r61, r21);
    let r66 = o.fm(r62, r22);
    let r63 = o.fm(r64, r20);
    let r69 = o.fm(r57, r23);
    let r68 = o.fm(r47, r25);
    let r67 = o.fm(r58, r24);
    let r50 = o.fma(r64, r22, r65);
    let r52 = o.fma(r61, r20, r66);
    let r56 = o.fa(r64, r30);
    let r60 = o.fnms(r47, r24, r69);
    let r59 = o.fnms(r58, r23, r68);
    let r48 = o.fnms(r57, r25, r67);
    let r54 = o.fa(r62, r28);
    let r46 = o.fma(r62, r21, r63);
    let r44 = o.fa(r61, r31);
    let r41 = o.cgt(o.abs(r58), r56);
    let r39 = o.cgt(o.abs(r57), r54);
    let r42 = o.cgt(o.abs(r60), r52);
    let r40 = o.cgt(o.abs(r59), r50);
    let r38 = o.cgt(o.abs(r48), r46);
    let r14 = o.cgt(o.abs(r47), r44);
    let m = o.and(o.and(o.nor(r41, r42), o.nor(r39, r40)), o.nor(r14, r38));
    o.q(m)
}

/// 0x4650: the swept sphere against each box (as the segment, with the boxes grown by the
/// radius at +0x190).
#[inline(always)]
fn test_swept(ls: &mut Ls, f: F, out: u32, q: u32, boxes: u32, n: u32) {
    let g = |k: u32| ls.q(q.wrapping_add(k));
    let k: [Q; 10] = std::array::from_fn(|i| g(0x100 + 16 * i as u32));
    let grown = block!(f, |o| {
        let e = o.v(EPS);
        map!([0x180, 0x160, 0x170], |a| {
            let x = o.v(g(a));
            let x = o.fa(x, e);
            o.q(o.flush(x))
        })
    });
    box_test(
        ls,
        out,
        boxes,
        n,
        #[cfg_attr(target_arch = "x86_64", inline(always))]
        |ls, b| {
            let l = block_at(ls, b);
            block!(f, |o| swept(&mut o, &k, &grown, &l))
        },
    );
}

/// One block of [`test_swept`]: `k` the query's +0x100..+0x190, `grown` its +0x180, +0x160
/// and +0x170 plus the epsilon.
#[inline(always)]
fn swept<O: Ops>(o: &mut O, k: &[Q; 10], grown: &[Q; 3], l: &[Q; 6]) -> Q {
    let [r30, r28, r27, r26, r25, r24, r31, r29, r32, r17] = k.map(|q| o.v(q));
    let [r23, r22, r21] = grown.map(|q| o.v(q));
    let [r72, r76, r75, r71, r74, r73] = l.map(|q| o.v(q));
    let r58 = o.fs(r28, r76);
    let r48 = o.fs(r27, r75);
    let r62 = o.fa(r73, r17);
    let r59 = o.fs(r30, r72);
    let r63 = o.fa(r74, r17);
    let r65 = o.fa(r71, r17);
    let r70 = o.fm(r58, r24);
    let r69 = o.fm(r48, r26);
    let r66 = o.fm(r62, r22);
    let r68 = o.fm(r59, r25);
    let r67 = o.fm(r63, r23);
    let r64 = o.fm(r65, r21);
    let r61 = o.fnms(r48, r25, r70);
    let r60 = o.fnms(r59, r24, r69);
    let r51 = o.fma(r65, r23, r66);
    let r49 = o.fnms(r58, r26, r68);
    let r53 = o.fma(r62, r21, r67);
    let r57 = o.fa(r65, r31);
    let r55 = o.fa(r63, r29);
    let r47 = o.fma(r63, r22, r64);
    let r45 = o.fa(r62, r32);
    let r42 = o.cgt(o.abs(r59), r57);
    let r40 = o.cgt(o.abs(r58), r55);
    let r43 = o.cgt(o.abs(r61), r53);
    let r41 = o.cgt(o.abs(r60), r51);
    let r39 = o.cgt(o.abs(r49), r47);
    let r14 = o.cgt(o.abs(r48), r45);
    let m = o.and(o.and(o.nor(r42, r43), o.nor(r40, r41)), o.nor(r14, r39));
    o.q(m)
}

/// 0x4960: the sphere against each box (squared distance from the centre to the box, below
/// the radius squared).
#[inline(always)]
fn test_sphere(ls: &mut Ls, f: F, out: u32, q: u32, boxes: u32, n: u32) {
    let g = |k: u32| ls.q(q.wrapping_add(k));
    let (r2, centre) = (g(0x190), [g(0x100), g(0x110), g(0x120)]);
    let r16 = block!(f, |o| {
        let r = o.v(r2);
        let r = o.fm(r, r);
        o.q(o.flush(r))
    });
    box_test(
        ls,
        out,
        boxes,
        n,
        #[cfg_attr(target_arch = "x86_64", inline(always))]
        |ls, b| {
            let l = block_at(ls, b);
            block!(f, |o| sphere(&mut o, &centre, r16, &l))
        },
    );
}

/// One block of [`test_sphere`]: `c` the centre's three lanes, `r2` the radius squared.
#[inline(always)]
fn sphere<O: Ops>(o: &mut O, c: &[Q; 3], r2: Q, l: &[Q; 6]) -> Q {
    let [r19, r18, r17] = c.map(|q| o.v(q));
    let r16 = o.v(r2);
    let [r48, r47, r38, r42, r37, r31] = l.map(|q| o.v(q));
    let r46 = o.fs(r48, r19);
    let r43 = o.fs(r47, r18);
    let r34 = o.fs(r38, r17);
    let r41 = o.sel(r42, o.abs(r46), o.fcmgt(r46, r42));
    let r36 = o.sel(r37, o.abs(r43), o.fcmgt(r43, r37));
    let r35 = o.fs(r41, r42);
    let r28 = o.fs(r36, r37);
    let r29 = o.fm(r35, r35);
    let r30 = o.sel(r31, o.abs(r34), o.fcmgt(r34, r31));
    let r26 = o.fs(r30, r31);
    let r10 = o.fma(r28, r28, r29);
    let r9 = o.fma(r26, r26, r10);
    let m = o.fcgt(r16, r9);
    o.q(m)
}

/// The box test the query named.
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn test(ls: &mut Ls, f: F, which: u32, out: u32, q: u32, boxes: u32, n: u32) {
    match which {
        TEST_SEGMENT => test_segment(ls, f, out, q, boxes, n),
        TEST_SWEPT => test_swept(ls, f, out, q, boxes, n),
        _ => test_sphere(ls, f, out, q, boxes, n),
    }
}

/// True when [`query`] can stand in for a call with this stack pointer (r1) and box test (r7):
/// a box test it knows and a 16-aligned stack (the SPU code places its frame words by the
/// stack pointer's alignment).
pub fn supported(r1: u32, r7: u32) -> bool {
    matches!(r7, TEST_SEGMENT | TEST_SPHERE | TEST_SWEPT) && r1 & 15 == 0
}

/// The function at 0x4B80; see the module notes. The caller has checked [`supported`].
pub fn query(ls: &mut Ls, gpr: &mut [[u32; 4]; 128], mfc: &mut (impl Mfc + ?Sized), f: Fpu) {
    simd::wide!(walk(ls, gpr, mfc, F::new(f)));
}

/// [`query`], for [`simd::wide!`].
#[inline(always)]
fn walk(ls: &mut Ls, gpr: &mut [[u32; 4]; 128], mfc: &mut (impl Mfc + ?Sized), f: F) {
    let r1 = gpr[1][0];
    // The prologue's register saves and back chain.
    for k in 80..=111u32 {
        ls.set_q(r1.wrapping_sub((k - 79) * 16), Q(gpr[k as usize]));
    }
    ls.set_q(r1.wrapping_sub(0x210), Q(gpr[126]));
    ls.set_q(r1.wrapping_add(0x10), Q(gpr[0]));
    let frame = r1.wrapping_sub(0x270);
    ls.set_q(frame, Q(gpr[1]));

    let out_list = gpr[3][0];
    let items_in = gpr[4][0];
    let q = gpr[5][0];
    let cap = Q(gpr[6]);
    let which = gpr[7][0];
    let flags = gpr[8][0];
    let alloc = q.wrapping_add(0x70);

    // The scratch buffers, carved from the allocator at +0x70: words base, top, cursor, limit.
    let r35 = ls.q(alloc);
    let r106 = r35.rot_words(2);
    let r91 = r35.rot_words(3);
    let q40 = ls.q(q.wrapping_add(0x40));
    let table = q40.0[1];
    let boxes_ea_table = q40.0[2];
    let r11 = andi(ai(r106, 127), -128);
    let r27 = ai(r11, 4096);
    let r28 = Q([r35.0[0], r35.0[1], r11.0[0], r35.0[3]]);
    let r96 = add(r28, r11);
    let r13 = Q([r28.0[0], r28.0[1], r27.0[0], r28.0[3]]);
    let r7 = r13.rot_words(1);
    let r17 = add(r28, r7);
    let r85 = andi(ai(sf(r91, r17), -256), -128);
    let r24 = sf(r28, r85);
    let r23 = sf(r24, r7);
    let r21 = sf(r23, r17);
    let r83 = andi(ai(r21, -4096), -128);
    let r19 = sf(r28, r83);
    let r18 = sf(r19, r7);
    let r14 = sf(r18, r17);
    let r84 = andi(ai(r14, -32768), -128);
    let r6 = sf(sf(r28, r84), r7);
    ls.set_q(alloc, Q([r13.0[0], r13.0[1], r13.0[2], r6.0[0]]));
    let list = r96.0[0];
    let limit = list.wrapping_add(4096);
    let (expanded, boxes, mask) = (r83.0[0], r84.0[0], r85.0[0]);
    set_h(ls, list, 0);

    // The top levels, in local store.
    let counts = frame.wrapping_add(0x50);
    let mut at = list;
    let mut n = 1u32;
    loop {
        let n0 = expand(ls, expanded, table, at, n, false);
        set_h(ls, counts, n0);
        let n1 = expand(
            ls,
            expanded.wrapping_add((n0 & 0xFFFF) * 2),
            table,
            at,
            n,
            true,
        );
        set_h(ls, counts.wrapping_add(2), n1);
        n = rd_h(ls, counts).wrapping_add(n1 & 0xFFFF);
        gather(ls, boxes, boxes_ea_table, expanded, n);
        transpose(ls, boxes, n);
        test(ls, f, which, mask, q, boxes, n);
        count_bits(ls, counts, counts, mask, 2);
        while at & 15 != 0 {
            set_h(ls, at, 0xFFFF);
            at = at.wrapping_add(2);
        }
        let kept = rd_h(ls, counts).wrapping_add(rd_h(ls, counts.wrapping_add(2)));
        if at.wrapping_add(kept.wrapping_mul(2)) > limit {
            break;
        }
        compact_h(ls, Q::splat(at), expanded, r85, n);
        at = at.wrapping_add(rd_h(ls, counts).wrapping_mul(2));
        let inner = rd_h(ls, counts.wrapping_add(2));
        if inner == 0 {
            break;
        }
        n = inner;
    }

    // Restore the limit; no leaves: restore the cursor too and return 0.
    ins_w(ls, alloc, 3, r91.0[0]);
    let leaves = (at.wrapping_sub(list) as i32 >> 1) as u32;
    if leaves == 0 {
        ins_w(ls, alloc, 2, r106.0[0]);
        gpr[3] = [0; 4];
        return;
    }

    // The leaves' records, from main memory.
    let a = ls.q(alloc);
    let base = a.0[0];
    let r88 = a.0[2].wrapping_add(127) & !127;
    let list_end = list.wrapping_add(leaves.wrapping_mul(2));
    let r81 = r88.wrapping_add(4096);
    ins_w(ls, frame.wrapping_add(0x20), 0, list);
    ins_w(ls, frame.wrapping_add(0x40), 0, list_end);
    ins_w(ls, frame.wrapping_add(0x30), 0, 0);
    let r78 = r81.wrapping_add(2175) & !127;
    let box_out = base.wrapping_add(r88);
    let r77 = r78.wrapping_add(256);
    let item_out = base.wrapping_add(r81);
    let r16 = r77.wrapping_add(256);
    let meta_out = base.wrapping_add(r78);
    let r75 = r16.wrapping_add(256);
    let mut idx_a = base.wrapping_add(r77);
    let r14 = r75.wrapping_add(6144);
    let mut buf_a = base.wrapping_add(r75);
    let r74 = r14.wrapping_add(6144);
    let r8 = r74.wrapping_add(1024);
    let mut list_a = base.wrapping_add(r74);
    let r5 = r8.wrapping_add(1024);
    ins_w(ls, alloc, 2, r5);
    let ea = ls.q(q.wrapping_add(0x20)).0[1];
    let tag = ls.q(q.wrapping_add(0x50)).0[1];
    let mut items = items_in;
    if items == 0 {
        items = base.wrapping_add(r5);
        ins_w(ls, alloc, 2, (cap.0[0] << 4).wrapping_add(r5));
    }
    let mut idx_b = base.wrapping_add(r16);
    let mut list_b = base.wrapping_add(r8);
    let mut buf_b = base.wrapping_add(r14);
    let q60 = ls.q(q.wrapping_add(0x60));
    ins_w(ls, q.wrapping_add(0x50), 3, list);
    ls.set_q(q.wrapping_add(0x60), Q([list_end, 0, q60.0[2], q60.0[3]]));
    let (cur, sub, end) = (
        frame.wrapping_add(32),
        frame.wrapping_add(48),
        frame.wrapping_add(64),
    );
    let mut got = Q::ZERO;
    let mut out = out_list;
    let mut pending = build_list(ls, idx_a, list_a, table, ea, cur, sub, end);
    mfc.dma(ls, buf_a, list_a, pending << 3, tag, cmd::GETL);
    let tag_mask = if tag & 0x3F > 31 {
        0
    } else {
        1 << (tag & 0x3F)
    };
    loop {
        mfc.wait_all(tag_mask);
        let n = pending & 0x7FFF_FFFF;
        let next = build_list(ls, idx_b, list_b, table, ea, cur, sub, end);
        mfc.dma(ls, buf_b, list_b, next << 3, tag, cmd::GETL);
        nodes(ls, f, box_out, item_out, meta_out, buf_a, idx_a, ea, n);
        test(ls, f, which, mask, q, box_out, n);
        let hit = compact_h(ls, Q::splat(idx_a), idx_a, r85, n);
        if hit.0[0] != 0 {
            compact16(ls, item_out, item_out, mask, n);
            compact_h(ls, Q::splat(meta_out), meta_out, r85, n);
            filter(ls, mask, flags, meta_out, hit.0[0]);
            let c = compact_h(ls, Q::splat(idx_a), idx_a, r85, hit.0[0]);
            let c0 = c.0[0];
            if c0 != 0 {
                let total = add(got, c);
                let fits = zip(total, cap, umin);
                let over = sf(fits, total);
                got = sf(over, total);
                compact16(ls, items, item_out, mask, hit.0[0]);
                for k in 0..c0 {
                    let w = ls.q(items.wrapping_add(16 * k)).0[0];
                    ls.set_w(out.wrapping_add(4 * k), w);
                }
                items = items.wrapping_add(c0 << 4);
                out = out.wrapping_add(c0 << 2);
                if over.0[0] != 0 {
                    break;
                }
            }
        }
        if (pending as i32) < 0 {
            break;
        }
        pending = next;
        std::mem::swap(&mut idx_a, &mut idx_b);
        std::mem::swap(&mut list_a, &mut list_b);
        std::mem::swap(&mut buf_a, &mut buf_b);
    }
    ins_w(ls, alloc, 2, r106.0[0]);
    gpr[3] = got.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::zeroed_ls;

    #[test]
    fn register_ops() {
        let a = Q([0x0001_0203, 0x0405_0607, 0x0809_0A0B, 0x0C0D_0E0F]);
        let b = Q([0x1011_1213, 0x1415_1617, 0x1819_1A1B, 0x1C1D_1E1F]);
        // The identity pattern, the second operand, and the three constant codes.
        assert_eq!(shufb(a, b, a), a);
        assert_eq!(shufb(a, b, b), b);
        assert_eq!(
            shufb(a, b, Q([0x80C0_E01F, 0x0300_0000, 0, 0])),
            Q([0x00FF_801F, 0x0300_0000, 0, 0])
        );
        // The table lookup against the byte-by-byte form, over every control byte.
        for s in 0..=255u32 {
            let c = Q([
                s * 0x0101_0101,
                s ^ 0x1F1F_1F1F,
                s.rotate_left(8) ^ 0x8040_2010,
                !s,
            ]);
            assert_eq!(shufb(a, b, c), shufb_bytes(a, b, c), "{s:02X}");
        }
        assert_eq!(shlqby(a, 16), Q::ZERO);
        assert_eq!(shlqby(a, 12), Q([0x0C0D_0E0F, 0, 0, 0]));
        assert_eq!(rotqmby(a, (-12i32) as u32), Q([0, 0, 0, 0x0001_0203]));
        assert_eq!(rotqmby(a, 0), a);
        assert_eq!(
            rot_bits_bytes(Q([0x8000_0000, 0, 0, 1]), 1),
            Q([0, 0, 0, 3])
        );
        assert_eq!(cntb(Q([0xFF01_0300, 0, 0, 7])), Q([0x0801_0200, 0, 0, 3]));
        assert_eq!(
            roth(Q::splat(0x8001_0001), Q::splat(0x0001_0011)),
            Q::splat(0x0003_0002)
        );
        assert_eq!(gbh(Q([0x0001_0000, 0, 0, 0xFFFF_0001])), 0x80 | 0x02 | 0x01);
        assert_eq!(gb(Q([1, 0, 3, 2])), 0b1010);
        // Exponent 0 is zero for the magnitude compare.
        assert_eq!(fcmgt(Q::splat(0x0000_0001), Q::splat(0)), Q::ZERO);
        assert_eq!(
            fcmgt(Q::splat(0xBF80_0000), Q::splat(0x3F00_0000)),
            Q::splat(!0)
        );
    }

    #[test]
    fn scalars_wrap_inside_their_quadword() {
        let mut b = zeroed_ls();
        let mut ls = Ls::new(&mut b);
        ls.set_q(0x100, Q([0x1122_3344, 0, 0, 0x5566_7788]));
        assert_eq!(rd_h(&ls, 0x10E), 0x7788);
        assert_eq!(rd_w(&ls, 0x10E), 0x7788_1122);
        set_h(&mut ls, 0x102, 0xABCD);
        set_h(&mut ls, 0x10C, 0x0102);
        assert_eq!(ls.q(0x100), Q([0x1122_ABCD, 0, 0, 0x0102_7788]));
    }

    #[test]
    fn expand_lists_either_child_range() {
        let mut b = zeroed_ls();
        let mut ls = Ls::new(&mut b);
        // Node 0: counts 2 and 3, base 10; node 1: counts 1 and 0, base 40.
        ls.set_w(0x1000, 0x0203_000A);
        ls.set_w(0x1004, 0x0100_0028);
        ls.set_w(0x2000, 0x0000_0001);
        assert_eq!(expand(&mut ls, 0x3000, 0x1000, 0x2000, 2, false), 3);
        assert_eq!(ls.q(0x3000).0[..2], [0x000C_000D, 0x000E_0000]);
        assert_eq!(expand(&mut ls, 0x3100, 0x1000, 0x2000, 2, true), 3);
        assert_eq!(ls.q(0x3100).0[..2], [0x000A_000B, 0x0028_0000]);
    }

    #[test]
    fn count_and_compact_follow_the_mask() {
        let mut b = zeroed_ls();
        let mut ls = Ls::new(&mut b);
        // Counts 3 and 5 over the mask bits 1011 0110.
        ls.set_w(0x100, 0x0003_0005);
        ls.set_w(0x200, 0xB600_0000);
        count_bits(&mut ls, 0x100, 0x100, 0x200, 2);
        assert_eq!(ls.w(0x100), 0x0002_0003);
        // Runs that start inside a mask word and cross into the next ones, and an empty one.
        let mask = [0xF00F_1234u32, 0x8000_0001, 0xFFFF_FFFF, 0x7FFF_FFFE];
        for (i, m) in mask.into_iter().enumerate() {
            ls.set_w(0x200 + 4 * i as u32, m);
        }
        let runs = [3u32, 30, 0, 64, 31];
        let mut bits = mask
            .iter()
            .flat_map(|m| (0..32).map(move |b| m << b >> 31))
            .collect::<Vec<_>>()
            .into_iter();
        let want = runs.map(|n| bits.by_ref().take(n as usize).sum::<u32>());
        for (i, n) in runs.into_iter().enumerate() {
            set_h(&mut ls, 0x100 + 2 * i as u32, n);
        }
        count_bits(&mut ls, 0x120, 0x100, 0x200, 5);
        assert_eq!([0, 1, 2, 3, 4].map(|i| rd_h(&ls, 0x120 + 2 * i)), want);
        ls.set_w(0x200, 0xB600_0000);
        for i in 0..8 {
            ls.set_q(0x400 + 16 * i, Q::splat(i));
        }
        compact16(&mut ls, 0x400, 0x400, 0x200, 8);
        let kept: Vec<u32> = (0..5).map(|i| ls.q(0x400 + 16 * i).0[0]).collect();
        assert_eq!(kept, [0, 2, 3, 5, 6]);
        // The last record is stored past the kept ones too.
        assert_eq!(ls.q(0x450).0[0], 7);
    }

    #[test]
    fn dma_lists_stop_at_128_records_and_resume() {
        let mut b = zeroed_ls();
        let mut ls = Ls::new(&mut b);
        // Two leaf nodes: 100 records from 5, then 60 from 1000.
        ls.set_w(0x1000, 0x0064_0005);
        ls.set_w(0x1004, 0x003C_03E8);
        ls.set_w(0x2000, 0x0000_0001);
        let (cur, sub, end) = (0x3000, 0x3010, 0x3020);
        ls.set_w(cur, 0x2000);
        ls.set_w(sub, 0);
        ls.set_w(end, 0x2004);
        let n = build_list(&mut ls, 0x4000, 0x5000, 0x1000, 0x1000_0000, cur, sub, end);
        assert_eq!(n, 128);
        assert_eq!((ls.w(cur), ls.w(sub)), (0x2002, 28));
        assert_eq!((ls.w(0x5000), ls.w(0x5004)), (48, 0x1000_0000 + 5 * 128));
        assert_eq!(rd_h(&ls, 0x4000 + 2 * 100), 1000);
        // The next list starts 28 records into node 1.
        let n = build_list(&mut ls, 0x4000, 0x5000, 0x1000, 0x1000_0000, cur, sub, end);
        assert_eq!(n, SIGN | 32);
        assert_eq!(ls.w(cur), 0x2004);
        assert_eq!(
            build_list(&mut ls, 0x4000, 0x5000, 0x1000, 0, cur, sub, end),
            0
        );
    }

    #[test]
    fn sphere_test_marks_boxes_within_the_radius() {
        let mut b = zeroed_ls();
        let mut ls = Ls::new(&mut b);
        let f = F::exact();
        let q = 0x8000;
        // Sphere at the origin, radius 1.
        ls.set_q(q + 0x190, Q::splat_f(1.0));
        // Four boxes (centre x, y, z; half extents x, y, z as SoA): x centres 0, 1.5, 3, -1.9,
        // all half extents 0.5.
        ls.set_q(0x9000, Q([0.0f32, 1.5, 3.0, -1.9].map(f32::to_bits)));
        for k in 1..3 {
            ls.set_q(0x9000 + 16 * k, Q::ZERO);
        }
        for k in 3..6 {
            ls.set_q(0x9000 + 16 * k, Q::splat_f(0.5));
        }
        test_sphere(&mut ls, f, 0xA000, q, 0x9000, 4);
        // Box 0 contains the centre, box 1 is 1.0 away (not below 1), box 2 far, box 3 1.4.
        assert_eq!(ls.q(0xA000), Q([0x8000_0000, 0, 0, 0]));
    }

    /// The vector form against [`Exact`] on random blocks, with the thread's float mode at
    /// round toward zero and flush to zero as on the runtime's SPU threads: wherever the vector form
    /// keeps its result, it is the exact one.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    #[test]
    fn the_vector_blocks_match_the_exact_ones() {
        simd::in_spu_mode(|| simd::wide!(vector_blocks()));
    }

    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    #[inline(always)]
    fn vector_blocks() {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        let mut word = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // Mostly ordinary values, some zeros, tiny, largest and extended-range ones.
            match seed >> 56 {
                0 => 0,
                1 => (seed as u32) & 0x807F_FFFF,
                2 => (seed as u32) | 0x7F80_0000,
                3 => (seed as u32 & SIGN) | 0x7F7F_FFFF,
                _ => {
                    let v = (seed as u32 >> 8) as f32 / 65536.0 - 128.0;
                    v.to_bits()
                }
            }
        };
        let mut quad = || Q([word(), word(), word(), word()]);
        let exact = Fpu::exact();
        let (mut kept, mut redone) = (0, 0);
        for _ in 0..20_000 {
            let k: [Q; 10] = std::array::from_fn(|_| quad());
            let g: [Q; 3] = std::array::from_fn(|_| quad());
            let l: [Q; 6] = std::array::from_fn(|_| quad());
            let mut v = fast::Fast::new();
            let fast = [
                swept(&mut v, &k, &g, &l),
                segment(&mut v, k[..9].try_into().unwrap(), &g, &l),
                sphere(&mut v, &g, k[0], &l),
            ];
            let want = [
                swept(&mut Exact(exact), &k, &g, &l),
                segment(&mut Exact(exact), k[..9].try_into().unwrap(), &g, &l),
                sphere(&mut Exact(exact), &g, k[0], &l),
            ];
            let pairs = [(l[0], l[1]), (l[2], l[3]), (l[4], l[5])];
            let mut c = fast::Fast::new();
            let centred = centres(&mut c, pairs);
            if v.exact() {
                assert_eq!(fast, want);
                kept += 1;
            } else {
                redone += 1;
            }
            if c.exact() {
                assert_eq!(centred, centres(&mut Exact(exact), pairs));
            }
        }
        assert!(kept > 1000 && redone > 1000, "{kept} kept, {redone} redone");
    }
}
