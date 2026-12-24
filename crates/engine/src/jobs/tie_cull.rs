//! Tie render (job_B5A280): the per-instance cull loop at 0x10B4 in Rust.
//!
//! After the filter (`tie_loops`), the job tests each kept instance's bounding sphere
//! (record + 0x40) against the frustum: four planes from the stack frame (+0x2B0 to +0x2F0)
//! and four in r125 to r127, the smaller of the two distances per lane against minus the
//! radius, and its distance from the camera (+0x410, through frsqest, fi and one Newton step,
//! less the radius, clamped at r80) against the group's draw distance (+0x340). A culled
//! instance goes through 0x10A4 to the next. A visible one appends its record address (at
//! r84), its distance (r86) and its nearer plane value (r85) to three arrays on the stack and
//! a LOD mask doubleword (r87) built from the group record at 0xD780. An instance that
//! straddles a plane leaves through a trampoline to 0x2288, which tests its sub-parts (0x270)
//! and comes back into the loop.
//!
//! [`cull`] is called at the top of every trip (after the label's interrupt check). It decides
//! every remaining trip first, from the original data, and runs the trips up to the first
//! straddling one: all but two as plain stores and counter steps, and the last visible trip
//! and the last trip as the SPU instructions ([`Sim::trip`]), so every register the lifted
//! loop would leave, temporaries included, is the lifted loop's. It returns true when the
//! loop is done (the lift goes on at 0x1230) and false otherwise, with the registers at the
//! top of the next trip for the lifted code to run (a straddling instance, or nothing done).

use super::spu_ops::{
    Regs, W, addx, ai, and, apart, cdd, ceq, ceqi, cg, cwd, fcgt, gb, rotqbyi, selb, sfi, shlqbi,
    shlqbybi, shlqbyi, shufb, splat, zip,
};
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};

/// The registers and local store, one lifted instruction at a time.
struct Sim<'a, 'b> {
    ls: &'a mut Ls<'b>,
    r: &'a mut Regs,
    f: Fpu,
}

/// What a trip did.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Trip {
    Culled,
    Visible,
    /// Visible but straddling a plane: the lifted code leaves through 0x2288.
    Straddle,
}

impl Sim<'_, '_> {
    /// spu_ls_write128_shufb: the quadword at r`a` with `shufb(r[v], it, r[c])` stored back.
    fn st_shufb(&mut self, a: usize, v: usize, c: usize) {
        let (a, r) = (self.r[a][0], &*self.r);
        let now = self.ls.q(a).0;
        self.ls.set_q(a, Q(shufb(r[v], now, r[c])));
    }

    /// One trip from 0x10B4 (through 0x10A4 when culled) as the lifted instructions. A
    /// straddling trip stops where the lifted code leaves for 0x2288.
    fn trip(&mut self) -> Trip {
        let f = self.f;
        let r = &mut *self.r;
        let sp = r[1][0];
        r[23] = self.ls.q(r[81][0]).0;
        r[20] = self.ls.q(sp.wrapping_add(0x410)).0;
        r[10] = self.ls.q(sp.wrapping_add(0x2C0)).0;
        r[21] = self.ls.q(sp.wrapping_add(0x2B0)).0;
        r[19] = self.ls.q(sp.wrapping_add(0x2F0)).0;
        r[79] = self.ls.q(sp.wrapping_add(0x2E0)).0;
        r[11] = rotqbyi(r[23], r[81][0]);
        r[114] = self.ls.q(sp.wrapping_add(0x2D0)).0;
        r[67] = self.ls.q(sp.wrapping_add(0x340)).0;
        r[18] = self.ls.q(r[11][0].wrapping_add(0x40)).0;
        r[6] = f.fs4(r[20], r[18]);
        r[2] = shufb(r[18], r[18], r[82]);
        r[4] = rotqbyi(r[18], 4);
        r[5] = rotqbyi(r[18], 8);
        r[3] = rotqbyi(r[18], 12);
        r[124] = f.fma4(r[2], r[19], r[10]);
        r[7] = f.fma4(r[2], r[21], r[125]);
        r[123] = shufb(r[4], r[4], r[82]);
        r[108] = f.fm4(r[6], r[6]);
        r[111] = shufb(r[5], r[5], r[82]);
        r[10] = shufb(r[3], r[3], r[82]);
        r[113] = f.fma4(r[123], r[79], r[124]);
        r[116] = f.fma4(r[123], r[127], r[7]);
        r[101] = f.fs4(r[80], r[10]);
        r[109] = shlqbyi(r[108], 4);
        r[107] = shlqbyi(r[108], 8);
        r[106] = f.fa4(r[108], r[109]);
        r[104] = f.fma4(r[111], r[126], r[116]);
        r[105] = f.fma4(r[111], r[114], r[113]);
        r[74] = f.fa4(r[106], r[107]);
        r[102] = fcgt(r[105], r[104]);
        r[9] = selb(r[105], r[104], r[102]);
        r[72] = fcgt(r[74], r[80]);
        r[97] = r[74].map(float::frsqest);
        r[100] = fcgt(r[9], r[101]);
        r[99] = gb(r[100]);
        r[76] = zip(r[74], r[97], float::fi);
        r[98] = ceqi(r[99], 15);
        r[64] = sfi(r[98], 0);
        r[78] = f.fm4(r[76], r[76]);
        r[77] = f.fm4(r[76], r[90]);
        r[75] = f.fnms4(r[74], r[78], r[89]);
        r[73] = f.fma4(r[75], r[77], r[76]);
        r[71] = f.fm4(r[73], r[74]);
        r[70] = selb(r[80], r[71], r[72]);
        r[68] = f.fs4(r[70], r[10]);
        r[69] = fcgt(r[68], r[80]);
        r[8] = selb(r[80], r[68], r[69]);
        r[66] = fcgt(r[67], r[8]);
        r[65] = sfi(r[66], 0);
        r[63] = and(r[64], r[65]);
        if r[63][0] == 0 {
            // 0x10A4
            r[83] = ai(r[83], 1);
            r[81] = ai(r[81], 4);
            r[52] = ceq(r[88], r[83]);
            return Trip::Culled;
        }
        r[30] = fcgt(r[9], r[10]);
        r[16] = self.ls.q(r[84][0]).0;
        r[17] = cwd(r[84][0]);
        r[14] = cwd(r[86][0]);
        r[28] = cwd(r[85][0]);
        r[27] = gb(r[30]);
        r[15] = shufb(r[11], r[16], r[17]);
        r[24] = ceqi(r[27], 15);
        self.st_shufb(84, 11, 17);
        let r = &mut *self.r;
        r[13] = self.ls.q(r[86][0]).0;
        r[29] = shufb(r[8], r[13], r[14]);
        self.st_shufb(86, 8, 14);
        let r = &mut *self.r;
        r[26] = self.ls.q(r[85][0]).0;
        r[25] = shufb(r[104], r[26], r[28]);
        self.st_shufb(85, 104, 28);
        let r = &mut *self.r;
        if r[24][0] == 0 {
            return Trip::Straddle;
        }
        r[83] = ai(r[83], 1);
        r[41] = self.ls.q(0xD780).0;
        r[84] = ai(r[84], 4);
        r[38] = rotqbyi(r[91], 8);
        r[52] = ceq(r[88], r[83]);
        r[86] = ai(r[86], 4);
        r[31] = self.ls.q(r[87][0]).0;
        r[85] = ai(r[85], 4);
        r[33] = cdd(r[87][0]);
        r[81] = ai(r[81], 4);
        r[40] = rotqbyi(r[41], 12);
        r[39] = r[40].map(|x| x & 255);
        r[37] = ai(r[39], 64);
        r[36] = shlqbybi(r[38], r[37]);
        r[34] = shlqbi(r[36], r[37]);
        r[35] = cg(r[34], r[92]);
        r[32] = shufb(r[35], r[35], r[93]);
        r[32] = addx(r[34], r[92], r[32]);
        r[12] = shufb(r[32], r[31], r[33]);
        self.st_shufb(87, 32, 33);
        let r = &mut *self.r;
        r[87] = ai(r[87], 8);
        Trip::Visible
    }
}

/// What a trip reads besides its instance's sphere: the frame's planes, camera and draw
/// distance, and the loop's constant registers.
struct Consts {
    cam: W,
    p10: W,
    p21: W,
    p19: W,
    p79: W,
    p114: W,
    dist: u32,
    r125: W,
    r126: W,
    r127: W,
    r80: W,
    r89: u32,
    r90: u32,
}

/// A trip's outcome, decided ahead.
enum Decision {
    Culled,
    /// Visible, with the distance (r8) and nearer plane value (r104) it stores.
    Visible(u32, u32),
    /// Straddling, or out of the fast path's range: the lifted code runs it.
    Stop,
}

/// A trip's outcome from its sphere `s`, the SPU's ops in lanes.
fn decide(c: &Consts, s: W, f: Fpu) -> Decision {
    let d = f.fs4(c.cam, s);
    let (sx, sy, sz, sw) = (
        splat(s),
        splat(rotqbyi(s, 4)),
        splat(rotqbyi(s, 8)),
        splat(rotqbyi(s, 12)),
    );
    let a = f.fma4(sy, c.p79, f.fma4(sx, c.p19, c.p10));
    let b = f.fma4(sy, c.r127, f.fma4(sx, c.p21, c.r125));
    let near = f.fma4(sz, c.r126, b);
    let far = f.fma4(sz, c.p114, a);
    let r9 = selb(far, near, fcgt(far, near));
    if gb(fcgt(r9, f.fs4(c.r80, sw)))[0] != 15 {
        return Decision::Culled;
    }
    // The distance: lane 0 is all a visible trip stores and tests.
    let r80 = c.r80[0];
    let r74 = f.fa(f.fa(f.fm(d[0], d[0]), f.fm(d[1], d[1])), f.fm(d[2], d[2]));
    let est = float::fi(r74, float::frsqest(r74));
    let newton = f.fma(f.fnms(r74, f.fm(est, est), c.r89), f.fm(est, c.r90), est);
    let len = if float::fcgt(r74, r80) != 0 {
        f.fm(newton, r74)
    } else {
        r80
    };
    let r68 = f.fs(len, sw[0]);
    let r8 = if float::fcgt(r68, r80) != 0 { r68 } else { r80 };
    if float::fcgt(c.dist, r8) == 0 {
        Decision::Culled
    } else if gb(fcgt(r9, sw))[0] != 15 {
        Decision::Stop
    } else {
        Decision::Visible(r8, near[0])
    }
}

/// [`decide`] on NEON under the SPU float mode ([`float::host_truncates`]): host ops through one
/// [`neon::Block`], whose results are the SPU's while it stays in range, and compares on its
/// results (finite, exponent-0 lanes +0) as the host's. A trip that leaves the range stops,
/// for the lifted code's exact path.
#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn decide_neon(c: &Consts, s: W) -> Decision {
    use core::arch::aarch64::*;
    use float::neon::{self, Block};
    let v = neon::v;
    // SAFETY: NEON is part of the aarch64 baseline, and none of these touch memory.
    unsafe {
        let f = |x| vreinterpretq_f32_u32(x);
        let all = |m| vminvq_u32(m) == !0;
        let lane0 = |x| vgetq_lane_u32::<0>(x);
        let mut b = Block::new();
        let s = v(s);
        let (sx, sy, sz, sw) = (
            vdupq_laneq_u32::<0>(s),
            vdupq_laneq_u32::<1>(s),
            vdupq_laneq_u32::<2>(s),
            vdupq_laneq_u32::<3>(s),
        );
        let x = b.fma(sx, v(c.p19), v(c.p10));
        let a = b.fma(sy, v(c.p79), x);
        let x = b.fma(sx, v(c.p21), v(c.r125));
        let x = b.fma(sy, v(c.r127), x);
        let near = b.fma(sz, v(c.r126), x);
        let far = b.fma(sz, v(c.p114), a);
        let r9 = vbslq_u32(vcgtq_f32(f(far), f(near)), near, far);
        let r101 = b.fs(v(c.r80), sw);
        if !b.in_range() {
            return Decision::Stop;
        }
        if !all(vcgtq_f32(f(r9), f(r101))) {
            return Decision::Culled;
        }
        let d = b.fs(v(c.cam), s);
        let r108 = b.fm(d, d);
        let z = vdupq_n_u32(0);
        let r106 = b.fa(r108, vextq_u32::<1>(r108, z));
        let r74 = b.fa(r106, vextq_u32::<2>(r108, z));
        let r74 = lane0(r74);
        let est = vdupq_n_u32(float::fi(r74, float::frsqest(r74)));
        let x = vdupq_n_u32(r74);
        let r78 = b.fm(est, est);
        let r77 = b.fm(est, vdupq_n_u32(c.r90));
        let r75 = b.fnms(x, r78, vdupq_n_u32(c.r89));
        let r73 = b.fma(r75, r77, est);
        let r71 = lane0(b.fm(r73, x));
        let r80 = c.r80[0];
        let len = if float::fcgt(r74, r80) != 0 { r71 } else { r80 };
        let r68 = b.fs(vdupq_n_u32(len), sw);
        let r68 = lane0(r68);
        if !b.in_range() {
            return Decision::Stop;
        }
        let r8 = if float::fcgt(r68, r80) != 0 { r68 } else { r80 };
        if float::fcgt(c.dist, r8) == 0 {
            Decision::Culled
        } else if !all(vcgtq_f32(f(r9), f(sw))) {
            Decision::Stop
        } else {
            Decision::Visible(r8, lane0(near))
        }
    }
}

/// The quadwords [a, a + n) touches, when they don't wrap the store.
fn span(a: u32, n: u32) -> Option<(u32, u32)> {
    let end = a.checked_add(n)?;
    (end <= LS_SIZE as u32).then_some((a >> 4, end.div_ceil(16)))
}

/// [`cull`]: the kernel took no trip, and the lifted code runs the loop from this one.
pub const LIFTED: i32 = 0;
/// [`cull`]: the loop ran to its end; the lift goes on at 0x1230.
pub const DONE: i32 = 1;
/// [`cull`]: the last trip straddled a plane; the lift leaves for 0x2288, as the trip does.
pub const STRADDLE: i32 = 2;

/// A visible trip's registers that only visible trips set, from the last one the fast path
/// ran: what its stores read before they wrote, where they wrote and what.
struct Shown {
    p84: u32,
    p85: u32,
    p86: u32,
    p87: u32,
    /// The quadwords at p84, p86, p85 and p87 as each store read it.
    before: [W; 4],
    rec: u32,
    r8: u32,
    near: u32,
}

/// The cull loop from the top of a trip (after 0x10B4's interrupt check), trip by trip: a trip
/// [`decide`] settles as plain stores and counter steps, any other (a straddling one, one out
/// of the fast path's range) and the loop's last as the SPU's instructions ([`Sim::trip`]), so
/// every register the lifted loop would leave is the lifted loop's. Returns [`DONE`],
/// [`STRADDLE`] or [`LIFTED`] (preconditions unmet).
pub fn cull(ls: &mut Ls, r: &mut Regs, f: Fpu) -> i32 {
    let trips = r[88][0].wrapping_sub(r[83][0]);
    let (a84, a85, a86, a87, sp) = (r[84][0], r[85][0], r[86][0], r[87][0], r[1][0]);
    // The splat pattern the fast path reads with, aligned outputs, and none written over what
    // it reads once: the frame's planes, camera and draw distance and the group record.
    let (Some(o84), Some(o85), Some(o86), Some(o87), Some(frame), Some(cam), Some(group)) = (
        span(a84, 4 * trips),
        span(a85, 4 * trips),
        span(a86, 4 * trips),
        span(a87, 8 * trips),
        span(sp.wrapping_add(0x2B0), 0xA0),
        span(sp.wrapping_add(0x410), 16),
        span(0xD780, 16),
    ) else {
        return LIFTED;
    };
    if trips == 0
        || trips > 0x1000
        || r[82] != [0x0001_0203; 4]
        || (r[81][0] | a84 | a85 | a86) & 3 != 0
        || a87 & 7 != 0
        || [o84, o85, o86, o87]
            .iter()
            .any(|&o| !apart(o, frame) || !apart(o, cam) || !apart(o, group))
    {
        return LIFTED;
    }
    let q = |a: u32| ls.q(a).0;
    let c = Consts {
        cam: q(sp.wrapping_add(0x410)),
        p10: q(sp.wrapping_add(0x2C0)),
        p21: q(sp.wrapping_add(0x2B0)),
        p19: q(sp.wrapping_add(0x2F0)),
        p79: q(sp.wrapping_add(0x2E0)),
        p114: q(sp.wrapping_add(0x2D0)),
        dist: q(sp.wrapping_add(0x340))[0],
        r125: r[125],
        r126: r[126],
        r127: r[127],
        r80: r[80],
        r89: r[89][0],
        r90: r[90][0],
    };
    // The LOD mask a visible trip stores and the registers on the way to it: loop-invariant
    // (the group record and r91 to r93).
    let r41 = q(0xD780);
    let r38 = rotqbyi(r[91], 8);
    let r40 = rotqbyi(r41, 12);
    let r39 = r40.map(|x| x & 255);
    let r37 = ai(r39, 64);
    let r36 = shlqbybi(r38, r37);
    let r34 = shlqbi(r36, r37);
    let r35 = cg(r34, r[92]);
    let mask = addx(r34, r[92], shufb(r35, r35, r[93]));
    // The last fast visible trip's registers, written before a simulated trip and at the end.
    let show = |r: &mut Regs, s: &Shown| {
        let (c17, c14, c28, c33) = (cwd(s.p84), cwd(s.p86), cwd(s.p85), cdd(s.p87));
        let [b84, b86, b85, b87] = s.before;
        r[30] = [!0; 4];
        r[16] = b84;
        r[17] = c17;
        r[14] = c14;
        r[28] = c28;
        r[27] = [15, 0, 0, 0];
        r[15] = shufb([s.rec; 4], b84, c17);
        r[24] = [!0, 0, 0, 0];
        r[13] = b86;
        r[29] = shufb([s.r8; 4], b86, c14);
        r[26] = b85;
        r[25] = shufb([s.near; 4], b85, c28);
        (r[41], r[38], r[40], r[39], r[37], r[36], r[34], r[35]) =
            (r41, r38, r40, r39, r37, r36, r34, r35);
        r[32] = mask;
        r[31] = b87;
        r[33] = c33;
        r[12] = shufb(mask, b87, c33);
    };
    #[cfg(target_arch = "aarch64")]
    let neon = float::host_truncates();
    let mut shown: Option<Shown> = None;
    for k in 0..trips {
        let rec = ls.w(r[81][0]);
        let s = ls.q(rec.wrapping_add(0x40)).0;
        let d = if k + 1 == trips {
            Decision::Stop
        } else {
            #[cfg(target_arch = "aarch64")]
            let d = if neon {
                decide_neon(&c, s)
            } else {
                decide(&c, s, f)
            };
            #[cfg(not(target_arch = "aarch64"))]
            let d = decide(&c, s, f);
            d
        };
        match d {
            Decision::Culled => {}
            Decision::Visible(r8, near) => {
                let (p84, p85, p86, p87) = (r[84][0], r[85][0], r[86][0], r[87][0]);
                // In the SPU's order, each store's quadword read just before it writes.
                let b84 = ls.q(p84).0;
                ls.set_w(p84, rec);
                let b86 = ls.q(p86).0;
                ls.set_w(p86, r8);
                let b85 = ls.q(p85).0;
                ls.set_w(p85, near);
                let b87 = ls.q(p87).0;
                // cdd puts the mask's first doubleword at either half.
                ls.set_w(p87, mask[0]);
                ls.set_w(p87 + 4, mask[1]);
                for (reg, step) in [(84, 4), (85, 4), (86, 4), (87, 8)] {
                    r[reg] = ai(r[reg], step);
                }
                shown = Some(Shown {
                    p84,
                    p85,
                    p86,
                    p87,
                    before: [b84, b86, b85, b87],
                    rec,
                    r8,
                    near,
                });
            }
            Decision::Stop => {
                if let Some(s) = shown.take() {
                    show(r, &s);
                }
                if trip(ls, r, f) == Trip::Straddle {
                    return STRADDLE;
                }
                continue;
            }
        }
        r[83] = ai(r[83], 1);
        r[81] = ai(r[81], 4);
        r[52] = ceq(r[88], r[83]);
    }
    // The last trip ran simulated.
    DONE
}

/// One trip as the lifted instructions ([`Sim::trip`]).
fn trip(ls: &mut Ls, r: &mut Regs, f: Fpu) -> Trip {
    Sim { ls, r, f }.trip()
}

/// The reference: the loop trip by trip as the lifted instructions, to its end ([`DONE`]) or
/// the first straddling trip ([`STRADDLE`]).
pub fn cull_reference(ls: &mut Ls, r: &mut Regs, f: Fpu) -> i32 {
    loop {
        if trip(ls, r, f) == Trip::Straddle {
            return STRADDLE;
        }
        if r[52][0] != 0 {
            return DONE;
        }
    }
}

/// [`cull`] with the calling thread's float mode, for the FFI layer.
pub fn run(ls: &mut Ls, r: &mut Regs) -> i32 {
    cull(ls, r, Fpu::current())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::Rng;

    const SP: u32 = 0x3_E000;
    const ADDRS: u32 = 0x2_0000;

    /// A batch as tie render sets one up before 0x10B4: `n` record addresses, compacted in
    /// place, spheres around the camera and a frustum of random planes.
    fn batch(g: &mut Rng, n: u32) -> (Box<[u8; LS_SIZE]>, Regs) {
        let mut buf = crate::replay::zeroed_ls();
        let mut r = g.regs();
        {
            let mut ls = Ls::new(&mut buf);
            for a in (0..LS_SIZE as u32).step_by(4) {
                ls.set_w(a, g.next());
            }
            for k in 0..n {
                let rec = 0x1_0000 + 0x80 * (g.next() % 256);
                ls.set_w(ADDRS + 4 * k, rec);
                let s = [
                    g.f(40.0),
                    g.f(40.0),
                    g.f(40.0),
                    f32::from_bits(g.f(6.0)).abs().to_bits(),
                ];
                ls.set_q(rec + 0x40, Q(s));
            }
            for off in (0x2B0..0x350).step_by(16) {
                let p = g.q(1.0);
                ls.set_q(SP + off, Q(p));
            }
            let d = g.q(60.0);
            ls.set_q(
                SP + 0x340,
                Q([f32::from_bits(d[0]).abs().to_bits(), d[1], d[2], d[3]]),
            );
            let c = g.q(10.0);
            ls.set_q(SP + 0x410, Q(c));
        }
        r[1] = [SP, 0, 0, 0];
        r[81] = [ADDRS; 4];
        r[84] = [ADDRS; 4];
        r[85] = [SP + 0x130; 4];
        r[86] = [0x2_1000 + 4 * (g.next() % 4); 4];
        r[87] = [0x2_2000 + 8 * (g.next() % 2); 4];
        r[83] = [0; 4];
        r[88] = [n; 4];
        r[82] = [0x0001_0203; 4];
        r[80] = [0; 4];
        r[89] = [0x3F80_0000; 4];
        r[90] = [0x3F00_0000; 4];
        r[92] = [!0; 4];
        for i in [125, 126, 127] {
            r[i] = g.q(1.0);
        }
        (buf, r)
    }

    fn check(f: Fpu) {
        let mut g = Rng(0x9E37_79B9_7F4A_7C15);
        let mut codes = [0; 3];
        for case in 0..400 {
            let n = 1 + g.next() % 32;
            let (mut a, mut ra) = batch(&mut g, n);
            let (mut b, mut rb) = (a.clone(), ra);
            let (end_a, end_b);
            {
                let mut ls = Ls::new(&mut a);
                let code = cull(&mut ls, &mut ra, f);
                codes[code as usize] += 1;
                end_a = if code == LIFTED {
                    cull_reference(&mut ls, &mut ra, f)
                } else {
                    code
                };
            }
            {
                let mut ls = Ls::new(&mut b);
                end_b = cull_reference(&mut ls, &mut rb, f);
            }
            assert_eq!(end_a, end_b, "case {case}");
            assert!(ra == rb, "case {case}: registers differ");
            assert!(a[..] == b[..], "case {case}: local store differs");
        }
        // Both ways out were taken, and the kernel took nearly every batch.
        assert!(
            codes[0] < 10 && codes[1] > 50 && codes[2] > 100,
            "{codes:?}"
        );
    }

    #[test]
    fn the_kernel_matches_the_lifted_loop_exactly() {
        check(Fpu::exact());
    }

    /// With the SPU threads' float mode, where the trips are decided on NEON.
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn the_kernel_matches_the_lifted_loop_in_the_spu_float_mode() {
        crate::jobs::spu_ops::in_spu_float_mode(|| check(Fpu::current()));
    }
}
