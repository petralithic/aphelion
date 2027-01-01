//! The sums the solver and its rows share: division and roots as the original works them out, and
//! the arccosine, sine and cosine of its library, partly in double precision.

use std::hint::black_box;

use perihelion_runtime::spu::float::{Fpu, fcgt, fi, frest, frsqest};

use super::super::particles::parent;

pub type W = [u32; 4];

pub const ONE: u32 = 0x3F80_0000;
pub const HALF: u32 = 0x3F00_0000;
pub const SIGN: u32 = 0x8000_0000;
/// The three axes.
pub const AXES: [W; 3] = [[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0]];
/// Shorter than this (squared), a line has no direction.
const SHORT: u32 = 0x33D6_BF94;
/// A quarter turn and a half one.
const QUARTER_TURN: u32 = 0x3FC9_0FDB;
const HALF_TURN: u32 = 0x4049_0FDB;

/// `a` ÷ `b`.
pub fn div(f: Fpu, a: u32, b: u32) -> u32 {
    let e = fi(b, frest(b));
    let near = f.fm(a, e);
    f.fma(f.fnms(near, b, a), e, near)
}

/// 1 ÷ `x`.
pub fn over(f: Fpu, x: u32) -> u32 {
    div(f, ONE, x)
}

/// 1 ÷ √`x`.
pub fn over_root(f: Fpu, x: u32) -> u32 {
    let e = fi(x, frsqest(x));
    f.fma(f.fnms(x, f.fm(e, e), ONE), f.fm(e, HALF), e)
}

/// √`x`, and 0 for nothing.
pub fn root(f: Fpu, x: u32) -> u32 {
    let y = f.fm(over_root(f, x), x);
    if fcgt(x, 0) == 0 { 0 } else { y }
}

pub fn sum3(f: Fpu, [x, y, z, _]: W) -> u32 {
    f.fa(f.fa(x, y), z)
}

pub fn dot(f: Fpu, a: W, b: W) -> u32 {
    sum3(f, f.fm4(a, b))
}

pub fn cross(mut f: Fpu, a: W, b: W) -> W {
    parent::cross(&mut f, a, b)
}

/// `m`'s rows, each times its part of `v`, added up.
pub fn through(mut f: Fpu, m: [W; 3], v: W) -> W {
    parent::turn(&mut f, v, m)
}

/// The rows of the turn `q`.
pub fn matrix(mut f: Fpu, q: W) -> [W; 3] {
    parent::from_quaternion(&mut f, q)
}

/// The other way in x, y and z.
pub fn back([x, y, z, w]: W) -> W {
    [x ^ SIGN, y ^ SIGN, z ^ SIGN, w]
}

pub fn scaled(f: Fpu, v: W, by: u32) -> W {
    f.fm4(v, [by; 4])
}

/// `v` made 1 long, or the first axis if it's next to nothing.
pub fn unit(f: Fpu, v: W) -> W {
    let long = dot(f, v, v);
    if fcgt(long, SHORT) == 0 {
        AXES[0]
    } else {
        scaled(f, v, over_root(f, long))
    }
}

/// Two lines square to `v` and to each other.
pub fn beside(f: Fpu, v: W) -> [W; 2] {
    let [x, y, z, _] = v;
    // Whether it's more along y than not.
    let along = if fcgt(0, y) == 0 {
        fcgt(y, 0x3F35_04F3)
    } else {
        fcgt(0xBF35_04F3, y)
    } != 0;
    let (main, other) = if along { (x, y) } else { (z, x) };
    let long = f.fma(main, main, f.fm(other, other));
    let by = over(f, root(f, long));
    let up = f.fm(long, by);
    let (one, minus) = (f.fm(by, main), f.fm(by, other ^ SIGN));
    if along {
        let a = [minus, one, 0, 0];
        [a, [f.fm(z ^ SIGN, one), f.fm(z, minus), up, 0]]
    } else {
        let a = [one, 0, minus, 0];
        [a, [f.fm(y, minus), up, f.fm(y ^ SIGN, one), 0]]
    }
}

/// `p` and then `q`, two turns in one.
pub fn both(f: Fpu, p: W, q: W) -> W {
    let yzx = |v: W| [v[1], v[2], v[0], v[0]];
    let zxy = |v: W| [v[2], v[0], v[1], v[0]];
    let [x, y, z, w] = f.fm4(p, q);
    let w = f.fs(f.fs(f.fs(w, x), y), z);
    let r = f.fma4([q[3]; 4], p, f.fm4([p[3]; 4], q));
    let r = f.fnms4(zxy(p), yzx(q), f.fma4(yzx(p), zxy(q), r));
    [r[0], r[1], r[2], w]
}

/// The quaternion of the turn `m`.
pub fn quaternion(f: Fpu, [a, b, c]: [W; 3]) -> W {
    let half = |long: u32| {
        let h = f.fm(over_root(f, long), HALF);
        (h, div(f, 0x3E80_0000, h))
    };
    let all = f.fa(c[2], f.fa(a[0], b[1]));
    let (xy, xz, yz) = (f.fa(a[1], b[0]), f.fa(a[2], c[0]), f.fa(b[2], c[1]));
    let (x, y, z) = (f.fs(b[2], c[1]), f.fs(c[0], a[2]), f.fs(a[1], b[0]));
    let rest = |i: u32, j: u32, k: u32| half(f.fs(f.fs(f.fa(i, ONE), j), k));
    if fcgt(all, 0) != 0 {
        let (h, own) = half(f.fa(all, ONE));
        [f.fm(h, x), f.fm(h, y), f.fm(h, z), own]
    } else if fcgt(a[0], b[1]) & fcgt(a[0], c[2]) != 0 {
        let (h, own) = rest(a[0], b[1], c[2]);
        [own, f.fm(h, xy), f.fm(h, xz), f.fm(h, x)]
    } else if fcgt(b[1], c[2]) != 0 {
        let (h, own) = rest(b[1], a[0], c[2]);
        [f.fm(h, xy), own, f.fm(h, yz), f.fm(h, y)]
    } else {
        let (h, own) = rest(c[2], a[0], b[1]);
        [f.fm(h, xz), f.fm(h, yz), own, f.fm(h, z)]
    }
}

/// Runs `f` on `x` in double precision, which the SPU rounds to the nearest whatever its floats do,
/// and gives a float back.
fn near<const N: usize>(x: [u32; N], f: fn([f64; N]) -> f64) -> u32 {
    let was = mode::nearest();
    let x = black_box(x).map(|x| f64::from(f32::from_bits(x)));
    #[allow(clippy::cast_possible_truncation, reason = "what it's for")]
    let y = black_box((black_box(f)(x) as f32).to_bits());
    mode::back(was);
    y
}

#[cfg(target_arch = "aarch64")]
mod mode {
    use core::arch::asm;

    /// Sets how the thread rounds to the default, and says how it did.
    pub fn nearest() -> u64 {
        let was: u64;
        // SAFETY: reads and sets this thread's rounding; `back` puts it right.
        unsafe { asm!("mrs {}, fpcr", "msr fpcr, xzr", "isb", out(reg) was) };
        was
    }

    pub fn back(was: u64) {
        // SAFETY: as it was.
        unsafe { asm!("msr fpcr, {}", "isb", in(reg) was) };
    }
}

#[cfg(target_arch = "x86_64")]
mod mode {
    use core::arch::asm;

    /// Sets how the thread rounds to the default, and says how it did.
    pub fn nearest() -> u32 {
        let (mut was, plain) = (0_u32, 0x1F80_u32);
        // SAFETY: reads and sets this thread's rounding; `back` puts it right.
        unsafe {
            asm!("stmxcsr [{}]", "ldmxcsr [{}]", in(reg) &raw mut was, in(reg) &raw const plain)
        };
        was
    }

    pub fn back(was: u32) {
        // SAFETY: as it was.
        unsafe { asm!("ldmxcsr [{}]", in(reg) &raw const was) };
    }
}

const fn d(x: u64) -> f64 {
    f64::from_bits(x)
}

/// The sine's fraction, the highest power first.
const SINE: [u64; 5] = [
    0x3DE5_D93A_5FFF_5155,
    0x3E5A_E5E6_8000_BEE8,
    0x3EC7_1DE3_5FFF_70D0,
    0x3F2A_01A0_2000_F5AF,
    0x3F81_1111_2000_6F63,
];

/// The two halves of the arcsine's fraction.
fn above([z]: [f64; 1]) -> f64 {
    let x = z * d(0x3F02_3DE1_0000_3F58) + d(0x3F49_EFE0_8000_7927);
    let x = z * x - d(0x3FA4_8228_C000_A900);
    let x = z * x + d(0x3FC9_C155_0001_3E84);
    let x = z * x - d(0x3FD4_D611_FFFF_789F);
    z * (z * x + d(0x3FC5_5555_5FFD_F467))
}

fn below([z]: [f64; 1]) -> f64 {
    let x = z * d(0x3FB3_B8C5_BFFF_FEC8) - d(0x3FE6_066C_1FFF_9FEC);
    let x = z * x + d(0x4000_2AE5_9FFE_F9CB);
    let x = z * x - d(0x4003_3A27_1FFF_79C8);
    z * x + 1.0
}

/// The angle whose cosine is `x`, from -1 to 1 (0x10588).
pub fn arccos(f: Fpu, x: u32) -> u32 {
    const REST: f64 = d(0x3E74_442D_0000_7159);
    let size = x & !SIGN;
    let part = |z: u32| div(f, near([z], above), near([z], below));
    if size == ONE {
        return if x == ONE { 0 } else { HALF_TURN };
    }
    if size < HALF {
        if size <= 0x2300_0000 {
            return QUARTER_TURN;
        }
        let y = f.fm(x, part(f.fm(x, x)));
        return near([x, y], |[x, y]| d(0x3FF9_21FB_4000_34D4) - (x - (REST - y)));
    }
    if x >> 31 == 0 {
        let z = near([x], |[x]| (1.0 - x) * 0.5);
        let s = root(f, z);
        let high = s & 0xFFFF_F000;
        let low = div(f, f.fnms(high, high, z), f.fa(s, high));
        let y = f.fa(high, f.fma(s, part(z), low));
        f.fa(y, y)
    } else {
        let z = near([x], |[x]| (x + 1.0) * 0.5);
        let s = root(f, z);
        let y = near([f.fm(s, part(z))], |[y]| y - REST);
        let twice = f.fm(f.fa(s, y), 0xC000_0000);
        near([twice], |[x]| x + d(0x4009_21FB_4000_34D4))
    }
}

/// The sine of `x`, and of the little more `y` if there is any (0xE8B8).
fn sine(f: Fpu, x: u32, y: Option<u32>) -> u32 {
    const SIXTH: f64 = d(0x3FC5_5555_5FFD_F467);
    if x & !SIGN <= 0x31FF_FFFF {
        return x;
    }
    let z = f.fm(x, x);
    let cube = f.fm(x, z);
    let r = near([z], |[z]| {
        let r = z * d(SINE[0]) - d(SINE[1]);
        let r = z * (z * r + d(SINE[2])) - d(SINE[3]);
        z * r + d(SINE[4])
    });
    y.map_or_else(
        || near([x, cube, f.fm(z, r)], |[x, cube, r]| x + cube * (r - SIXTH)),
        |y| {
            near([x, y, z, cube, f.fm(cube, r)], |[x, y, z, cube, r]| {
                x - ((z * (y * 0.5 - r) - y) + cube * SIXTH)
            })
        },
    )
}

/// The cosine of `x` and the little more `y` (0xE9A8).
fn cosine(f: Fpu, x: u32, y: u32) -> u32 {
    let size = x & !SIGN;
    if size <= 0x31FF_FFFF {
        return ONE;
    }
    let z = f.fm(x, x);
    let r = near([z], |[z]| {
        let r = z * d(0xBDA8_FAE9_C004_0302) + d(0x3E21_EE9E_BFFF_5E42);
        let r = z * (z * r - d(0x3E92_7E4F_7FFF_8D73)) + d(0x3EFA_01A0_1FFE_B539);
        z * (z * (z * r - d(0x3F56_C16C_1FFE_980A)) + d(0x3FA5_5555_5FFF_0DE0))
    });
    let little = f.fms(z, r, f.fm(x, y));
    if size <= 0x3E99_9999 {
        return f.fs(ONE, f.fms(z, HALF, little));
    }
    let (most, part) = if size > 0x3F48_0000 {
        (0x3F38_0000, 0x3E90_0000)
    } else {
        let part = size - 0x0100_0000;
        (f.fs(ONE, part), part)
    };
    f.fs(most, f.fs(f.fms(z, HALF, part), little))
}

/// The sine and cosine of `x`, from 0 to a quarter turn (0x10388, 0x102A0).
fn sine_cosine(f: Fpu, x: u32) -> [u32; 2] {
    if x <= 0x3F49_0FD8 {
        return [sine(f, x, None), cosine(f, x, 0)];
    }
    // What is over a quarter turn, in two floats.
    let r = near([x], |[x]| x - d(0x3FF9_21F0_0002_AF32));
    let (r, less): (u32, fn([f64; 1]) -> f64) = if x & !15 == 0x3FC9_0FD0 {
        let r = near([r], |[r]| r - d(0x3EE6_A87F_FFFE_F8C0));
        (r, |[r]| r - d(0x3DD0_B461_0000_2653))
    } else {
        (r, |[r]| r - d(0x3EE6_A888_5FFD_AA5C))
    };
    let y = near([r], less);
    let more = near([f.fs(r, y)], less);
    [cosine(f, y, more), sine(f, y, Some(more)) ^ SIGN]
}

/// The rows of the turn by `angle` round `axis` (0x10478).
pub fn about(f: Fpu, axis: W, angle: u32) -> [W; 3] {
    let [s, c] = sine_cosine(f, f.fm(angle, HALF));
    let [x, y, z, _] = scaled(f, axis, s);
    matrix(f, [x, y, z, c])
}
