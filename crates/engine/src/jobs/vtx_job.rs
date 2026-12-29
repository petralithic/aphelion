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

use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{Ls, cmd};

use super::fields::{LockMfc, half, set_half};
use super::lanes::{Lanes, ONE, SIGN, run};
use super::spu_ops::{Regs, W};
use super::vtx;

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
const MATRIX_BUFFERS: u32 = 0x3D30;
const LIST_BUFFERS: u32 = 0x3D40;

/// The transformed vertices, the indices, the ones kept and the packed vertices.
const TRANSFORMED: u32 = 0x3E00;
const INDICES: u32 = 0xFE00;
const KEPT_INDICES: u32 = 0x1_2F00;
const VERTICES: u32 = 0x1_6000;
/// Bytes a packed vertex.
const PACKED: u32 = 20;
const DMA_MAX: u32 = 16384;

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

struct Job<'a, 'b> {
    ls: &'a mut Ls<'b>,
    mfc: &'a mut dyn LockMfc,
    f: Fpu,
    /// What the NEON loops take their arguments in.
    regs: &'a mut Regs,
}

impl Job<'_, '_> {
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
        let mut done = 0;
        while done < size {
            let n = (size - done).min(DMA_MAX);
            self.mfc
                .dma(self.ls, lsa + done, ea.wrapping_add(done), n, 0, c);
            done += n;
        }
    }
    /// List `i`'s address and size.
    fn list(&self, i: u32) -> (u32, u32) {
        let e = self.w(TABLE + 4 * i);
        let ea = self.w(LISTS_EA).wrapping_add(e & 0xFF_FFFF);
        (ea, e >> 24 << 4)
    }
    fn get_list(&mut self, i: u32, buffer: u32) {
        let (ea, size) = self.list(i);
        let to = self.w(LIST_BUFFERS + 4 * buffer);
        self.dma(to, ea, size, cmd::GET);
    }
    /// The matrix of the list in `buffer`.
    fn get_matrix(&mut self, buffer: u32) {
        let list = self.w(LIST_BUFFERS + 4 * buffer);
        let ea = self
            .w(MATRICES_EA)
            .wrapping_add(half(self.ls, list + 8) << 8);
        let to = self.w(MATRIX_BUFFERS + 4 * buffer);
        self.dma(to, ea, 256, cmd::GET);
    }
    fn matrix(&self) -> Matrix {
        let at = self.w(MATRIX_BUFFERS);
        let m: [W; 4] = std::array::from_fn(|i| self.ls.q(at + 16 * i as u32).0);
        let [x, y, z, side] = self.ls.q(at + 0xC0).0;
        let rows = std::array::from_fn(|c| self.f.fm4(m.map(|r| r[c]), [x, y, z, ONE]));
        (rows, side >> 31 != 0)
    }
    /// Starts on a mesh's packed vertices, or its indices. Data comes in whole 128-byte lines.
    fn get_vertices(&mut self, m: Mesh) {
        let (ea, n) = (m.vertex_ea(self.ls), m.vertices(self.ls) * PACKED);
        self.get_lines(VERTICES, ea, n);
    }
    fn get_indices(&mut self, m: Mesh) {
        let (ea, n) = (m.index_ea(self.ls), m.indices(self.ls) * 2);
        self.get_lines(INDICES, ea, n);
    }
    fn get_lines(&mut self, to: u32, at: u32, bytes: u32) {
        let ea = (at & 0x7FFF_FF80).wrapping_add(self.w(DATA_EA));
        self.dma(to, ea, (bytes + (at & 127) + 127) & !127, cmd::GET);
    }
    /// Goes on to list `i`, which is loaded, and reads further ahead.
    fn advance(&mut self, ahead: &mut u32) {
        let m = self.ls.q(MATRIX_BUFFERS).0;
        self.ls.set_q(MATRIX_BUFFERS, Q([m[1], m[0], 0, 0]));
        let mut l = self.ls.q(LIST_BUFFERS).0;
        l.rotate_left(1);
        self.ls.set_q(LIST_BUFFERS, Q(l));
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
        let kept = cull(
            self.ls,
            self.regs,
            to,
            INDICES + (index_ea & 127),
            n,
            mirrored,
            self.f,
        );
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

    fn meshes(&mut self) {
        let lists = self.w(LISTS);
        for i in 0..lists.clamp(1, 3) {
            self.get_list(i, i);
        }
        self.wait();
        for i in 0..lists.clamp(1, 2) {
            self.get_matrix(i);
        }
        self.wait();

        let share = self.w(SHARE);
        let mut out = self.w(OUT_EA);
        let (mut list, mut ahead) = (0, 3);
        let mut now = Todo::first(self.ls, self.w(LIST_BUFFERS));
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
            transform(self.ls, self.regs, VERTICES + from, n, &rows, self.f);
            let (was, next) = (mirrored, now.next());
            let after = next.unwrap_or_else(|| {
                if lists > list + 1 {
                    self.advance(&mut ahead);
                    (rows, mirrored) = self.matrix();
                }
                Todo::first(self.ls, self.w(LIST_BUFFERS))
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
                let (ea, size) = self.list(list);
                self.dma(now.list, ea, size, cmd::PUT);
                list += 1;
                if !room || lists <= list {
                    return;
                }
            }
            now = after;
        }
    }
}

/// The job, from its main function's entry to its return.
pub fn run(ls: &mut Ls, r: &mut Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let ctx = r[3][0];
    let mut regs = [[0; 4]; 128];
    let mut j = Job {
        ls,
        mfc,
        f,
        regs: &mut regs,
    };
    j.dma(CTX, ctx, CTX_SIZE, cmd::GET);
    j.wait();
    // The SPU's clock counts down.
    let start = !j.mfc.clock();
    j.ls.set_w(TIME, start);
    j.ls.set_w(PASSED, j.w(PASSED_FROM));
    let table = (4 * j.w(LISTS) + 127) & !127;
    j.dma(TABLE, j.w(TABLE_EA), table, cmd::GET);
    j.wait();
    j.meshes();
    let took = (!j.mfc.clock()).wrapping_sub(start);
    j.ls.set_w(TIME, took);
    j.dma(CTX, ctx, CTX_SIZE, cmd::PUT);
    j.wait();
    // The last tag status.
    r[3] = [1, 0, 0, 0];
}

/// `n` packed vertices at `from` through a matrix (four `rows` for x, y, z and 1) to
/// [`TRANSFORMED`]: clip flags, x, y and w each. Every four are done together, so up to three
/// more than `n` come out.
fn transform(ls: &mut Ls, regs: &mut Regs, from: u32, n: u32, rows: &[W; 4], f: Fpu) {
    (regs[3][0], regs[4][0], regs[5][0]) = (from, TRANSFORMED, n);
    regs[6..10].copy_from_slice(rows);
    if !vtx::transform(ls.as_ptr().cast_mut(), regs) {
        transform_any(ls, from, TRANSFORMED, n, rows, f);
    }
}

/// [`transform`] on any host, in the SPU's order of operations.
fn transform_any(ls: &mut Ls, from: u32, to: u32, n: u32, rows: &[W; 4], f: Fpu) {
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
/// whose corners in [`TRANSFORMED`] are all outside one side of the view or go round the wrong
/// way. Returns how many it kept.
fn cull(ls: &mut Ls, regs: &mut Regs, to: u32, from: u32, n: u32, mirrored: bool, f: Fpu) -> u32 {
    (regs[3][0], regs[4][0], regs[5][0], regs[6]) = (to, from, TRANSFORMED, [n; 4]);
    // The NEON loop adds up addresses in whole quadwords, all the same.
    (regs[3], regs[4]) = ([to; 4], [from; 4]);
    regs[7] = [if mirrored { SIGN } else { 0 }; 4];
    if vtx::cull(ls.as_ptr().cast_mut(), regs) {
        regs[3][0]
    } else {
        cull_any(ls, to, from, TRANSFORMED, n, mirrored, f)
    }
}

/// [`cull`] on any host. The SPU takes eight triangles a turn: the list is filled up with zeros
/// for that, and what follows the kept ones in the last turn's four quadwords is zero.
fn cull_any(ls: &mut Ls, to: u32, from: u32, corners: u32, n: u32, mirrored: bool, f: Fpu) -> u32 {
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
        let p = [0, 1, 2].map(|c| {
            L::tr([0, 1, 2, 3].map(|t| {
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
    use crate::jobs::spu_ops::in_spu_float_mode;
    use perihelion_runtime::spu::ls::LS_SIZE;

    fn store() -> Box<[u8; LS_SIZE]> {
        vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap()
    }

    /// A vertex by hand: through an identity matrix with w 100.
    #[test]
    fn a_vertex_gets_its_place_and_clip_flags() {
        in_spu_float_mode(|| {
            let mut b = store();
            let mut ls = Ls::new(&mut b);
            for (i, v) in [30i16, -101, 7].into_iter().enumerate() {
                set_half(
                    &mut ls,
                    VERTICES + 2 * i as u32,
                    u32::from(v.cast_unsigned()),
                );
            }
            let f = |x: f32| x.to_bits();
            let rows = [
                [ONE, 0, 0, 0],
                [0, ONE, 0, 0],
                [0, 0, ONE, 0],
                [0, 0, 0, f(100.0)],
            ];
            transform_any(&mut ls, VERTICES, TRANSFORMED, 1, &rows, Fpu::current());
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
            let mut b = store();
            let mut ls = Ls::new(&mut b);
            let corners = [
                (0.0f32, 0.0f32),
                (1.0, 0.0),
                (0.0, 1.0),
                (9.0, 0.0),
                (9.0, 1.0),
            ];
            for (i, (x, y)) in corners.into_iter().enumerate() {
                let flags = if x > 5.0 { 0x7F00_0000 } else { 0 };
                let q = [flags, x.to_bits(), y.to_bits(), 5f32.to_bits()];
                ls.set_q(TRANSFORMED + 16 * i as u32, Q(q));
            }
            // Around one way, around the other, and one with every corner off the side.
            let list = [0, 1, 2, 0, 2, 1, 3, 4, 3];
            for mirrored in [false, true] {
                for (i, v) in list.into_iter().enumerate() {
                    set_half(&mut ls, INDICES + 2 * i as u32, v);
                }
                let f = Fpu::current();
                let to = KEPT_INDICES + 16;
                let n = cull_any(&mut ls, to, INDICES, TRANSFORMED, 9, mirrored, f);
                let got: Vec<u32> = (0..3).map(|i| half(&ls, to + 2 * i)).collect();
                assert_eq!(got, if mirrored { [0, 2, 1] } else { [0, 1, 2] });
                // The filled-up list's zeros are triangles of no size, which don't count as
                // mirrored, up to as many as came in.
                assert_eq!(n, if mirrored { 3 } else { 9 });
            }
        });
    }
}
