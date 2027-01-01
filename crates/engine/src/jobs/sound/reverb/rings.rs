//! The reverb's memory: rings of samples in main memory.

use super::super::super::fields::{LockMfc, from_int, from_uint, to_int, to_uint};
use super::super::super::lanes::ONE;
use super::super::super::physics::load::{get_as, put_as};
use super::super::super::spu_ops::W;
use super::super::filter::clamp;
use super::super::{FRAMES, PLANE, RATE, Raw, SILENT, put_back, view, view_mut};
use super::state;
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::{LS_SIZE, Ls};

/// A ring's first quadword: where it begins and ends, and its size in samples and in bytes.
fn begin(ls: &mut Ls, at: u32, size: u32, base: u32, samples: u32) {
    clear(ls, at, size);
    let bytes = 4 * samples;
    ls.set_q(at, Q([base, base.wrapping_add(bytes), samples, bytes]));
}

fn clear(ls: &mut Ls, at: u32, size: u32) {
    for o in (0..size).step_by(16) {
        ls.set_q(at + o, Q([0; 4]));
    }
}

/// Moves a ring on: the words at `write`, where it is written, and `filled`, how much of it has
/// been.
fn move_on(ls: &mut Ls, at: u32, [write, filled]: [u32; 2]) {
    let [_, end, samples, bytes] = ls.q(at).0;
    ls.set_w(at + write, a_run_on(ls.w(at + write), end, bytes));
    let filled_now = ls.w(at + filled) + FRAMES as u32;
    ls.set_w(at + filled, filled_now.min(samples));
}

/// A run further on in a ring of `bytes` that ends at `end`.
const fn a_run_on(at: u32, end: u32, bytes: u32) -> u32 {
    let next = at.wrapping_add(PLANE);
    if end > next {
        next
    } else {
        next.wrapping_sub(bytes)
    }
}

/// So many samples behind `at` in a ring of `bytes` that begins at `base`.
const fn behind(at: u32, samples: u32, base: u32, bytes: u32) -> u32 {
    let read = at.wrapping_sub(4 * samples);
    if base > read {
        read.wrapping_add(bytes)
    } else {
        read
    }
}

/// The early echo's ring, read at up to four places behind where it is written.
pub mod tapped {
    use super::*;

    pub const BYTES: u32 = 0x0C;
    const WRITE: u32 = 0x10;
    const COUNT: u32 = 0x14;
    const FILLED: u32 = 0x1C;
    /// For each tap: where it is read, past a quadword and past a line of 128 bytes, its time,
    /// what the time is short of a whole sample, and the samples.
    const PAST_16: u32 = 0x20;
    const PAST_128: u32 = 0x60;
    const TIME: u32 = 0xA0;
    const SHORT: u32 = 0xE0;
    const DELAY: u32 = 0x120;
    const READ: u32 = 0x160;
    /// Where the samples are in the local store with what comes before them, the samples
    /// themselves and how much there is: only until the run's samples are written.
    const AT: u32 = 0x1A0;
    const FROM: u32 = 0x1E0;
    const FETCHED: u32 = 0x220;
    const SIZE: u32 = 0x260;

    /// Moves the taps to their times; the whole ring's length in seconds is one.
    pub fn aim(ls: &mut Ls, f: Fpu, at: u32, base: u32, taps: Option<W>) {
        if ls.w(at) == 0 {
            let samples = up(f.fm(from_uint(RATE), ONE)).next_multiple_of(FRAMES as u32);
            begin(ls, at, SIZE, base, samples);
            ls.set_w(at + WRITE, base);
            if taps.is_some() {
                ls.set_q(at + READ, Q([base; 4]));
            }
        }
        ls.set_w(at + COUNT, if taps.is_some() { 4 } else { 0 });
        let ([base, _, _, bytes], write) = (ls.q(at).0, ls.w(at + WRITE));
        for (i, time) in (0u32..).zip(taps.into_iter().flatten()) {
            let k = at + 4 * i;
            let old = ls.w(k + TIME);
            if old == time || float::is_zero(old) && float::is_zero(time) {
                continue;
            }
            let n = f.fm(time, from_uint(RATE));
            let whole = from_int(to_int(n, 0));
            let delay = up(n);
            let read = behind(write, delay, base, bytes);
            ls.set_w(k + TIME, time);
            ls.set_w(k + SHORT, f.fs(ONE, f.fs(n, whole)));
            ls.set_w(k + DELAY, delay);
            ls.set_w(k + READ, read);
            ls.set_w(k + PAST_16, read & 15);
            ls.set_w(k + PAST_128, read & 127);
        }
    }

    /// The next whole number.
    fn up(x: u32) -> u32 {
        let n = to_int(x, 0);
        n + u32::from(float::fcgt(x, from_int(n)) != 0)
    }

    /// Fetches each tap's run of samples through the room from `room` on, and moves it on: where
    /// each begins in the local store, but for those before the ring's first.
    pub fn read(ls: &mut Ls, mfc: &mut dyn LockMfc, at: u32, mut room: u32) -> [Option<u32>; 4] {
        let ([base, end, _, bytes], filled) = (ls.q(at).0, ls.w(at + FILLED));
        [0, 4, 8, 12].map(|k| {
            let k = at + k;
            let [read, past, delay] = [READ, PAST_128, DELAY].map(|o| ls.w(k + o));
            ls.set_w(k + READ, a_run_on(read, end, bytes));
            let size = (past + PLANE).next_multiple_of(128).min(bytes);
            let to = room;
            room += size;
            for (o, x) in [(AT, to), (FROM, to + past), (FETCHED, size)] {
                ls.set_w(k + o, x);
            }
            if delay > filled {
                return None;
            }
            let from = read.wrapping_sub(past);
            let first = size.min(end.wrapping_sub(from));
            get_as(ls, mfc, to, from, first, 0);
            if first < size {
                get_as(ls, mfc, to + first, base, size - first, 0);
            }
            Some(to + past)
        })
    }

    /// What [`read`] fetched.
    pub fn views<'a>(ls: &'a Ls, at: [Option<u32>; 4], rooms: &'a mut [Raw; 4]) -> [&'a Raw; 4] {
        let mut at = at.into_iter();
        rooms
            .each_mut()
            .map(|room| at.next().flatten().map_or(&SILENT, |at| view(ls, at, room)))
    }

    /// Writes the run's samples from `from`.
    pub fn write(ls: &mut Ls, mfc: &mut dyn LockMfc, at: u32, from: u32) {
        put_as(ls, mfc, from, ls.w(at + WRITE), PLANE, 0);
        move_on(ls, at, [WRITE, FILLED]);
        for o in [AT, FROM, FETCHED] {
            clear(ls, at + o, 16);
        }
    }
}

/// A line: a ring a little longer than its delay, so that what is read next lies just after what
/// is written.
pub mod line {
    use super::*;

    /// The ring's bytes in whole lines of 128: the next ring begins after them.
    pub const ROOM: u32 = 0x10;
    const LENGTH: u32 = 0x14;
    /// The part of a sample in the length.
    pub const PART: u32 = 0x18;
    const LONGEST: u32 = 0x1C;
    const DELAY: u32 = 0x20;
    const READ: u32 = 0x24;
    const WRITE: u32 = 0x28;
    const FILLED: u32 = 0x2C;
    /// The run's two pieces of the ring: the samples in the first, and how the ones read are
    /// shared between them.
    const IN_FIRST: u32 = 0x48;
    const AFTER: u32 = 0x54;
    const READ_FIRST: u32 = 0x58;
    const READ_AFTER: u32 = 0x5C;
    const NUMBER: u32 = 0x60;

    /// The pieces of a ring a run works on, copied to the local store one after the other.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Window {
        /// Main memory's address and the size of each.
        pieces: [[u32; 2]; 2],
        pub at: u32,
        write: u32,
        read: u32,
    }

    /// Aims a line at its new length and fetches the pieces it works on to below `top`.
    pub fn open(
        ls: &mut Ls,
        mfc: &mut dyn LockMfc,
        f: Fpu,
        at: u32,
        [base, longest, length, number, top]: [u32; 5],
    ) -> Window {
        const N: u32 = FRAMES as u32;
        if ls.w(at) == 0 {
            let samples = to_uint(longest, 0);
            begin(ls, at, state::LINE, base, samples);
            ls.set_w(at + ROOM, (4 * samples).next_multiple_of(128));
            ls.set_w(at + LONGEST, longest);
            ls.set_w(at + WRITE, base);
            ls.set_w(at + NUMBER, number);
        }
        let longest = ls.w(at + LONGEST);
        let least = f.fs(longest, 0x4300_0000);
        let [length, ..] = clamp::<Fpu>([length; 4], least, longest);
        let delay = to_int(length, 0);
        let [base, end, samples, bytes] = ls.q(at).0;
        let write = ls.w(at + WRITE);
        let read = behind(write, delay, base, bytes);
        ls.set_w(at + LENGTH, length);
        ls.set_w(at + PART, f.fs(length, from_int(delay)));
        ls.set_w(at + DELAY, delay);
        ls.set_w(at + READ, read);

        let past = write & 127;
        let ahead = samples.wrapping_sub(delay);
        let span = 4 * ahead + PLANE;
        let to_end = end.wrapping_sub(write);
        let size = (past + span.min(to_end)).next_multiple_of(128);
        let more = span.saturating_sub(to_end).next_multiple_of(128);
        let room = top - size - more;
        let mut w = Window {
            pieces: [[write & !127, size], [base, more]],
            at: room,
            write: room + past,
            read: room + past + 4 * ahead,
        };
        let mut shares = [ahead + N, 0, N, 0];
        if more != 0 {
            let first = to_end >> 2;
            shares = [first, ahead + N - first, 0, N];
            if to_end > 4 * ahead {
                (shares[2], shares[3]) = (first - ahead, N + ahead - first);
            } else {
                w.read = room + size + (read & 127);
            }
        }
        for (o, x) in [IN_FIRST, AFTER, READ_FIRST, READ_AFTER]
            .into_iter()
            .zip(shares)
        {
            ls.set_w(at + o, x);
        }
        // A ring that hasn't been written all round yet is silent, though the program fetches the
        // second piece all the same.
        if samples > ls.w(at + FILLED) {
            clear(ls, room, size);
        } else {
            get_as(ls, mfc, room, w.pieces[0][0], size, 0);
        }
        if more != 0 {
            get_as(ls, mfc, room + size, base, more, 0);
        }
        w
    }

    /// Where the second piece begins.
    const fn second(w: Window) -> u32 {
        w.at + w.pieces[0][1]
    }

    /// The run's samples, as long ago as the line's whole samples: in the local store or, from two
    /// pieces, in `room`.
    pub fn read<'a>(ls: &'a Ls, at: u32, w: Window, room: &'a mut Raw) -> &'a Raw {
        let first = ls.w(at + READ_FIRST) as usize;
        if first == 0 || first >= FRAMES {
            return view(ls, w.read, room);
        }
        let (a, b) = room.as_flattened_mut().split_at_mut(4 * first);
        part_in(ls, w.read, a);
        part_in(ls, second(w), b);
        room
    }

    /// Where the run's samples are to be written: in the local store or, for two pieces, `room`.
    pub fn target(ls: &mut Ls, at: u32, w: Window, room: &mut Raw) -> *mut Raw {
        if ls.w(at + IN_FIRST) as usize >= FRAMES {
            view_mut(ls, w.write, room)
        } else {
            room
        }
    }

    /// Moves the line on, its samples written to [`target`].
    pub fn close(ls: &mut Ls, mfc: &mut dyn LockMfc, at: u32, w: Window, room: &Raw) {
        let first = ls.w(at + IN_FIRST) as usize;
        if first >= FRAMES {
            put_back(ls, w.write, room);
        } else {
            let (a, b) = room.as_flattened().split_at(4 * first);
            part_out(ls, w.write, a);
            part_out(ls, second(w), b);
        }
        let [[ea, size], [base, more]] = w.pieces;
        put_as(ls, mfc, w.at, ea, size, 0);
        if more != 0 {
            put_as(ls, mfc, second(w), base, more, 0);
        }
        move_on(ls, at, [WRITE, FILLED]);
    }

    /// Copies between a part of a plane and the local store, from its word at `at` on.
    fn part_in(ls: &Ls, at: u32, to: &mut [u8]) {
        let at = at as usize & (LS_SIZE - 1) & !3;
        let n = to.len().min(LS_SIZE - at);
        // SAFETY: `n` bytes from `at` are in the store, and `to` is not.
        unsafe { std::ptr::copy_nonoverlapping(ls.as_ptr().add(at), to.as_mut_ptr(), n) };
    }

    fn part_out(ls: &mut Ls, at: u32, from: &[u8]) {
        let at = at as usize & (LS_SIZE - 1) & !3;
        let n = from.len().min(LS_SIZE - at);
        // SAFETY: as in `part_in`.
        unsafe { std::ptr::copy_nonoverlapping(from.as_ptr(), ls.as_ptr().cast_mut().add(at), n) };
    }
}
