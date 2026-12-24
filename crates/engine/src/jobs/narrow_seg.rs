//! Narrow-phase collision: the closest points of two segments (the narrow job's overlay module
//! sub_DBF400_10D00, function 0x10F70 and its tail 0x11000), in Rust.
//!
//! The function takes two segments as a start and a direction each (r3, r5: `d1` and `d2`;
//! r4: the vector from the first start to the second, `r`), finds the parameters of their
//! closest points (clamped to 0..1 twice, as the game does), and when those points are nearer
//! than the distance kept in word 2 of the result block at r6 + 0x50, writes the two points'
//! offsets to r6 + 0 and r6 + 0x10 and the new distance to that word. A capsule test calls it
//! three times per pair (sub 0x11450), and about a quarter of an np-cmd replay was this
//! function and the float fix-ups its unused lanes cause: the SPU code computes four lanes of
//! every dot product and reciprocal, and the lanes it never reads overflow the host's float
//! range, so the lifted code takes its slow exact path on most calls.
//!
//! This kernel computes only the lanes the function's result depends on, with the same SPU
//! float ops on each ([`Fpu`]: the host's op when it agrees with the SPU, the exact integer form
//! otherwise), in the same order, so the stored words are the lifted code's bit for bit. It is
//! a leaf compiled to the SPU ABI: its only caller reloads r3 to r6 before each call and reads
//! none of the volatile registers after it, and it touches no callee-saved register, so the
//! kernel leaves every register alone (as `tie_box` and the mesh leaves do; the replay compares
//! r0, r1, r3, r80 to r127, local store and every PUT at the end of each narrow command).

use super::lanes::{
    EPS, HALF, Lanes, ONE, SIGN, YZXX, corners, cross, dot, ld, map3, map4, run, st,
};
use super::spu_ops::{Regs, W, zip};
use perihelion_runtime::spu::float::{self, Fpu};

/// Where 0x10F70 reads that shuffle, in the module's own frame.
const YZXX_AT: u32 = 0x11530;

/// selb(x, 1, fcgt(x, 1)) then selb(y, 0, fcgt(0, y)), lane by lane, for a block's result.
#[inline(always)]
fn clamp01<L: Lanes>(x: L::V) -> L::V {
    let (zero, one) = (L::dup(0), L::dup(ONE));
    let y = L::sel(L::gt(x, one), one, x);
    L::sel(L::gt(zero, y), zero, y)
}

/// The result of one call: the two points (r6 + 0, r6 + 0x10) and their distance.
type Out = (W, W, u32);

/// 0x10F70 and 0x11000's float work for four calls that share the first segment `a4`, one
/// per lane (the second segment's start and direction): the same ops in each lane in the
/// same order. The lanes the SPU code skips a reciprocal in get a harmless estimate, so they
/// can't send a block to its rerun.
#[inline(always)]
fn calls<L: Lanes>(o: &mut L, a4: W, calls: [(W, W); 4]) -> [Out; 4] {
    let [ax, ay, az, aw] = a4.map(L::dup);
    let a = [ax, ay, az];
    let [bx, by, bz, bw] = L::tr(calls.map(|c| L::v(c.0)));
    let [cx, cy, cz, cw] = L::tr(calls.map(|c| L::v(c.1)));
    let (b, c, zero, one) = ([bx, by, bz], [cx, cy, cz], L::dup(0), L::dup(ONE));
    // 0x10F70
    let r19 = map3(b, |x| o.fs(zero, x));
    let r3 = cross(o, c, a);
    let r5 = cross(o, r3, r19);
    let len = dot(o, r3, r3);
    let big = L::gt(len, L::dup(EPS));
    let est = L::sel(big, L::recip(len), one);
    let y = o.fm(one, est);
    let e = o.fnms(y, len, one);
    let inv = L::and(o.fma(e, est, y), big);
    // 0x11000
    let (r31, r4, r64) = (dot(o, a, r5), dot(o, c, r5), dot(o, c, c));
    let r72 = o.fm(az, az);
    // A zero second direction (a degenerate triangle's edge) makes r64 0, whose reciprocal
    // the SPU gives past the host's float range; r63 is then 0 too, and every op r62 meets
    // gives 0 with any finite value, so a block takes 1 there (and leaves a lane whose r63
    // isn't 0 to the exact ops).
    let flat = L::flat(r64);
    let (r70, r62) = (L::recip(r72), L::sel(flat, one, L::recip(r64)));
    let p = clamp01::<L>(o.fm(inv, r31));
    let t = clamp01::<L>(o.fm(inv, r4));
    let p8 = map3([0, 1, 2], |i| {
        let r13 = o.fs(zero, r19[i]);
        o.fma(c[i], p, r13)
    });
    let p9 = map3([0, 1, 2], |i| o.fma(a[i], t, r19[i]));
    let (r71, r63) = (dot(o, p8, a), dot(o, p9, c));
    o.need_zero(flat, r63);
    let r69 = o.fm(r71, r70);
    let r61 = o.fm(r63, r62);
    let r58 = o.fnms(r69, r72, r71);
    let r58 = o.fma(r58, r70, r69);
    let r55 = o.fnms(r61, r64, r63);
    let r55 = o.fma(r55, r62, r61);
    let (u, w) = (clamp01::<L>(r58), clamp01::<L>(r55));
    let q1 = map4([ax, ay, az, aw], |x| o.fm(x, u));
    let q2 = map4([(cx, bx), (cy, by), (cz, bz), (cw, bw)], |(c, b)| {
        o.fma(c, w, b)
    });
    let d = map3([0, 1, 2], |i| o.fs(q2[i], q1[i]));
    let r32 = dot(o, d, d);
    let pos = L::gt(r32, zero);
    let est = L::sel(pos, L::rsqrt(r32), one);
    let e2 = o.fm(est, est);
    let eh = o.fm(est, L::dup(HALF));
    let e = o.fnms(r32, e2, one);
    let rs = o.fma(e, eh, est);
    let dist = L::w(L::and(L::flush(o.fm(rs, r32)), pos));
    let (q1, q2) = (q1.map(|x| L::w(L::flush(x))), q2.map(|x| L::w(L::flush(x))));
    std::array::from_fn(|i| (q1.map(|x| x[i]), q2.map(|x| x[i]), dist[i]))
}

/// [`calls`] on the exact ops, out of line: the one copy [`one`] and [`capsule_body`]
/// share (each had its own out-of-line closure). The batch's capsule ends and [`classify`]
/// keep theirs inlined: sharing those too measured about 0.8% slower on np-cmd.
#[cold]
#[inline(never)]
fn calls_exact(mut f: Fpu, a4: W, c: [(W, W); 4]) -> [Out; 4] {
    calls(&mut f, a4, c)
}

/// One call's float work.
fn one(a: W, b: W, c: W) -> Out {
    let f = Fpu::current();
    let c = [(b, c); 4];
    run!(f, |o| calls(o, a, c), else calls_exact(f, a, c))[0]
}

/// The word cwd(r1, 8) names in a quadword.
const fn cwd8(r1: u32) -> usize {
    ((r1.wrapping_add(8) >> 2) & 3) as usize
}

/// 0x11000's end: when the points are nearer than word 2 of the block at `out` + 0x50, they
/// go to `out` and `out` + 0x10 and the distance to the word cwd(r1, 8) names.
fn apply(ls: *mut u8, out: u32, r1: u32, (q1, q2, dist): Out) {
    let mut kept = ld(ls, out.wrapping_add(0x50));
    if float::fcgt(kept[2], dist) == 0 {
        return;
    }
    st(ls, out, q1);
    st(ls, out.wrapping_add(0x10), q2);
    kept[cwd8(r1)] = dist;
    st(ls, out.wrapping_add(0x50), kept);
}

/// The lifted function 0x10F70 with its tail 0x11000, as the module runs it at the frame
/// `delta` (ls_delta plus reloc_delta). Declines (false) when the shuffle it reads is not the
/// module's, which would mean another module at that address.
pub fn closest(ls: *mut u8, r: &Regs, delta: u32) -> bool {
    if ld(ls, YZXX_AT.wrapping_add(delta)) != YZXX {
        return false;
    }
    apply(ls, r[6][0], r[1][0], one(r[3], r[4], r[5]));
    true
}

/// The capsule test's end, the module's 0x11450 through the return in 0x11418: the kept
/// distance at r81 + 0x50 reset to 3e30, the closest points of three segment pairs (0x10F70
/// with r80 against r10, r83 and r85; the second segment's start r84, r84, r86), whether the
/// two points ended up within 1e-5 on x, y and z (then r82 goes to r81 + 0x30), and the
/// epilogue: r3 = 1, r0 and the callee-saved registers from the frame, r1 + 160. The three
/// calls' float work is independent (only their stores are ordered), so on NEON it runs once
/// with a call in each lane ([`neon::three`]); their stores are then made in order.
pub fn capsule(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    if ld(ls, YZXX_AT.wrapping_add(delta)) != YZXX {
        return false;
    }
    capsule_body(ls, r);
    true
}

/// [`capsule`] once its constant is known.
fn capsule_body(ls: *mut u8, r: &mut Regs) {
    let a = super::spu_ops::shufb(r[12], [0; 4], r[18]);
    let calls = [(r[84], r[10]), (r[84], r[83]), (r[86], r[85])];
    let [c0, c1, c2] = calls;
    let f = Fpu::current();
    let c = [c0, c1, c2, c0];
    let [o0, o1, o2, _] = run!(f, |o| self::calls(o, a, c), else calls_exact(f, a, c));
    let outs = [o0, o1, o2];
    capsule_end(ls, r[81][0], r[1][0], r[82], outs);
    ret(ls, r, super::spu_ops::fill(1));
}

/// The capsule end's stores, from its three calls' results: the kept distance reset, each
/// call's points and distance when nearer, the points' difference to `out` + 0x30, and `n`
/// there instead when they are within 1e-5 on x, y and z.
fn capsule_end(ls: *mut u8, out: u32, sp: u32, n: W, outs: [Out; 3]) {
    let mut kept = ld(ls, out.wrapping_add(0x50));
    kept[cwd8(sp)] = 0x7149_F2C9;
    st(ls, out.wrapping_add(0x50), kept);
    for o in outs {
        apply(ls, out, sp, o);
    }
    let f = Fpu::current();
    let (p1, p2) = (ld(ls, out), ld(ls, out.wrapping_add(0x10)));
    let d: W = std::array::from_fn(|i| f.fs(p1[i], p2[i]));
    st(ls, out.wrapping_add(0x30), d);
    let mag = |x: u32| x & 0x7FFF_FFFF & u32::from(!float::is_zero(x)).wrapping_neg();
    if d[..3].iter().all(|&x| mag(EPS) > mag(x)) {
        st(ls, out.wrapping_add(0x30), n);
    }
}

/// 0x11418, the capsule test's epilogue: r3 = `r3`, r0 and the callee-saved registers from
/// the frame at r1, r1 + 160.
fn ret(ls: *mut u8, r: &mut Regs, r3: W) {
    r[3] = r3;
    r[0] = ld(ls, r[1][0].wrapping_add(0xB0));
    r[1] = r[1].map(|w| w.wrapping_add(160));
    let top = r[1][0];
    for (k, reg) in SAVED.into_iter().enumerate() {
        r[reg] = ld(ls, top.wrapping_sub(0x10 * (k as u32 + 1)));
    }
}

/// The callee-saved registers the capsule test keeps, from r1 - 0x10 down.
const SAVED: [usize; 8] = [80, 81, 82, 83, 84, 85, 86, 126];

/// 0x11190's bound on the normal's z and on its squared length (about 1e-8).
const TINY: u32 = 0x322B_CC77;
/// The plane distance under which a one-sided test (r7 = 0) misses (about -1e-5).
const BEHIND: u32 = 0xB727_C5AC;

/// Words 0 to 2 with word 3 zero, for values whose word 3 no stored word depends on: the
/// ops are lane by lane, so it changes no other word, and keeps the triangle's flag words
/// (word 3 of its corners) out of the four-lane fast path.
const fn xyz(w: W) -> W {
    [w[0], w[1], w[2], 0]
}

/// fa(fa(w0, w1), w2): what the shlqbyi-and-fa pairs leave in the preferred slot.
fn sum3(f: Fpu, w: W) -> u32 {
    f.fa(f.fa(w[0], w[1]), w[2])
}

/// The capsule-against-triangle test, the module's 0x11190 through its return (0x11260,
/// 0x112E0, 0x113A0, 0x114F8, the capsule end 0x11450 as [`capsule`], the epilogue 0x11418).
///
/// The triangle is r3, r4, r5 (`a`, `b`, `c`), r6 word 0 the capsule's length, r7 word 0
/// whether a hit from behind counts, r8 the result block. The test takes the triangle's
/// normal `n` = (c - a) x (b - a) (as the SPU's shuffles order it), the capsule's distance
/// along it to the plane (clamped to 0..length; 0 when n has no z), and the point where that
/// line meets the plane. When it lies inside all three edges, the point (0x113A0, or 0x114F8
/// when the distance is strictly inside the length) goes to the block; otherwise the
/// capsule end runs. With r7 = 0 a plane behind the capsule returns 0 at once; every other
/// way returns 1.
///
/// Each float op is the SPU's on the same words in the same order, so every stored word is
/// the lifted code's: the test's vector math runs on one [`float::neon::Block`] (word 3
/// zeroed where no stored word needs it, see [`xyz`]) and again on [`Fpu`]'s exact-checked
/// ops when a result left the block's range; the scalars and the stored quadwords are
/// [`Fpu`]'s. The frame's saved registers are written as the lifted prologue writes them.
pub fn triangle(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    if ld(ls, YZXX_AT.wrapping_add(delta)) != YZXX {
        return false;
    }
    triangle_body(ls, r);
    true
}

/// [`triangle`] once its constant is known.
fn triangle_body(ls: *mut u8, r: &mut Regs) {
    let f = Fpu::current();
    prologue(ls, r);
    let class = run!(f, |o| classify_one(o, r));
    finish(ls, r, f, class, None);
}

/// 0x11190's saves of the callee-saved registers, r0 and r1, in its order.
fn prologue(ls: *mut u8, r: &Regs) {
    let sp = r[1][0];
    for (off, reg) in [
        (-0x40, 83),
        (-0x30, 82),
        (-0x50, 84),
        (-0x20, 81),
        (-0x70, 86),
        (0x10, 0),
        (-0x10, 80),
        (-0x60, 85),
        (-0x80, 126),
        (-0xA0, 1),
    ] {
        st(ls, sp.wrapping_add_signed(off), r[reg]);
    }
}

/// The triangle test from its outcome on: the hit's stores (0x113A0, 0x114F8) or the capsule
/// end (0x11450; from `outs` when its three calls already ran), and the return (0x11418).
/// `r` is the register file at 0x11190's entry, after [`prologue`].
fn finish(ls: *mut u8, r: &mut Regs, f: Fpu, class: Class, outs: Option<[Out; 3]>) {
    let Class { n, d, at } = class;
    let (a, b, c, len, flag, out) = (r[3], r[4], r[5], r[6][0], r[7], r[8][0]);
    let nsp = r[1].map(|w| w.wrapping_sub(160));
    let k = cwd8(nsp[0]);
    match at {
        At::Behind => {
            r[1] = nsp;
            ret(ls, r, flag);
        }
        At::Outside => {
            if let Some(outs) = outs {
                capsule_end(ls, out, nsp[0], n, outs);
                r[1] = nsp;
                ret(ls, r, super::spu_ops::fill(1));
                return;
            }
            // 0x11450, as 0x1144C and 0x112E0 leave the registers it reads.
            let (e1, e2) = (f.fs4(b, a), f.fs4(c, a));
            r[10] = e1;
            r[12] = r[6];
            r[18] = super::spu_ops::cwd(nsp[0].wrapping_add(8));
            r[81] = r[8];
            r[82] = n;
            r[83] = e2;
            r[84] = a;
            r[85] = f.fs4(e2, e1);
            r[86] = b;
            r[1] = nsp;
            capsule_body(ls, r);
        }
        At::Inside(t) => {
            let base = f.fa4(f.fs4([0; 4], a), {
                let mut w = [0; 4];
                w[k] = d;
                w
            });
            let mut kept = ld(ls, out.wrapping_add(0x50));
            st(ls, out.wrapping_add(0x30), n);
            if float::fcgt(d, 0) != 0 && float::fcgt(len, d) != 0 {
                // 0x114F8
                let q = f.fa4(a, base);
                st(ls, out.wrapping_add(0x10), q);
                st(ls, out, q);
                kept[k] = 0;
            } else {
                // 0x113A0
                let p = f.fma4(n, [t ^ SIGN; 4], base);
                let r28 = f.fs4(xyz(p), xyz(base));
                st(ls, out, f.fa4(a, base));
                st(ls, out.wrapping_add(0x10), f.fa4(a, p));
                let l2 = sum3(f, f.fm4(r28, r28));
                let est = float::fi(l2, float::frsqest(l2));
                let (e2, eh) = (f.fm(est, est), f.fm(est, HALF));
                let rs = f.fma(f.fnms(l2, e2, ONE), eh, est);
                kept[k] = if float::fcgt(l2, 0) != 0 {
                    f.fm(rs, l2)
                } else {
                    0
                };
            }
            st(ls, out.wrapping_add(0x50), kept);
            r[1] = nsp;
            ret(ls, r, super::spu_ops::fill(1));
        }
    }
}

/// The capsule-against-triangles loop, the module's entry 0x10D30 through its return
/// (0x10D40, the loop 0x10DC0 and 0x10E30, the best-hit update 0x10E80, the epilogue
/// 0x10E34), with each test [`triangle`] called as the loop calls 0x11190.
///
/// It walks r15 triangles of 48 bytes from r13 (three corners; word 3 of the first is the
/// triangle's index into the byte table at r14, word 3 of the second holds its kind in the
/// top five bits), tests each against the capsule (r7 its length, r8's 0x100000 bit whether
/// hits from behind count), and when a hit's distance (word 2 of the block the test fills)
/// is no more than the best so far (from word 2 of r10 + 0x50, plus r5), keeps it at r10:
/// the hit's points and normal through the matrix at r6, its distance less r5, the
/// triangle's index, kind and table byte. It works on the lifted code's register file and
/// leaves what a caller can read as the lifted code does: every store, r3 and the saved
/// registers (r80 up). Scratch registers may differ (the tests are not transliterations).
pub fn triangles(ls: *mut u8, r: &mut Regs, delta: u32) -> bool {
    triangles_with(ls, r, delta, true)
}

/// [`triangles`], four at a time (`batched`) when it can or one at a time.
fn triangles_with(ls: *mut u8, r: &mut Regs, delta: u32, batched: bool) -> bool {
    use super::spu_ops::rotqbyi;
    // The tests take the constant as read here: decline when the frames (this one, the
    // test's and the capsule's below it) or the result block could reach it.
    let yz = u64::from(YZXX_AT.wrapping_add(delta) & 0x3_FFF0);
    let near = |lo: u32, n: u64| {
        let lo = u64::from(lo & 0x3_FFF0);
        lo < yz + 16 && yz < lo + n
    };
    if ld(ls, YZXX_AT.wrapping_add(delta)) != YZXX
        || near(r[1][0].wrapping_sub(0x400), 0x440)
        || near(r[10][0], 0x80)
    {
        return false;
    }
    let f = Fpu::current();
    let splat = |x: u32| [x; 4];
    let sp = |r: &Regs, off: i32| r[1][0].wrapping_add_signed(off);
    // 0x10D30, 0x10D40: the frame.
    r[3] = splat(0x0010_0000);
    r[2] = ld(ls, r[10][0].wrapping_add(0x50));
    st(ls, sp(r, -0x40), r[83]);
    r[83] = r[6];
    st(ls, sp(r, -0x50), r[84]);
    r[84] = r[10];
    st(ls, sp(r, -0x90), r[88]);
    r[88] = r[15];
    st(ls, sp(r, -0xA0), r[89]);
    r[89] = r[7];
    st(ls, sp(r, -0xB0), r[90]);
    r[90] = zip(r[8], r[3], |x, y| x & y);
    r[4] = rotqbyi(r[2], 8);
    st(ls, sp(r, -0xC0), r[91]);
    r[91] = r[14];
    st(ls, sp(r, -0xD0), r[92]);
    r[92] = r[5];
    st(ls, sp(r, -0xE0), r[93]);
    r[93] = r[12];
    for (off, reg) in [
        (0x10, 0),
        (-0x10, 80),
        (-0x20, 81),
        (-0x30, 82),
        (-0x60, 85),
        (-0x70, 86),
        (-0x80, 87),
        (-0x170, 1),
    ] {
        st(ls, sp(r, off), r[reg]);
    }
    r[1] = r[1].map(|w| w.wrapping_sub(368));
    if r[15][0] != 0 {
        r[87] = f.fa4(r[4], r[5]);
        r[82] = r[13];
        r[85] = [0; 4];
        r[86] = splat(0x10203);
        if !(batched && batch::run(ls, r, delta, f)) {
            loop {
                enter(ls, r, delta);
                triangle_body(ls, r);
                after(ls, r, f);
                if r[16][0] != 0 {
                    break;
                }
            }
        }
    }
    // 0x10E34
    r[0] = ld(ls, sp(r, 0x180));
    r[1] = r[1].map(|w| w.wrapping_add(368));
    for (k, reg) in (80..=93).enumerate() {
        r[reg] = ld(ls, sp(r, -0x10 * (k as i32 + 1)));
    }
    true
}

/// 0x10DC0 up to the call: the next triangle's corners and the test's arguments.
fn enter(ls: *mut u8, r: &mut Regs, delta: u32) {
    r[6] = r[89];
    r[7] = r[90];
    r[80] = ld(ls, r[82][0]);
    r[8] = r[1].map(|w| w.wrapping_add(32));
    r[81] = ld(ls, r[82][0].wrapping_add(0x10));
    r[85] = r[85].map(|w| w.wrapping_add(1));
    r[5] = ld(ls, r[82][0].wrapping_add(0x20));
    r[82] = r[82].map(|w| w.wrapping_add(48));
    r[3] = r[80];
    r[4] = r[81];
    r[0] = [0x10DF0u32.wrapping_add(delta) & 0x3FFFF, 0, 0, 0];
}

/// 0x10DC0 after the call: whether the loop is done (r16), and for a hit no farther than
/// the best, 0x10E80.
fn after(ls: *mut u8, r: &mut Regs, f: Fpu) {
    use super::spu_ops::{cbd, chd, cwd, rotqbyi};
    r[16] = super::spu_ops::ceq(r[88], r[85]);
    if r[3][0] != 0 {
        r[9] = ld(ls, r[1][0].wrapping_add(0x70));
        r[15] = rotqbyi(r[80], 12);
        r[7] = rotqbyi(r[81], 12);
        r[21] = cwd(r[1][0]);
        r[10] = chd(r[1][0].wrapping_add(12));
        r[6] = zip(r[91], r[15], u32::wrapping_add);
        r[19] = cbd(r[1][0].wrapping_add(14));
        r[17] = r[7].map(|w| w >> 27);
        r[8] = rotqbyi(r[9], 8);
        r[18] = r[6].map(|w| w.wrapping_add(13));
        r[20] = cwd(r[1][0].wrapping_add(8));
        r[5] = super::spu_ops::fcgt(r[8], r[87]);
        if r[5][0] == 0 {
            best(ls, r, f);
        }
    }
}

/// 0x10E80: a hit no farther than the best so far becomes the best, at r84.
fn best(ls: *mut u8, r: &mut Regs, f: Fpu) {
    use super::spu_ops::{rotqbyi, shufb};
    let sp = |r: &Regs, off: u32| r[1][0].wrapping_add(off);
    let at = |r: &Regs, reg: usize, off: u32| r[reg][0].wrapping_add(off);
    r[50] = f.fs4(r[8], r[92]);
    r[61] = ld(ls, at(r, 84, 0x50));
    r[87] = r[8];
    r[59] = ld(ls, sp(r, 0x50));
    r[53] = ld(ls, sp(r, 0x20));
    r[43] = ld(ls, sp(r, 0x30));
    r[44] = ld(ls, at(r, 84, 0x60));
    r[58] = shufb(r[93], r[61], r[21]);
    r[39] = shufb(r[59], r[59], r[86]);
    r[57] = rotqbyi(r[59], 4);
    r[56] = rotqbyi(r[59], 8);
    r[55] = shufb(r[15], r[58], r[10]);
    r[30] = shufb(r[53], r[53], r[86]);
    r[37] = shufb(r[57], r[57], r[86]);
    r[34] = shufb(r[56], r[56], r[86]);
    st(ls, at(r, 84, 0x50), r[55]);
    r[49] = ld(ls, r[91][0].wrapping_add(r[15][0]));
    r[51] = shufb(r[17], r[55], r[19]);
    r[54] = rotqbyi(r[53], 4);
    r[47] = rotqbyi(r[53], 8);
    r[14] = shufb(r[43], r[43], r[86]);
    r[46] = shufb(r[50], r[51], r[20]);
    r[48] = rotqbyi(r[49], r[18][0]);
    r[27] = shufb(r[54], r[54], r[86]);
    r[24] = shufb(r[47], r[47], r[86]);
    st(ls, at(r, 84, 0x50), r[46]);
    r[45] = r[48].map(|w| w & 255);
    r[42] = rotqbyi(r[43], 4);
    r[40] = rotqbyi(r[43], 8);
    r[41] = shufb(r[45], r[44], r[21]);
    r[18] = shufb(r[42], r[42], r[86]);
    r[15] = shufb(r[40], r[40], r[86]);
    st(ls, at(r, 84, 0x60), r[41]);
    let m = |r: &Regs, k: u32| ld(ls, at(r, 83, 0x10 * k));
    r[38] = m(r, 0);
    r[35] = m(r, 1);
    r[32] = m(r, 2);
    r[36] = f.fm4(r[38], r[39]);
    r[33] = f.fma4(r[35], r[37], r[36]);
    r[31] = f.fma4(r[32], r[34], r[33]);
    st(ls, at(r, 84, 0x30), r[31]);
    r[28] = m(r, 0);
    r[29] = m(r, 3);
    r[25] = m(r, 1);
    r[22] = m(r, 2);
    r[26] = f.fma4(r[28], r[30], r[29]);
    r[23] = f.fma4(r[25], r[27], r[26]);
    r[21] = f.fma4(r[22], r[24], r[23]);
    st(ls, at(r, 84, 0), r[21]);
    r[19] = m(r, 0);
    r[20] = m(r, 3);
    r[13] = m(r, 1);
    r[11] = m(r, 2);
    r[17] = f.fma4(r[19], r[14], r[20]);
    r[12] = f.fma4(r[13], r[18], r[17]);
    r[10] = f.fma4(r[11], r[15], r[12]);
    st(ls, at(r, 84, 0x10), r[10]);
}

/// Where the line along the normal meets the triangle.
#[derive(Clone, Copy, Debug)]
enum At {
    /// Behind the capsule, with misses from behind asked for: the test returns 0.
    Behind,
    /// Outside an edge, or the normal is too short: the capsule end runs.
    Outside,
    /// Inside, at this distance along the normal (0x11260's r4).
    Inside(u32),
}

/// The test's outcome: the normal, the clamped plane distance and where the line meets the
/// triangle.
#[derive(Clone, Copy)]
struct Class {
    n: W,
    d: u32,
    at: At,
}

/// 0x11190 to 0x112E0's branches for four triangles, one per lane (corners `[a, b, c]`),
/// given the capsule's length, whether a plane behind it misses, and the word cwd(r1, 8)
/// names. Lanes the SPU code skips a step in get harmless inputs for it.
#[inline(always)]
fn classify<L: Lanes>(
    o: &mut L,
    [a, b, c]: [[L::V; 3]; 3],
    len: u32,
    k: usize,
    behind_misses: bool,
) -> [Class; 4] {
    let (zero, one) = (L::dup(0), L::dup(ONE));
    let e1 = map3([0, 1, 2], |i| o.fs(b[i], a[i]));
    let e2 = map3([0, 1, 2], |i| o.fs(c[i], a[i]));
    // 0x11190: the normal and the distance to the plane along z.
    let n = cross(o, e1, e2);
    let nz = n[2];
    let big = L::or(L::gt(nz, L::dup(TINY)), L::gt(L::dup(TINY ^ SIGN), nz));
    let dot1 = L::and(dot(o, a, n), big);
    let nz1 = L::sel(big, nz, one);
    let est = L::sel(big, L::recip(nz1), one);
    let r27 = o.fm(dot1, est);
    let r26 = o.fnms(r27, nz1, dot1);
    let r23 = o.fma(r26, est, r27);
    let r22 = L::flush(L::sel(L::gt(zero, r23), zero, r23));
    // The length is r6's word as the caller left it (the SPU's order, kept as it is).
    let lenv = L::dup(len);
    let d = L::and(L::sel(L::gt_spu(lenv, r22), r22, lenv), big);
    // 0x11260: the capsule's point at that distance, and where along n it meets the plane.
    let nn = dot(o, n, n);
    let base = map3([0, 1, 2], |i| {
        let neg = o.fs(zero, a[i]);
        o.fa(neg, if i == k { d } else { zero })
    });
    let ok = L::gt(nn, L::dup(TINY));
    let s = L::and(dot(o, base, n), ok);
    let nn1 = L::sel(ok, nn, one);
    let est = L::sel(ok, L::recip(nn1), one);
    let r40 = o.fm(s, est);
    let r39 = o.fnms(r40, nn1, s);
    let t = o.fma(r39, est, r40);
    let behind = if behind_misses {
        L::and(L::gt(L::dup(BEHIND), t), ok)
    } else {
        zero
    };
    // 0x112E0: the meeting point, and which side of each edge it is on.
    let nt = L::xor(t, L::dup(SIGN));
    let p = map3([0, 1, 2], |i| o.fma(n[i], nt, base[i]));
    let e3 = map3([0, 1, 2], |i| o.fs(e2[i], e1[i]));
    let r72 = map3([0, 1, 2], |i| o.fs(p[i], e1[i]));
    let edges = [cross(o, e1, p), cross(o, p, e2), cross(o, e3, r72)];
    let inside = edges.into_iter().fold(L::dup(!0), |m, e| {
        let s = dot(o, e, n);
        L::and(m, L::gt(s, zero))
    });
    let (n, d, t) = (n.map(|x| L::w(L::flush(x))), L::w(d), L::w(L::flush(t)));
    let (ok, behind, inside) = (L::w(ok), L::w(behind), L::w(inside));
    std::array::from_fn(|j| Class {
        n: [n[0][j], n[1][j], n[2][j], n[2][j]],
        d: d[j],
        at: if ok[j] == 0 {
            At::Outside
        } else if behind[j] != 0 {
            At::Behind
        } else if inside[j] != 0 {
            At::Inside(t[j])
        } else {
            At::Outside
        },
    })
}

/// [`classify`] for the triangle at 0x11190's entry registers, in every lane.
#[inline(always)]
fn classify_one<L: Lanes>(o: &mut L, r: &Regs) -> Class {
    let tri = [3, 4, 5].map(|c| map3([0, 1, 2], |i| L::dup(r[c][i])));
    classify(
        o,
        tri,
        r[6][0],
        cwd8(r[1][0].wrapping_sub(160)),
        r[7][0] == 0,
    )[0]
}

/// The capsule-against-triangles loop four triangles at a time: the tests' float work with a
/// triangle in each lane, and the capsule ends' calls four to a block, then each triangle's
/// stores, return and best-hit update in order, as [`triangles`] makes them one at a time.
mod batch {
    use super::super::spu_ops::apart;
    use super::{
        At, Class, Out, Regs, W, YZXX_AT, after, classify, corners, cwd8, enter, finish, ld,
        prologue, run,
    };
    use perihelion_runtime::spu::float::{self, Fpu};
    use perihelion_runtime::spu::ls::LS_SIZE;

    /// The loop's triangles (from r82, r88 of them; the frame set up), four at a time. False,
    /// with nothing done, when the batches can't stand for the loop: the loop's stores (its frames, the result block at r84) could reach the
    /// triangles or the module's shuffle constant, which the batches read ahead.
    pub(super) fn run(ls: *mut u8, r: &mut Regs, delta: u32, f: Fpu) -> bool {
        let lim = u64::from(LS_SIZE as u32);
        let span = |a: u32, len: u32| {
            let s = u64::from(a & !15);
            (s + u64::from(len) <= lim).then_some((s as u32, (s + u64::from(len)) as u32))
        };
        let (n, sp) = (r[88][0], r[1][0]);
        let Some(tris) = (u64::from(n) * 48 <= lim)
            .then(|| span(r[82][0], n * 48))
            .flatten()
        else {
            return false;
        };
        let (Some(stack), Some(res), Some(yz)) = (
            sp.checked_sub(0xA0).and_then(|lo| span(lo, 0x120)),
            span(r[84][0], 0x70),
            span(YZXX_AT.wrapping_add(delta), 16),
        ) else {
            return false;
        };
        if ![stack, res].iter().all(|&s| apart(tris, s) && apart(yz, s)) {
            return false;
        }
        let (len, behind_misses) = (r[89][0], r[90][0] == 0);
        let k = cwd8(sp.wrapping_sub(160));
        let mut axis = [0; 4];
        axis[k] = len;
        let mut i = 0;
        while i < n {
            let m = (n - i).min(4) as usize;
            let tp = r[82][0];
            let classes = run!(f, |o| classify(
                o,
                corners(o, ls, tp, m as u32),
                len,
                k,
                behind_misses
            ));
            // A triangle whose line misses (its capsule end runs) but whose box is
            // certainly farther than the best hit so far can't become the best: its
            // stores all go to the result block a later triangle in the batch rewrites, so
            // its float work is left out (see [`far`]).
            let best = r[87][0];
            let mut skip = [false; 4];
            if k == 2 {
                for (j, s) in skip.iter_mut().enumerate().take(m.saturating_sub(1)) {
                    *s = matches!(classes[j].at, At::Outside)
                        && far(ls, tp.wrapping_add(48 * j as u32), len, best);
                }
            }
            let mut outs = capsule_calls(f, axis, tp, ls, &classes[..m], &skip);
            if skip.iter().any(|&s| s) && !rewritten(&classes[..m], &mut skip, &outs) {
                outs = capsule_calls(f, axis, tp, ls, &classes[..m], &skip);
            }
            let mut next = 0;
            for (j, &class) in classes[..m].iter().enumerate() {
                enter(ls, r, delta);
                prologue(ls, r);
                if skip[j] {
                    #[cfg(test)]
                    SKIPS.with(|c| c.set(c.get() + 1));
                    // finish's capsule end and return (r3 = 1, the saved registers as
                    // they were), and after's loop test; its best-hit test fails.
                    r[3] = super::super::spu_ops::fill(1);
                    r[16] = super::super::spu_ops::ceq(r[88], r[85]);
                    continue;
                }
                let o = matches!(class.at, At::Outside).then(|| {
                    next += 3;
                    [
                        at(&outs, next - 3),
                        at(&outs, next - 2),
                        at(&outs, next - 1),
                    ]
                });
                finish(ls, r, f, class, o);
                after(ls, r, f);
            }
            i += m as u32;
        }
        true
    }

    #[cfg(test)]
    thread_local! {
        /// Triangles left out, for the tests.
        pub(super) static SKIPS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Whether the capsule end of the triangle at `at` certainly leaves a distance above
    /// `best` (so 0x10E80 doesn't run for it): the distance between the axis segment (0 to
    /// `len` along z) and the triangle's box, less a margin far above the SPU ops' rounding
    /// (each call's points lie on the segment and within a few units in the last place of
    /// an edge, and its length is the square root to about 2^-20).
    fn far(ls: *mut u8, at: u32, len: u32, best: u32) -> bool {
        let fl = |x: u32| f64::from(f32::from_bits(x));
        let (len, best) = (fl(len), fl(best));
        let c = [0, 0x10, 0x20].map(|o| ld(ls, at.wrapping_add(o)));
        let mut d2 = 0.0;
        let mut size = len.abs();
        for i in 0..3 {
            let v = c.map(|q| fl(q[i]));
            if v.iter().any(|x| !x.is_finite()) {
                return false;
            }
            let lo = v[0].min(v[1]).min(v[2]);
            let hi = v[0].max(v[1]).max(v[2]);
            size += lo.abs().max(hi.abs());
            let (s0, s1) = if i == 2 { (0.0, len) } else { (0.0, 0.0) };
            let gap = (lo - s1).max(s0 - hi).max(0.0);
            d2 += gap * gap;
        }
        len.is_finite()
            && len >= 0.0
            && best.is_finite()
            && size.is_finite()
            && (d2.sqrt() - 1e-4 * size) * 0.999 > best
    }

    /// Whether every skipped triangle has a later one in the batch that rewrites the result
    /// block (a hit inside it, or a capsule end whose first call stores its points); a
    /// skipped one without is made unskipped (and false returned: the calls rerun).
    fn rewritten(classes: &[Class], skip: &mut [bool; 4], outs: &Outs) -> bool {
        let mut writes = [false; 4];
        let mut next = 0;
        for (j, class) in classes.iter().enumerate() {
            if skip[j] {
                continue;
            }
            writes[j] = match class.at {
                At::Inside(_) => true,
                At::Behind => false,
                At::Outside => {
                    next += 3;
                    float::fcgt(0x7149_F2C9, at(outs, next - 3).2) != 0
                }
            };
        }
        let (mut ok, mut later) = (true, false);
        for j in (0..classes.len()).rev() {
            if skip[j] && !later {
                skip[j] = false;
                ok = false;
            }
            later |= writes[j];
        }
        ok
    }

    /// [`capsule_calls`]' results, a block of four calls each: whole blocks, so a block's
    /// results are stored as the block makes them, with no copy of a variable length.
    type Outs = [[Out; 4]; 3];

    /// Call `i` of [`capsule_calls`]' results.
    #[inline(always)]
    fn at(outs: &Outs, i: usize) -> Out {
        outs[i / 4][i % 4]
    }

    /// The capsule ends' calls (0x10F70 three times a triangle, as [`super::capsule`] makes
    /// them) for the triangles whose line misses and aren't skipped, in order, four to a block.
    #[inline(never)]
    fn capsule_calls(
        f: Fpu,
        axis: W,
        tp: u32,
        ls: *mut u8,
        classes: &[Class],
        skip: &[bool; 4],
    ) -> Outs {
        let mut calls = [([0; 4], [0; 4]); 12];
        let mut n = 0;
        for (j, class) in classes.iter().enumerate() {
            if matches!(class.at, At::Outside) && !skip[j] {
                let at = tp.wrapping_add(48 * j as u32);
                let [a, b, c] = [0, 0x10, 0x20].map(|o| ld(ls, at.wrapping_add(o)));
                let (e1, e2) = (f.fs4(b, a), f.fs4(c, a));
                calls[n..n + 3].copy_from_slice(&[(a, e1), (a, e2), (b, f.fs4(e2, e1))]);
                n += 3;
            }
        }
        let mut outs = [[([0; 4], [0; 4], 0); 4]; 3];
        for (b, out) in outs.iter_mut().enumerate().take(n.div_ceil(4)) {
            let s = 4 * b;
            let take = (n - s).min(4);
            let lanes = std::array::from_fn(|x| calls[s + x.min(take - 1)]);
            *out = run!(f, |o| super::calls(o, axis, lanes));
        }
        outs
    }
}

#[cfg(all(test, target_arch = "aarch64"))]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::{Loose, Rng, in_spu_float_mode};

    /// The loop four triangles at a time (with triangles left out that can't be the best)
    /// leaves the store and the kept registers as one at a time does: random triangles near
    /// and far from the capsule's axis, some degenerate, with best distances that let some
    /// be left out.
    #[test]
    fn the_batches_are_the_loop() {
        in_spu_float_mode(|| {
            let mut g = Rng(0xBA7C);
            let fl = |x: f32| x.to_bits();
            let mut skipped_cases = 0;
            for case in 0..4000u32 {
                let mut ls = vec![0u8; perihelion_runtime::spu::ls::LS_SIZE];
                let mut put = |a: u32, q: W| st(ls.as_mut_ptr(), a, q);
                put(YZXX_AT, YZXX);
                let n = 1 + g.next() % 11;
                let far = [0.5f32, 3.0, 20.0][(case % 3) as usize];
                for t in 0..n {
                    let base: [f32; 3] = std::array::from_fn(|_| {
                        (g.next() % 2001) as f32 / 1000.0 * far - far / 2.0
                    });
                    for c in 0..3u32 {
                        let mut q: W = std::array::from_fn(|i| {
                            if i < 3 {
                                let j = (g.next() % 1001) as f32 / 1000.0 - 0.5;
                                fl(base[i] + if case % 7 == 0 && c > 0 { 0.0 } else { j })
                            } else {
                                g.next() & 0xF800_00FF
                            }
                        });
                        q[3] = if c == 0 { t } else { q[3] };
                        put(0x8000 + 48 * t + 16 * c, q);
                    }
                }
                for a in (0x9000..0x9100).step_by(16) {
                    put(a, [g.next(); 4]);
                }
                for k in 0..4u32 {
                    put(
                        0xA000 + 16 * k,
                        std::array::from_fn(|i| fl(if i == k as usize { 1.0 } else { 0.0 })),
                    );
                }
                let best = [0.05f32, 0.3, 1.0, 1e30][(case % 4) as usize];
                put(0xB000 + 0x50, [0, 0, fl(best), 0]);
                let mut r: Regs = [[0; 4]; 128];
                r[1] = [0x3F000; 4];
                r[5] = [0; 4];
                r[6] = [0xA000; 4];
                r[7] = [fl((g.next() % 200) as f32 / 100.0); 4];
                r[8] = [(g.next() & 1) << 20; 4];
                r[10] = [0xB000; 4];
                r[12] = [g.next(); 4];
                r[13] = [0x8000; 4];
                r[14] = [0x9000; 4];
                r[15] = [n; 4];
                for q in &mut r[80..] {
                    *q = [g.next(); 4];
                }
                let (mut a, mut b) = (ls.clone(), ls);
                let (mut ra, mut rb) = (r, r);
                assert!(triangles_with(a.as_mut_ptr(), &mut ra, 0, true));
                assert!(triangles_with(b.as_mut_ptr(), &mut rb, 0, false));
                let kept = |r: &Regs| ([r[0], r[1], r[3]], r[80..].to_vec());
                assert_eq!(kept(&ra), kept(&rb), "case {case}: registers");
                let at = a.iter().zip(&b).position(|(x, y)| x != y);
                assert!(at.is_none(), "case {case}: the stores differ from {at:X?}");
                skipped_cases += usize::from(batch::SKIPS.with(|c| c.replace(0)) > 0);
            }
            assert!(
                skipped_cases > 500,
                "{skipped_cases} cases with triangles left out"
            );
        });
    }

    /// The calls and the triangle tests on one block give the exact ops' words whenever the
    /// block stays in range, on segments of every scale and degenerate ones (a zero axis, a
    /// point).
    #[test]
    fn the_block_is_the_exact_ops() {
        in_spu_float_mode(|| {
            let (mut g, f) = (Rng(0x5EED), Fpu::exact());
            let (mut fast, n) = (0, 200_000);
            for k in 0..n {
                let m = [0.01, 1.0, 30.0, 1000.0][k % 4];
                let mut a = g.q(m);
                let mut lanes: [(W, W); 4] = std::array::from_fn(|_| (g.q(m), g.q(m)));
                match k % 9 {
                    0 => a[2] = 0,
                    1 => lanes[1].1 = [0; 4],
                    2 => lanes[2].1 = a,
                    3 => a = [0; 4],
                    _ => {}
                }
                let mut r: Regs = [[0; 4]; 128];
                r[1][0] = 0x3F00 + 4 * (k as u32 % 4);
                (r[3], r[4], r[5]) = (g.q(m), g.q(m), g.q(m));
                (r[6][0], r[7][0]) = (g.f(m) & !SIGN, k as u32 % 2);
                let o = &mut Loose::new();
                let (got, class) = (calls(o, a, lanes), classify_one(o, &r));
                if o.in_range() {
                    assert_eq!(got, calls(&mut { f }, a, lanes), "{a:08X?} {lanes:08X?}");
                    let want = classify_one(&mut { f }, &r);
                    assert_eq!((class.n, class.d), (want.n, want.d));
                    assert_eq!(format!("{:?}", class.at), format!("{:?}", want.at));
                    fast += 1;
                }
            }
            assert!(fast > n / 3, "the block took {fast} of {n}");
        });
    }
}
