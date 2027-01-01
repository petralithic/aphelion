//! The synth: a run of up to eight voices, four at a time.

use super::super::Dead;
use super::super::fields::LockMfc;
use super::super::lanes::ONE;
use super::super::physics::load::put_as;
use super::super::simd;
use super::super::spu_ops::W;
use super::filter::{self, Stage};
use super::free::watched;
use super::gain::{Part, Speakers, envelope, gains, known as place_known, place, sum};
use super::manager::{self, Kind};
use super::{
    Four, PER_FRAME, PLANE, QUADS, SILENT, Silence, master, put_back, view, view_mut, voice,
};
use perihelion_runtime::spu::Q;
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;
use std::cell::RefCell;

/// The manager's interface, which the program is started with, points at the command there.
const COMMAND: u32 = 0x20;
/// The program's tables: the fade between speakers and the resampler's weights.
const FADE: u32 = 0x1_0020;
const WEIGHTS: u32 = 0x1_04F0;
/// Where the lifted filters keep what they have yet to write.
const FILTER_ROOM: u32 = 0x1_0380;

/// The command's flags.
const CLEAR: u32 = 1;
const MASTER: u32 = 4;

const VOICES: u32 = 8;
/// A voice's setting and state.
const SETTING: u32 = 0x200;
const STATE: u32 = 0x300;
const STATES: u32 = VOICES * SETTING;

mod setting {
    /// What the voice should do: start, fade out, stop.
    pub const ORDER: u32 = 0x80;
    pub const START: u32 = 1;
    pub const RELEASE: u32 = 2;
    pub const STOP: u32 = 4;
    pub const PLACE: u32 = 0x90;
    pub const SENDS: u32 = 0xB0;
    pub const ENVELOPE: u32 = 0xD0;
    /// Four filters before the sends, one after.
    pub const FILTERS: u32 = 0x150;
    /// An effect the game doesn't use.
    pub const EFFECT: u32 = 0x1A0;
}

mod state {
    pub const EA: u32 = 0x100;
    pub const PLAYS: u32 = 0x104;
    pub const NUMBER: u32 = 0x108;
    pub const GAINS: u32 = 0x110;
    pub const SENDS: u32 = 0x150;
    pub const ENVELOPE: u32 = 0x190;
    pub const FILTERS: u32 = 0x1C0;
    pub const FILTER: u32 = 0x30;
}

/// The run's command.
#[derive(Clone, Copy, Debug)]
struct Command {
    bus: u32,
    voices: u32,
    flags: u32,
}

impl Command {
    fn read(ls: &Ls, interface: u32) -> Self {
        let at = ls.w(interface + COMMAND);
        Self {
            bus: ls.w(at),
            voices: ls.w(at + 8).min(VOICES),
            flags: ls.w(at + 12),
        }
    }

    fn given(gpr: &Regs) -> Self {
        Self {
            bus: gpr[3][0],
            voices: gpr[5][0].min(VOICES),
            flags: gpr[6][0],
        }
    }

    fn supported(self, ls: &Ls) -> bool {
        let at = manager::buffer(ls, Kind::Voices).at;
        (0..self.voices).all(|i| {
            let s = at + SETTING * i;
            voice::known(ls, s)
                && place_known(ls, s + setting::PLACE)
                && ls.w(s + setting::EFFECT) == 0
                && filter::known(ls, s + setting::FILTERS, 5)
        })
    }
}

/// What the run leaves of the local store that nothing reads: its own data, the voices as it
/// worked on them, its scratch room and stack, and the output's settings.
pub fn dead(r1: u32) -> Dead {
    Dead([
        0..0x2000,
        FILTER_ROOM..FILTER_ROOM + 0x100,
        0x1_1B30..0x2_2000,
        0x3_7400..0x3_9C00,
        0x3_E000..r1 + 0x20,
    ])
}

/// Whether [`run`] knows everything the run asks for.
pub fn supported(ls: &Ls, interface: u32) -> bool {
    let c = Command::read(ls, interface);
    if c.flags & MASTER == 0 {
        c.supported(ls)
    } else {
        output_supported(ls)
    }
}

/// The whole program (0x4080), started with the manager's interface in `gpr[3]`.
pub fn run(ls: &mut Ls, gpr: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let c = Command::read(ls, gpr[3][0]);
    if c.flags & MASTER == 0 {
        simd::in_spu_mode(|| play_all(ls, mfc, f, c));
    } else {
        simd::in_spu_mode(|| master::run(ls, mfc, f, c.bus));
    }
}

/// Whether [`voices`] knows everything the voices ask for.
pub fn voices_supported(ls: &Ls, gpr: &Regs) -> bool {
    Command::given(gpr).supported(ls)
}

/// The voices' part of the program (0x83F8), with how many there are in `gpr[5]` and the
/// command's flags in `gpr[6]`.
pub fn voices(ls: &mut Ls, gpr: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    simd::in_spu_mode(|| play_all(ls, mfc, f, Command::given(gpr)));
}

/// Whether [`output`] knows what its settings ask for.
pub fn output_supported(ls: &Ls) -> bool {
    master::supported(ls)
}

/// The output's part of the program (0x8960), with where the output goes in `gpr[3]`.
pub fn output(ls: &mut Ls, gpr: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    simd::in_spu_mode(|| master::run(ls, mfc, f, gpr[3][0]));
}

type Regs = [W; 128];

/// A voice that plays in this run.
#[derive(Clone, Copy)]
struct Voice {
    setting: u32,
    state: u32,
    room: u32,
    ended: bool,
}

/// Four voices, or places for them.
type Group = [Option<Voice>; 4];

fn play_all(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, c: Command) {
    let output = manager::buffer(ls, Kind::Output).at;
    let at = manager::buffer(ls, Kind::Voices).at;
    let scratch = manager::buffer(ls, Kind::Scratch);
    let end = scratch.at + scratch.room;
    let clear = c.flags & CLEAR != 0;
    let bus = manager::buffer(ls, Kind::Bus).at;
    let channels = [
        (manager::buffer(ls, Kind::Send).at, 0xFF, state::SENDS),
        (bus, ls.w(output + 0x20), state::GAINS),
    ];
    let mut speakers = Speakers::read(ls, output + 0x10);
    let mut groups: [Group; 2] = [[None; 4]; 2];
    let mut playing = false;
    if c.voices == 0 {
        for (at, mask, _) in channels.into_iter().filter(|_| clear) {
            for k in 0..(mask & 0xFF).count_ones() {
                silence(ls, (at & !15) + PLANE * k);
            }
        }
        return;
    }
    WORK.with_borrow_mut(|work| {
        for (four, group) in (0..c.voices).step_by(4).zip(&mut groups) {
            let mut room = end;
            for (i, slot) in group.iter_mut().enumerate() {
                let n = four + i as u32;
                if n < c.voices {
                    let v = [at + SETTING * n, at + STATES + STATE * n];
                    *slot = prepare(ls, mfc, f, v, room - voice::ROOM, &mut speakers);
                    if slot.is_some() {
                        room -= voice::ROOM;
                    }
                }
            }
            if group.iter().any(Option::is_some) {
                design(ls, f, group);
                if !playing {
                    work.weights = voice::weights(ls, WEIGHTS);
                    playing = true;
                }
                render(ls, f, group, work, four as usize / 4);
            }
        }
        finish(ls, f, &groups, channels, clear, work);
    });
    for v in groups.iter().flatten().flatten() {
        if v.ended || envelope::ended(ls, v.state + state::ENVELOPE) {
            ls.set_w(v.state + state::PLAYS, 0);
        }
    }
    for i in 0..c.voices {
        let state = at + STATES + STATE * i;
        put_as(ls, mfc, state, ls.w(state + state::EA), STATE, 0);
    }
}

/// Reads a voice's sound and aims everything about it at its settings, if it plays.
fn prepare(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    [setting, state]: [u32; 2],
    room: u32,
    speakers: &mut Speakers,
) -> Option<Voice> {
    let order = ls.w(setting + setting::ORDER);
    let starts = order & setting::START != 0;
    if order & setting::STOP != 0 {
        ls.set_w(state + state::PLAYS, 0);
    }
    if starts {
        let kept = [state::EA, state::NUMBER].map(|o| ls.w(state + o));
        for q in (0..STATE).step_by(16) {
            ls.set_q(state + q, Q([0; 4]));
        }
        ls.set_w(state + state::EA, kept[0]);
        ls.set_w(state + state::NUMBER, kept[1]);
        ls.set_w(state + state::PLAYS, 1);
    } else if ls.w(state + state::PLAYS) == 0 {
        return None;
    }
    let ended = voice::fetch(ls, mfc, f, [setting, state, room], starts);
    let envelope = [setting + setting::ENVELOPE, state + state::ENVELOPE];
    envelope::advance(ls, f, envelope, starts, order & setting::RELEASE != 0);
    place(ls, f, FADE, setting + setting::PLACE, speakers);
    let mut aim = |to, at| gains::aim(ls, f, [setting + to, state + at], PER_FRAME, starts);
    aim(setting::PLACE, state::GAINS);
    aim(setting::SENDS, state::SENDS);
    Some(Voice {
        setting,
        state,
        room,
        ended,
    })
}

/// Works out the filters of the group's voices.
fn design(ls: &mut Ls, f: Fpu, group: &Group) {
    for k in 0..5 {
        let at = setting::FILTERS + 16 * k;
        let word = |o: u32| group.map(|v| v.map_or(filter::OFF, |v| ls.w(v.setting + at + o)));
        let coefs = filter::designs(f, [0, 8, 12].map(word));
        for (lane, v) in group.iter().enumerate() {
            let Some(v) = v else { continue };
            let at = v.state + state::FILTERS + state::FILTER * k;
            for (i, w) in (0..).zip(&coefs) {
                ls.set_w(at + 4 * i, w[lane]);
            }
        }
    }
}

/// The group's voices before their filters.
fn render(ls: &mut Ls, f: Fpu, group: &Group, work: &mut Work, g: usize) {
    let envelopes = group.map(|v| v.map(|v| v.state + state::ENVELOPE));
    let still = envelopes.map(|at| at.and_then(|at| envelope::still(ls, f, at)));
    let streams = group.map(|v| v.map(|v| [v.setting, v.state, v.room]));
    let levels = still.map(|l| l.unwrap_or([ONE; 4]));
    let x = &mut work.x[g];
    let (weights, samples) = (&work.weights, &mut work.samples);
    voice::render(ls, f, weights, (&streams, levels), samples, x);
    for ((at, still), x) in envelopes.into_iter().zip(still).zip(x) {
        if let (Some(at), None) = (at, still) {
            envelope::apply(ls, f, at, x);
        }
    }
}

/// A channel that some voices sound in: whether it is one of the output's, where it is, and how
/// many they are.
struct Channel {
    heard: bool,
    at: u32,
    count: usize,
    /// Which each is, where its gain is, and that with what it gains a sample.
    voices: [(usize, u32, [u32; 2]); 8],
}

/// Filters the voices of `work.x` and puts them in the channels: those sent on take them before
/// their last filter. The channels keep what they hold unless it is to be `clear`ed.
fn finish(
    ls: &mut Ls,
    f: Fpu,
    groups: &[Group; 2],
    channels: [(u32, u32, u32); 2],
    clear: bool,
    work: &mut Work,
) {
    let mut open = Vec::with_capacity(16);
    let mut before = Vec::new();
    let mut voices = [(0, 0, [0; 2]); 8];
    for (set, (at, mask, offset)) in channels.into_iter().enumerate() {
        let mut at = at & !15;
        for k in (0..8).filter(|k| mask >> k & 1 != 0) {
            let mut count = 0;
            for (n, v) in groups.as_flattened().iter().enumerate() {
                let Some(v) = v else { continue };
                let gains = gains::get(ls, v.state + offset, k);
                if !gains.iter().all(|x| float::is_zero(*x)) {
                    voices[count] = (n, v.state + offset + 4 * k, gains);
                    count += 1;
                }
            }
            if count == 0 && clear {
                silence(ls, at);
            } else if count != 0 {
                if !clear {
                    before.push(*view(ls, at, &mut SILENT.clone()));
                }
                let heard = set == 1;
                open.push(Channel {
                    heard,
                    at,
                    count,
                    voices,
                });
            }
            at += PLANE;
        }
    }

    if groups.as_flattened().iter().all(Option::is_none) {
        return;
    }
    let stages = groups.map(|g| [0, 1, 2, 3, 4].map(|k| stage(ls, &g, k)));

    let Work { x, first, last, .. } = work;
    let (pasts, after) = watched!(f, |o| {
        let mut pasts = [[[[0; 4]; 4]; 5]; 2];
        let mut filtered = [false; 2];
        for g in 0..2 {
            for k in 0..4 {
                if let Some(stage) = &stages[g][k] {
                    if !filtered[g] {
                        first[g] = x[g];
                        filtered[g] = true;
                    }
                    pasts[g][k] = filter::pass_over(o, stage, &mut first[g]);
                }
            }
        }
        // These closures have no ops in them.
        let sent = [0, 1].map(|g| if filtered[g] { &first[g] } else { &x[g] });
        let from = sent.map(<[_; 4]>::each_ref);
        if let [[.., Some(a)], [.., Some(b)]] = &stages {
            [pasts[0][4], pasts[1][4]] = filter::pass(o, [a, b], from, last);
        } else {
            for g in 0..2 {
                if let Some(stage) = &stages[g][4] {
                    let to = std::array::from_mut(&mut last[g]);
                    [pasts[g][4]] = filter::pass(o, [stage], [from[g]], to);
                }
            }
        }
        let heard = [0, 1].map(|g| {
            if stages[g][4].is_some() {
                &last[g]
            } else {
                sent[g]
            }
        });

        let mut after = [[0; 8]; 16];
        for (i, c) in open.iter().enumerate() {
            let x = if c.heard { &heard } else { &sent };
            let mut parts = [Part {
                x: &x[0][0],
                gain: 0,
                slope: 0,
            }; 8];
            for n in 0..c.count {
                let (v, _, [gain, slope]) = c.voices[n];
                parts[n] = Part {
                    x: &x[v / 4][v % 4],
                    gain,
                    slope,
                };
            }
            let parts = &parts[..c.count];
            let mut room = SILENT;
            let to = view_mut(ls, c.at, &mut room);
            after[i] = if clear {
                sum(o, parts, &Silence, to)
            } else {
                sum(o, parts, &before[i], to)
            };
            put_back(ls, c.at, &room);
        }
        (pasts, after)
    });
    for (g, group) in groups.iter().enumerate() {
        for k in (0..5).filter(|k| stages[g][*k].is_some()) {
            keep(ls, group, k as u32, &pasts[g][k]);
        }
    }
    for (c, now) in open.iter().zip(after) {
        for ((_, at, _), now) in c.voices[..c.count].iter().zip(now) {
            ls.set_w(*at, now);
        }
    }
}

/// Empties a channel.
fn silence(ls: &mut Ls, at: u32) {
    let mut room = SILENT;
    view_mut(ls, at, &mut room).fill([0; 16]);
    put_back(ls, at, &room);
}

/// Where a run works. Each thread keeps its own, so that no run has to clear it: nothing is read
/// before the run that reads it wrote it.
struct Work {
    weights: voice::Weights,
    samples: voice::Room,
    /// The voices as they are played, after their first filters and after their last.
    x: [Four; 2],
    first: [Four; 2],
    last: [Four; 2],
}

thread_local! {
    static WORK: RefCell<Box<Work>> = RefCell::new(Box::new(Work {
        weights: [[0; 4]; 256],
        samples: [[0; voice::SAMPLES]; 4],
        x: [[[[0; 4]; QUADS]; 4]; 2],
        first: [[[[0; 4]; QUADS]; 4]; 2],
        last: [[[[0; 4]; QUADS]; 4]; 2],
    }));
}

/// The last samples in a filter's state, after its coefficients.
const PAST: u32 = 0x14;

/// Filter `k` of each voice if any does something: with none, the sound passes them by.
fn stage(ls: &Ls, group: &Group, k: u32) -> Option<Stage> {
    let some = group.iter().flatten().next()?;
    // A lane without a voice takes a playing one's filters: what it gives isn't heard.
    let lanes = group.map(|v| v.unwrap_or(*some));
    let on = |v: &Voice| ls.w(v.setting + setting::FILTERS + 16 * k) != filter::OFF;
    lanes.iter().any(on).then(|| {
        let at = lanes.map(|v| v.state + state::FILTERS + state::FILTER * k);
        let word = |i: usize| at.map(|a| ls.w(a + 4 * i as u32));
        Stage {
            coefs: std::array::from_fn(word),
            past: std::array::from_fn(|i| word(5 + i)),
        }
    })
}

/// Keeps what [`stage`] ran up to.
fn keep(ls: &mut Ls, group: &Group, k: u32, past: &[W; 4]) {
    for (lane, v) in group.iter().enumerate() {
        let Some(v) = v else { continue };
        let at = v.state + state::FILTERS + state::FILTER * k + PAST;
        for (i, w) in (0u32..).zip(past) {
            ls.set_w(at + 4 * i, w[lane]);
        }
    }
}
