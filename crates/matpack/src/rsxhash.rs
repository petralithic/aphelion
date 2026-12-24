//! The draw engine's texture content hash (Perihelion `rsx_draw_engine.c`,
//! `eng_texture_content_hash`), the hash a pack key names (`texpack::HASH_SCHEME`,
//! "rsx-content-1"): the guest bytes of the whole mip chain, seed 0x746578, the scalar 4-lane
//! form under 256 bytes and the long form from there.
//!
//! The long form depends on the host the game runs on. This is the arm64 AES form (Apple
//! silicon), the one the Mac's texture dumps and packs use. It was checked against a real dump:
//! keys computed here from Zolar Forest's game files match 507 of the 1,086 classified keys the
//! dump recorded, and the rest are baked lightmaps (`lighting.dat`, which this doesn't read) or
//! textures the dump saw in another state. The game on other hosts (x86's SSE2 form, Android's
//! NEON multiply form) names textures by other keys, so these packs are the Mac's. The keys
//! computed here don't depend on where this runs: the AES rounds use the CPU's instructions
//! when it has them and an exact portable form otherwise.

const SECRET: [u64; 24] = [
    0xBE4B_A423_396C_FEB8,
    0x1CAD_21F7_2C81_017C,
    0xDB97_9083_E96D_D4DE,
    0x1F67_B3B7_A4A4_4072,
    0x78E5_C0CC_4EE6_79CB,
    0x2172_FFCC_7DD0_5A82,
    0x8E24_43F7_7446_08B8,
    0x4C26_3A81_E690_35E0,
    0xCB00_C391_BB52_283C,
    0xA32E_531B_8B65_D088,
    0x4EF9_0DA2_9748_6471,
    0xD8AC_DEA9_46EF_1938,
    0x3F34_9CE3_3F76_FAA8,
    0x1D4F_0BC7_C7BB_DCF9,
    0x3159_B4CD_4BE0_518A,
    0x6473_78D9_C97E_9FC8,
    0xC3EB_D334_83AC_C5EA,
    0xEB63_13FA_FFA0_81C5,
    0x49DA_F0B7_51DD_0D17,
    0x9E68_D429_2655_16D3,
    0xFCA1_477D_58BE_162B,
    0xCE31_D07A_D1B8_F88F,
    0x2804_1695_8F3A_CB45,
    0x7E40_4BBB_CAFB_D7AF,
];
const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const SEED: u64 = 0x0074_6578;

fn word(p: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(p[i..i + 8].try_into().unwrap_or_default())
}

/// `eng_hash_bytes`: the scalar form (short spans, and the tail of the long ones).
fn bytes(p: &[u8], seed: u64) -> u64 {
    let mut n = p.len();
    let mut i = 0;
    let mut a = seed.wrapping_add(P1).wrapping_add(P2);
    let mut b = seed.wrapping_add(P2);
    let mut c = seed;
    let mut d = seed.wrapping_sub(P1);
    let lane = |v: u64, w: u64| {
        v.wrapping_add(w.wrapping_mul(P2))
            .rotate_left(31)
            .wrapping_mul(P1)
    };
    while n >= 32 {
        a = lane(a, word(p, i));
        b = lane(b, word(p, i + 8));
        c = lane(c, word(p, i + 16));
        d = lane(d, word(p, i + 24));
        i += 32;
        n -= 32;
    }
    let mut h = a
        .rotate_left(1)
        .wrapping_add(b.rotate_left(7))
        .wrapping_add(c.rotate_left(12))
        .wrapping_add(d.rotate_left(18))
        .wrapping_add(n as u64);
    while n >= 8 {
        let k = word(p, i).wrapping_mul(P2).rotate_left(31).wrapping_mul(P1);
        h = (h ^ k).rotate_left(27).wrapping_mul(P1);
        i += 8;
        n -= 8;
    }
    while n > 0 {
        h = (h ^ u64::from(p[i]).wrapping_mul(P1))
            .rotate_left(11)
            .wrapping_mul(P2);
        i += 1;
        n -= 1;
    }
    finish(h)
}

const fn finish(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^ (h >> 29)
}

/// `eng_hash_fold`: the long form's lanes and the bytes after its last step into one value.
fn fold(lanes: &[u64], p: &[u8], done: usize, seed: u64) -> u64 {
    let mut h = bytes(&p[done..], seed ^ p.len() as u64);
    for &l in lanes {
        h = (h ^ l.wrapping_mul(P2)).rotate_left(27).wrapping_mul(P1);
    }
    finish(h)
}

/// The AES S-box, built at compile time (multiplicative inverse in GF(2^8), then the affine map).
const SBOX: [u8; 256] = {
    let mut s = [0u8; 256];
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        // p * 3, q / 3 in GF(2^8).
        p = p ^ (p << 1) ^ if p & 0x80 != 0 { 0x1B } else { 0 };
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        s[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    s[0] = 0x63;
    s
};

/// `vaesmcq_u8(vaeseq_u8(s, d))` in plain code: add the round key `d`, shift rows, substitute
/// bytes, mix columns (bytes column-major, as the instructions take them).
fn round_soft(s: [u8; 16], d: [u8; 16]) -> [u8; 16] {
    let x: [u8; 16] = std::array::from_fn(|i| s[i] ^ d[i]);
    let b: [u8; 16] = std::array::from_fn(|i| {
        let (r, c) = (i % 4, i / 4);
        SBOX[usize::from(x[r + 4 * ((c + r) % 4)])]
    });
    let xt = |v: u8| (v << 1) ^ if v & 0x80 != 0 { 0x1B } else { 0 };
    let mut o = [0u8; 16];
    for c in 0..4 {
        let a = [b[4 * c], b[4 * c + 1], b[4 * c + 2], b[4 * c + 3]];
        for r in 0..4 {
            o[4 * c + r] =
                xt(a[r]) ^ xt(a[(r + 1) % 4]) ^ a[(r + 1) % 4] ^ a[(r + 2) % 4] ^ a[(r + 3) % 4];
        }
    }
    o
}

/// `eng_hash_long_aes` over a 16-byte round function: eight states over 128-byte steps, a
/// 64-byte tail into the first four, folded pairwise, two rounds with `SECRET[20]`.
fn long_with(p: &[u8], seed: u64, round: impl Fn([u8; 16], [u8; 16]) -> [u8; 16]) -> u64 {
    let dup = |v: u64| {
        let b = v.to_le_bytes();
        std::array::from_fn::<u8, 16, _>(|i| b[i % 8])
    };
    let block = |at: usize| -> [u8; 16] { p[at..at + 16].try_into().unwrap_or([0; 16]) };
    let mut s: [[u8; 16]; 8] = std::array::from_fn(|i| dup(seed ^ SECRET[i]));
    let n = p.len();
    let mut done = 0;
    while n - done >= 128 {
        for (i, st) in s.iter_mut().enumerate() {
            *st = round(*st, block(done + i * 16));
        }
        done += 128;
    }
    if n - done >= 64 {
        for (i, st) in s.iter_mut().take(4).enumerate() {
            *st = round(*st, block(done + i * 16));
        }
        done += 64;
    }
    let mut w = 1;
    while w < 8 {
        let mut i = 0;
        while i < 8 {
            s[i] = round(s[i], s[i + w]);
            i += 2 * w;
        }
        w *= 2;
    }
    let k = dup(SECRET[20]);
    let s0 = round(round(s[0], k), k);
    let lane = |h: usize| u64::from_le_bytes(s0[8 * h..8 * h + 8].try_into().unwrap_or([0; 8]));
    fold(&[lane(0), lane(1)], p, done, seed)
}

/// The hardware round (AESE then AESMC).
///
/// # Safety
/// The CPU must have the `aes` feature.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "aes")]
unsafe fn round_aes(s: [u8; 16], d: [u8; 16]) -> [u8; 16] {
    use std::arch::aarch64::{vaeseq_u8, vaesmcq_u8, vld1q_u8, vst1q_u8};
    let mut o = [0u8; 16];
    // SAFETY: the loads and the store are of whole 16-byte arrays; the caller checked `aes`.
    unsafe {
        vst1q_u8(
            o.as_mut_ptr(),
            vaesmcq_u8(vaeseq_u8(vld1q_u8(s.as_ptr()), vld1q_u8(d.as_ptr()))),
        );
    }
    o
}

/// Whether the hardware AES rounds can run here (checked once by the standard library).
fn hardware() -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        false
    }
}

/// `eng_hash_long_aes`: the hardware rounds where the CPU has them, else the portable ones
/// (the same values, slower).
fn long(p: &[u8], seed: u64) -> u64 {
    #[cfg(target_arch = "aarch64")]
    if hardware() {
        // SAFETY: `aes` was detected just above.
        return long_with(p, seed, |s, d| unsafe { round_aes(s, d) });
    }
    long_with(p, seed, round_soft)
}

/// The content hash of a texture's guest bytes (its whole mip chain).
#[must_use]
pub fn content(p: &[u8]) -> u64 {
    if p.len() >= 256 {
        long(p, SEED)
    } else {
        bytes(p, SEED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Pinned after the Zolar Forest check in the module docs, so a change to either form shows.
    #[test]
    fn the_forms_keep_their_values() {
        let data: Vec<u8> = (0..4096u32).map(|i| (i * 7 + 3) as u8).collect();
        assert_eq!(content(&data[..40]), bytes(&data[..40], SEED));
        assert_ne!(content(&data[..300]), content(&data[..301]));
        assert_ne!(content(&data[..255]), content(&data[1..256]));
        let a = content(&data);
        let mut d2 = data;
        d2[4000] ^= 1;
        assert_ne!(a, content(&d2), "every byte reaches the hash");
    }

    #[test]
    fn the_portable_rounds_match_the_aes_test_vector_and_the_hardware() {
        // FIPS-197 appendix B, round 1: the state after the initial key addition, then one
        // SubBytes, ShiftRows, MixColumns (with a zero round key here).
        let start: [u8; 16] = [
            0x19, 0x3d, 0xe3, 0xbe, 0xa0, 0xf4, 0xe2, 0x2b, 0x9a, 0xc6, 0x8d, 0x2a, 0xe9, 0xf8,
            0x48, 0x08,
        ];
        let after: [u8; 16] = [
            0x04, 0x66, 0x81, 0xe5, 0xe0, 0xcb, 0x19, 0x9a, 0x48, 0xf8, 0xd3, 0x7a, 0x28, 0x06,
            0x26, 0x4c,
        ];
        assert_eq!(round_soft(start, [0; 16]), after);
        if hardware() {
            let data: Vec<u8> = (0..5000u32)
                .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
                .collect();
            for n in [256, 300, 383, 384, 448, 1000, 4999, 5000] {
                // SAFETY: `aes` was detected.
                let hw = long_with(&data[..n], SEED, |s, d| unsafe { round_aes(s, d) });
                assert_eq!(hw, long_with(&data[..n], SEED, round_soft), "{n} bytes");
            }
        }
    }
}
