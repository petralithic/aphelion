//! The particle job's modules that draw: for each view, what the graphics chip needs set, the
//! vertices' layout and one draw.
//!
//! A module is called with the job's function table (r3), its table of graphics commands (r4),
//! the particles' emitter (r5) and the shared constants (r6). The vertices themselves are
//! already in main memory, in the frame's heap. Some modules also work out how a sprite is
//! turned, and put that among the commands for the vertices to share.

use crate::jobs::simd::map;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::behind::behind;
use super::commands::{Commands, RECORD};
use super::pack::{cut_halves, from_half, halves};
use super::parent::{face_out, face_rows, inverse, mul4, rows, splat, turn, words};
use crate::jobs::fields::LockMfc;
use crate::jobs::lanes::{Lanes, ONE, SIGN, run};
use crate::jobs::spu_ops::{Regs, W};

/// What sets one drawing module apart from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Particles as they are: the switches their programs are run with, how many textures, from
    /// the emitter's first, and whether the vertices have a stream of where in the texture's
    /// strip they are.
    Plain(u32, u32, bool),
    /// Particles that all face one way.
    Facing,
    /// One sprite for the whole emitter: always to the view, turned by the emitter, or along it.
    ToView,
    Turned,
    Along,
    /// A small mesh at every particle.
    Mesh,
    /// Trails, a strip each.
    Trails,
    /// Strips from each particle to the next: one, or a beam's, with two sides.
    Ribbon,
    Beam,
    /// Particles that bend the picture behind them.
    Bent,
    /// [`Look::Plain`], or a record a particle for the game to draw.
    Queued,
    /// Curves from the holder to the emitter, bent by the programs.
    Curve,
}

/// The drawing modules in Rust, by where they are in the executable.
pub const MODULES: [(u32, Look); 15] = [
    (0xBC_5480, Look::Along),
    (0xBC_5B00, Look::Turned),
    (0xBC_6180, Look::ToView),
    (0xBC_6780, Look::Plain(0x2002, 1, true)),
    (0xBC_6D80, Look::Plain(0x2001, 1, false)),
    (0xBC_7300, Look::Facing),
    (0xBC_7B80, Look::Bent),
    (0xBC_8180, Look::Plain(0x0801, 2, false)),
    (0xBC_8700, Look::Plain(0x2401, 3, false)),
    (0xBC_8C80, Look::Trails),
    (0xBC_9480, Look::Beam),
    (0xBC_A600, Look::Ribbon),
    (0xBC_B480, Look::Mesh),
    (0xBC_BD80, Look::Curve),
    (0xBC_CA80, Look::Queued),
];

/// In the emitter: its settings and, a word on, what holds its batch; the frame's heap, and what
/// the holder's addresses count from; its textures; its frame's rows.
const SETTINGS: u32 = 0xB30;
const BATCH: u32 = 0x120;
const HEAP: u32 = 0x9C0;
const TEXTURES: u32 = 0x700;
/// Records to copy, for a module that queues them.
const FIRST_RECORD: u32 = 0x7A0;
const ROWS: u32 = 0x120;
/// In the holder of a batch: its own rows, and the place of a lone sprite.
const OWN_ROWS: u32 = 0x30;
const PLACE: u32 = 0xB0;
/// In the settings' first word: the holder's rows are in the emitter's frame.
const IN_FRAME: u32 = 32;
/// In the shared constants: 0 when nothing is to be drawn, and 0 when no trail is; the trails.
pub const DRAWS: u32 = 0x2B0;
pub const TRAILS_DRAWN: u32 = 0x2A0;
pub const TRAILS: u32 = 0x280;
/// In the job's table of graphics commands: where the corners of a particle are.
const CORNERS: u32 = 0x50;
const TRIANGLES: u32 = 5;
pub const STRIP: u32 = 6;
const QUADS: u32 = 8;

const X: W = [ONE, 0, 0, 0];
const Y: W = [0, ONE, 0, 0];
const Z: W = [0, 0, ONE, 0];

/// The vertices' layout: an attribute's slot, its numbers' kind and how many, the size of a
/// vertex, how many vertices share one, and its bit in the mask of shared ones.
pub type Layout = [u8; 6];
const PLAIN: [Layout; 5] = [
    [0, 3, 3, 8, 4, 0],
    [2, 3, 1, 8, 4, 0],
    [1, 3, 1, 6, 4, 0],
    [3, 4, 4, 6, 4, 0],
    [8, 3, 1, 2, 4, 1],
];
const FACING: [Layout; 7] = [
    [0, 3, 3, 8, 4, 0],
    [5, 3, 3, 0, 1, 1],
    [6, 3, 4, 0, 1, 1],
    [2, 3, 1, 8, 4, 0],
    [1, 3, 1, 6, 4, 0],
    [3, 4, 4, 6, 4, 0],
    [8, 3, 1, 2, 4, 1],
];
const BENT: [Layout; 6] = [
    [0, 3, 3, 8, 4, 0],
    [2, 3, 1, 8, 4, 0],
    [1, 3, 1, 6, 4, 0],
    [3, 4, 4, 6, 4, 0],
    [5, 3, 1, 6, 4, 0],
    [8, 3, 1, 2, 4, 1],
];
const ONE_SPRITE: [Layout; 8] = [
    [0, 2, 3, 0, 4, 0],
    [5, 3, 3, 0, 4, 0],
    [6, 3, 4, 0, 4, 0],
    [1, 3, 1, 0, 4, 0],
    [2, 3, 1, 0, 4, 0],
    [3, 4, 4, 0, 4, 0],
    [4, 4, 4, 0, 4, 0],
    [8, 3, 1, 2, 4, 1],
];
const ALONG: [Layout; 7] = [
    [0, 3, 3, 0, 4, 0],
    [5, 3, 3, 0, 4, 0],
    [1, 3, 1, 0, 4, 0],
    [2, 3, 1, 0, 4, 0],
    [3, 4, 4, 0, 4, 0],
    [4, 4, 4, 0, 4, 0],
    [8, 3, 1, 2, 4, 1],
];

/// Trails' vertices each belong to two corners, and take where the trail is before, at and after
/// them (5 to 7).
const TRAIL: [Layout; 10] = [
    [0, 3, 3, 0, 1, 1],
    [2, 3, 1, 0, 1, 1],
    [5, 3, 3, 6, 2, 0],
    [6, 3, 3, 6, 2, 0],
    [7, 3, 3, 6, 2, 0],
    [1, 3, 1, 0, 1, 1],
    [3, 4, 4, 0, 1, 1],
    [4, 4, 4, 0, 1, 1],
    [8, 3, 1, 2, 2, 1],
    [9, 3, 1, 2, 2, 0],
];

pub const fn over_0(w: u32) -> bool {
    w.cast_signed() > 0
}

/// Where a module's things are in local store.
pub struct Drawn {
    pub emitter: u32,
    pub shared: u32,
    pub settings: u32,
    pub holder: u32,
    pub batch: u32,
    pub light: u32,
    heap: u32,
    pub corners: u32,
}

impl Drawn {
    fn new(ls: &Ls, r: &Regs) -> Self {
        let [table, emitter, shared] = [4, 5, 6].map(|i| r[i][0]);
        let w = |base: u32, offset: u32| ls.w(base.wrapping_add(offset));
        let settings = w(emitter, SETTINGS);
        let holder = w(emitter, SETTINGS + 4);
        Self {
            emitter,
            shared,
            settings,
            holder,
            batch: w(holder, BATCH),
            light: w(settings, 0x150),
            heap: w(emitter, HEAP),
            corners: w(table, CORNERS),
        }
    }

    pub fn its(&self, ls: &Ls, offset: u32) -> u32 {
        ls.w(self.settings.wrapping_add(offset))
    }

    /// The programs' constants: a matrix, how the particles fade (`last` is where its last
    /// number is in the light) and, when lit, a colour more.
    fn constants(&self, c: &Commands, matrix: [W; 4], last: u32, lit: bool) -> Vec<(u32, W)> {
        let ls = &*c.ls;
        let part = ls.w(self.emitter.wrapping_add(0x310));
        let fade = [
            c.fpu.fm(part, self.its(ls, 0x1E0)),
            self.its(ls, 0x3A0),
            self.its(ls, 0x3B0),
            ls.w(self.light.wrapping_add(last)),
        ];
        let [x, y, z, at] = matrix;
        let mut v = vec![(53, x), (54, y), (55, z), (56, at), (58, fade)];
        if lit || over_0(self.its(ls, 0x390)) {
            v.push((60, ls.q(self.settings.wrapping_add(0x3C0)).0));
        }
        v
    }

    pub fn shared_matrix(&self, ls: &Ls) -> [W; 4] {
        [0x240, 0x250, 0x260, 0x270].map(|i| ls.q(self.shared.wrapping_add(i)).0)
    }

    /// Whether the light adds its own colour.
    pub fn lit(&self, ls: &Ls) -> bool {
        over_0(ls.w(self.light.wrapping_add(0x530)))
    }

    /// Where the batch's stream at `offset` is in main memory.
    fn stream(&self, ls: &Ls, offset: u32) -> u32 {
        self.heap
            .wrapping_add(ls.w(self.batch.wrapping_add(offset)))
    }

    /// Where what the holder has at `offset` is this frame, in main memory.
    fn moved(&self, ls: &Ls, offset: u32) -> u32 {
        ls.w(self.holder.wrapping_add(offset))
            .wrapping_sub(ls.w(self.emitter))
            .wrapping_add(self.heap)
    }

    /// The vertices of the whole batch.
    fn vertices(&self, ls: &Ls) -> u32 {
        ls.w(self.batch.wrapping_add(0x10)) << 2
    }

    pub fn programs(&self, c: &mut Commands, switches: u32) {
        c.control(self.its(c.ls, 0x40) | switches);
        c.vertex_program(self.its(c.ls, 0x100));
    }

    pub fn textures(&self, c: &mut Commands, n: u32) {
        for unit in 0..n {
            c.texture(
                unit,
                self.emitter.wrapping_add(TEXTURES).wrapping_add(32 * unit),
            );
        }
    }

    pub fn four(&self, ls: &Ls, base: u32, offset: u32) -> [W; 4] {
        [0, 16, 32, 48].map(|i| ls.q(base.wrapping_add(offset + i)).0)
    }

    /// The holder's rows, in the world.
    fn turned_rows(&self, c: &Commands) -> [W; 3] {
        let own = self.four(c.ls, self.holder, OWN_ROWS);
        if self.its(c.ls, 0) & IN_FRAME == 0 {
            return [own[0], own[1], own[2]];
        }
        let frame = self.four(c.ls, self.emitter, ROWS);
        run!(c.fpu, |o| in_frame(
            o,
            [own[0], own[1], own[2]],
            v4(o, frame)
        ))
    }
}

#[inline(always)]
fn v4<L: Lanes>(_: &L, m: [W; 4]) -> [L::V; 4] {
    m.map(L::v)
}

/// `rows` by the rows of `m`, the first and third products and the others summed apart.
#[inline(always)]
fn in_frame<L: Lanes>(o: &mut L, rows: [W; 3], m: [L::V; 4]) -> [W; 3] {
    map!(rows, |v| {
        let v = L::v(v);
        let a = o.fm(m[0], splat::<0, L>(v));
        let a = o.fma(m[2], splat::<2, L>(v), a);
        let b = o.fm(m[1], splat::<1, L>(v));
        let b = o.fma(m[3], splat::<3, L>(v), b);
        words::<L>(o.fa(a, b))
    })
}

#[inline(always)]
fn product<L: Lanes>(o: &mut L, a: [W; 4], b: [W; 4]) -> [W; 4] {
    let (a, b) = (v4(o, a), v4(o, b));
    mul4(o, a, b).map(words::<L>)
}

#[inline(always)]
fn way_back<L: Lanes>(o: &mut L, m: [W; 4]) -> [W; 4] {
    let m = v4(o, m);
    inverse(o, m).map(L::w)
}

/// `a` by `b`, then by `c`.
#[inline(always)]
fn far<L: Lanes>(o: &mut L, a: W, b: W, c: W) -> W {
    let far = o.fm(L::v(a), L::v(b));
    words::<L>(o.fm(far, L::v(c)))
}

#[inline(always)]
fn away<L: Lanes>(o: &mut L, a: W) -> W {
    words::<L>(o.fm(L::v(a), L::dup(ONE | SIGN)))
}

/// A stretched sprite's front, `ahead` further out, and its back.
#[inline(always)]
fn both_ends<L: Lanes>(o: &mut L, out: W, size: W, ahead: W) -> [W; 2] {
    let far = o.fm(L::v(out), L::v(size));
    let back = o.fm(far, L::dup(0xC000_0000));
    let front = o.fma(far, L::v(ahead), far);
    [words::<L>(front), words::<L>(back)]
}

/// Runs the module at `module`; whether it's one of these and this can draw what it's asked.
/// When not, nothing has been changed.
pub fn call(ls: &mut Ls, mfc: &mut dyn LockMfc, r: &Regs, fpu: Fpu, module: u32) -> bool {
    let Some(&(_, mut look)) = MODULES.iter().find(|m| m.0 == module) else {
        return false;
    };
    let line = r[1][0].wrapping_add(0xFFFF_FC00) & !127;
    if look == Look::Queued {
        let first = ls.w(r[5][0].wrapping_add(FIRST_RECORD));
        if first != 0 {
            let d = Drawn::new(ls, r);
            let mut c = Commands { ls, mfc, line, fpu };
            queued(&d, &mut c, first, r[1][0].wrapping_sub(3040));
            return true;
        }
        look = Look::Plain(0x2001, 1, false);
    }
    let may_skip = matches!(
        look,
        Look::Plain(..) | Look::Facing | Look::Mesh | Look::Bent
    );
    if may_skip && ls.w(r[6][0].wrapping_add(DRAWS)) == 0 {
        return true;
    }
    let d = Drawn::new(ls, r);
    let chip = d.its(ls, 0x1F0);
    let mut c = Commands { ls, mfc, line, fpu };
    match look {
        Look::Plain(switches, textures, strip) => {
            plain(&d, &mut c, chip, switches, textures, strip);
        }
        Look::Facing => facing(&d, &mut c, chip),
        Look::Bent => bent(&d, &mut c, chip),
        Look::ToView | Look::Turned => one_sprite(&d, &mut c, chip, look == Look::ToView),
        Look::Along => along(&d, &mut c, chip),
        Look::Mesh => mesh(&d, &mut c, chip, r[4][0]),
        Look::Trails => trails(&d, &mut c, chip),
        Look::Ribbon | Look::Beam => super::strips::strips(&d, &mut c, chip, look == Look::Beam),
        Look::Curve => super::curves::curves(&d, &mut c),
        Look::Queued => unreachable!("drawn plain or queued above"),
    }
    true
}

fn plain(d: &Drawn, c: &mut Commands, chip: u32, switches: u32, textures: u32, strip: bool) {
    let constants = d.constants(c, d.shared_matrix(c.ls), 0x130, d.lit(c.ls));
    let mut layout = PLAIN.to_vec();
    let kind = c.byte(d.emitter.wrapping_add(0x43)) as u8;
    layout.push([4, 4, 4, kind, 4, 0]);
    if strip {
        layout.push([5, 3, 3, 6, 4, 0]);
    }
    let [places, colours, views, strips] = [0x160, 0x170, 0x180, 0x190].map(|i| d.stream(c.ls, i));
    let vertices = d.vertices(c.ls);
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        c.material(chip);
        c.constants(&constants);
        d.programs(c, switches);
        d.textures(c, textures);
        c.formats(&layout);
        let mut streams = vec![
            (0, places),
            (1, colours),
            (2, places.wrapping_add(6)),
            (3, colours.wrapping_add(2)),
            (4, views.wrapping_add(view << 2)),
            (8, d.corners),
        ];
        if strip {
            streams.push((5, strips));
        }
        c.attributes(&streams);
        c.draw(vertices, QUADS);
    }
}

/// The sprites are given what's behind them as a texture, and bend it by their own.
fn bent(d: &Drawn, c: &mut Commands, chip: u32) {
    let own = d.its(c.ls, 0x170);
    let switches = c.ls.w(own);
    let mut constants = d.constants(c, d.shared_matrix(c.ls), 0x130, false);
    constants.truncate(5);
    constants[4].1[0] = if switches & 4 == 0 { 0 } else { ONE };
    let mut layout = BENT.to_vec();
    let kind = c.byte(d.emitter.wrapping_add(0x43)) as u8;
    layout.push([4, 4, 4, kind, 4, 0]);
    // The sprites' own texture is read without gamma.
    let gamma = d.emitter.wrapping_add(TEXTURES + 8);
    c.ls.set_w(gamma, c.ls.w(gamma) & !0x00F0_0000);
    let [places, colours, views] = [0x160, 0x170, 0x180].map(|i| d.stream(c.ls, i));
    let vertices = d.vertices(c.ls);
    let strength = c.ls.w(own.wrapping_add(0x10));
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        c.material(chip);
        let Some(texture) = behind(c, strength, switches & 8 != 0) else {
            continue;
        };
        c.constants(&constants);
        c.control(0x1001);
        d.textures(c, 1);
        c.texture(1, texture);
        c.vertex_program(d.its(c.ls, 0x100));
        c.formats(&layout);
        c.attributes(&[
            (0, places),
            (1, colours),
            (2, places.wrapping_add(6)),
            (3, colours.wrapping_add(2)),
            (5, colours.wrapping_add(4)),
            (4, views.wrapping_add(view << 2)),
            (8, d.corners),
        ]);
        c.draw(vertices, QUADS);
    }
}

fn facing(d: &Drawn, c: &mut Commands, chip: u32) {
    let face = c.ls.w(d.light.wrapping_add(0x140));
    let own = d.four(c.ls, d.holder, OWN_ROWS);
    let first3 = |[x, y, z, _]: [W; 4]| [x, y, z];
    let [_, up, out] = if d.its(c.ls, 0) & IN_FRAME == 0 {
        let frame = d.four(c.ls, d.emitter, ROWS);
        let own = run!(c.fpu, |o| product(o, own, frame));
        face_rows(face, first3(own), first3(frame))
    } else {
        let back = run!(c.fpu, |o| way_back(o, own));
        face_rows(face, [X, Y, Z], first3(back))
    };
    let turn = c.ls.w(d.light.wrapping_add(0x15C));
    let turned = cut_halves(out, [up[0], up[1], up[2], turn]);

    let constants = d.constants(c, d.shared_matrix(c.ls), 0x130, d.lit(c.ls));
    let kind = c.byte(d.emitter.wrapping_add(0x43)) as u8;
    let mut layout = FACING.to_vec();
    layout.push([4, 4, 4, kind, 4, 0]);
    let [places, colours] = [0x160, 0x170].map(|i| d.stream(c.ls, i));
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        c.material(chip);
        let (here, there) = c.take(16);
        c.ls.set_q(here, Q(turned));
        c.constants(&constants);
        d.programs(c, 0x2004);
        d.textures(c, 1);
        c.formats(&layout);
        let views = d.stream(c.ls, 0x180).wrapping_add(view << 2);
        c.attributes(&[
            (0, places),
            (5, there),
            (6, there.wrapping_add(8)),
            (1, colours),
            (2, places.wrapping_add(6)),
            (3, colours.wrapping_add(2)),
            (4, views),
            (8, d.corners),
        ]);
        let vertices = d.vertices(c.ls);
        c.draw(vertices, QUADS);
    }
}

/// The mesh's way to turn and its size, from the light's part for meshes.
#[inline(always)]
fn mesh_turn<L: Lanes>(o: &mut L, turn_by: W, [x, y, z]: [W; 3], size: W, part: W) -> [W; 2] {
    let turned = turn(o, L::v(turn_by), [L::v(x), L::v(y), L::v(z)]);
    let size = o.fm(L::v(size), L::recip(L::v(part)));
    [words::<L>(turned), words::<L>(size)]
}

fn mesh(d: &Drawn, c: &mut Commands, chip: u32, table: u32) {
    let word = |ls: &Ls, offset: u32| ls.w(table.wrapping_add(offset));
    let (vertices, indices, n) = (word(c.ls, 0x60), word(c.ls, 0x70), word(c.ls, 0x80));
    let look = c.ls.w(d.light.wrapping_add(0x680));
    let q = |ls: &Ls, offset: u32| ls.q(look.wrapping_add(offset)).0;
    let own = d.four(c.ls, d.holder, OWN_ROWS);
    let frame = d.four(c.ls, d.emitter, ROWS);
    let [x, y, z, _] = run!(c.fpu, |o| product(o, own, frame));
    let face = face_rows(c.ls.w(look), [x, y, z], [X, Y, Z]);
    let (turn_by, size) = (q(c.ls, 0x10), q(c.ls, 0x20));
    let part = c.ls.q(d.shared.wrapping_add(0x210)).0;
    let [turned, less] = run!(c.fpu, |o| mesh_turn(o, turn_by, face, size, part));
    let flags = d.its(c.ls, 0);
    let size = if flags & IN_FRAME == 0 { size } else { less };

    let mut constants = d.constants(c, d.shared_matrix(c.ls), 0x130, d.lit(c.ls));
    let colour = constants.drain(5..).next();
    constants.extend([
        (62, size),
        (63, q(c.ls, 0x40)),
        (64, turned),
        (65, c.ls.q(d.holder.wrapping_add(PLACE)).0),
    ]);
    constants.extend(colour);

    let kind = c.byte(d.emitter.wrapping_add(0x43)) as u8;
    let every = n as u8;
    let layout = [
        [0, 3, 3, 8, every, 0],
        [2, 3, 1, 8, every, 0],
        [1, 3, 1, 6, every, 0],
        [3, 4, 4, 6, every, 0],
        [4, 4, 4, kind, every, 0],
        [5, 3, 3, 10, 1, 0],
        [6, 3, 2, 10, 1, 0],
    ];
    let switches = 0x2080 | if flags & 0x80_0000 == 0 { 0 } else { 0x100 };
    let [places, colours] = [0x160, 0x170].map(|i| d.stream(c.ls, i));
    // The mesh's vertices are the same for each particle, so where they start goes back by as
    // many as the indices go on. The job doesn't start again for the second view.
    let mut start = vertices;
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        c.material(chip);
        c.constants(&constants);
        d.programs(c, switches);
        d.textures(c, 1);
        c.formats(&layout);
        let views = d.stream(c.ls, 0x180).wrapping_add(view << 2);
        c.attributes(&[
            (0, places),
            (1, colours),
            (2, places.wrapping_add(6)),
            (3, colours.wrapping_add(2)),
            (4, views),
        ]);
        c.begin_indexed(indices, TRIANGLES);
        let mut first = 0u32;
        for _ in 0..c.ls.w(d.batch.wrapping_add(0x10)) {
            c.attributes(&[(5, start), (6, start.wrapping_add(6))]);
            c.indexed(first, n);
            first = first.wrapping_add(n);
            start = start.wrapping_sub(n.wrapping_mul(10));
        }
        c.end_indexed();
    }
}

/// A trail's width: `width`, or its part of it.
#[inline(always)]
fn part_of<L: Lanes>(o: &mut L, width: u32, n: u32) -> u32 {
    let part = L::recip(L::dup(n));
    words::<L>(o.fm(part, L::dup(width)))[0]
}

fn trails(d: &Drawn, c: &mut Commands, chip: u32) {
    let w = |ls: &Ls, base: u32, offset: u32| ls.w(base.wrapping_add(offset));
    if w(c.ls, d.shared, TRAILS_DRAWN) != 0 {
        let mut constants = d.constants(c, d.shared_matrix(c.ls), 0x130, d.lit(c.ls));
        constants[4].1[3] = 0;
        c.first_view();
        while c.next_view()[0] != 0 {
            c.material(chip);
            c.constants(&constants);
            c.control(8);
            c.vertex_program(d.its(c.ls, 0x100));
            d.textures(c, 1);
            c.formats(&TRAIL);
        }
    }
    // The job multiplies 16 bits by 16.
    let along = |i: u32, size: u32, start: u32| {
        let low = |x: u32| i32::from(x as i16);
        start.wrapping_add((low(i) * low(size)).cast_unsigned())
    };
    let look = w(c.ls, d.light, 0x680);
    let shares = d.its(c.ls, 0) & 0x10_0000 != 0;
    let kind = w(c.ls, d.emitter, 0x40);
    let [places, colours, views, points] = [0x160, 0x170, 0x180, 0x190].map(|i| d.stream(c.ls, i));
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        let list = w(c.ls, d.shared, TRAILS);
        let mut i = w(c.ls, list, 0x10);
        // Eight trails a block, and how many points each has.
        let (mut left, mut block) = (w(c.ls, list, 0), w(c.ls, list, 0x30));
        while left != 0 {
            let now = left.min(8);
            left -= now;
            for trail in 0..now {
                let n = c.byte(block.wrapping_add(0xE8 + trail));
                let count = (n as f32).to_bits();
                let mut width = w(c.ls, look, 0x50);
                if shares {
                    width = run!(c.fpu, |o| part_of(o, width, count));
                }
                let (bend, fade) = (w(c.ls, look, 0x70), w(c.ls, look, 0x80));
                c.constants(&[(62, [count, width, bend, fade])]);
                let step = w(c.ls, d.light, 0x690);
                let (place, point) = (along(i, 8, places), along(i, step, points));
                let colour = along(i, 6, colours);
                c.attributes(&[
                    (0, place),
                    (2, place.wrapping_add(6)),
                    (5, point.wrapping_sub(12)),
                    (6, point.wrapping_sub(6)),
                    (7, point),
                    (1, colour),
                    (3, colour.wrapping_add(2)),
                    (4, along(view, 4, along(i, kind, views))),
                    (8, d.corners),
                    (9, d.corners),
                ]);
                c.draw(2 * n + 2, STRIP);
                i = i.wrapping_add(1);
            }
            block = block.wrapping_add(288);
        }
    }
}

/// A particle's place in the world.
#[inline(always)]
pub fn placed<L: Lanes>(o: &mut L, at: W, [x, y, z, w]: [W; 4]) -> W {
    let p = turn(o, L::v(at), [L::v(x), L::v(y), L::v(z)]);
    words::<L>(o.fa(p, L::v(w)))
}

/// `x` by `y`.
#[inline(always)]
fn times<L: Lanes>(o: &mut L, x: W, y: W) -> W {
    words::<L>(o.fm(L::v(x), L::v(y)))
}

/// Queues a record a particle, each a copy of one of the emitter's (from `first`) with the
/// particle's place, size and colour in it. `at` is the stack the records are made on.
fn queued(d: &Drawn, c: &mut Commands, first: u32, at: u32) {
    let look = c.ls.w(d.light.wrapping_add(0x680));
    let which = c.ls.w(look.wrapping_add(0x50));
    let from = first.wrapping_add((i32::from(which as i16) * RECORD as i32).cast_unsigned());
    c.mfc.dma(c.ls, at, from, RECORD, 6, cmd::GET);
    c.mfc.wait_all(1 << 6);
    for i in 0..RECORD / 16 {
        let q = c.ls.q(at + 16 * i);
        for copy in 1..8 {
            c.ls.set_q(at + RECORD * copy + 16 * i, q);
        }
    }

    let w = |ls: &Ls, base: u32, offset: u32| ls.w(base.wrapping_add(offset));
    let list = w(c.ls, d.shared, TRAILS);
    let [places, sizes, colours] = [0x40, 0x50, 0x60].map(|i| w(c.ls, list, i));
    let matrix = d.shared_matrix(c.ls);
    // Eight colours a particle has, four bytes each, as floats below the records.
    let step = w(c.ls, d.emitter, 0x1A0);
    let floats = at.wrapping_sub(512);
    let mut left = w(c.ls, list, 0);
    while left != 0 {
        // The job reads the first eight again when there are more.
        let n = left.min(8);
        left -= n;
        let mut r: Regs = [[0; 4]; 128];
        r[3] = [colours; 4];
        r[4] = [step.wrapping_mul(8); 4];
        r[5] = [floats; 4];
        r[6] = [32; 4];
        super::pack::call(c.ls, &mut r, c.fpu, 0x5C);
        for i in 0..n {
            let to = at + RECORD * i;
            let two = halves(c.ls.q(places.wrapping_add(16 * (i / 2))).0);
            let place = two[(i & 1) as usize];
            let place = run!(c.fpu, |o| placed(o, place, matrix));
            let size = sizes.wrapping_add(6 * i);
            let half = c.byte(size) << 8 | c.byte(size.wrapping_add(1));
            let glow = c.byte(size.wrapping_add(2)) as f32 / 64.0;
            let double = run!(c.fpu, |o| times(
                o,
                [from_half(half); 4],
                [2.0f32.to_bits(); 4]
            ));
            let colour = c.ls.q(floats.wrapping_add(16 * i * step)).0;
            let glow = glow.to_bits();
            let colour = run!(c.fpu, |o| times(o, colour, [glow, glow, glow, ONE]));
            c.ls.set_q(to + 0x30, Q(place));
            let bound = c.ls.w(to + 0x8C);
            c.ls.set_q(to + 0x80, Q([place[0], place[1], place[2], bound]));
            c.ls.set_w(to + 0x48, double[0]);
            c.ls.set_q(to + 0x90, Q(colour));
        }
        c.queue(n, at);
    }
}

/// The matrix of a lone sprite: only its place.
fn place(d: &Drawn, ls: &Ls) -> [W; 4] {
    [X, Y, Z, ls.q(d.holder.wrapping_add(PLACE)).0]
}

/// One sprite, always to the view or turned by the emitter.
fn one_sprite(d: &Drawn, c: &mut Commands, chip: u32, to_view: bool) {
    let q = |ls: &Ls, base: u32, offset: u32| ls.q(base.wrapping_add(offset)).0;
    let size = q(c.ls, d.batch, 0);
    let ahead = q(c.ls, d.light, 0xA0);
    let turn = c.ls.w(d.batch.wrapping_add(0x2C));
    let (offset, rows) = if to_view {
        // `fceq`: either 0 is 0.
        let offset = if ahead[0] & 0x7F80_0000 == 0 {
            [0; 4]
        } else {
            let own = d.four(c.ls, d.holder, OWN_ROWS);
            let frame = d.four(c.ls, d.emitter, ROWS);
            let [_, _, out, _] = run!(c.fpu, |o| product(o, own, frame));
            run!(c.fpu, |o| far(o, out, size, ahead))
        };
        (offset, None)
    } else {
        let own = d.turned_rows(c);
        let face = c.ls.w(d.light.wrapping_add(0x80));
        let [_, up, out] = face_rows(face, own, rows(c.ls, d.emitter.wrapping_add(ROWS)));
        let offset = run!(c.fpu, |o| far(o, size, ahead, own[2]));
        (offset, Some((out, up)))
    };
    let constants = d.constants(c, place(d, c.ls), 0x90, false);
    let (colours, sizes) = (d.moved(c.ls, 0x110), d.moved(c.ls, 0x100));
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        c.material(chip);
        let (here, there) = c.take(32);
        if here == 0 {
            continue;
        }
        let (out, up) = rows.unwrap_or_else(|| {
            let at = d.emitter.wrapping_add(view << 6);
            let back = q(c.ls, at, 0x1E0);
            let out = run!(c.fpu, |o| away(o, back));
            (out, q(c.ls, at, 0x1D0))
        });
        c.ls.set_q(here, Q(offset));
        c.ls.set_q(
            here.wrapping_add(16),
            Q(cut_halves(out, [up[0], up[1], up[2], turn])),
        );
        c.constants(&constants);
        d.programs(c, 0x2004);
        d.textures(c, 1);
        c.formats(&ONE_SPRITE);
        c.attributes(&[
            (0, there),
            (5, there.wrapping_add(16)),
            (6, there.wrapping_add(24)),
            (1, colours),
            (2, colours.wrapping_add(2)),
            (3, sizes.wrapping_add(60)),
            (4, sizes.wrapping_add(64 + (view << 2))),
            (8, d.corners),
        ]);
        c.draw(4, QUADS);
    }
}

/// One sprite stretched along one of the emitter's ways out.
fn along(d: &Drawn, c: &mut Commands, chip: u32) {
    let own = d.turned_rows(c);
    let face = c.ls.w(d.light.wrapping_add(0x80));
    let out = face_out(face, rows(c.ls, d.emitter.wrapping_add(ROWS)), own);
    let size = c.ls.q(d.batch).0;
    let ahead = c.ls.q(d.light.wrapping_add(0xA0)).0;
    let [front, back] = run!(c.fpu, |o| both_ends(o, out, size, ahead));
    let constants = d.constants(c, place(d, c.ls), 0x90, false);
    let (colours, sizes) = (d.moved(c.ls, 0x110), d.moved(c.ls, 0x100));
    c.first_view();
    while c.next_view()[0] != 0 {
        let view = c.view();
        c.material(chip);
        let (here, there) = c.take(16);
        if here == 0 {
            continue;
        }
        c.ls.set_q(here, Q(cut_halves(front, back)));
        d.textures(c, 1);
        c.vertex_program(d.its(c.ls, 0x100));
        c.constants(&constants);
        c.control(d.its(c.ls, 0x40) | 0x2002);
        c.formats(&ALONG);
        c.attributes(&[
            (0, there),
            (5, there.wrapping_add(8)),
            (1, colours.wrapping_add(4)),
            (2, colours.wrapping_add(2)),
            (3, sizes.wrapping_add(60)),
            (4, sizes.wrapping_add(64 + (view << 2))),
            (8, d.corners),
        ]);
        c.draw(4, QUADS);
    }
}
