//! A voice's sound: what it reads of its stream in a run, the decoding, and the step from the
//! stream's rate to the output's.

use super::super::fields::{LockMfc, from_int, from_uint, to_int, to_uint};
use super::super::physics::load::get_as;
use super::super::spu_ops::W;
use super::free::{Block, Quad, watched};
use super::{FRAMES, Plane, view_bytes};
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;

/// Where a voice's setting keeps its stream (offsets in the setting).
mod stream {
    pub const KIND: u32 = 0x00;
    /// Stream samples per output sample.
    pub const STEP: u32 = 0x04;
    /// The sample a loop goes back to, or -1, and the stream's length.
    pub const LOOP: u32 = 0x14;
    pub const LENGTH: u32 = 0x18;
    /// The stream in main memory, and its loop's part.
    pub const DATA: u32 = 0x1C;
    pub const LOOP_DATA: u32 = 0x20;
    /// The stream is a list of pieces.
    pub const PIECES: u32 = 0x2C;
    pub const PIECE_LIST: u32 = 0x34;
}

/// A voice's state: how far its stream is.
mod state {
    pub const STEP: u32 = 0x00;
    /// The place between two samples.
    pub const PART: u32 = 0x04;
    /// Samples the run needs, and those it passes.
    pub const NEEDS: u32 = 0x08;
    pub const PASSES: u32 = 0x0C;
    /// The next sample to decode, its data, and whether the stream has ended.
    pub const NEXT: u32 = 0x10;
    pub const DATA: u32 = 0x14;
    pub const ENDED: u32 = 0x18;
    pub const BLOCKS: u32 = 0x1C;
    pub const ROOM: u32 = 0x20;
    /// Decoded samples kept from the last run, and those of them this run uses.
    pub const KEPT: u32 = 0x24;
    pub const USED: u32 = 0x28;
    pub const DECODED: u32 = 0x2C;
    pub const LOOPS: u32 = 0x3C;
    /// The last samples decoded, the newest at the end.
    pub const TAIL: u32 = 0x40;
    pub const TAIL_LEN: u32 = 32;
}

/// The one stream format the game uses: blocks of 16 bytes, 28 samples each.
const BLOCK: u32 = 16;
const BLOCK_SAMPLES: u32 = 28;
/// The room for what a run reads of a stream.
pub const ROOM: u32 = 0x280;
const NONE: u32 = u32::MAX;
/// The blocks [`ROOM`] holds.
const BLOCKS: usize = (ROOM / BLOCK) as usize;

/// Samples before a run's first: those kept and the resampler's three.
const LEAD: usize = 36;
/// Room for a run's samples: what [`ROOM`] holds, and silence past its end.
pub const SAMPLES: usize = LEAD + BLOCKS * BLOCK_SAMPLES as usize + 8;

/// Whether the voice's stream is of a kind [`fetch`] knows.
pub fn known(ls: &Ls, setting: u32) -> bool {
    ls.w(setting + stream::KIND) == 0
        && (ls.w(setting + stream::PIECES) == 0 || ls.w(setting + stream::PIECE_LIST) == 0)
}

/// The nearest whole number at or under `x`, for floats under 2^23.
fn floor(x: u32) -> u32 {
    let n = to_int(x, 0);
    n.wrapping_sub(u32::from(float::fcgt(from_int(n), x) != 0))
}

/// The blocks that hold that many samples.
fn blocks_for(f: Fpu, samples: u32) -> u32 {
    let blocks = super::filter::div(f, from_uint(samples), from_uint(BLOCK_SAMPLES));
    let whole = to_int(blocks, 0);
    whole + u32::from(float::fcgt(blocks, from_uint(whole)) != 0)
}

/// Reads what the run needs of a voice's stream to `at`; whether the stream has ended.
pub fn fetch(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    [setting, voice, at]: [u32; 3],
    starts: bool,
) -> bool {
    let step = ls.w(setting + stream::STEP);
    let place = f.fma(from_uint(FRAMES as u32), step, ls.w(voice + state::PART));
    let passes = floor(place);
    let part = f.fs(place, from_int(to_int(place, 0)));
    let needs = passes + u32::from(float::fcgt(part, step) != 0);
    ls.set_w(voice + state::STEP, step);
    ls.set_w(voice + state::NEEDS, needs);
    ls.set_w(voice + state::PASSES, passes);
    if starts {
        ls.set_w(voice + state::DATA, ls.w(setting + stream::DATA));
        ls.set_w(voice + state::LOOPS, 0);
    }

    let kept = ls.w(voice + state::KEPT);
    let used = if needs as i32 > kept as i32 {
        kept
    } else {
        needs
    };
    ls.set_w(voice + state::USED, used);
    let length = ls.w(setting + stream::LENGTH);
    let again = ls.w(setting + stream::LOOP);
    let mut next = ls.w(voice + state::NEXT);
    let mut data = ls.w(voice + state::DATA);
    let mut left = needs.wrapping_sub(used) as i32;
    let mut ended = again == NONE && length <= next.wrapping_add(used);
    let (mut blocks, mut decoded, mut to) = (0, 0, at);
    while left > 0 && !ended {
        let mut n = left as u32;
        if length <= next.wrapping_add(n) {
            ended = true;
            n = length.wrapping_sub(next);
            if n as i32 <= 0 {
                break;
            }
        }
        let more = blocks_for(f, n);
        get_as(ls, mfc, to, data & !15, more * BLOCK, 0);
        blocks += more;
        next = next.wrapping_add(more * BLOCK_SAMPLES);
        decoded += more * BLOCK_SAMPLES;
        left -= (more * BLOCK_SAMPLES) as i32;
        data = data.wrapping_add(more * BLOCK);
        to += more * BLOCK;
        if again != NONE && length <= next {
            next = again;
            data = ls.w(setting + stream::LOOP_DATA);
            ls.set_w(voice + state::LOOPS, ls.w(voice + state::LOOPS) + 1);
            ended = false;
        }
    }
    ls.set_w(voice + state::NEXT, next);
    ls.set_w(voice + state::DATA, data);
    ls.set_w(voice + state::BLOCKS, blocks);
    ls.set_w(voice + state::DECODED, decoded);
    if ended {
        ls.set_w(voice + state::ENDED, ls.w(voice + state::ENDED) | 1);
    }
    ended
}

/// A voice's decoded samples, the run's first new one at [`LEAD`].
type Samples = [u32; SAMPLES];

/// The resampler's weights for each of 256 places between two samples.
pub type Weights = [W; 256];

/// The weights at `at`.
pub fn weights(ls: &Ls, at: u32) -> Weights {
    std::array::from_fn(|i| ls.q(at + 16 * i as u32).0)
}

/// Room for four voices' samples.
pub type Room = [[u32; SAMPLES]; 4];

/// Decodes four voices' blocks and brings each to the output's rate, at a level of its own:
/// `voices` has each one's setting, state and what [`fetch`] read of its stream.
pub fn render(
    ls: &mut Ls,
    f: Fpu,
    weights: &Weights,
    (voices, levels): (&[Option<[u32; 3]>; 4], [W; 4]),
    samples: &mut Room,
    out: &mut [Plane; 4],
) {
    let mut runs = [const { None }; 4];
    let mut most = 0;
    for (i, v) in voices.iter().enumerate() {
        let &Some([setting, voice, at]) = v else {
            // Its lane is decoded with the others.
            samples[i][LEAD - 2..LEAD].fill(0);
            continue;
        };
        recall(ls, [setting, voice], &mut samples[i]);
        let [blocks, passes, needs, used, decoded] = [
            state::BLOCKS,
            state::PASSES,
            state::NEEDS,
            state::USED,
            state::DECODED,
        ]
        .map(|o| ls.w(voice + o) as usize);
        most = most.max(blocks);
        runs[i] = Some(Run {
            voice,
            at,
            blocks,
            // Past the stream's end there is silence.
            silent: LEAD + decoded..(LEAD + passes.max(needs) + 4).saturating_sub(used),
            first: LEAD - 3 - used,
            step: [state::STEP, state::PART].map(|o| ls.w(voice + o)),
            level: levels[i],
        });
    }
    let mut rooms = [[[0; 16]; BLOCKS]; 4];
    let mut blocks: [&[Quad]; 4] = [&[]; 4];
    for ((to, room), run) in blocks.iter_mut().zip(&mut rooms).zip(&runs) {
        if let Some(run) = run {
            *to = view_bytes(ls, run.at, &mut room[..run.blocks]);
        }
    }
    watched!(f, |o| {
        decode(o, &blocks, most, samples);
        for i in 0..4 {
            if let Some(run) = &runs[i] {
                if !run.silent.is_empty() {
                    samples[i][run.silent.clone()].fill(0);
                }
                resample(o, weights, run, &samples[i], &mut out[i]);
            }
        }
    });
    for (run, s) in runs.iter().zip(samples) {
        let Some(run) = run else { continue };
        let voice = run.voice;
        if run.blocks != 0 {
            keep(ls, voice, s);
        }
        let [step, part] = run.step;
        let end = f.fma(step, from_uint(FRAMES as u32), part);
        ls.set_w(voice + state::PART, f.fs(end, from_uint(to_uint(end, 0))));
        ls.set_w(voice + state::BLOCKS, 0);
        ls.set_w(voice + state::ROOM, 0);
    }
}

/// A voice's run: its state, its stream's blocks, its samples after them that are silent and its
/// first one, how far apart those it plays are with the first one's place, and its level.
struct Run {
    voice: u32,
    at: u32,
    blocks: usize,
    silent: std::ops::Range<usize>,
    first: usize,
    step: [u32; 2],
    level: W,
}

/// Puts the samples the run uses of those kept, and the four before them, ahead of its new ones.
fn recall(ls: &mut Ls, [setting, voice]: [u32; 2], s: &mut Samples) {
    let [used, kept, needs, passes, next] = [
        state::USED,
        state::KEPT,
        state::NEEDS,
        state::PASSES,
        state::NEXT,
    ]
    .map(|o| ls.w(voice + o));
    let mut spent = used;
    if used as i32 > 0 && needs as i32 <= kept as i32 {
        if needs as i32 > passes as i32 {
            spent -= 1;
        }
        let again = ls.w(setting + stream::LOOP);
        let around = ls.w(setting + stream::LENGTH).wrapping_sub(again) as i32;
        if again != NONE && again <= next && around <= BLOCK_SAMPLES as i32 {
            spent = 0;
        }
    }
    let n = used + 4;
    let from = voice + state::TAIL + 4 * (state::TAIL_LEN - 4).wrapping_sub(kept);
    for i in 0..n {
        s[LEAD - n as usize + i as usize] = ls.w(from.wrapping_add(4 * i));
    }
    ls.set_w(voice + state::KEPT, kept.wrapping_sub(spent));
}

/// Keeps the samples after those the run passes, and four before them, for the next one.
fn keep(ls: &mut Ls, voice: u32, s: &Samples) {
    if ls.w(voice + state::ENDED) & 1 != 0 {
        return;
    }
    let [passes, used, decoded] =
        [state::PASSES, state::USED, state::DECODED].map(|o| ls.w(voice + o));
    let gone = passes.wrapping_sub(used);
    let left = decoded.wrapping_sub(gone);
    let n = left.wrapping_add(4);
    let to = voice + state::TAIL + 4 * state::TAIL_LEN.wrapping_sub(n);
    for i in 0..n {
        let from = (LEAD as u32 - 4).wrapping_add(gone).wrapping_add(i);
        ls.set_w(to.wrapping_add(4 * i), s[from as usize]);
    }
    ls.set_w(voice + state::KEPT, left);
    ls.set_w(voice + state::USED, 0);
}

/// How a block's samples follow from the two before: 0, and 15/16 to 61/32 of the last with
/// less of the one before it.
const FOLLOW: [[u32; 2]; 5] = [
    [0, 0],
    [0x3F70_0000, 0],
    [0x3FE6_0000, 0xBF50_0000],
    [0x3FC4_0000, 0xBF5C_0000],
    [0x3FF4_0000, 0xBF70_0000],
];

/// Decodes each voice's blocks, a voice in each lane; `most` is how many the longest has.
#[inline(always)]
fn decode<L: Block>(o: &mut L, blocks: &[&[Quad]; 4], most: usize, samples: &mut Room) {
    let zero = L::dup(0);
    let last = |k: usize| L::v([0, 1, 2, 3].map(|v: usize| samples[v][k]));
    let [mut y2, mut y1] = [last(LEAD - 2), last(LEAD - 1)];
    for b in 0..most {
        let mut follow = [[0; 4]; 2];
        let mut steps = [[zero; 7]; 4];
        for v in 0..4 {
            if let Some(block) = blocks[v].get(b) {
                let [c1, c2] = FOLLOW[usize::from(block[0] >> 4).min(FOLLOW.len() - 1)];
                follow[0][v] = c1;
                follow[1][v] = c2;
                steps[v] = L::steps(block);
            }
        }
        let [c1, c2] = [L::v(follow[0]), L::v(follow[1])];
        for i in 0..7 {
            let mut x = L::tr([steps[0][i], steps[1][i], steps[2][i], steps[3][i]]);
            for x in &mut x {
                let y = o.fma(c2, y2, *x);
                let y = o.fma(c1, y1, y);
                *x = y;
                (y2, y1) = (y1, y);
            }
            let x = L::tr(x);
            let at = LEAD + b * BLOCK_SAMPLES as usize + 4 * i;
            for v in 0..4 {
                if b < blocks[v].len() {
                    samples[v][at..at + 4].copy_from_slice(&L::w(L::settle(x[v])));
                }
            }
        }
    }
    o.take(y1);
}

/// The voice's samples at the output's rate and at their levels: each is four of `s` weighed by
/// how far between two it falls.
#[inline(always)]
fn resample<L: Block>(
    o: &mut L,
    weights: &Weights,
    run: &Run,
    s: &[u32; SAMPLES],
    out: &mut Plane,
) {
    let [step, part] = run.step;
    let s = &s[run.first..];
    if (step | part) >> 31 != 0 {
        // Not one the vectors' conversion knows.
        o.take(L::dup(u32::MAX));
    }
    let (step, part, level) = (L::dup(step), L::dup(part), L::v(run.level));
    let n = L::v([0, super::super::lanes::ONE, 0x4000_0000, 0x4040_0000]);
    let mut at = o.fma(n, step, part);
    let by = o.fm(L::dup(0x4080_0000), step);
    for out in out {
        let fixed = L::fixed(at);
        let mut p = [level; 4];
        for i in 0..4 {
            let k = (fixed[i] >> 12) as usize;
            let from = s[k..].first_chunk().expect("the run's samples are there");
            let weights = &weights[(fixed[i] >> 4 & 0xFF) as usize];
            p[i] = o.fm(L::v(*weights), L::v(*from));
        }
        let y = o.sums(p);
        let y = o.fm(level, y);
        *out = L::w(L::settle(o.take(y)));
        at = o.fa(at, by);
    }
}
