//! The game's sound programs in Rust: the synth, which plays up to eight voices of compressed
//! sound into the output's channels, and its last step, which filters and measures the sum.
//!
//! A sound program is not started like the other jobs: a small job manager in the local store
//! loads its buffers and hands it a command ([`manager`]). The Rust programs take the same
//! buffers and leave the same sound in them.

pub mod filter;
pub mod free;
pub mod gain;
pub mod manager;
pub mod master;
pub mod reverb;
pub mod synth;
pub mod voice;

use super::spu_ops::W;
use free::{Block, Quad};
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};

/// Frames in a run.
pub const FRAMES: usize = 256;
/// Four-sample steps in a run.
pub const QUADS: usize = FRAMES / 4;
/// Samples a second.
pub const RATE: u32 = 48_000;
/// One over the frames of a run.
pub const PER_FRAME: u32 = 0x3B80_0000;

/// A channel's samples for one run, in time order.
pub type Plane = [W; QUADS];

/// Four channels.
pub type Four = [Plane; 4];

/// The bytes of a plane in the local store.
pub const PLANE: u32 = 4 * FRAMES as u32;

/// A plane as the SPU stores it.
pub type Raw = [Quad; QUADS];

const SILENT: Raw = [[0; 16]; QUADS];

/// Samples a loop reads four at a time, wherever they are.
pub trait Samples {
    fn four<L: Block>(&self, q: usize) -> L::V;
}

impl Samples for Plane {
    #[inline(always)]
    fn four<L: Block>(&self, q: usize) -> L::V {
        L::v(self[q])
    }
}

impl Samples for Raw {
    #[inline(always)]
    fn four<L: Block>(&self, q: usize) -> L::V {
        L::get(&self[q])
    }
}

/// Where the plane from the word at `at` on begins, if it lies in one piece in the local store.
const fn whole(at: u32) -> Option<usize> {
    let at = at as usize & (LS_SIZE - 1) & !3;
    if at + PLANE as usize <= LS_SIZE {
        Some(at)
    } else {
        None
    }
}

/// The plane from the word at `at` on, in the local store or, where that ends before it does,
/// copied to `room`.
fn view<'a>(ls: &'a Ls, at: u32, room: &'a mut Raw) -> &'a Raw {
    if let Some(at) = whole(at) {
        // SAFETY: the plane's bytes are in the store, which `ls` lends for as long.
        return unsafe { &*ls.as_ptr().add(at).cast::<Raw>() };
    }
    for (i, to) in (0u32..).zip(room.as_flattened_mut().as_chunks_mut::<4>().0) {
        *to = ls.w(at.wrapping_add(4 * i)).to_be_bytes();
    }
    room
}

/// [`view`] to write to. What was written to `room` goes to the store with [`put_back`].
fn view_mut<'a>(ls: &'a mut Ls, at: u32, room: &'a mut Raw) -> &'a mut Raw {
    whole(at).map_or(room, |at| {
        // SAFETY: as in `view`, and `ls` is lent whole.
        unsafe { &mut *ls.as_ptr().cast_mut().add(at).cast::<Raw>() }
    })
}

/// The second half of [`view_mut`].
fn put_back(ls: &mut Ls, at: u32, room: &Raw) {
    if whole(at).is_none() {
        for (i, x) in (0u32..).zip(room.as_flattened().as_chunks::<4>().0) {
            ls.set_w(at.wrapping_add(4 * i), u32::from_be_bytes(*x));
        }
    }
}

/// Quadwords of the local store from `at` on, or copied to `room`, which is as long, if it ends
/// before they do.
fn view_bytes<'a>(ls: &'a Ls, at: u32, room: &'a mut [Quad]) -> &'a [Quad] {
    let from = at as usize & (LS_SIZE - 1) & !15;
    if from + 16 * room.len() <= LS_SIZE {
        // SAFETY: the bytes are in the store, which `ls` lends for as long.
        return unsafe { std::slice::from_raw_parts(ls.as_ptr().add(from).cast(), room.len()) };
    }
    for (q, to) in (0u32..).zip(room.iter_mut()) {
        <Fpu as Block>::put(to, ls.q(at.wrapping_add(16 * q)).0);
    }
    room
}

/// The `N` quadwords from `at` on.
fn quads<const N: usize>(ls: &Ls, at: u32) -> [W; N] {
    std::array::from_fn(|i| ls.q(at + 16 * i as u32).0)
}

fn set_quads(ls: &mut Ls, at: u32, x: &[W]) {
    for (i, x) in (0..).zip(x) {
        ls.set_q(at + 16 * i, Q(*x));
    }
}

/// Nothing to read.
struct Silence;

impl Samples for Silence {
    #[inline(always)]
    fn four<L: Block>(&self, _: usize) -> L::V {
        L::dup(0)
    }
}
