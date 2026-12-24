//! The prompts against the C++ they replace: the same synthetic guest (a font with its pages,
//! the letter font's '2', the HUD's tether picture, face pictures and ring badges) put through
//! the same steps, with guest memory hashed after each. The hashes are what the C++
//! (button_prompts.cpp with desktop_prompts.h and hud_keycaps.h, built without FMA contraction)
//! printed for the same steps.

use super::draw::tests::{FNV0, fnv};
use super::{Host, Pad, Prompts, desktop_label, dxt};
use std::cell::Cell;

const SIZE: usize = 8 << 20;
const FT: u32 = 0x10_0000;
const LF: u32 = 0x18_0000;
const HT: u32 = 0x30_0000;
const PAGE: u32 = 0x20_0000;
const LPAGE: u32 = 0x24_0000;

/// An 8 MiB guest, all of it readable, with cellGcm's map and cellPad's answers fixed.
struct World {
    mem: Vec<u8>,
    quickselect: Cell<bool>,
    bind: Option<String>,
    /// Calls of `readable_end` and `regions`: the walks over memory.
    ends: Cell<u32>,
    walks: Cell<u32>,
}

impl World {
    fn new() -> Self {
        Self {
            mem: vec![0; SIZE],
            quickselect: Cell::new(false),
            bind: None,
            ends: Cell::new(0),
            walks: Cell::new(0),
        }
    }
    fn put16(&mut self, a: u32, v: u16) {
        self.mem[a as usize..a as usize + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn put32(&mut self, a: u32, v: u32) {
        self.mem[a as usize..a as usize + 4].copy_from_slice(&v.to_be_bytes());
    }
    fn hash(&self) -> u64 {
        fnv(FNV0, &self.mem)
    }
    fn encode(&mut self, rgba: &[u8], w: usize, h: usize, pitch: usize, ea: u32) {
        for r in 0..h.div_ceil(4) {
            for c in 0..w.div_ceil(4) {
                let mut px = [[0u8; 4]; 16];
                for (i, p) in px.iter_mut().enumerate() {
                    let (x, y) = (c * 4 + (i & 3), r * 4 + (i >> 2));
                    if x < w && y < h {
                        p.copy_from_slice(&rgba[4 * (y * w + x)..][..4]);
                    }
                }
                let at = ea as usize + r * pitch + c * 16;
                self.mem[at..at + 16].copy_from_slice(&dxt::encode5(&px));
            }
        }
    }

    /// golden.cpp's `world()`.
    fn build(&mut self) {
        const REC: [[u16; 4]; 26] = [
            [0, 0, 52, 52],
            [56, 0, 52, 52],
            [112, 0, 52, 52],
            [168, 0, 52, 52],
            [224, 0, 48, 40],
            [280, 0, 48, 40],
            [0x3C, 0x74, 0x57, 0x34],
            [0x97, 0x74, 0x57, 0x34],
            [336, 0, 40, 40],
            [392, 0, 40, 40],
            [0xF2, 0x74, 0x57, 0x34],
            [0x14D, 0x74, 0x57, 0x34],
            [440, 0, 40, 40],
            [0, 180, 40, 40],
            [48, 180, 30, 30],
            [82, 180, 30, 30],
            [116, 180, 30, 30],
            [150, 180, 30, 30],
            [190, 180, 30, 30],
            [230, 180, 40, 40],
            [280, 180, 20, 20],
            [304, 180, 20, 20],
            [328, 180, 20, 20],
            [352, 180, 20, 20],
            [376, 180, 20, 20],
            [400, 180, 20, 20],
        ];
        for (k, r) in REC.iter().enumerate() {
            let a = FT + 16 * k as u32;
            self.put16(a, 0xE001 + k as u16);
            self.put16(a + 2, r[0]);
            self.put16(a + 4, r[1]);
            self.put16(a + 6, 0);
            self.mem[a as usize + 10] = r[2] as u8;
            self.mem[a as usize + 11] = r[3] as u8;
        }
        let ih = FT + 0x200;
        self.put32(ih, 0x4947_4857);
        self.put32(ih + 0x20, 0x5200);
        self.put32(ih + 0x24, 0x40);
        self.put32(ih + 0x28, 1);
        self.put32(ih + 0x40, 0);
        self.mem[ih as usize + 0x45] = 3;
        self.mem[ih as usize + 0x46] = 0x88;
        self.put16(ih + 0x58, 512);
        self.put16(ih + 0x5A, 256);
        let mut rgba = vec![0u8; 512 * 256 * 4];
        let mut off = 0;
        for n in 0..3 {
            let (w, h) = (512usize >> n, 256usize >> n);
            for y in 0..h {
                for x in 0..w {
                    rgba[4 * (y * w + x)..][..4]
                        .copy_from_slice(&art((x << n) as i32, (y << n) as i32));
                }
            }
            self.encode(&rgba, w, h, w / 4 * 16, PAGE + off);
            off += (w / 4 * (h / 4) * 16) as u32;
        }
        // The letter font: '1', '2', '3'; the '2' drawn white on a clear 256x64 page.
        for k in 0..3 {
            self.put16(LF + 16 * k, u16::from(b'1') + k as u16);
        }
        self.put16(LF + 18, 8);
        self.put16(LF + 20, 8);
        self.put16(LF + 22, 0);
        self.mem[LF as usize + 26] = 20;
        self.mem[LF as usize + 27] = 28;
        let lh = LF + 0x100;
        self.put32(lh, 0x4947_4857);
        self.put32(lh + 0x20, 0x5200);
        self.put32(lh + 0x24, 0x40);
        self.put32(lh + 0x28, 1);
        self.put32(lh + 0x40, 0x40000);
        self.mem[lh as usize + 0x46] = 0x88;
        self.put16(lh + 0x58, 256);
        self.put16(lh + 0x5A, 64);
        rgba.fill(0);
        for y in 8..36 {
            for x in 8..28 {
                let on = y < 13
                    || (x >= 23 && y < 22)
                    || (19..24).contains(&y)
                    || (x < 13 && y >= 19)
                    || y >= 31;
                if on {
                    rgba[4 * (y * 256 + x)..][..4].copy_from_slice(&[250, 250, 250, 255]);
                }
            }
        }
        self.encode(&rgba[..256 * 64 * 4], 256, 64, 64 * 16, LPAGE);
        // The HUD texture table: the tether picture, three faces, two ring badges.
        let mut entry = |e: u32, offset: u32, w: u16, h: u16, pitch: u16| {
            self.put32(e, offset);
            self.mem[e as usize + 6] = 0xA8;
            self.put16(e + 0x18, w);
            self.put16(e + 0x1A, h);
            self.put16(e + 0x1E, pitch);
        };
        entry(HT + 0x400, 0, 183, 52, 736);
        for k in 1..=3 {
            entry(HT + 0x400 + 32 * k, 0x10000 + 0x1000 * (k - 1), 52, 52, 208);
        }
        entry(HT + 0x800, 0x80000, 48, 44, 192);
        entry(HT + 0x820, 0x81000, 48, 44, 192);
        // Faces: the font's square, triangle and circle glyph blocks.
        for (k, key) in [1usize, 3, 0].into_iter().enumerate() {
            for r in 0..13 {
                let from = PAGE as usize + r * 2048 + usize::from(REC[key][0]) * 4;
                self.mem
                    .copy_within(from..from + 208, 0x41_0000 + 0x1000 * k + r * 208);
            }
        }
        // Tether: the font's R2 art, a "+", the square glyph's art.
        let mut t = vec![0u8; 184 * 52 * 4];
        for y in 0..52 {
            for x in 0..184 {
                let p = if x < 87 {
                    art(0x14D + x, 0x74 + y)
                } else if x >= 131 {
                    art(56 + (x - 131), y)
                } else {
                    let plus = (105..113).contains(&x) || (22..30).contains(&y);
                    if plus { [230, 230, 230, 255] } else { [0; 4] }
                };
                t[4 * (y as usize * 184 + x as usize)..][..4].copy_from_slice(&p);
            }
        }
        self.encode(&t, 184, 52, 736, 0x40_0000);
        // Badges: "L1" and "R1", white on dark.
        for k in 0..2u32 {
            let mut b = vec![0u8; 48 * 44 * 4];
            for y in 0..44 {
                for x in 0..48 {
                    let mut on =
                        ((10..14).contains(&x) || (30..34).contains(&x)) && (10..34).contains(&y);
                    if k == 0 {
                        on |= (10..21).contains(&x) && (30..34).contains(&y);
                    } else {
                        on |= ((10..21).contains(&x) && (10..14).contains(&y))
                            || ((18..21).contains(&x) && (10..21).contains(&y));
                    }
                    let p = if on {
                        [240, 240, 240, 255]
                    } else {
                        [30, 30, 40, 255]
                    };
                    b[4 * (y * 48 + x)..][..4].copy_from_slice(&p);
                }
            }
            self.encode(&b, 48, 44, 192, 0x28_0000 + 0x1000 * k);
        }
    }
}

/// The synthetic font page's art.
fn art(x: i32, y: i32) -> [u8; 4] {
    [
        (x * 255 / 511) as u8,
        y as u8,
        ((x + y) / 3) as u8,
        if ((x >> 3) + (y >> 3)) % 3 != 0 {
            255
        } else {
            0
        },
    ]
}

impl Host for World {
    fn base(&self) -> *mut u8 {
        self.mem.as_ptr().cast_mut()
    }
    fn readable(&self, ea: u32, n: u32) -> bool {
        u64::from(ea) + u64::from(n) <= SIZE as u64
    }
    fn readable_end(&self, ea: u32) -> u32 {
        self.ends.set(self.ends.get() + 1);
        // Every page known: whole pages on, until 128 KB past `ea`.
        let mut a = u64::from(ea);
        loop {
            a = ((a >> 16) + 1) << 16;
            if a - u64::from(ea) >= 0x20000 {
                return a.min(SIZE as u64) as u32;
            }
        }
    }
    fn resolve(&self, local: i32, offset: u32) -> u32 {
        if offset >= 0x10_0000 {
            0
        } else {
            (if local != 0 { 0x20_0000 } else { 0x40_0000 }) + offset
        }
    }
    fn stretches(&self, f: &mut dyn FnMut(u32, u32, u32)) {
        f(0x10000, SIZE as u32, SIZE as u32);
    }
    fn regions(&self, f: &mut dyn FnMut(u32, u32)) {
        self.walks.set(self.walks.get() + 1);
        f(0x10000, SIZE as u32);
    }
    fn pad_input_for(&self, btn: u32) -> i32 {
        match btn {
            0x4000 => 0,
            0x2000 => 1,
            0x8000 => 2,
            0x1000 => 3,
            0x1 => 4,
            0x8 => 6,
            0x400 => 9,
            0x800 => 10,
            0x100 => {
                if self.quickselect.get() {
                    -1
                } else {
                    21
                }
            }
            0x200 => 22,
            0x2 => 7,
            0x4 => 8,
            0x10 => 11,
            0x40 => 12,
            0x80 => 13,
            0x20 => 14,
            _ => -1,
        }
    }
    fn binding(&self, name: &str) -> Option<String> {
        (name == "CIRCLE").then(|| self.bind.clone()).flatten()
    }
}

#[test]
fn dxt_codecs_match_the_cpp() {
    let mut lcg: u64 = 0x243F_6A88_85A3_08D3;
    let mut rnd = || {
        lcg = lcg
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (lcg >> 56) as u8
    };
    let mut h = FNV0;
    for n in 0..4096 {
        let mut b = [0u8; 16];
        b.iter_mut().for_each(|x| *x = rnd());
        h = fnv(h, dxt::decode5(&b).as_flattened());
        h = fnv(h, dxt::decode1(&b).as_flattened());
        let mut px = [[0u8; 4]; 16];
        for p in &mut px {
            for c in p {
                *c = if n & 1 != 0 { rnd() } else { rnd() & 0xC0 };
            }
        }
        h = fnv(h, &dxt::encode5(&px));
    }
    assert_eq!(h, 0x9cdc_c572_bd37_6eed);
}

#[test]
fn bindings_shorten_as_the_cpp_did() {
    let mut w = World::new();
    let mut h = FNV0;
    for (v, want) in [
        ("Mouse2", "MMB"),
        ("Keypad Enter", "KPENT"),
        ("Comma", ","),
        (",", ","),
        (",,A", ","),
        ("Page Up,X", "PGUP"),
        ("left alt", "LEFTA"),
        ("Spacebar", "SPC"),
        ("  ", "E"),
        ("Keypad 7", "KP7"),
        ("Right GUI", "RCMD"),
    ] {
        w.bind = Some(v.into());
        let l = desktop_label(&w, 0);
        assert_eq!(l, want, "{v}");
        h = fnv(h, l.as_bytes());
        h = fnv(h, &[0]);
    }
    assert_eq!(h, 0x8baf_6822_8fdd_5a34);
}

#[test]
fn prompts_redraw_the_guest_as_the_cpp_did() {
    let mut w = World::new();
    w.build();
    assert_eq!(w.hash(), 0x9182_a88b_fcde_b0e7, "world");
    let mut p = Prompts::default();
    p.scan(&w);
    assert_eq!(p.fonts.len(), 1);
    assert_eq!(p.nface, 3);
    assert_eq!(p.hud.ea, 0x40_0000);
    assert_eq!((p.badges[0].ea, p.badges[1].ea), (0x28_0000, 0x28_1000));
    assert_eq!(p.two.h, 28);
    // keyboard, family, layout, shoulders swapped, quick select open; then the hash.
    let steps: [(bool, i32, i32, bool, bool, u64); 12] = [
        (true, 0, 0, false, false, 0x85d3_7934_e7e8_d333),
        (true, 0, 0, false, false, 0x85d3_7934_e7e8_d333),
        (false, 1, 0, false, false, 0x1967_4d11_f95c_c711),
        (false, 2, 1, false, false, 0x3d1e_7e93_a7a4_6b68),
        (false, 3, 0, false, true, 0x12bc_f835_8d31_c2ff),
        (false, 0, 1, false, false, 0xadee_a3f6_c5aa_6a9a),
        (false, 0, 1, false, true, 0x5bb0_987b_7be2_5afe),
        (false, 0, 0, true, false, 0x5bb0_987b_7be2_5afe),
        (true, 0, 0, false, false, 0xf60c_a452_7410_a1e4),
        (false, 1, 1, true, true, 0xd1e1_b783_7fe3_409f),
        (false, 0, 0, false, false, 0x9182_a88b_fcde_b0e7),
        (false, 0, 0, false, false, 0x9182_a88b_fcde_b0e7),
    ];
    for (n, &(keyboard, family, layout, shoulder_swap, quickselect, want)) in
        steps.iter().enumerate()
    {
        w.quickselect.set(quickselect);
        let pad = Pad {
            keyboard,
            family,
            layout,
            shoulder_swap,
            quickselect,
            hoverboots: false,
        };
        p.tick(&w, &pad, None, false, true);
        assert_eq!(w.hash(), want, "step {n}: {pad:?}");
    }
}

/// After the scan the steps walk no memory: each font's texture header is looked up once and
/// kept while it stays in place (the C++ searched up to 64 KB for it per glyph per step), and
/// the check counts the scan's glyph tables (it walked every readable region every 5 s).
#[test]
fn steps_reuse_the_scan() {
    let mut w = World::new();
    w.build();
    let mut p = Prompts::new(true, false, None, None);
    p.scan(&w);
    assert_eq!((p.tables.len(), p.heads.len()), (1, 1));
    assert_ne!(p.heads[0], 0);
    let (ends, walks) = (w.ends.get(), w.walks.get());
    for keyboard in [true, false, true] {
        for _ in 0..5 {
            let pad = Pad {
                keyboard,
                family: 0,
                layout: 0,
                shoulder_swap: false,
                quickselect: false,
                hoverboots: false,
            };
            p.tick(&w, &pad, None, false, true);
        }
    }
    assert_eq!((w.ends.get(), w.walks.get()), (ends, walks));
}

/// Speed of the prompts thread's steady state (`cargo test --release -p aphelion-engine --lib
/// prompts::tests::timing -- --ignored --nocapture`): for each of the golden steps, one tick
/// into it, then 400 ticks of the 50 ms path and 40 of the once-a-second path at it; and the
/// scan.
#[test]
#[ignore = "timing; run by hand in release"]
fn timing() {
    use std::time::Instant;
    let mut w = World::new();
    w.build();
    let mut p = Prompts::default();
    let t = Instant::now();
    for _ in 0..20 {
        p.scan(&w);
    }
    let scan = t.elapsed() / 20;
    let steps = [
        (true, 0, 0, false, false),
        (false, 1, 0, false, false),
        (false, 2, 1, false, false),
        (false, 3, 0, false, true),
        (false, 0, 1, false, false),
        (false, 0, 1, false, true),
        (false, 0, 0, true, false),
        (false, 1, 1, true, true),
        (false, 0, 0, false, false),
    ];
    let (mut fast, mut slow) = (std::time::Duration::ZERO, std::time::Duration::ZERO);
    for &(keyboard, family, layout, shoulder_swap, quickselect) in &steps {
        w.quickselect.set(quickselect);
        let pad = Pad {
            keyboard,
            family,
            layout,
            shoulder_swap,
            quickselect,
            hoverboots: false,
        };
        p.tick(&w, &pad, None, false, true);
        let t = Instant::now();
        for _ in 0..400 {
            p.tick(&w, &pad, None, false, false);
        }
        fast += t.elapsed();
        let t = Instant::now();
        for _ in 0..40 {
            p.tick(&w, &pad, None, false, true);
        }
        slow += t.elapsed();
    }
    let n = steps.len() as u32;
    eprintln!(
        "timing: scan {scan:?}, 50 ms tick {:?}, 1 s tick {:?}",
        fast / (400 * n),
        slow / (40 * n)
    );
}
