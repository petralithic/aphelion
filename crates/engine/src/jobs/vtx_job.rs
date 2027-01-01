//! Vertex transform (SPU job GUID 42CE3A02, job_AFA200), the whole job: its main function at
//! local store 0x900.
//!
//! r3 is the address of a 128-byte context: a table of mesh lists, where their matrices are and
//! the stretch of main memory the new index lists go to. A list is a 64-bit mask of the meshes to
//! draw, its matrix's number and a 12-byte record a mesh (index and vertex addresses and counts).
//! For each mesh drawn the job transforms the vertices ([`transform`]), drops the triangles that
//! face away or lie outside one side of the view ([`cull`]) and, when enough went, writes the
//! shorter index list out and points the mesh's record at it. The changed records go back to main
//! memory a list at a time.
//!
//! The next mesh's data comes in while this one is worked on, and lists are read two ahead.
//! Addresses, DMA and its order are the lifted code's, down to the last mesh reading its list's
//! first one again; the stack frame isn't kept ([`dead`]).

use std::sync::OnceLock;

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, View, cmd};

use super::fields::{LockMfc, half, pieces, set_half};
use super::lanes::{Lanes, ONE, SIGN, run};
use super::simd::map;
use super::spu_ops::{Regs, W};
use super::vtx_host;

const CTX: u32 = 0x2_C100;
const CTX_SIZE: u32 = 128;
/// The context's words: how many lists, and where their table, they themselves and their matrices
/// are.
const LISTS: u32 = CTX;
const TABLE_EA: u32 = CTX + 4;
const LISTS_EA: u32 = CTX + 8;
const MATRICES_EA: u32 = CTX + 0xC;
/// Where the new index lists go, the end of that stretch, what the meshes' data addresses count
/// from and what the new index addresses do.
const OUT_EA: u32 = CTX + 0x10;
const OUT_END: u32 = CTX + 0x14;
const DATA_EA: u32 = CTX + 0x18;
const OUT_BASE: u32 = CTX + 0x1C;
/// How long the job took, and how small a part of a list's indices (one in 2^n) isn't worth a new
/// list to drop.
pub const TIME: u32 = CTX + 0x24;
const SHARE: u32 = CTX + 0x28;
/// Counts: a number passed on, the meshes, the ones with a new list, and the indices dropped and
/// kept in those.
const PASSED_FROM: u32 = CTX + 0x2C;
const PASSED: u32 = CTX + 0x30;
const MESHES: u32 = CTX + 0x34;
const REWRITTEN: u32 = CTX + 0x38;
const DROPPED: u32 = CTX + 0x3C;
const KEPT: u32 = CTX + 0x40;

const TABLE: u32 = 0x2_8100;
/// The two matrices' buffers and the four lists', the one in use first.
type Buffers = ([u32; 2], [u32; 4]);
const BUFFERS: Buffers = (
    [0x2_C180, 0x2_C280],
    [0x2_C380, 0x2_C9A0, 0x2_CFC0, 0x2_D5E0],
);
/// Where the SPU code keeps them, in its image.
const MATRIX_BUFFERS: u32 = 0x3D30;
const LIST_BUFFERS: u32 = 0x3D40;

/// The transformed vertices, the indices, the ones kept and the packed vertices.
const TRANSFORMED: u32 = 0x3E00;
const INDICES: u32 = 0xFE00;
const KEPT_INDICES: u32 = 0x1_2F00;
const VERTICES: u32 = 0x1_6000;
/// The meshes' own data, transformed vertices and new indices: what is only the job's while it runs,
/// and which a job that reads in place ([`Job::view`]) leaves as it happens to be.
pub const SCRATCH: std::ops::Range<u32> = TRANSFORMED..TABLE;
/// Bytes a packed vertex.
const PACKED: u32 = 20;

/// The main function's frame and its callees'.
const FRAMES: u32 = 704 + 96;

/// The part of local store the job leaves different from the lifted code: its own stack frames,
/// for the stack pointer it was called with. Nothing reads them once the job has returned.
pub const fn dead(r1: u32) -> std::ops::Range<u32> {
    r1.wrapping_sub(FRAMES)..r1.wrapping_add(0x20)
}

/// Whether the kernel takes a call: the stack pointer is where the frames fit.
pub const fn supported(r1: u32) -> bool {
    r1 & 15 == 0 && r1 >= 0x2_DC20 + FRAMES && r1 < 0x3_FFE0
}

/// A matrix's rows for [`transform`], and whether it mirrors (so that triangles facing the viewer
/// have their corners the other way round).
type Matrix = ([W; 4], bool);

/// A mesh's record.
#[derive(Clone, Copy)]
struct Mesh(u32);

impl Mesh {
    fn index_ea(self, ls: &Ls) -> u32 {
        ls.w(self.0)
    }
    fn vertex_ea(self, ls: &Ls) -> u32 {
        ls.w(self.0 + 4)
    }
    fn indices(self, ls: &Ls) -> u32 {
        half(ls, self.0 + 8)
    }
    fn vertices(self, ls: &Ls) -> u32 {
        half(ls, self.0 + 10)
    }
}

/// The meshes of a list still to draw.
#[derive(Clone, Copy)]
struct Todo {
    list: u32,
    mask: u64,
    at: u32,
}

impl Todo {
    /// The list's first mesh. A list with none stops the SPU, as the job's own check does.
    fn first(ls: &Ls, list: u32) -> Self {
        let mask = u64::from(ls.w(list)) << 32 | u64::from(ls.w(list + 4));
        if mask == 0 {
            super::stop();
        }
        Self { list, mask, at: 0 }.next_set()
    }
    const fn next_set(self) -> Self {
        let skip = self.mask.trailing_zeros();
        Self {
            list: self.list,
            mask: self.mask >> skip,
            at: self.at + skip,
        }
    }
    /// The one after this, if the list has more.
    const fn next(self) -> Option<Self> {
        let mask = self.mask >> 1;
        if mask == 0 {
            return None;
        }
        let at = self.at + 1;
        Some(Self { mask, at, ..self }.next_set())
    }
    const fn mesh(self) -> Mesh {
        Mesh(self.list + 12 + 12 * self.at)
    }
}

/// `APH_TRIANGLE_CULL`: 0 leaves every triangle to the GPU, which drops the same ones itself.
fn culls() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_TRIANGLE_CULL").as_deref() != Ok("0"))
}

struct Job<'a, 'b> {
    ls: &'a mut Ls<'b>,
    mfc: &'a mut dyn LockMfc,
    f: Fpu,
    /// How many of the transformed vertices are in the host's layout ([`vtx_host`]), from the
    /// first.
    host: u32,
    /// The next mesh's vertices and indices, where they are read in main memory.
    vertices: Option<Lines>,
    indices: Option<Lines>,
    /// The list whose record of the meshes is still to be written: where, and its size.
    list: (u32, u32),
    /// The buffers, in the order they are in use now.
    matrices: [u32; 2],
    lists: [u32; 4],
}

/// Whole lines of main memory, and their address there.
type Lines = (View, u32);

impl<'a, 'b> Job<'a, 'b> {
    fn new(ls: &'a mut Ls<'b>, mfc: &'a mut dyn LockMfc, f: Fpu) -> Self {
        Self {
            ls,
            mfc,
            f,
            host: 0,
            vertices: None,
            indices: None,
            list: (0, 0),
            matrices: BUFFERS.0,
            lists: BUFFERS.1,
        }
    }
    /// The `n` packed vertices at `from` through a matrix (four `rows` for x, y, z and 1) to
    /// [`TRANSFORMED`]: clip flags, x, y and w each, in the host's layout where that can be. Every
    /// four are done together, so up to three more than `n` come out.
    fn transform(&mut self, from: u32, n: u32, rows: &[W; 4]) {
        let lines = self.vertices.take();
        let v = self.source(lines, from, VERTICES);
        if let Some(n) = vtx_host::transform(self.ls, v, TRANSFORMED, n, rows) {
            self.host = self.host.max(n);
            return;
        }
        self.bring(VERTICES, lines);
        self.settle();
        transform(self.ls, from, TRANSFORMED, n, rows, self.f);
    }
    /// Puts the transformed vertices in the SPU's layout.
    fn settle(&mut self) {
        vtx_host::settle(self.ls, TRANSFORMED, std::mem::take(&mut self.host));
    }
    /// [`cull`] on what [`Job::transform`] left.
    fn kept(&mut self, to: u32, from: u32, n: u32, mirrored: bool) -> u32 {
        let lines = self.indices.take();
        let v = self.source(lines, from, INDICES);
        let (at, how) = ([to, TRANSFORMED], [mirrored, lines.is_none()]);
        if let Some(n) = vtx_host::cull(self.ls, v, at, n, self.host, how) {
            return n;
        }
        self.bring(INDICES, lines);
        self.settle();
        cull(self.ls, to, from, TRANSFORMED, n, mirrored, self.f)
    }
    /// Where what belongs at `from` is, in the buffer at `buffer`: in main memory (`lines`), or there.
    fn source(&self, lines: Option<Lines>, from: u32, buffer: u32) -> View {
        lines.map_or_else(
            || {
                let there = self.ls.as_ptr().wrapping_add(from as usize);
                // SAFETY: from there to local store's end, which outlives the job.
                unsafe { View::new(there, LS_SIZE as u32 - from) }
            },
            |(v, _)| v.from(from - buffer),
        )
    }
    fn w(&self, a: u32) -> u32 {
        self.ls.w(a)
    }
    fn count(&mut self, a: u32, by: u32) {
        self.ls.set_w(a, self.ls.w(a).wrapping_add(by));
    }
    fn wait(&mut self) {
        self.mfc.wait_all(1);
    }
    fn dma(&mut self, lsa: u32, ea: u32, size: u32, c: u32) {
        pieces(self.ls, self.mfc, [lsa, ea, size], 0, c);
    }
    /// List `i`'s address and size.
    fn list(&self, i: u32) -> (u32, u32) {
        let e = self.w(TABLE + 4 * i);
        let ea = self.w(LISTS_EA).wrapping_add(e & 0xFF_FFFF);
        (ea, e >> 24 << 4)
    }
    fn get_list(&mut self, i: u32, buffer: usize) {
        let (ea, size) = self.list(i);
        let to = self.lists[buffer];
        self.dma(to, ea, size, cmd::GET);
    }
    /// The matrix of the list in `buffer`.
    fn get_matrix(&mut self, buffer: usize) {
        let list = self.lists[buffer];
        let ea = self
            .w(MATRICES_EA)
            .wrapping_add(half(self.ls, list + 8) << 8);
        let to = self.matrices[buffer];
        self.dma(to, ea, 256, cmd::GET);
    }
    fn matrix(&self) -> Matrix {
        let at = self.matrices[0];
        let m: [W; 4] = std::array::from_fn(|i| self.ls.q(at + 16 * i as u32).0);
        let [x, y, z, side] = self.ls.q(at + 0xC0).0;
        let rows = std::array::from_fn(|c| self.f.fm4(m.map(|r| r[c]), [x, y, z, ONE]));
        (rows, side >> 31 != 0)
    }
    /// Starts on a mesh's packed vertices, or its indices. Data comes in whole 128-byte lines.
    fn get_vertices(&mut self, m: Mesh) {
        let (ea, n) = (m.vertex_ea(self.ls), m.vertices(self.ls) * PACKED);
        self.vertices = self.get_lines(VERTICES, ea, n);
    }
    fn get_indices(&mut self, m: Mesh) {
        let (ea, n) = (m.index_ea(self.ls), m.indices(self.ls) * 2);
        self.indices = self.get_lines(INDICES, ea, n);
    }
    fn get_lines(&mut self, to: u32, at: u32, bytes: u32) -> Option<Lines> {
        let ea = (at & 0x7FFF_FF80).wrapping_add(self.w(DATA_EA));
        let size = (bytes + (at & 127) + 127) & !127;
        let v = self.view(ea, size);
        if v.is_none() {
            self.dma(to, ea, size, cmd::GET);
        }
        v.map(|v| (v, ea))
    }
    /// A mesh's data in main memory, to read there when its turn comes: later than the GET this is
    /// in place of, by a mesh at most. Nobody else writes it in between. What has it written, before
    /// or after, can't tell when the GET is done: the first the job says is when it is over. That
    /// leaves the job's own writes: the new index lists and the records of the list it is on, which
    /// a mesh's data only meets in a broken list. That one is read as the SPU reads it.
    fn view(&mut self, ea: u32, size: u32) -> Option<View> {
        // Without the host's loops each mesh would be looked up here and then brought all the same.
        if !vtx_host::IN_PLACE {
            return None;
        }
        let meets = |from: u32, to: u32| ea < to && from < ea.saturating_add(size);
        let (list, bytes) = self.list;
        if meets(self.w(OUT_EA), self.w(OUT_END)) || meets(list, list.saturating_add(bytes)) {
            return None;
        }
        self.mfc.view(self.ls, ea, size)
    }
    /// The GET after all, for what the host's loops don't take.
    fn bring(&mut self, to: u32, lines: Option<Lines>) {
        if let Some((v, ea)) = lines {
            self.dma(to, ea, v.len(), cmd::GET);
            self.wait();
        }
    }
    /// Goes on to list `i`, which is loaded, and reads further ahead.
    fn advance(&mut self, ahead: &mut u32) {
        self.matrices.swap(0, 1);
        self.lists.rotate_left(1);
        let lists = self.w(LISTS);
        if lists > *ahead {
            self.wait();
            self.get_list(*ahead, 2);
            *ahead += 1;
        }
        if lists > *ahead - 1 {
            self.get_matrix(1);
        }
    }
    /// Culls mesh `m` and, when its new index list is enough shorter, writes that at `out` and
    /// moves `out` past it. False when there's no room for it.
    fn cull(&mut self, m: Mesh, index_ea: u32, mirrored: bool, share: u32, out: &mut u32) -> bool {
        let (n, to) = (m.indices(self.ls), KEPT_INDICES + (*out & 127));
        let kept = self.kept(to, INDICES + (index_ea & 127), n, mirrored);
        if n - n.checked_shr(share & 63).unwrap_or(0) <= kept {
            return true;
        }
        let bytes = (2 * kept + 15) & !15;
        let next = out.wrapping_add(bytes);
        if self.w(OUT_END) <= next {
            return false;
        }
        self.count(KEPT, kept);
        self.count(DROPPED, n - kept);
        set_half(self.ls, m.0 + 8, kept);
        self.ls.set_w(m.0, out.wrapping_sub(self.w(OUT_BASE)));
        self.dma(to, *out, bytes, cmd::PUT);
        *out = next;
        self.count(REWRITTEN, 1);
        true
    }

    /// The job without the cull: every mesh keeps the index list it came with, as one that isn't
    /// worth a new list does, so there's nothing to write but the count of the meshes.
    fn pass_on(&mut self) {
        let to = self.lists[0];
        for i in 0..self.w(LISTS) {
            self.get_list(i, 0);
            self.wait();
            let drawn = self.w(to).count_ones() + self.w(to + 4).count_ones();
            self.count(MESHES, drawn);
        }
    }

    fn meshes(&mut self) {
        let lists = self.w(LISTS);
        for i in 0..lists.clamp(1, 3) {
            self.get_list(i, i as usize);
        }
        self.wait();
        for i in 0..lists.clamp(1, 2) as usize {
            self.get_matrix(i);
        }
        self.wait();

        let share = self.w(SHARE);
        let mut out = self.w(OUT_EA);
        let (mut list, mut ahead) = (0, 3);
        self.list = self.list(0);
        let mut now = Todo::first(self.ls, self.lists[0]);
        let mesh = now.mesh();
        let mut from = mesh.vertex_ea(self.ls) & 127;
        self.get_vertices(mesh);
        let mut index_ea = mesh.index_ea(self.ls);
        self.get_indices(mesh);
        let (mut rows, mut mirrored) = self.matrix();
        loop {
            self.wait();
            let mesh = now.mesh();
            let n = mesh.vertices(self.ls);
            self.transform(VERTICES + from, n, &rows);
            let (was, next) = (mirrored, now.next());
            let after = next.unwrap_or_else(|| {
                if lists > list + 1 {
                    self.advance(&mut ahead);
                    (rows, mirrored) = self.matrix();
                }
                Todo::first(self.ls, self.lists[0])
            });
            let coming = after.mesh();
            from = coming.vertex_ea(self.ls) & 127;
            self.get_vertices(coming);
            self.wait();
            let room = self.cull(mesh, index_ea, was, share, &mut out);
            if room {
                self.count(MESHES, 1);
                index_ea = coming.index_ea(self.ls);
                self.get_indices(coming);
            }
            if !room || next.is_none() {
                let (ea, size) = self.list;
                self.dma(now.list, ea, size, cmd::PUT);
                list += 1;
                if !room || lists <= list {
                    return;
                }
                self.list = self.list(list);
            }
            now = after;
        }
    }
}

/// The job as its main function is called: with registers, an image it leaves the buffers' order in,
/// and the transformed vertices left as the SPU has them.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let left = work(ls, mfc, f, r[3][0]);
    vtx_host::settle(ls, TRANSFORMED, left.host);
    let ([a, b], lists) = left.buffers;
    ls.set_q(MATRIX_BUFFERS, Q([a, b, 0, 0]));
    ls.set_q(LIST_BUFFERS, Q(lists));
    // The last tag status.
    r[3] = [1, 0, 0, 0];
}

/// What the job leaves in local store.
pub struct Left {
    /// The order its buffers are in.
    buffers: Buffers,
    /// How many of the transformed vertices are in the host's layout.
    host: u32,
}

/// The job on the context at `ctx`. It needs nothing in local store.
pub fn work(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, ctx: u32) -> Left {
    let mut j = Job::new(ls, mfc, f);
    j.dma(CTX, ctx, CTX_SIZE, cmd::GET);
    j.wait();
    // The SPU's clock counts down.
    let start = !j.mfc.clock();
    j.ls.set_w(TIME, start);
    j.ls.set_w(PASSED, j.w(PASSED_FROM));
    let table = (4 * j.w(LISTS) + 127) & !127;
    j.dma(TABLE, j.w(TABLE_EA), table, cmd::GET);
    j.wait();
    if culls() {
        j.meshes();
    } else {
        j.pass_on();
    }
    let took = (!j.mfc.clock()).wrapping_sub(start);
    j.ls.set_w(TIME, took);
    j.dma(CTX, ctx, CTX_SIZE, cmd::PUT);
    j.wait();
    Left {
        buffers: (j.matrices, j.lists),
        host: j.host,
    }
}

/// [`Job::transform`] on any host, in the SPU's order of operations.
fn transform(ls: &mut Ls, from: u32, to: u32, n: u32, rows: &[W; 4], f: Fpu) {
    run!(f, |o| transform_lanes(o, ls, from, to, n, rows));
}

/// `x`'s top byte where bit 31 is its own and the others are `over`'s.
#[inline(always)]
fn clip_byte<L: Lanes>(over: L::V, x: L::V) -> L::V {
    L::and(L::sel(L::dup(SIGN), x, over), L::dup(0xFF00_0000))
}

#[inline(always)]
fn transform_lanes<L: Lanes>(o: &mut L, ls: &mut Ls, from: u32, to: u32, n: u32, rows: &[W; 4]) {
    let m = rows.map(|r| r.map(L::dup));
    for four in 0..n.div_ceil(4) {
        // A vertex is three signed 16-bit numbers.
        let axis = |a: u32| {
            L::v(std::array::from_fn(|v| {
                let at = from + PACKED * (4 * four + v as u32) + 2 * a;
                f32::from(ls.h(at).cast_signed()).to_bits()
            }))
        };
        let (vx, vy, vz) = (axis(0), axis(1), axis(2));
        let mut row = |r: usize| {
            let [mx, my, mz, m1] = m[r];
            let t = o.fma(vx, mx, m1);
            let t = o.fma(vy, my, t);
            L::flush(o.fma(vz, mz, t))
        };
        let (x, y, z, w) = (row(0), row(1), row(2), row(3));
        // For each axis whether it's past w, and the sign of its distance from -w (z's own sign).
        let sx = L::flush(o.fa(x, w));
        let sy = L::flush(o.fa(y, w));
        let flags = L::or(
            clip_byte::<L>(L::gt(x, w), sx),
            L::or(
                L::shr::<8>(clip_byte::<L>(L::gt(y, w), sy)),
                L::shr::<16>(clip_byte::<L>(L::gt(z, w), z)),
            ),
        );
        for (v, q) in L::tr([flags, x, y, w]).into_iter().enumerate() {
            ls.set_q(to + 64 * four + 16 * v as u32, Q(L::w(q)));
        }
    }
}

/// Copies the indices at `from` (`n` of them, three a triangle) to `to` without the triangles
/// whose `corners` are all outside one side of the view or go round the wrong way. Returns how many
/// it kept. The SPU takes eight triangles a turn: the list is filled up with zeros for that, and
/// what follows the kept ones in the last turn's four quadwords is zero.
fn cull(ls: &mut Ls, to: u32, from: u32, corners: u32, n: u32, mirrored: bool, f: Fpu) -> u32 {
    let end = from + 2 * n;
    zero(ls, end, (end & !15) + 0x40);
    let (mut next, mut turn_end) = (to, to);
    for turn in 0..n.div_ceil(24) {
        let from = from + 48 * turn;
        // Nothing is written until the turn's triangles are decided: the exact ops may do it over.
        let keep = run!(f, |o| kept_of_eight(o, ls, from, corners, mirrored));
        turn_end = (next & !15) + 0x40;
        for t in (0..8).filter(|t| keep >> t & 1 != 0) {
            for c in 0..3 {
                let i = half(ls, from + 6 * t + 2 * c);
                set_half(ls, next, i);
                next += 2;
            }
        }
    }
    zero(ls, next, turn_end);
    ((next - to) / 2).min(n)
}

fn zero(ls: &mut Ls, from: u32, to: u32) {
    (from..to).step_by(2).for_each(|a| set_half(ls, a, 0));
}

/// Which of the eight triangles whose indices are at `from` stay, a bit each.
#[inline(always)]
fn kept_of_eight<L: Lanes>(o: &mut L, ls: &Ls, from: u32, corners: u32, mirrored: bool) -> u32 {
    let store = ls.as_ptr().cast_mut();
    let mut keep = 0;
    for four in [0, 4] {
        let p = map!([0, 1, 2], |c| {
            L::tr(map!([0, 1, 2, 3], |t| {
                let i = half(ls, from + 6 * (four + t) + 2 * c);
                L::ld(store, corners + 16 * i)
            }))
        });
        let out = L::w(L::and(L::and(p[0][0], p[1][0]), p[2][0]));
        let turned = L::w(area(o, &p));
        for t in 0..4 {
            let stays = out[t] == 0 && (turned[t] >> 31 != 0) == mirrored;
            keep |= u32::from(stays) << (four + t as u32);
        }
    }
    keep
}

/// The determinant of the corners' x, y and w, in the SPU's order: its sign is the way round they
/// go on the screen.
#[inline(always)]
fn area<L: Lanes>(o: &mut L, [a, b, c]: &[[L::V; 4]; 3]) -> L::V {
    let mut minor = |i: usize, j: usize| {
        let t = o.fm(b[j], c[i]);
        o.fma(b[i], c[j], L::xor(t, L::dup(SIGN)))
    };
    let (mw, my, mx) = (minor(1, 2), minor(3, 1), minor(2, 3));
    let p = o.fm(mx, a[1]);
    let p = o.fma(my, a[2], p);
    let p = o.fma(mw, a[3], p);
    L::flush(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::{Rng, in_spu_float_mode};
    use crate::jobs::test_mem::Mem;
    use crate::replay::zeroed_ls;

    /// A vertex by hand: through an identity matrix with w 100.
    #[test]
    fn a_vertex_gets_its_place_and_clip_flags() {
        in_spu_float_mode(|| {
            let mut b = zeroed_ls();
            let ls = &mut Ls::new(&mut b);
            for (i, v) in (0..).zip([30i16, -101, 7]) {
                set_half(ls, VERTICES + 2 * i, u32::from(v.cast_unsigned()));
            }
            let f = f32::to_bits;
            let mut rows = [[ONE, 0, 0, 0], [0, ONE, 0, 0], [0, 0, ONE, 0], [0; 4]];
            rows[3][3] = f(100.0);
            transform(ls, VERTICES, TRANSFORMED, 1, &rows, Fpu::current());
            // Only the sign of y + w is set: y is under -w.
            let want = [0x0080_0000, f(30.0), f(-101.0), f(100.0)];
            assert_eq!(ls.q(TRANSFORMED).0, want);
        });
    }

    /// Two triangles over the middle of the view and one off its right side: the list keeps the
    /// one that goes round the asked way.
    #[test]
    fn the_cull_keeps_triangles_by_side_and_view() {
        in_spu_float_mode(|| {
            let mut b = zeroed_ls();
            let ls = &mut Ls::new(&mut b);
            let corners = [(0f32, 0f32), (1.0, 0.0), (0.0, 1.0), (9.0, 0.0), (9.0, 1.0)];
            for (i, (x, y)) in (0..).zip(corners) {
                let flags = if x > 5.0 { 0x7F00_0000 } else { 0 };
                let q = [flags, x.to_bits(), y.to_bits(), 5f32.to_bits()];
                ls.set_q(TRANSFORMED + 16 * i, Q(q));
            }
            // Around one way, around the other, and one with every corner off the side. The
            // filled-up list's zeros are triangles of no size, which don't count as mirrored, up to
            // as many as came in.
            for (mirrored, first, count) in [(false, [0, 1, 2], 9), (true, [0, 2, 1], 3)] {
                for (i, v) in (0..).zip([0, 1, 2, 0, 2, 1, 3, 4, 3]) {
                    set_half(ls, INDICES + 2 * i, v);
                }
                let to = KEPT_INDICES + 16;
                let n = cull(ls, to, INDICES, TRANSFORMED, 9, mirrored, Fpu::current());
                assert_eq!([0, 2, 4].map(|i| half(ls, to + i)), first);
                assert_eq!(n, count);
            }
        });
    }

    /// Without the cull the lists (two, with two meshes and one to draw) stay as they are and the
    /// meshes are counted.
    #[test]
    fn without_the_cull_every_mesh_keeps_its_list() {
        let mut mem = Mem(vec![0; 0x200]);
        (mem.0[7], mem.0[0x103]) = (0b101, 0b10);
        let (before, mut b) = (mem.0.clone(), zeroed_ls());
        let ls = &mut Ls::new(&mut b);
        ls.set_w(LISTS, 2);
        ls.set_w(TABLE, 0x0400_0000);
        ls.set_w(TABLE + 4, 0x0400_0100);
        let mut j = Job::new(ls, &mut mem, Fpu::current());
        j.pass_on();
        assert_eq!(j.w(MESHES), 3);
        assert_eq!(mem.0, before);
    }

    /// A mesh's data that the job itself writes over (the new index lists, or the records of the
    /// list it is on) is brought before it does; what only touches them is read in place.
    #[test]
    fn data_the_job_writes_over_is_brought() {
        let mut mem = Mem((0..0x1000u32).map(|i| (i >> 4) as u8).collect());
        let mut b = zeroed_ls();
        let ls = &mut Ls::new(&mut b);
        ls.set_w(OUT_EA, 0x800);
        ls.set_w(OUT_END, 0x900);
        let mut j = Job::new(ls, &mut mem, Fpu::current());
        j.list = (0x400, 0x80);
        for (at, bytes, view) in [
            (0x700, 0x100, true),
            (0x700, 0x101, false),
            (0x880, 0x80, false),
            (0x900, 0x80, true),
            (0x380, 0x80, true),
            (0x480, 0x80, true),
            (0x200, 0x600, false),
            (0x410, 0x10, false),
        ] {
            let view = view && vtx_host::IN_PLACE;
            let lines = j.get_lines(INDICES, at, bytes);
            assert_eq!(lines.is_some(), view, "{at:X}+{bytes:X}");
            if !view {
                let line = at & !127;
                let want: Vec<u8> = (line..line + 0x80).map(|i| (i >> 4) as u8).collect();
                assert_eq!(j.ls.bytes_at(INDICES, 0x80), want, "{at:X}+{bytes:X}");
            }
        }
    }

    /// The host's loops leave the bytes the SPU's do, over sizes, alignments, matrices and meshes
    /// the game's recordings don't have, and keep the same triangles of data read in place, in a
    /// view that ends with the last vertex and index. What they don't take goes to the plain loops,
    /// after it is brought.
    #[test]
    fn the_hosts_loops_are_the_spus() {
        in_spu_float_mode(|| {
            let mut g = Rng(0xC011_1DE5);
            let mut a = zeroed_ls();
            a.fill_with(|| g.next() as u8);
            let (mut b, mut c) = (a.clone(), a.clone());
            let f = Fpu::current();
            let (mut taken, mut kept, mut host) = (0, 0, 0);
            for k in 0..6000u32 {
                let n = g.next() % if k % 50 == 0 { 3072 } else { 90 };
                let most = if k % 40 == 0 { 4000 } else { 200 };
                let count = if n == 0 { 0 } else { g.next() % most };
                // Where in the first 128 bytes the vertices start, and the indices in the next.
                let (from, at) = (g.next() & 124, g.next() & 126);
                let size = from + PACKED * n;
                let mut mem = vec![0u8; (size + at + 2 * count) as usize];
                let (vertices, indices) = mem.split_at_mut(size as usize);
                // Whole-range, small or few values (so that corners meet and triangles have no
                // size), through matrices of any size, some a camera's.
                let shift = [0, 6, 13][g.next() as usize % 3];
                for h in vertices.as_chunks_mut::<2>().0 {
                    *h = (g.next() as i16 >> shift).to_be_bytes();
                }
                for h in indices[at as usize..].as_chunks_mut::<2>().0 {
                    *h = ((g.next() % n) as u16).to_be_bytes();
                }
                // Now and then one that no vertex is at.
                if k % 61 == 0
                    && let Some(h) = indices[at as usize..].as_chunks_mut::<2>().0.last_mut()
                {
                    *h = 3071u16.to_be_bytes();
                }
                let scale = [1e-37f32, 1e-20, 1e-3, 1.0, 300.0, 8e6][g.next() as usize % 6];
                // One in four far off and well inside the view.
                let slope = if k % 4 == 1 { scale * 1e-6 } else { scale };
                let mut rows = [[0; 4]; 4];
                rows.as_flattened_mut().fill_with(|| {
                    let x = (g.next() as f32 / u32::MAX as f32).mul_add(2.0, -1.0) * slope;
                    let zero = g.next() % 8 == 0;
                    if zero { SIGN & g.next() } else { x.to_bits() }
                });
                match k % 4 {
                    // w is z and a bit: a camera among the vertices.
                    0 => (rows[3], rows[3][3]) = (rows[2], (scale * 0.1).to_bits()),
                    1 => (rows[2][3], rows[3][3]) = ((scale * 0.5).to_bits(), scale.to_bits()),
                    _ if k % 37 == 2 => rows[k as usize / 4 % 4][1] = 0x7F12_3456,
                    _ => {}
                }
                let (mirrored, to) = (g.next() & 1 != 0, KEPT_INDICES + (g.next() & 126));

                let m = &mut Mem(mem);
                let bring = |j: &mut Job| {
                    j.dma(VERTICES, 0, size, cmd::GET);
                    j.dma(INDICES, size, at + 2 * count, cmd::GET);
                };
                let ls = &mut Ls::new(&mut a);
                bring(&mut Job::new(ls, m, f));
                transform(ls, VERTICES + from, TRANSFORMED, n, &rows, f);
                let want = cull(ls, to, INDICES + at, TRANSFORMED, count, mirrored, f);
                kept += want;
                let mut run = |store: &mut [u8; LS_SIZE], host: u32, in_place: bool| {
                    let ls = &mut Ls::new(store);
                    let mut j = Job::new(ls, m, f);
                    j.host = host;
                    if in_place {
                        j.vertices = j.mfc.view(j.ls, 0, size).map(|v| (v, 0));
                        let v = j.mfc.view(j.ls, size, at + 2 * count);
                        j.indices = v.map(|v| (v, size));
                    } else {
                        bring(&mut j);
                    }
                    j.transform(VERTICES + from, n, &rows);
                    taken += u32::from(j.host != 0);
                    assert_eq!(j.kept(to, INDICES + at, count, mirrored), want, "run {k}");
                    // Now and then the vertices stay for the next run, as they do in the job.
                    if in_place || k % 3 == 0 {
                        j.settle();
                    }
                    j.host
                };
                host = run(&mut b, host, false);
                run(&mut c, 0, true);
                if host == 0 {
                    let at = a.iter().zip(b.iter()).position(|(a, b)| a != b);
                    assert_eq!(at, None, "run {k}");
                }
                // What is written out: the kept ones, made up to a quadword.
                let out = to as usize..(to + 2 * want).next_multiple_of(16) as usize;
                assert!(count == 0 || a[out.clone()] == c[out], "run {k}");
            }
            assert!(kept > 50_000, "{kept}");
            assert!(
                taken > 10_000 || cfg!(not(target_arch = "aarch64")),
                "{taken}"
            );
        });
    }
}
