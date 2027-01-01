//! The jobs the job manager ([`super::igpm`]) calls as functions, with their arguments, in place of
//! loading their programs: nothing of a program is copied, cleared or looked up.
//!
//! A job is one of [`PROGRAMS`] when its image in main memory is, bit for bit, the one its Rust was
//! written against ([`Known`]). Its Rust then says all that the program did, so the image is only
//! its name. Three things had to go from each for that: what it read of the image (now constants,
//! or [`Program::tables`]), what it took to be zero because the manager had cleared it, and its
//! registers.
//!
//! No job counts on what another left in local store. The manager brings every program whole and
//! clears its memory before each run, lanes take jobs in any order, and each of these jobs gives the
//! same with local store full of noise (`benches/direct.rs`). What a lifted job finds after one of
//! these is what an earlier one left, as always.

use std::ops::Range;

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::LockMfc;
use super::{
    caustics, cloth, dust, joints, moby_prerender, record_sort, render_mats, shapes, skeleton,
    tie_render, vtx_job, xform_consts,
};

/// A job's stack pointer: below the job manager's, past the frame of the program's start.
const STACK: u32 = 0x3_F3E0;
/// Where every program goes in local store.
const PLACE: u32 = 0x100;
/// The tag the tables come with.
const TAG: u32 = 31;

/// The eight words a job is given.
pub type Args = [u32; 8];
/// A job's header, as the game pushes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// Place and size of the program, start and size of the memory it wants cleared, and entry, as
    /// pairs of halfwords; then the stack's size, above [`FINISHED`] and a flag that has the
    /// program's start stop the SPU.
    shape: [u32; 4],
    pub args: Args,
    /// Where its image is in main memory.
    pub image: u32,
}

/// Set in the flags of a job that is done.
pub const FINISHED: u32 = 2;

impl Header {
    /// The one at `at` in local store.
    pub fn read(ls: &Ls, at: u32) -> Self {
        let w = |i: usize| ls.w(at + 4 * i as u32);
        Self {
            shape: std::array::from_fn(w),
            args: std::array::from_fn(|i| w(4 + i)),
            image: w(12),
        }
    }

    /// Where the program goes.
    pub const fn place(&self) -> u32 {
        (self.shape[0] >> 16) * 4
    }

    /// Where it starts.
    pub const fn entry(&self) -> u32 {
        (self.shape[2] & 0xFFFF) * 4
    }

    /// Where the memory it wants cleared starts, and its size, in bytes.
    pub const fn cleared(&self) -> [u32; 2] {
        [(self.shape[1] & 0xFFFF) * 4, (self.shape[2] >> 16) * 4]
    }

    /// The image's size in bytes.
    pub const fn size(&self) -> u32 {
        (self.shape[1] >> 16) * 4
    }
}

/// A job that has its Rust called.
pub struct Program {
    /// The switch of its kernel.
    pub switch: &'static str,
    /// The header's. The program's start gives the job a heap by its last word, below its stack.
    shape: [u32; 4],
    /// [`digest`] of the image.
    digest: u64,
    /// The part of the image the Rust reads, where it is in local store. It is brought by itself.
    pub tables: Range<u32>,
    /// Whether the Rust does this run; `word` reads main memory.
    takes: fn(&Args, word: &dyn Fn(u32) -> u32) -> bool,
    run: fn(&mut Ls, &mut dyn LockMfc, Fpu, &Args),
}

impl Program {
    const fn new(
        switch: &'static str,
        shape: [u32; 4],
        digest: u64,
        run: fn(&mut Ls, &mut dyn LockMfc, Fpu, &Args),
    ) -> Self {
        Self {
            switch,
            shape,
            digest,
            tables: 0..0,
            takes: |_, _| true,
            run,
        }
    }

    /// For the runs `takes` says.
    const fn when(mut self, takes: fn(&Args, &dyn Fn(u32) -> u32) -> bool) -> Self {
        self.takes = takes;
        self
    }

    /// Whether the Rust does the run `h` asks for.
    pub fn takes(&self, h: &Header, word: &dyn Fn(u32) -> u32) -> bool {
        (self.takes)(&h.args, word)
    }

    /// Brings what the job reads of its image.
    pub fn bring(&self, ls: &Ls, mfc: &mut dyn LockMfc, h: &Header) {
        let Range { start, end } = self.tables;
        if start != end {
            let ea = h.image.wrapping_add(start - PLACE);
            mfc.dma(ls, start, ea, end - start, TAG, cmd::GET);
            mfc.wait_all(1 << TAG);
        }
    }

    pub fn run(&self, ls: &mut Ls, mfc: &mut dyn LockMfc, h: &Header) {
        (self.run)(ls, mfc, Fpu::current(), &h.args);
    }
}

pub const COUNT: usize = 12;

/// In the order of their kernels' switches ([`crate::ffi`]).
pub static PROGRAMS: [Program; COUNT] = [
    // vertex transform
    Program::new(
        "APH_NATIVE_VTX",
        [0x0040_B6C4, 0x0F30_0F80, 0xA784_05B0, 0],
        0x6E4E_4C4B_E7EB_ED93,
        |ls, mfc, f, &[ctx, ..]| {
            vtx_job::work(ls, mfc, f, ctx);
        },
    ),
    // tie render
    Program::new(
        "APH_NATIVE_TIE",
        [0x0040_67C4, 0x0D88_0DE0, 0x5A24_0D1E, 0],
        0x3232_7ACA_A34C_4FAB,
        |ls, mfc, f, &[ctx, ..]| tie_render::work(ls, mfc, f, ctx),
    )
    .when(|&[ctx, ..], word| !tie_render::reads_what_it_finds(ctx, word)),
    // moby prerender
    Program::new(
        "APH_NATIVE_PRERENDER",
        [0x0040_986C, 0x0788_07E0, 0x90CC_05EA, 0],
        0xEA0C_1E1A_F3F7_FE13,
        |ls, mfc, f, &[ctx, first, last, ..]| {
            moby_prerender::work(ls, mfc, f, STACK, [ctx, first, last]);
        },
    ),
    // record sort
    Program::new(
        "APH_NATIVE_SORT",
        [0x0040_E5B0, 0x03A8_E5E0, 0x0010_0360, 0],
        0xB058_1AEE_9F72_7D74,
        |ls, mfc, _, &[lists, groups, line, ..]| {
            record_sort::work(ls, mfc, STACK, [lists, groups, line]);
        },
    ),
    // moving parts
    Program::new(
        "APH_NATIVE_JOINTS",
        [0x0040_8FE8, 0x06B8_9020, 0x0008_0524, 0],
        0x5D4B_A8D1_7575_B4E8,
        |ls, mfc, f, &[list, n, ..]| joints::work(ls, mfc, f, STACK, [list, n]),
    ),
    // animation
    Program::new(
        "APH_NATIVE_SKELETON",
        [0x0040_1240, 0x0EC8_1240, 0x0040_0C34, 0x0600_0000],
        0x50C2_CDAC_6EA7_B414,
        |ls, mfc, f, &[_, list, models, ..]| skeleton::work(ls, mfc, f, [list, models]),
    )
    .when(|&[_, list, models, ..], word| !skeleton::has_code(list, models, word)),
    // cloth and other loose parts
    Program::new(
        "APH_NATIVE_CLOTH",
        [0x0040_CC4C, 0x123C_CC80, 0x000C_0EB0, 0],
        0x4A49_37B3_82EF_E16B,
        |ls, mfc, f, &[ea, ..]| cloth::work(ls, mfc, f, ea),
    ),
    // blended shapes and moving textures
    Program {
        tables: shapes::TABLES,
        ..Program::new(
            "APH_NATIVE_SHAPES",
            [0x0040_53A8, 0x1378_51A0, 0x0248_106E, 0],
            0x9A9B_09FA_F207_3247,
            |ls, mfc, f, &[models, list, done, shapes, shape_list, all_done, ..]| {
                let args = [models, list, done, shapes, shape_list, all_done];
                shapes::work(ls, mfc, f, STACK, args);
            },
        )
        .when(|&[models, list, ..], word| !shapes::has_code(models, list, word))
    },
    // dust in the air
    Program::new(
        "APH_NATIVE_DUST",
        [0x0040_70E8, 0x061C_7000, 0x0128_058A, 0],
        0x6F9F_7A11_CAF5_4D38,
        |ls, mfc, f, &[from, ..]| dust::work(ls, mfc, f, from),
    ),
    // the mobies' transform constants
    Program::new(
        "APH_NATIVE_XFORM",
        [0x0040_6944, 0x0308_6980, 0x0004_0240, 0],
        0x4C4C_37BD_2FA5_4FDD,
        |ls, mfc, _, &[descs, n, ..]| xform_consts::work(ls, mfc, [descs, n]),
    ),
    // render matrices
    Program::new(
        "APH_NATIVE_MATS",
        [0x0040_B8C4, 0x02B4_B900, 0x0004_0204, 0],
        0x2C46_911C_7002_8937,
        |ls, mfc, f, &[descs, n, ..]| {
            render_mats::work(ls, mfc, f, STACK, [descs, n]);
        },
    ),
    // water caustics
    Program::new(
        "APH_NATIVE_CAUSTICS",
        [0x0040_7504, 0x02E8_0340, 0x7204_025C, 0],
        0x8FFD_36AA_0064_0B59,
        |ls, mfc, f, &[context, slopes, ..]| caustics::work(ls, mfc, f, [context, slopes]),
    ),
];

/// What tells an image from any other: every bit of each word counts, at its place.
pub fn digest(image: &[u8]) -> u64 {
    let words = image.as_chunks::<4>().0.iter();
    words.fold(0x9E37_79B9_7F4A_7C15, |d, w| {
        let x = (d ^ u64::from(u32::from_be_bytes(*w))).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        x ^ x >> 32
    })
}

/// Which of [`PROGRAMS`] a lane has seen: where their images are, their first quadwords, and whether
/// they were right. An image is read whole the first time, when either is another, and in a new
/// level; its first quadword every time.
#[derive(Default)]
pub struct Known {
    level: u32,
    seen: [Option<(u32, [u8; 16], bool)>; COUNT],
}

impl Known {
    /// The number of the job `h` asks for among [`PROGRAMS`], when it is one and its image is the
    /// one there. `read` brings main memory, or says it can't be read so.
    pub fn find(
        &mut self,
        level: u32,
        h: &Header,
        read: impl Fn(u32, &mut [u8]) -> bool,
    ) -> Option<usize> {
        self.find_in(&PROGRAMS, level, h, read)
    }

    fn find_in(
        &mut self,
        programs: &[Program],
        level: u32,
        h: &Header,
        read: impl Fn(u32, &mut [u8]) -> bool,
    ) -> Option<usize> {
        let shape = [h.shape[0], h.shape[1], h.shape[2], h.shape[3] & !FINISHED];
        let i = programs.iter().position(|p| p.shape == shape)?;
        let mut first = [0; 16];
        if !read(h.image, &mut first) {
            return None;
        }
        if self.level != level {
            *self = Self {
                level,
                ..Self::default()
            };
        }
        let right = match self.seen[i] {
            Some((at, was, right)) if (at, was) == (h.image, first) => right,
            _ => {
                let mut image = vec![0; h.size() as usize];
                let right = read(h.image, &mut image) && digest(&image) == programs[i].digest;
                self.seen[i] = Some((h.image, first, right));
                right
            }
        };
        right.then_some(i)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use perihelion_runtime::spu::ls::LS_SIZE;

    use super::*;

    const IMAGE: u32 = 0x8000;
    const SIZE: u32 = 0x600;

    /// Main memory with a program's image, and how much was read of it.
    struct Mem(Vec<u8>, Cell<usize>);

    impl Mem {
        fn new() -> (Self, [Program; 1]) {
            let bytes = (0..0x1_0000u32).map(|i| (i * 7 + (i >> 8)) as u8);
            let mem = Self(bytes.collect(), Cell::new(0));
            let image = digest(&mem.0[IMAGE as usize..][..SIZE as usize]);
            let program = Program::new("", header().shape, image, |_, _, _, _| ());
            (mem, [program])
        }
        fn read(&self, ea: u32, to: &mut [u8]) -> bool {
            to.copy_from_slice(&self.0[ea as usize..][..to.len()]);
            self.1.set(self.1.get() + to.len());
            true
        }
    }

    fn header() -> Header {
        Header {
            shape: [0x0040_0000, (SIZE / 4) << 16, 0, 0],
            args: [1, 2, 3, 4, 5, 6, 7, 8],
            image: IMAGE,
        }
    }

    #[test]
    fn an_image_is_read_whole_once_a_level_and_wherever_it_is() {
        let (mut mem, programs) = Mem::new();
        mem.0.copy_within(0x8000..0x8600, 0x4000);
        let mut known = Known::default();
        let whole = 16 + SIZE as usize;
        for (level, image, bytes) in [
            (1, IMAGE, whole),
            (1, IMAGE, 16),
            (2, IMAGE, whole),
            (2, 0x4000, whole),
        ] {
            let h = Header { image, ..header() };
            let found = known.find_in(&programs, level, &h, |ea, to| mem.read(ea, to));
            assert_eq!((found, mem.1.take()), (Some(0), bytes), "{level} {image:X}");
        }
    }

    #[test]
    fn another_image_is_loaded() {
        for at in [0, 15, 16, 0x5FF] {
            let (mut mem, programs) = Mem::new();
            let mut known = Known::default();
            let mut find = |level, flip| {
                mem.0[(IMAGE + at) as usize] ^= flip;
                known.find_in(&programs, level, &header(), |ea, to| mem.read(ea, to))
            };
            assert_eq!(find(1, 1), None, "{at:X}");
            // Once refused, for as long as the level lasts.
            assert_eq!(find(1, 1).is_none(), at >= 16, "{at:X}");
            assert_eq!(find(2, 0), Some(0));
            // Another program where a known one was, and one that changed when the level did.
            assert_eq!(find(2, 1).is_none(), at < 16);
            assert_eq!(find(3, 0), None);
        }
    }

    #[test]
    fn a_header_that_asks_for_something_else_is_loaded() {
        let (mem, programs) = Mem::new();
        // Words that are another program's, and the mark of a slot's job that is done, which says
        // nothing new.
        for (i, bits, found) in [
            (0, 4, None),
            (1, 4, None),
            (2, 4, None),
            (3, FINISHED, Some(0)),
            (3, 1, None),
            (3, 0x0800_0000, None),
        ] {
            let mut h = header();
            h.shape[i] ^= bits;
            let got = Known::default().find_in(&programs, 1, &h, |ea, to| mem.read(ea, to));
            assert_eq!(got, found, "word {i}, {bits:X}");
        }
        // Main memory that can't be read past the channels.
        let none = Known::default().find_in(&programs, 1, &header(), |_, _| false);
        assert_eq!(none, None);
    }

    #[test]
    fn a_header_is_read_as_the_game_lays_it_out() {
        let mut store = Box::new([0; LS_SIZE]);
        let mut ls = Ls::new(&mut store);
        for i in 0..16 {
            ls.set_w(0x3_FA00 + 4 * i, 0x10 + i);
        }
        let h = Header::read(&ls, 0x3_FA00);
        assert_eq!(h.shape, [0x10, 0x11, 0x12, 0x13]);
        assert_eq!(h.args, [0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B]);
        assert_eq!(h.image, 0x1C);
    }

    /// Every program's image starts at the same place, and its memory and tables end below its stack.
    #[test]
    fn the_programs_fit_their_store() {
        for p in &PROGRAMS {
            let h = Header {
                shape: p.shape,
                ..header()
            };
            assert_eq!((p.shape[0] >> 16) * 4, PLACE, "{}", p.switch);
            let [from, size] = h.cleared();
            assert!(
                PLACE + h.size() <= from && from + size < STACK,
                "{}",
                p.switch
            );
            assert!(p.tables.end <= PLACE + h.size(), "{}", p.switch);
            let same = PROGRAMS
                .iter()
                .filter(|q| q.shape == p.shape || q.digest == p.digest);
            assert_eq!(same.count(), 1, "{}", p.switch);
        }
    }
}
