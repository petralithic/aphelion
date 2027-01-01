//! The sea (SPU job GUID 42061402, job_B04E80), the whole job: its main function at local store
//! 0x11E78.
//!
//! Every frame the waves move on: each of some forty levels has a spectrum whose phases go round,
//! and a Fourier transform makes a tile of heights of every other one ([`waves`]). Then for each view
//! and each sea it can see, the surface starts as a coarse grid round the box it is in and is made
//! finer level by level ([`surface`]), each level turned an eighth and 1.4 times as fine, adding the
//! waves of its size. Cells far enough away are drawn as they are, the nearer ones go on
//! ([`cells`]). What is drawn goes to main memory as corners, how the surface leans there, and
//! triangles.
//!
//! r3 is the job's data in main memory. The program can also make rings where something touches the
//! water and tell the game how high the sea is at places it asks about; no level seen so far does
//! either, and this doesn't.

mod cells;
mod surface;
mod waves;

use std::array::from_fn;

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use self::cells::{Heights, Marks, Place};
use self::surface::{Fade, Surface, Turned, Waves};
use self::waves::{FIFTH, SIDE, TILE_SIZE, WAVES, WHOLE, over, root2, tile_rows};
use super::fields::{
    LockMfc, byte, from_int, from_uint, gt, half, heap_take, set_byte, set_half, to_int,
};
use super::lanes::{HALF, ONE, SIGN};
use super::physics::load::{get_as, put_as};
use super::spu_ops::{Regs, W};

/// Where the job brings what it works on.
const ROOM: u32 = 0x1_33A0;
const ROOM_SIZE: u32 = 0x2_8000;
/// The line of main memory the job shares with others.
const LINE: u32 = 0x3_D000;

/// The job's data, and in it what's used here.
const DATA: u32 = 0x3_BEA0;
const DATA_SIZE: u32 = 0x380;
/// Where the job says how long it took, in local store and in its last PUT.
pub const TIME: (u32, usize) = (DATA + data::TOOK, data::TOOK as usize);
mod data {
    /// The camera: how the view turns the world, its place, and its four side planes.
    pub const CAMERA_TURN: u32 = 0;
    pub const CAMERA: u32 = 0x80;
    pub const SIDES: u32 = 0xA0;
    /// Whether a sea was drawn, for each of them.
    pub const DRAWN: u32 = 0x102;
    pub const DRAWN_STEP: u32 = 272;
    /// How many seas there are, the views, and the last view's number.
    pub const SEAS: u32 = 0x220;
    pub const VIEWS: u32 = 0x224;
    pub const LAST_VIEW: u32 = 0x238;
    /// How long the job took.
    pub const TOOK: u32 = 0x240;
    pub const PICTURES: u32 = 0x248;
    pub const HOLES: u32 = 0x24C;
    pub const SLOPES: u32 = 0x250;
    pub const TURNS: u32 = 0x254;
    /// The frame's memory.
    pub const MEMORY: u32 = 0x25C;
    /// The time that passed.
    pub const CLOCK: u32 = 0x264;
    pub const SHARP: u32 = 0x268;
    /// How far from the camera cells are made finer.
    pub const FAR: u32 = 0x26C;
    /// A cell's size at first, what heights are drawn in, and the most corners a grid may have.
    pub const CELL: u32 = 0x270;
    pub const HIGH: u32 = 0x274;
    pub const MOST: u32 = 0x278;
    /// Whether any sea was drawn.
    pub const ANY_DRAWN: u32 = 0x290;
    /// How much wider than its cells a finer grid is, and the border of one that didn't fit.
    pub const MARGIN: u32 = 0x292;
    pub const BORDER: u32 = 0x293;
    pub const GRIDS: u32 = 0x296;
    pub const HOLE_COUNT: u32 = 0x298;
    /// The level whose slopes are kept apart.
    pub const ALONE: u32 = 0x299;
    pub const TABLE: u32 = 0x29C;
    pub const PARTS: u32 = 0x2A0;
    pub const TILES: u32 = 0x2A4;
    pub const AMPLITUDES: u32 = 0x2A8;
    pub const PHASES: u32 = 0x2AC;
    pub const RATES: u32 = 0x2B0;
    pub const SPECTRA: u32 = 0x2B4;
    pub const LEVELS: u32 = 0x2B8;
    pub const SIDE: u32 = 0x2B9;
    pub const WAVES: u32 = 0x2BA;
    /// The rings where something touched the water: their list, the memory for them, how long they
    /// last, how strong they are, and how many there may be.
    pub const RINGS: u32 = 0x2BC;
    pub const RING_MEMORY: u32 = 0x2C4;
    pub const RING_LIFE: u32 = 0x2DC;
    pub const RING_START: u32 = 0x2F4;
    pub const LIFE_LESS: u32 = 0x30C;
    pub const LIFE_LESS_ELSE: u32 = 0x310;
    pub const START_MORE: u32 = 0x314;
    pub const START_LESS: u32 = 0x318;
    pub const RING_ROOM: u32 = 0x31C;
    pub const RING_MOST: u32 = 0x31E;
    pub const RINGS_TAKEN: u32 = 0x320;
    pub const RING_KIND: u32 = 0x322;
    pub const RINGS_ON: u32 = 0x32D;
    /// How much further than the view's sides cells are kept.
    pub const WIDER: u32 = 0x33C;
}

/// A view, as it is in main memory: what's here, its rings and its seas.
const VIEW: u32 = 0x3_C220;
const VIEW_STEP: u32 = 0xF40;
mod view {
    pub const SIZE: u32 = 0xF0;
    /// The sea's box: its low corner and how big it is.
    pub const BOX: u32 = 0;
    pub const BOX_SIZE: u32 = 0x10;
    /// How high the waves are, and the first level with any.
    pub const HIGH: u32 = 0xD0;
    pub const FIRST: u32 = 0xD4;
    /// How many places the game asks about.
    pub const ASKED: u32 = 0xDE;
    pub const ON: u32 = 0xE2;
    /// The rings: a list for each level pair, how many are in it, and how many wait to be added.
    pub const RINGS: u32 = 0xF0;
    pub const RINGS_SIZE: u32 = 0x2F0;
    pub const RING_LISTS: std::ops::Range<u32> = 0x50..0xA0;
    pub const NEW_RINGS: u32 = 0x2E4;
    pub const SEAS: u32 = 0x3E0;
}

/// A sea as a view sees it.
const SEA: u32 = 0x3_C310;
mod seen {
    pub const SIZE: u32 = 0x5B0;
    /// For each level: where its grid starts, where its corners, slopes and triangles went, and how
    /// many triangles and corners there are.
    pub const PLACES: u32 = 0;
    pub const CORNERS: u32 = 0x280;
    pub const LEANS: u32 = 0x320;
    pub const FANS: u32 = 0x3C0;
    pub const RINGS: u32 = 0x460;
    pub const FAN_COUNTS: u32 = 0x4B0;
    pub const CORNER_COUNTS: u32 = 0x500;
    pub const GRID_SIZES: u32 = 0x550;
    /// How high over the sea the camera is, whether that isn't in a hole, and whether the sea is on;
    /// after, whether any of it was drawn.
    pub const CAMERA_HEIGHT: u32 = 0x5A0;
    pub const WET: u32 = 0x5A4;
    pub const ON: u32 = 0x5A5;
}

/// The most levels a sea's lists have room for.
const MOST_GRIDS: u32 = 40;
/// The first grid's widest, and the part of it in the box.
const WIDEST: i32 = 80;

/// The part of local store the job leaves different from the lifted code: what it works in and its
/// stack. Nothing reads it once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    ROOM..r1.wrapping_add(0x20)
}

/// The bytes the job works in, [`ROOM`] and on.
fn room<'a>(ls: &'a Ls) -> &'a [u8; ROOM_SIZE as usize] {
    // SAFETY: inside the store, which only this thread has, and changes through `&mut Ls` or by
    // commands that take it.
    unsafe { &*ls.as_ptr().add(ROOM as usize).cast() }
}

fn room_mut<'a>(ls: &'a mut Ls) -> &'a mut [u8; ROOM_SIZE as usize] {
    // SAFETY: as above, and `Ls` holds a pointer it may write by.
    unsafe { &mut *ls.as_ptr().cast_mut().add(ROOM as usize).cast() }
}

/// The words the job brought to [`ROOM`], as many as `to` has.
fn words(ls: &Ls, to: &mut [u32]) {
    words_of(room(ls).as_chunks().0, to);
}

fn words_of(from: &[[u8; 4]], to: &mut [u32]) {
    for (to, word) in to.iter_mut().zip(from) {
        *to = u32::from_be_bytes(*word);
    }
}

/// Puts `words` in [`ROOM`], `at` words in.
fn store(ls: &mut Ls, at: usize, words: &[u32]) {
    let to = &mut room_mut(ls).as_chunks_mut().0[at..][..words.len()];
    for (to, word) in to.iter_mut().zip(words) {
        *to = word.to_be_bytes();
    }
}

/// A place where the sea has a hole: a line of points.
struct Hole {
    /// The sea and the level it is for.
    sea: u32,
    level: u32,
    from: [u32; 2],
    along: bool,
    count: u32,
}

/// The grids that stand straight, and those between, which are turned an eighth.
#[derive(Clone, Copy)]
struct Kind {
    ways: [W; 2],
    cell: u32,
    /// One over it.
    per: u32,
}

struct Job<'a> {
    f: Fpu,
    holes: &'a [Hole],
    surface: Surface,
    marks: Marks,
    room: Room,
}

/// What a level is drawn with, and its waves, each row with its first few again at its end.
#[derive(Default)]
struct Room {
    /// How the surface leans at the corners, and those.
    corners: [Vec<u32>; 2],
    fans: Vec<[u16; 16]>,
    tile: Vec<u32>,
}

/// How far along a sea's levels are.
struct Grid {
    level: u32,
    kinds: [Kind; 2],
    place: Place,
    /// Where in the waves' tile the grid starts.
    tile: [u32; 2],
    /// The camera is over the grid.
    under_camera: bool,
}

impl Grid {
    const fn straight(&self) -> bool {
        self.level & 1 == 0
    }

    const fn kind(&self) -> &Kind {
        &self.kinds[(self.level & 1) as usize]
    }

    /// The first, round the box from `low` to `high`; and the part of it that is in the box.
    fn new(f: Fpu, ls: &Ls, low: W, high: W) -> (Self, [i32; 2], [i32; 2]) {
        const EIGHTH: u32 = 0x3F35_04F3;
        let cell = ls.w(DATA + data::CELL);
        let per = 0x7F00_0000_u32.wrapping_sub(cell);
        let [turned, turned_per] = [cell, per].map(|x| f.fm(x, EIGHTH));
        let kinds = [
            Kind {
                ways: [[ONE, 0, 0, 0], [0, 0, ONE, 0]],
                cell,
                per,
            },
            Kind {
                ways: [[EIGHTH, 0, EIGHTH, 0], [EIGHTH | SIGN, 0, EIGHTH, 0]],
                cell: turned,
                per: f.fa(turned_per, turned_per),
            },
        ];
        // To whole cells.
        let whole = f.fm(cell, WHOLE);
        let flat = |x: u32| [x, 0, x, 0];
        let snap = |q: W| -> W { from_fn(|i| f.fs(f.fa(q[i], flat(whole)[i]), flat(whole)[i])) };
        let border = f.fm(cell, 8.0_f32.to_bits());
        let from: W = {
            let low = snap(low);
            from_fn(|i| f.fs(low[i], flat(border)[i]))
        };
        let end = snap(high);
        let size = [0, 2].map(|i| {
            let wide = f.fs(f.fa(f.fa(cell, end[i]), border), from[i]);
            to_int(f.fm(wide, per), 0).cast_signed()
        });
        let inner = size.map(|n| {
            if (n + 8) & -8 > WIDEST {
                WIDEST - 16
            } else {
                n - 15
            }
        });
        let size = size.map(|n| ((n + 8) & -8).min(WIDEST));
        let grid = Self {
            level: 0,
            kinds,
            place: Place {
                from,
                steps: Self::steps(f, true, cell),
            },
            tile: [0; 2],
            under_camera: true,
        };
        (grid, size, inner)
    }

    /// From one corner to the next, across and along, by the straight grids' cell: a turned one
    /// steps as far both ways as the next straight one does.
    fn steps(f: Fpu, straight: bool, cell: u32) -> [W; 2] {
        let cell = f.fm(cell, ONE);
        if straight {
            [[cell, 0, 0, 0], [0, 0, cell, 0]]
        } else {
            [[cell, 0, cell, 0], [cell ^ SIGN, 0, cell, 0]]
        }
    }

    /// Goes on to the next level, whose grid starts at the corner `at` of this one (0x10668).
    fn next(&mut self, f: Fpu, at: [i32; 2]) {
        let kind = &mut self.kinds[(self.level & 1) as usize];
        kind.per = f.fa(kind.per, kind.per);
        kind.cell = f.fm(kind.cell, HALF);
        self.level += 1;
        let [x, y] = at.map(|n| from_int(n.cast_unsigned()));
        let Place { from, steps } = self.place;
        self.place = Place {
            from: from_fn(|i| f.fa(f.fma(x, steps[0][i], f.fm(y, steps[1][i])), from[i])),
            steps: Self::steps(f, self.straight(), self.kinds[0].cell),
        };
        let [x, y] = from_fn(|i| self.tile[i].wrapping_add_signed(at[i]));
        self.tile = if self.straight() {
            [x.wrapping_sub(y), x.wrapping_add(y)]
        } else {
            [x.wrapping_add(y), y.wrapping_sub(x)]
        }
        .map(|n| n % SIDE as u32);
    }
}

/// The view's planes: how far to go on with finer cells, and its sides.
fn planes(ls: &Ls, f: Fpu, cell: u32, last: bool) -> [W; 5] {
    let q = |at: u32| ls.q(DATA + at).0;
    let wider = f.fm(ls.w(DATA + data::WIDER), cell);
    let mut planes = [[0; 4]; 5];
    let ahead: [u32; 3] = from_fn(|i| ls.w(DATA + data::CAMERA_TURN + 16 * i as u32 + 8));
    let camera = q(data::CAMERA);
    let parts: [u32; 3] = from_fn(|i| f.fm(ahead[i], camera[i]));
    let far = if last {
        cell
    } else {
        f.fm(f.fm(ls.w(DATA + data::FAR), cell), 0x3C00_0000)
    };
    let off = f.fa(far, f.fa(f.fa(parts[0], parts[1]), parts[2]));
    let [x, y, z] = ahead.map(|x| x ^ SIGN);
    planes[0] = [x, y, z, off];
    for (i, plane) in planes[1..].iter_mut().enumerate() {
        *plane = q(data::SIDES + 16 * i as u32);
        plane[3] = f.fma(wider, plane[1] & !SIGN, plane[3]);
    }
    planes
}

/// How this level's waves fade in (0x10E80).
fn fade(f: Fpu, ls: &Ls, grid: &Grid) -> Fade {
    let far = ls.w(DATA + data::FAR);
    let part = |level: u32| root2(-level.cast_signed());
    let near = f.fm(far, part(grid.level));
    let wide = f.fms(far, part(grid.level - 1), near);
    let start = f.fma(wide, 0x3F40_0000, near);
    let share = over(f, ONE, f.fs(f.fma(wide, 0x3E80_0000, near), start));
    // How deep in the view a way goes.
    let turn = |i: u32| ls.w(DATA + data::CAMERA_TURN + 16 * i + 8);
    let deep = |v: W| {
        let one = f.fma(turn(2), v[2], f.fm(turn(0), v[0]));
        f.fa(one, f.fma(turn(3), v[3], f.fm(turn(1), v[1])))
    };
    let [across, along] = grid.place.steps.map(|step| f.fm(share, deep(step)));
    Fade {
        start: f.fm(share, f.fs(deep(grid.place.from), start)),
        across,
        along,
        height: f.fm(share, turn(1)),
    }
}

impl Job<'_> {
    /// How much the surface leans by the grid's ways, for the light.
    fn ways(&self, ls: &Ls, grid: &Grid) -> [[u32; 2]; 2] {
        let f = self.f;
        let kind = grid.kind();
        let high = over(f, FIFTH, ls.w(VIEW + view::HIGH));
        let share = f.fm(high, over(f, HALF, kind.cell));
        kind.ways
            .map(|way| [way[0], way[2]].map(|x| f.fm(x, share)))
    }

    /// Sends off this level's cells that are drawn as they are (0xF678).
    fn send(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, grid: &Grid) {
        let f = self.f;
        let level = grid.level;
        let memory = ls.w(DATA + data::MEMORY);
        let share = over(f, FIFTH, ls.w(VIEW + view::HIGH));
        let heights = Heights {
            drawn: &self.surface.drawn,
            share: f.fm(share, ls.w(DATA + data::HIGH)),
            leaning: if self.surface.flat {
                &self.surface.drawn
            } else {
                &self.surface.full
            },
            ways: self.ways(ls, grid),
            highest: self.surface.highest,
        };
        let Room { corners, fans, .. } = &mut self.room;
        let count = self.marks.pack(f, &heights, corners);
        let words = count.next_multiple_of(4);
        let size = 4 * words as u32;
        for (corners, list) in corners.iter_mut().zip([seen::LEANS, seen::CORNERS]) {
            corners[count..words].fill(0);
            let to = heap_take(ls, mfc, memory, size, 128, LINE);
            store(ls, 0, &corners[..words]);
            put_as(ls, mfc, ROOM, to, size, 0);
            ls.set_w(SEA + list + 4 * level, to);
        }
        set_half(ls, SEA + seen::CORNER_COUNTS + 2 * level, count as u32);

        let rows = self.marks.size[1];
        let middle = (rows / 2).next_multiple_of(4);
        fans.clear();
        let parts = [0..middle, middle..rows].map(|rows| {
            let first = fans.len();
            self.marks.fans(rows, fans);
            first..fans.len()
        });
        let corners = 16 * fans.len() as u32;
        let mut to = heap_take(ls, mfc, memory, 2 * corners, 128, LINE);
        ls.set_w(SEA + seen::FANS + 4 * level, to);
        for part in parts {
            let part = fans[part].as_flattened();
            for (to, corner) in room_mut(ls).as_chunks_mut().0.iter_mut().zip(part) {
                *to = corner.to_be_bytes();
            }
            let size = 2 * part.len() as u32;
            put_as(ls, mfc, ROOM, to, size, 0);
            to = to.wrapping_add(size);
        }
        set_half(ls, SEA + seen::FAN_COUNTS + 2 * level, corners);
        if count != 0 && corners != 0 {
            set_byte(ls, SEA + seen::ON, 1);
        }
    }

    /// How high over the surface the camera is, where the grid goes that far (0xED38).
    fn camera(&self, ls: &mut Ls, grid: &mut Grid) {
        let f = self.f;
        if !grid.under_camera {
            return;
        }
        let camera = ls.q(DATA + data::CAMERA).0;
        let Place { from, steps } = grid.place;
        let [x, z] = [0, 2].map(|i| f.fs(camera[i], from[i]));
        let [[ax, _, az, _], [bx, _, bz, _]] = steps;
        let share = over(f, ONE, f.fms(ax, bz, f.fm(bx, az)));
        let across = f.fm(share, f.fms(bz, x, f.fm(bx, z)));
        let along = f.fm(share, f.fms(ax, z, f.fm(az, x)));
        let size = self.surface.size;
        grid.under_camera = [across, along].into_iter().zip(size).all(|(at, size)| {
            let last = from_int((size as u32).wrapping_sub(5));
            !gt(4.0_f32.to_bits(), at) && gt(last, at)
        });
        if !grid.under_camera {
            return;
        }
        let [i, j] = [across, along].map(|x| to_int(x, 0));
        let [u, v] = [f.fs(across, from_int(i)), f.fs(along, from_int(j))];
        let at = |di: u32, dj: u32| {
            self.surface.drawn[((j + dj) as usize) * size[0] + (i + di) as usize]
        };
        let [a, b, c, d] = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
        let rest = |x: u32| f.fs(ONE, x);
        // From `corner`, a part of the way to each of its neighbours.
        let on = |[p, to_p]: [u32; 2], [q, to_q]: [u32; 2], corner: u32| {
            let near = f.fma(q, f.fs(to_q, corner), corner);
            f.fma(p, f.fs(to_p, corner), near)
        };
        let height = if (i ^ j) & 1 == 0 {
            if gt(across, along) {
                on([v, d], [rest(u), a], b)
            } else {
                on([rest(v), a], [u, d], c)
            }
        } else {
            // The game means to take the other half of these cells apart too, but asks whether the
            // place in the whole grid is under 1, which it never is this far in.
            across_corner(d, [u, f.fs(c, d)], [v, f.fs(b, d)])
        };
        let over = f.fs(camera[1], f.fa(height, ls.w(VIEW + view::BOX + 4)));
        ls.set_w(SEA + seen::CAMERA_HEIGHT, over);
    }

    /// Takes this level's holes out of the grid (0xFCE8).
    fn dig(&mut self, ls: &mut Ls, grid: &Grid) {
        let f = self.f;
        let id = ls.w(VIEW + view::BOX) ^ ls.w(VIEW + view::BOX + 8);
        let kind = grid.kind();
        let cell = kind.cell;
        let low = [0, 2].map(|i| grid.place.from[i]);
        let size = self.marks.size;
        let high: [u32; 2] = from_fn(|i| f.fma(from_uint(size[i] as u32), cell, low[i]));
        let camera = [0, 8].map(|at| ls.w(DATA + data::CAMERA + at));
        let two = f.fa(cell, cell);
        for hole in self.holes {
            if hole.sea != id || hole.level != grid.level {
                continue;
            }
            let mut at = hole.from;
            for _ in 0..hole.count {
                if (0..2).all(|i| gt(high[i], at[i]) && !gt(low[i], at[i])) {
                    let [x, y] = from_fn(|i| to_int(f.fm(f.fs(at[i], low[i]), kind.per), 0));
                    self.marks.take_out(x as usize, y as usize);
                    if (0..2).all(|i| {
                        !gt(f.fs(at[i], cell), camera[i]) && gt(f.fa(at[i], cell), camera[i])
                    }) {
                        set_byte(ls, SEA + seen::WET, 0);
                    }
                }
                let along = usize::from(hole.along);
                at[along] = f.fa(at[along], two);
                at[1 - along] = f.fa(at[1 - along], 0);
            }
        }
    }

    /// One sea in one view, level by level (0x106F0).
    fn draw(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc) {
        let f = self.f;
        let low = ls.q(VIEW + view::BOX).0;
        let size = ls.q(VIEW + view::BOX_SIZE).0;
        let high: W = from_fn(|i| f.fa(low[i], size[i]));
        let (mut grid, size, inner) = Grid::new(f, ls, low, high);
        let keep_place = |ls: &mut Ls, grid: &Grid, [w, h]: [usize; 2]| {
            ls.set_q(SEA + seen::PLACES + 16 * grid.level, Q(grid.place.from));
            let size = (w as u32) << 8 | h as u32;
            set_half(ls, SEA + seen::GRID_SIZES + 2 * grid.level, size);
        };
        let size = size.map(|n| n.max(0) as usize);
        keep_place(ls, &grid, size);
        for at in (0..80).step_by(4) {
            ls.set_w(SEA + seen::FAN_COUNTS + at, 0);
            ls.set_w(SEA + seen::CORNER_COUNTS + at, 0);
        }
        let over_box = f.fs(ls.w(DATA + data::CAMERA + 4), low[1]);
        ls.set_w(SEA + seen::CAMERA_HEIGHT, over_box);
        set_byte(ls, SEA + seen::WET, 1);
        set_byte(ls, SEA + seen::ON, 0);
        self.surface.flat(size);
        self.marks.start(size, inner);

        let last = byte(ls, DATA + data::GRIDS) - 1;
        let first_waves = ls.w(VIEW + view::FIRST).cast_signed();
        let tiles = ls.w(DATA + data::TILES);
        loop {
            let level = grid.level;
            let planes = planes(ls, f, grid.kind().cell, level == last);
            if grid.straight() {
                let per = grid.kind().per;
                let cells = |q: W, up: bool| {
                    [0, 2].map(|i| {
                        let at = f.fm(f.fs(q[i], grid.place.from[i]), per);
                        if up {
                            let down = to_int(at, 0);
                            (down + u32::from(gt(at, from_int(down)))).cast_signed()
                        } else {
                            f.fma(f.fs(q[i], grid.place.from[i]), per, WHOLE)
                                .wrapping_sub(WHOLE)
                                .cast_signed()
                        }
                    })
                };
                self.marks.edge(cells(low, false), cells(high, true));
                if level != 0 {
                    self.dig(ls, &grid);
                }
            }
            let Surface { drawn, highest, .. } = &self.surface;
            self.marks.choose(f, drawn, *highest, &grid.place, &planes);
            self.send(ls, mfc, &grid);
            self.camera(ls, &mut grid);
            if level != 0 && level == last {
                return;
            }
            let margin = byte(ls, DATA + data::MARGIN).cast_signed();
            let Some((at, size)) = self.marks.finer(grid.straight(), margin) else {
                return;
            };
            let most = ls.w(DATA + data::MOST).cast_signed();
            let [w, mut h] = size;
            while w * h > most {
                h -= 4;
            }
            let cut = h != size[1];
            let size = [w, h].map(|n| n as usize);

            grid.next(f, at);
            let level = grid.level;
            let turned = Turned {
                at,
                straight: grid.straight(),
            };
            let mut waves = None;
            if grid.straight() && first_waves <= level.cast_signed() {
                let from = tiles.wrapping_add(level * TILE_SIZE);
                get_as(ls, mfc, ROOM, from, TILE_SIZE, 0);
                let tile = &mut self.room.tile;
                tile_rows(ls, tile);
                waves = Some(Waves {
                    tile,
                    at: grid.tile.map(|n| n as usize),
                    high: ls.w(VIEW + view::HIGH),
                });
            }
            let sharp = ls.w(DATA + data::SHARP);
            let fade = fade(f, ls, &grid);
            self.surface
                .refine(f, turned, size, sharp, waves.as_ref(), &fade);
            self.marks.refine(turned, size);
            if cut {
                self.marks.border(byte(ls, DATA + data::BORDER) as usize);
            }
            keep_place(ls, &grid, size);
        }
    }
}

/// `corner` and a part of the way to each of its neighbours, `away` from it: in double precision,
/// rounded to the nearest whatever the host's float mode is.
fn across_corner(corner: u32, a: [u32; 2], b: [u32; 2]) -> u32 {
    /// Fixed point, with this many bits of fraction.
    const BITS: i32 = 100;
    let fixed = |x: u32, bits: i32| -> i128 {
        let e = (x >> 23 & 0xFF) as i32;
        if e == 0 {
            return 0;
        }
        let m = i128::from(x & 0x7F_FFFF | 0x80_0000);
        let up = e - 150 + bits;
        let m = if up >= 0 {
            m << up.min(100)
        } else {
            m >> (-up).min(127)
        };
        if x >> 31 != 0 { -m } else { m }
    };
    let part = |[share, away]: [u32; 2]| {
        ((1 << (BITS / 2)) - fixed(share, BITS / 2)) * fixed(away, BITS / 2)
    };
    let sum = fixed(corner, BITS) + part(a) + part(b);
    if sum == 0 {
        return 0;
    }
    let size = sum.unsigned_abs();
    let spare = 128 - 24 - size.leading_zeros() as i32;
    let (mut m, mut e) = if spare > 0 {
        let (whole, rest) = (size >> spare, size & ((1 << spare) - 1));
        let half = 1 << (spare - 1);
        let up = rest > half || rest == half && whole & 1 == 1;
        (whole + u128::from(up), spare)
    } else {
        (size << -spare, spare)
    };
    if m == 1 << 24 {
        m >>= 1;
        e += 1;
    }
    let sign = if sum < 0 { SIGN } else { 0 };
    sign | ((e - BITS + 150) as u32) << 23 | m as u32 & 0x7F_FFFF
}

/// Keeps the rings' books: there are none, but their memory is set aside and how long one lasts
/// follows how many there were (0xDE00).
fn rings(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu) {
    const RING_SIZE: u32 = 0x360;
    let at = |at: u32| DATA + at;
    if byte(ls, at(data::RINGS_ON)) == 0 {
        return;
    }
    let count = half(ls, at(data::RING_ROOM));
    let memory = ls.w(at(data::MEMORY));
    let to = heap_take(ls, mfc, memory, count * RING_SIZE, 128, LINE);
    ls.set_w(at(data::RING_MEMORY), to);
    let list = ls.w(at(data::RINGS));
    get_as(ls, mfc, ROOM, list, 16 * count, 0);
    let views = ls.w(at(data::VIEWS));
    let after = ROOM + 16 * count;
    for i in 0..=ls.w(at(data::LAST_VIEW)).cast_signed() {
        let from = views.wrapping_add(VIEW_STEP * i.cast_unsigned());
        get_as(ls, mfc, VIEW, from, view::SIZE, 0);
        if byte(ls, VIEW + view::ON) & 1 != 0 {
            let from = from.wrapping_add(view::RINGS);
            get_as(ls, mfc, after, from, view::RINGS_SIZE, 0);
            put_as(ls, mfc, after, from, view::RINGS_SIZE, 0);
        }
    }
    put_as(ls, mfc, ROOM, list, 16 * count, 0);
    let [taken, most] = [data::RINGS_TAKEN, data::RING_MOST].map(|n| half(ls, at(n)));
    let [life, start] = [data::RING_LIFE, data::RING_START].map(|n| ls.w(at(n)));
    let least = |a: u32, b: u32| if gt(a, b) { b } else { a };
    let (life, start) = if taken > most {
        let less = if half(ls, at(data::RING_KIND)) == 0 {
            data::LIFE_LESS_ELSE
        } else {
            data::LIFE_LESS
        };
        let more = over(f, from_uint(taken - most), from_uint(most));
        let share = f.fnms(more, ls.w(at(less)), ONE);
        (
            least(f.fm(share, life), 3.0_f32.to_bits()),
            f.fm(start, ls.w(at(data::START_LESS))),
        )
    } else {
        let more = f.fm(start, ls.w(at(data::START_MORE)));
        (10.0_f32.to_bits(), least(more, HALF))
    };
    ls.set_w(at(data::RING_LIFE), life);
    ls.set_w(at(data::RING_START), start);
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit, the waves are as many
/// as it knows, and nothing touches the water or asks how high it is. `word` reads main memory.
pub fn supported(r: &Regs, word: impl Fn(u32) -> u32) -> bool {
    let [r1, from] = [1, 3].map(|i: usize| r[i][0]);
    let there = r1 & 15 == 0 && (0x3_F000..0x3_FFE0).contains(&r1) && from & 15 == 0 && from != 0;
    if !there {
        return false;
    }
    let byte = |ea: u32| word(ea & !3) >> (24 - 8 * (ea & 3)) & 0xFF;
    let half = |ea: u32| word(ea & !3) >> (16 - 8 * (ea & 2)) & 0xFFFF;
    let known = byte(from + data::SIDE) == SIDE as u32
        && byte(from + data::WAVES) == WAVES as u32
        && (1..=MOST_GRIDS).contains(&byte(from + data::GRIDS))
        && (6400..=9216).contains(&word(from + data::MOST));
    let views = word(from + data::VIEWS);
    known
        && (0..=word(from + data::LAST_VIEW).cast_signed()).all(|i| {
            let view = views.wrapping_add(VIEW_STEP * i.cast_unsigned());
            byte(view + view::ON) & 1 == 0
                || half(view + view::ASKED) == 0
                    && word(view + view::FIRST) != 0
                    && half(view + view::RINGS + view::NEW_RINGS) == 0
                    && view::RING_LISTS
                        .step_by(4)
                        .all(|at| word(view + view::RINGS + at) == 0)
        })
}

/// The job (0x11E78).
pub fn run(ls: &mut Ls, r: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let from = r[3][0];
    get_as(ls, mfc, DATA, from, DATA_SIZE, 0);
    let clock = mfc.clock();
    waves::move_on(ls, mfc, f);
    waves::heights(ls, mfc, f);
    waves::pictures(ls, mfc, f);
    rings(ls, mfc, f);

    let seas = ls.w(DATA + data::SEAS);
    let drawn = |i: u32| DATA + data::DRAWN + data::DRAWN_STEP * i;
    set_byte(ls, DATA + data::ANY_DRAWN, 0);
    for i in 0..seas {
        set_byte(ls, drawn(i), 0);
    }
    let holes = holes(ls, mfc);
    let mut job = Job {
        f,
        holes: &holes,
        surface: Surface::default(),
        marks: Marks::default(),
        room: Room::default(),
    };
    let views = ls.w(DATA + data::VIEWS);
    for i in 0..=ls.w(DATA + data::LAST_VIEW).cast_signed() {
        let view = views.wrapping_add(VIEW_STEP * i.cast_unsigned());
        get_as(ls, mfc, VIEW, view, view::SIZE, 0);
        if byte(ls, VIEW + view::ON) & 1 == 0 {
            continue;
        }
        for i in 0..seas {
            let from = view.wrapping_add(view::SEAS + seen::SIZE * i);
            get_as(ls, mfc, SEA + seen::ON, from.wrapping_add(seen::ON), 1, 0);
            if byte(ls, SEA + seen::ON) == 0 {
                continue;
            }
            job.draw(ls, mfc);
            for i in 0..20 {
                ls.set_w(SEA + seen::RINGS + 4 * i, 0);
            }
            put_as(ls, mfc, SEA, from, seen::SIZE, 0);
            let on = byte(ls, SEA + seen::ON);
            for at in [drawn(i), DATA + data::ANY_DRAWN] {
                set_byte(ls, at, byte(ls, at) | on);
            }
        }
    }
    let took = clock.wrapping_sub(mfc.clock());
    ls.set_w(DATA + data::TOOK, took);
    put_as(ls, mfc, DATA, from, DATA_SIZE, 0);
}

/// The level's holes in its seas.
fn holes(ls: &mut Ls, mfc: &mut dyn LockMfc) -> Vec<Hole> {
    let count = byte(ls, DATA + data::HOLE_COUNT);
    if count != 0 {
        let from = ls.w(DATA + data::HOLES);
        get_as(ls, mfc, ROOM, from, 16 * count, 0);
    }
    (0..count)
        .map(|i| {
            let at = ROOM + 16 * i;
            Hole {
                from: [ls.w(at), ls.w(at + 4)],
                sea: ls.w(at + 8),
                level: byte(ls, at + 12),
                along: byte(ls, at + 13) != 0,
                count: byte(ls, at + 14),
            }
        })
        .collect()
}

const _: () = assert!(ROOM + ROOM_SIZE < DATA);
