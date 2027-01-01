//! Narrow-phase collision: a segment against a list of triangles (the narrow job's overlay
//! module sub_DBDB00_10D00, its loop 0x10D30 to 0x11044), in Rust.
//!
//! The overlay walks `r14` triangles of 48 bytes from `r12` (three corners; word 3 of the
//! first is the triangle's index into the byte table at `r13`, word 3 of the second its kind
//! in the top five bits). The segment runs from `r3` to `r4`, in the triangles' frame along
//! z. For each triangle it takes the normal from the edges' cross product and, unless the
//! triangle faces away (only when bit 20 of `r6` is clear) or lies edge-on, the point where
//! the segment's line meets its plane (`t`, a distance along the segment, 0 when within 1e-5
//! of the start). A point inside all three edges at no more than the best distance so far
//! (word 0 of `r8` at the start) becomes the best: the result block at `r9` gets the hit's
//! point and normal through the matrix at `r5`, the distance, `r11`'s word, the index, the
//! kind and the table byte. `r3` returns the best distance's quadword.
//!
//! The tests don't depend on the best distance, so on NEON they run for four triangles at
//! once, one per lane, with each SPU op on the same words in each lane ([`Block`]; a block
//! that leaves the float range reruns with [`Fpu`]'s exact ops). The hits are then taken in
//! order, their stores made by the SPU code's own steps. The overlay is compiled to the SPU
//! ABI: its caller reads r3 and the saved registers, which the kernel leaves as the lifted
//! code does; scratch registers may differ.

use super::lanes::{
    EPS, HALF, Lanes, NEG_EPS, ONE, YZXX, corners, cross, dot, inv_sqrt, ld, map3, run, st,
};
use super::simd;
use super::spu_ops::{Loose, selb};
use super::spu_ops::{Regs, W, cbd, chd, cwd, rotqbyi, shlqbyi, shufb};
use perihelion_runtime::spu::float::{self, Fpu};

const YZXX_AT: u32 = 0x11060;
const W3_AT: u32 = 0x11050;
const XYZ: W = [!0, !0, !0, 0];

fn and(a: W, b: W) -> W {
    Fpu::and(a, b)
}

fn or(a: W, b: W) -> W {
    Fpu::or(a, b)
}

/// Four triangles' tests: r12's words (the normal is `[y, z, x]` of them), the distance with
/// a near-zero one made 0, and the lanes (bits) the loop takes when the distance is not above
/// the best so far.
struct Four {
    r12: [W; 3],
    t: W,
    takes: u32,
}

/// The tests for the triangles at `at`, `m` of them (1 to 4; the rest repeat the last), one
/// per lane, read straight from the store, given the segment's length (word 0 of r31). A lane
/// the loop passes over divides by 1 instead of its normal's z, so that its unused words stay
/// in range. On [`Loose`](super::spu_ops::Loose) the tests only compare most values, so only
/// r12, which leaves, is flushed.
#[inline(always)]
fn four<L: Lanes>(o: &mut L, ls: *mut u8, at: u32, m: u32, len: u32, faces_count: bool) -> Four {
    let [v0, v1, v2] = corners(o, ls, at, m);
    let e1 = map3([0, 1, 2], |i| o.fs(v1[i], v0[i]));
    let e2 = map3([0, 1, 2], |i| o.fs(v2[i], v0[i]));
    let n = cross(o, e1, e2).map(L::flush);
    let (nz, zero) = (n[2], L::dup(0));
    let edge_on = L::and(L::gt(nz, L::dup(NEG_EPS)), L::gt(L::dup(EPS), nz));
    let away = if faces_count { zero } else { L::gt(nz, zero) };
    let passed = L::or(edge_on, away);
    // 0x10E38: t = (v0 . n) / (len * nz), one Newton step on the estimate.
    let r51 = dot(o, v0, n);
    let r50 = o.fm(L::dup(len), L::sel(passed, L::dup(ONE), nz));
    let r49 = L::recip(r50);
    let r48 = o.fm(r51, r49);
    let r47 = o.fnms(r48, r50, r51);
    let t = o.fma(r47, r49, r48);
    // 0x11044: within 1e-5 of the start is 0; below that the triangle is behind.
    let t = L::and(t, L::or(L::gt(L::dup(NEG_EPS), t), L::gt(t, L::dup(EPS))));
    // 0x10E7C: the point on the plane, and the three edge tests.
    let add = [zero, zero, o.fm(L::dup(len), t)];
    let p = map3([0, 1, 2], |i| {
        let m = o.fs(zero, v0[i]);
        o.fa(m, add[i])
    });
    let e3 = map3([0, 1, 2], |i| o.fs(e2[i], e1[i]));
    let pe1 = map3([0, 1, 2], |i| o.fs(p[i], e1[i]));
    let edges = [cross(o, e1, p), cross(o, p, e2), cross(o, e3, pe1)];
    let out = edges
        .into_iter()
        .fold(L::or(passed, L::gt(zero, t)), |a, e| {
            let d = dot(o, e, n);
            L::or(a, L::gt(zero, d))
        });
    let out = L::w(out);
    Four {
        r12: [n[2], n[0], n[1]].map(L::w),
        t: L::w(t),
        takes: (0..m as usize)
            .filter(|&j| out[j] == 0)
            .fold(0, |b, j| b | 1 << j),
    }
}

/// The segment's state the loop keeps (the prologue's registers).
struct Ray {
    /// r3 and r4: the segment's ends.
    ends: [W; 2],
    /// r31: the segment's length in each lane the SPU computes, made at the first hit (its word
    /// 0 alone decides the tests; the others reach only a hit's distance).
    len: std::cell::OnceCell<W>,
    /// r5, r9, r11, r13: the matrix, the result block, the word kept with a hit, the table.
    matrix: u32,
    out: u32,
    tag: W,
    table: u32,
    /// r39: the word 3 the result's rows take.
    w3: W,
    sp: u32,
}

/// 0x10D40's length: `|r4 - r3|` from frsqest, fi and one Newton step, 0 where the squared
/// length is not above 0, in each lane as the SPU code computes it.
#[inline(always)]
fn length<L: Lanes>(o: &mut L, a: W, b: W) -> W {
    length_where(o, a, b).0
}

/// [`length`], and the squared lengths (a lane whose squared length is 0 is 0 whatever its
/// other ops gave).
#[inline(always)]
fn length_where<L: Lanes>(o: &mut L, a: W, b: W) -> (W, L::V) {
    let d = o.fs(L::v(b), L::v(a));
    let s = o.fm(d, d);
    let sw = L::w(s);
    let r15 = o.fa(s, L::v(shlqbyi(sw, 4)));
    let x = o.fa(r15, L::v(shlqbyi(sw, 8)));
    let y = L::rsqrt(x);
    let r9 = o.fm(y, y);
    let r5 = o.fm(y, L::dup(HALF));
    let r8 = o.fnms(x, r9, L::dup(ONE));
    let r6 = o.fma(r8, r5, y);
    let r2 = o.fm(r6, x);
    (L::w(L::flush(L::and(r2, L::gt(x, L::dup(0))))), x)
}

/// [`length`] for a ray: on one block when every lane but those whose squared length is 0
/// stays in range, else each op exact. A lane whose squared length is 0 (the ends' word 3,
/// mostly) runs frsqest of 0 and overflows, but comes out 0 either way; and a host 0 is
/// the SPU's, as a sum of squares with any op past the range is infinite or NaN on the host.
fn ray_length(f: Fpu, a: W, b: W) -> W {
    let fast = simd::truncates().then(|| {
        simd::wide!({
            let o = &mut Loose::new();
            let (len, x) = length_where(o, a, b);
            o.in_range_but(Loose::flat(x)).then_some(len)
        })
    });
    fast.flatten().unwrap_or_else(|| length(&mut { f }, a, b))
}

/// Word 0 of [`length`], from words 0 to 2 of the ends, one op at a time.
#[inline(always)]
pub(super) fn length0(f: Fpu, a: W, b: W) -> u32 {
    let s = map3([0, 1, 2], |k| {
        let d = f.fs(b[k], a[k]);
        f.fm(d, d)
    });
    let x = f.fa(f.fa(s[0], s[1]), s[2]);
    if float::fcgt(x, 0) == 0 {
        return 0;
    }
    f.fm(inv_sqrt(f, x), x)
}

/// A hit's float work (every lane): the distance r18, and the hit point r76 and the
/// normal through the matrix rows `m` before their word 3 is set (r46, r9).
type HitMath = (W, W, W);

fn hit_math<L: Lanes>(o: &mut L, len: W, v0: W, n: W, m: &[W; 4], sp: u32) -> HitMath {
    let (r51, r50) = dot_div(o, len, v0, n);
    let t = quotient(o, r51, r50);
    rest(o, len, v0, n, m, sp, t)
}

/// The distance's dividend (v0 dot n, r51) and divisor (the length times n's word 2, r50).
#[inline(always)]
fn dot_div<L: Lanes>(o: &mut L, len: W, v0: W, n: W) -> (L::V, L::V) {
    let v = L::v;
    let r55 = o.fm(v(v0), v(n));
    let r50 = o.fm(v(len), v(rotqbyi(n, 8)));
    let r55w = L::w(r55);
    let r53 = o.fa(r55, v(shlqbyi(r55w, 4)));
    (o.fa(r53, v(shlqbyi(r55w, 8))), r50)
}

/// `r51 / r50`: the reciprocal estimate and one Newton step.
#[inline(always)]
fn quotient<L: Lanes>(o: &mut L, r51: L::V, r50: L::V) -> W {
    let r49 = L::recip(r50);
    let r48 = o.fm(r51, r49);
    let r47 = o.fnms(r48, r50, r51);
    L::w(L::flush(o.fma(r47, r49, r48)))
}

/// [`hit_math`] from the distance `t` on.
#[inline(always)]
fn rest<L: Lanes>(o: &mut L, len: W, v0: W, n: W, m: &[W; 4], sp: u32, t: W) -> HitMath {
    let v = L::v;
    let (r20, v0v, m) = (rotqbyi(n, 8), v(v0), m.map(v));
    // 0x11044: a distance within 1e-5 of the start is a zero quadword.
    let r18 = if float::fcgt(NEG_EPS, t[0]) | float::fcgt(t[0], EPS) == 0 {
        [0; 4]
    } else {
        t
    };
    let r70 = L::w(o.fm(v(len), v(r18)));
    let r68 = shufb(r70, [0; 4], cwd(sp.wrapping_add(8)));
    let r69 = o.fs(L::dup(0), v0v);
    let r22 = o.fa(r69, v(r68));
    let r76 = L::w(o.fa(r22, v0v));
    let splat = |w: W, k: usize| L::dup(w[k]);
    let r55 = o.fma(m[0], splat(r76, 0), m[3]);
    let r52 = o.fma(m[1], splat(r76, 1), r55);
    let r46 = o.fma(m[2], splat(r76, 2), r52);
    let r43 = o.fm(m[0], splat(n, 0));
    let r18b = o.fma(m[1], splat(n, 1), r43);
    let r9 = o.fma(m[2], splat(r20, 0), r18b);
    (r18, L::w(L::flush(r46)), L::w(L::flush(r9)))
}

/// [`hit_math`] on [`Loose`] blocks, or None (then each op exact). The ray's length is 0 in
/// a lane whose ends match there (word 3, mostly), and that lane's reciprocal leaves the
/// range on every hit; so the distance's ops run on a block of their own that lets those
/// lanes through, and those lanes' distance is then worked out with the exact ops. Every
/// other op, and the distance's in the other lanes, must stay in range.
fn hit_fast(f: Fpu, len: W, v0: W, n: W, m: &[W; 4], sp: u32) -> Option<HitMath> {
    if !simd::truncates() {
        return None;
    }
    simd::wide!(hit_block(f, len, v0, n, m, sp))
}

/// [`hit_fast`] once the host truncates.
#[inline(always)]
fn hit_block(f: Fpu, len: W, v0: W, n: W, m: &[W; 4], sp: u32) -> Option<HitMath> {
    type L = Loose;
    let o = &mut Loose::new();
    let (r51, r50) = dot_div(o, len, v0, n);
    let zero = L::flat(r50);
    let d = &mut Loose::new();
    let mut t = quotient(d, r51, r50);
    if !d.in_range_but(zero) {
        return None;
    }
    let zw = L::w(zero);
    if zw != [0; 4] {
        // As the SPU leaves them: a zero is +0.
        let (r51, r50) = (L::w(L::flush(r51)), L::w(L::flush(r50)));
        t = selb(t, quotient(&mut { f }, r51, r50), zw);
    }
    let h = rest(o, len, v0, n, m, sp, t);
    o.in_range().then_some(h)
}

/// A hit at triangle `[v0, v1, v2]`: the SPU code's quadwords from 0x10E38 on (every lane),
/// and its stores from 0x10EE8 in its order; returns the new best (r18). The matrix can't
/// reach the result block (the caller's check), so its rows load once.
fn hit(ls: *mut u8, ray: &Ray, f: Fpu, tri: [W; 3], [rx, ry, rz]: [u32; 3]) -> W {
    let [v0, v1, _] = tri;
    let n: W = [ry, rz, rx, rx];
    let sp = ray.sp;
    let mat = ray.matrix;
    let m: [W; 4] = std::array::from_fn(|k| ld(ls, mat.wrapping_add(16 * k as u32)));
    let len = *ray
        .len
        .get_or_init(|| ray_length(f, ray.ends[0], ray.ends[1]));
    let (r18, r46, r9) =
        hit_fast(f, len, v0, n, &m, sp).unwrap_or_else(|| hit_math(&mut { f }, len, v0, n, &m, sp));
    let r24 = rotqbyi(v0, 12);
    let r15 = rotqbyi(v1, 12);
    let out = ray.out;
    let r5 = ray.table.wrapping_add(r24[0]);
    let r8 = ld(ls, out.wrapping_add(0x50));
    let r68 = r15.map(|w| w >> 27);
    let r66 = r5.wrapping_add(13);
    let r63 = cwd(sp);
    let r61 = ld(ls, out.wrapping_add(0x60));
    let r77 = shufb(r18, r8, cwd(sp.wrapping_add(4)));
    let r73 = shufb(ray.tag, r77, r63);
    let r69 = shufb(r24, r73, chd(sp.wrapping_add(12)));
    st(ls, out.wrapping_add(0x50), r69);
    let r65 = ld(ls, r5);
    let r67 = shufb(r68, r69, cbd(sp.wrapping_add(14)));
    let r4 = ld(ls, out);
    let r7 = ld(ls, out.wrapping_add(0x20));
    st(ls, out.wrapping_add(0x50), r67);
    let r64 = rotqbyi(r65, r66 & 15);
    let r78 = ld(ls, out.wrapping_add(0x40));
    let r41 = or(and(r4, XYZ), ray.w3);
    let r62 = r64.map(|w| w & 0xFF);
    let r60 = shufb(r62, r61, r63);
    st(ls, out.wrapping_add(0x60), r60);
    st(ls, out.wrapping_add(0x10), r46);
    st(ls, out.wrapping_add(0x20), and(r7, XYZ));
    st(ls, out.wrapping_add(0x40), and(r78, XYZ));
    st(ls, out, r41);
    st(ls, out.wrapping_add(0x10), or(and(r46, XYZ), ray.w3));
    st(ls, out.wrapping_add(0x30), and(r9, XYZ));
    r18
}

/// 0x10D30 whole, from the registers at its entry; false (nothing done) when the module's
/// shuffle isn't the game's or the result block could reach the triangle list.
pub fn rays(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    use perihelion_runtime::spu::ls::LS_SIZE;
    if ld(ls, YZXX_AT.wrapping_add(delta)) != YZXX {
        return false;
    }
    let n = r[14][0];
    let list = r[12][0];
    let lim = LS_SIZE as u64;
    let start = u64::from(list & 0x3_FFF0);
    let end = start + 48 * u64::from(n);
    let out = u64::from(r[9][0] & 0x3_FFF0);
    let mat = u64::from(r[5][0] & 0x3_FFF0);
    let apart = |a: u64, a_len: u64, b: u64, b_len: u64| a + a_len <= b || b + b_len <= a;
    if list & 15 != 0
        || r[1][0] & 0xC != 0
        || end > lim
        || out + 0x70 > lim
        || mat + 0x40 > lim
        || !apart(start, end - start, out, 0x70)
        || !apart(mat, 0x40, out, 0x70)
    {
        return false;
    }
    let f = Fpu::current();
    let ray = Ray {
        ends: [r[3], r[4]],
        len: std::cell::OnceCell::new(),
        matrix: r[5][0],
        out: r[9][0],
        tag: r[11],
        table: r[13][0],
        w3: ld(ls, W3_AT.wrapping_add(delta)),
        sp: r[1][0],
    };
    let faces_count = r[6][0] & 0x10_0000 != 0;
    let len0 = length0(f, r[3], r[4]);
    let mut best = r[8];
    let tri = |i: u32| -> [W; 3] {
        let a = list.wrapping_add(48 * i);
        [
            ld(ls, a),
            ld(ls, a.wrapping_add(16)),
            ld(ls, a.wrapping_add(32)),
        ]
    };
    let mut i = 0;
    while i < n {
        let (m, at) = ((n - i).min(4), list.wrapping_add(48 * i));
        let b = run!(f, |o| four(o, ls, at, m, len0, faces_count));
        let mut bits = b.takes;
        while bits != 0 {
            let j = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if float::fcgt(b.t[j], best[0]) == 0 {
                best = hit(ls, &ray, f, tri(i + j as u32), b.r12.map(|w| w[j]));
            }
        }
        i += m;
    }
    r[3] = best;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::lanes::SIGN;
    use crate::jobs::spu_ops::{Loose, Rng, in_spu_float_mode};

    /// The tests on one block give the exact ops' words whenever the block stays in range.
    #[test]
    fn the_block_is_the_exact_ops() {
        in_spu_float_mode(|| {
            let mut g = Rng(0x9E37_79B9);
            let mut ls = vec![0u8; perihelion_runtime::spu::ls::LS_SIZE];
            let f = Fpu::current();
            let (mut checked, mut taken) = (0, 0);
            for round in 0..4000 {
                for k in 0..12 {
                    let mut w = g.q(12.0);
                    w[3] = 3;
                    st(ls.as_mut_ptr(), 0x1000 + 16 * k, w);
                }
                let (len, m, faces_count) = (g.f(12.0) & !SIGN, round % 4 + 1, round % 2 == 0);
                let fast = &mut Loose::new();
                let got = four(fast, ls.as_mut_ptr(), 0x1000, m, len, faces_count);
                if !fast.in_range() {
                    continue;
                }
                let want = four(&mut { f }, ls.as_mut_ptr(), 0x1000, m, len, faces_count);
                assert_eq!((got.r12, got.t, got.takes), (want.r12, want.t, want.takes));
                checked += 1;
                taken += got.takes.count_ones();
            }
            assert!(checked > 1000 && taken > 200, "{checked} {taken}");
        });
    }

    /// A hit's math on the blocks, the zero-length lanes' distance worked out exact, is the
    /// exact ops' whenever it is taken; and it is taken for a ray whose word 3 matches.
    #[test]
    fn a_hit_on_the_blocks_is_the_exact_ops() {
        in_spu_float_mode(|| {
            let mut g = Rng(0x2F6B_0A11);
            let f = Fpu::current();
            let (mut taken, mut zero3) = (0, 0);
            for k in 0..40_000 {
                let mut ends = [g.q(12.0), g.q(12.0)];
                match k % 4 {
                    0 => ends[1][3] = ends[0][3],
                    1 => (ends[0][3], ends[1][3]) = (0x7FB1_16D2, 0x7FB1_16D2),
                    2 => ends[1] = ends[0],
                    _ => {}
                }
                let len = length(&mut { f }, ends[0], ends[1]);
                let mut v0 = g.q(12.0);
                v0[3] = g.next();
                let n = g.q(1.0);
                let m: [W; 4] = std::array::from_fn(|_| g.q(4.0));
                let sp = 0x3F00 + 16 * (g.next() % 4);
                let want = hit_math(&mut { f }, len, v0, n, &m, sp);
                if let Some(got) = hit_fast(f, len, v0, n, &m, sp) {
                    assert_eq!(got, want, "{k}");
                    taken += 1;
                    zero3 += u32::from(len[3] == 0);
                }
            }
            assert!(taken > 12_000 && zero3 > 6_000, "{taken} {zero3}");
        });
    }

    /// A ray's length on one block, its zero-length lanes' overflow let through, is the
    /// exact ops' in every lane.
    #[test]
    fn a_ray_length_is_the_exact_ops() {
        in_spu_float_mode(|| {
            let mut g = Rng(0x51ED_270B);
            let exact = Fpu::exact();
            for k in 0..20_000 {
                let m = [0.001, 1.0, 40.0, 1e18][k % 4];
                let (mut a, mut b) = (g.q(m), g.q(m));
                match k % 5 {
                    0 => b[3] = a[3],
                    1 => b = a,
                    2 => (a[3], b[3]) = (0x3F80_0000, 0x3F80_0000),
                    // Word 3 an SPU number the host reads as NaN, the other lanes not 0.
                    3 => (a[3], b[3]) = (0x7FB1_16D2, 0x7FB1_16D2),
                    _ => {}
                }
                let want = length(&mut { exact }, a, b);
                assert_eq!(ray_length(Fpu::current(), a, b), want, "{a:08X?} {b:08X?}");
            }
        });
    }
}
