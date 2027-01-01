//! The reverb: an echo with up to four taps, and sixteen lines of changing length that feed each
//! other through a matrix, four at a time. It takes one of the channels the synth sends on and
//! adds what it makes to the output's.

mod passes;
mod poles;
mod rings;

use super::super::Dead;
use super::super::fields::{LockMfc, from_uint};
use super::super::lanes::{HALF, ONE};
use super::super::physics::load::put_as;
use super::super::simd;
use super::super::spu_ops::W;
use super::filter::{self, Stage};
use super::free::watched;
use super::gain::{PLACED, Speakers, gains, known as place_known, place, shares};
use super::manager::{self, Kind};
use super::{
    FRAMES, Four, PER_FRAME, PLANE, Plane, QUADS, RATE, Raw, SILENT, put_back, quads, set_quads,
    view, view_mut,
};
use passes::{Group, add, louder, scatter};
use perihelion_runtime::spu::float::{self, Fpu};
use perihelion_runtime::spu::ls::Ls;
use poles::{decays, pole, sway};
use rings::{line, tapped};
use std::cell::RefCell;

/// The manager's interface, which the program is started with, points at the command there.
const COMMAND: u32 = 0x20;
/// The program's fade between speakers.
const FADE: u32 = 0xF020;
/// Where the program's filters work, which only they use.
const FILTER_ROOM: u32 = 0xF300;

/// One over [`RATE`] and one over a run's samples, a bit short: the program divides for them.
const PER_RATE: u32 = 0x37AE_C33E;
const PER_RUN: u32 = 0x3B7F_FFFF;

mod setting {
    /// Which sound the reverb is for: another number starts it afresh.
    pub const NUMBER: u32 = 0x04;
    pub const MODE: u32 = 0x10;
    pub const LEVEL: u32 = 0x14;
    /// The first tap's time and how far the others spread after it, in seconds.
    pub const TAP: u32 = 0x18;
    pub const SPREAD: u32 = 0x1C;
    pub const EARLY_LEVEL: u32 = 0x20;
    /// How much of the echo goes back into it.
    pub const FEEDBACK: u32 = 0x24;
    pub const EARLY_TONE: u32 = 0x28;
    /// Seconds until the lines have died down.
    pub const DECAY: u32 = 0x2C;
    pub const LATE_LEVEL: u32 = 0x30;
    pub const LATE_TONE: u32 = 0x34;
    /// The whole's low-pass and high-pass filters.
    pub const LOW_PASS: u32 = 0x3C;
    pub const HIGH_PASS: u32 = 0x40;
    /// The delay lines' memory.
    pub const LINES: u32 = 0x44;
    pub const SENDS: u32 = 0x6C0;
    pub const PLACE: u32 = 0x6E0;
    pub const FILTER: u32 = 0x700;
}

mod state {
    pub const KEY: u32 = 0x00;
    pub const NUMBER: u32 = 0x04;
    pub const PLAYS: u32 = 0x08;
    pub const EARLY: u32 = 0x10;
    pub const EARLY_FILTER: u32 = 0x270;
    pub const EARLY_BLOCK: u32 = 0x330;
    pub const LINES: u32 = 0x3E0;
    pub const LINE: u32 = 0x80;
    pub const DECAYS: u32 = 0xBE0;
    pub const TONES: u32 = 0xC20;
    pub const TONE: u32 = 0xC0;
    pub const BLOCKS: u32 = 0xF20;
    pub const BETWEEN: u32 = 0x11E0;
    pub const POLE: u32 = 0xB0;
    pub const SWAYS: u32 = 0x14A0;
    pub const SWAY: u32 = 0x60;
    pub const LOW_PASS: u32 = 0x1620;
    pub const HIGH_PASS: u32 = 0x16E0;
    pub const SENDS: u32 = 0x17A0;
    pub const PLACE: u32 = 0x17E0;
    /// Which of the reverb's four outputs each channel takes.
    pub const OUTPUTS: u32 = 0x1820;
    pub const FILTER: u32 = 0x1840;
}

/// The lines' lengths in samples, a group in each row: primes, so that they don't line up.
const LENGTHS: [W; 4] = [
    [0x4416_4000, 0x442C_C000, 0x4441_4000, 0x4451_C000],
    [0x4465_C000, 0x4479_4000, 0x4484_A000, 0x4488_A000],
    [0x448D_2000, 0x448F_E000, 0x4492_6000, 0x4494_6000],
    [0x449A_A000, 0x44A1_2000, 0x44AA_2000, 0x44B4_E000],
];
/// How far a line's length sways, in samples.
const SWAY: u32 = 0x40C0_0000;

/// Where the run's data is in the local store.
#[derive(Clone, Copy, Debug)]
struct Places {
    settings: u32,
    state: u32,
    /// The channels the output's mask names, and all the ones sent on.
    bus: u32,
    mask: u32,
    sends: u32,
    /// The sent channel the reverb is for.
    input: usize,
    speakers: u32,
    room: u32,
}

impl Places {
    /// From the program's buffers and its command.
    fn read(ls: &Ls, interface: u32) -> Self {
        let at = ls.w(interface + COMMAND);
        let settings = manager::buffer(ls, Kind::Voices).at;
        let output = manager::buffer(ls, Kind::Output).at;
        Self {
            settings,
            state: settings + ls.w(at + 8),
            bus: manager::buffer(ls, Kind::Bus).at,
            mask: ls.w(output + 0x20),
            sends: manager::buffer(ls, Kind::Send).at,
            input: ls.w(at + 24) as usize,
            speakers: output + 0x10,
            room: manager::buffer(ls, Kind::Scratch).at,
        }
    }

    /// From what the program's one step (0xC3E0) is called with: the sent channels, the output's,
    /// and the run's own places.
    fn given(ls: &Ls, gpr: &Regs) -> Self {
        const EACH: u32 = 0x50;
        const CHANNELS: u32 = 0x30;
        let [sends, output, own] = [3, 4, 5].map(|r| gpr[r][0]);
        let input = ls.w(own + 12);
        let shared = ls.w(own + 8);
        let mask = ls.w(output + 0x20);
        Self {
            settings: ls.w(own),
            state: ls.w(own + 4),
            bus: ls.w(output + CHANNELS + 4 * (mask & 0xFF).trailing_zeros().min(7)),
            mask,
            sends: ls
                .w(sends + EACH * input + CHANNELS)
                .wrapping_sub(PLANE * input),
            input: input as usize,
            speakers: ls.w(shared + 0x18),
            room: ls.w(ls.w(shared) + 4),
        }
    }

    fn supported(self, ls: &Ls) -> bool {
        self.input < 8
            && ls.w(self.settings + setting::MODE) == 0
            && place_known(ls, self.settings + setting::PLACE)
            && (0..4).all(|i| ls.w(self.settings + setting::FILTER + 4 * i) <= filter::HIGH_PASS)
    }
}

type Regs = [W; 128];

/// What the run leaves of the local store that nothing reads: its own data, its scratch room and
/// stack, and the settings.
pub fn dead(r1: u32) -> Dead {
    Dead([
        0..0x2000,
        FILTER_ROOM..0xF620,
        0x1_0000..0x2_0000,
        // The settings; the reverb after them is compared.
        0x3_7800..0x3_7F80,
        0x3_E000..r1 + 0x20,
    ])
}

/// The same for [`reverb`], whose caller's frame holds the heap and the flags it is given.
pub fn reverb_dead(r1: u32) -> Dead {
    dead(r1 + 0x430)
}

/// Whether [`run`] knows everything the run asks for.
pub fn supported(ls: &Ls, interface: u32) -> bool {
    Places::read(ls, interface).supported(ls)
}

/// The whole program (0x4080), started with the manager's interface in `gpr[3]`.
pub fn run(ls: &mut Ls, gpr: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let p = Places::read(ls, gpr[3][0]);
    let at = ls.w(gpr[3][0] + COMMAND);
    let [ea, size] = [ls.w(at + 12), ls.w(at + 16)];
    simd::in_spu_mode(|| step(ls, mfc, f, p));
    put_as(ls, mfc, p.state, ea, size, 0);
}

/// Whether [`reverb`] knows everything its settings ask for.
pub fn reverb_supported(ls: &Ls, gpr: &Regs) -> bool {
    Places::given(ls, gpr).supported(ls)
}

/// The program's one step (0xC3E0).
pub fn reverb(ls: &mut Ls, gpr: &Regs, mfc: &mut dyn LockMfc, f: Fpu) {
    let p = Places::given(ls, gpr);
    simd::in_spu_mode(|| step(ls, mfc, f, p));
}

fn step(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, p: Places) {
    let Places {
        settings, state, ..
    } = p;
    let number = ls.w(settings + setting::NUMBER);
    let starts = ls.w(state + state::NUMBER) != number;
    if starts {
        ls.set_w(state + state::NUMBER, number);
        ls.set_w(state + state::PLAYS, 1);
    }
    ls.set_w(state + state::KEY, ls.w(settings));
    if ls.w(state + state::PLAYS) == 0 {
        return;
    }
    let taps = prepare(ls, f, p, starts);
    let sends = [settings + setting::SENDS, state + state::SENDS];
    gains::aim(ls, f, sends, PER_RUN, starts);
    let [kinds, _, freq, q] = quads(ls, settings + setting::FILTER);
    let coefs = filter::designs(f, [kinds, freq, q]);
    set_quads(ls, state + state::FILTER, &coefs);
    aim_outputs(ls, f, p, starts);

    let mut out = [[[0; 4]; QUADS]; 4];
    WORK.with_borrow_mut(|work| {
        if !float::is_zero(ls.w(settings + setting::LEVEL)) {
            let input = (p.sends & !15) + PLANE * p.input as u32;
            let input = quads(ls, input);
            echo(ls, mfc, f, p, (&input, &mut out), (taps, starts), work);
        } else if taps.is_some() {
            // Starting in silence, the taps are read all the same.
            tapped::read(ls, mfc, state + state::EARLY, p.room);
        }
        send_on(ls, f, sends[1], &out, p.sends);
        biquad(ls, f, kinds, state + state::FILTER, &mut out);
        mix(ls, f, p, &out);
    });
}

/// Aims the run's filters and lines at their settings; the echo's taps, in seconds.
fn prepare(ls: &mut Ls, f: Fpu, p: Places, starts: bool) -> Option<W> {
    const SPREADS: W = [0x3EF1_26E9, 0x3F17_4BC6, 0x3F6B_4395, 0x3F7D_2F1A];
    let set = |o: u32| ls.w(p.settings + o);
    let gt = |a: u32, b: u32| float::fcgt(a, b) != 0;
    let (mut tap, mut spread) = (set(setting::TAP), set(setting::SPREAD));
    let over = f.fs(f.fa(tap, spread), ONE);
    if gt(over, 0) {
        if gt(over, tap) {
            let less = f.fs(over, tap);
            tap = 0;
            if gt(less, 0) {
                spread = f.fs(spread, if gt(less, spread) { spread } else { less });
            }
        } else {
            tap = f.fs(tap, over);
        }
    }
    if !starts && float::is_zero(set(setting::LEVEL)) {
        return None;
    }
    // A tone is a frequency, as a share of half the rate or its square.
    let rate = from_uint(RATE);
    let half = |x: u32| f.fm(rate, f.fm(x, HALF));
    let tone = |x: u32| half(f.fm(x, x));
    let early = tone(set(setting::EARLY_TONE));
    let late = tone(set(setting::LATE_TONE));
    let [low, high] = [setting::LOW_PASS, setting::HIGH_PASS].map(|o| half(set(o)));
    let decay = set(setting::DECAY);
    let lines_at = set(setting::LINES);
    let lines = lines(ls, p);
    let [low_kind, high_kind] = kinds(ls, p);
    let kinds = [filter::LOW_PASS, filter::LOW_PASS, low_kind, high_kind];
    let designs = filter::designs(f, [kinds, [early, late, low, high], [HALF; 4]]);
    let pass = |i: usize| designs.map(|c| [c[i]; 4]);

    let taps = (gt(tap, 0) || gt(spread, 0)).then(|| {
        let least = f.fm(from_uint(FRAMES as u32), PER_RATE);
        SPREADS.map(|s| {
            let t = f.fma(spread, s, tap);
            let t = if gt(t, ONE) { ONE } else { t };
            if gt(least, t) { least } else { t }
        })
    });
    let at = p.state;
    tapped::aim(ls, f, at + state::EARLY, lines_at, taps);
    if taps.is_some() {
        set_quads(ls, at + state::EARLY_FILTER, &pass(0));
        pole::aim(ls, f, at + state::EARLY_BLOCK, pole::block(f));
    }
    for g in 0..4u32 {
        if lines {
            let decays = decays(f, decay, LENGTHS[g as usize]);
            set_quads(ls, at + state::DECAYS + 16 * g, &[decays]);
            set_quads(ls, at + state::TONES + state::TONE * g, &pass(1));
            pole::aim(ls, f, at + state::BLOCKS + state::POLE * g, pole::block(f));
        }
        if starts {
            sway::start(ls, f, at + state::SWAYS + state::SWAY * g, g);
        }
    }
    set_quads(ls, at + state::LOW_PASS, &pass(2));
    set_quads(ls, at + state::HIGH_PASS, &pass(3));
    taps
}

/// Whether the settings have the lines sound.
fn lines(ls: &Ls, p: Places) -> bool {
    [setting::LATE_LEVEL, setting::DECAY]
        .iter()
        .all(|o| float::fcgt(ls.w(p.settings + o), 0) != 0)
}

/// The kinds of the whole's low-pass and high-pass filters: off where they'd do next to nothing.
fn kinds(ls: &Ls, p: Places) -> [u32; 2] {
    let [low, high] = [setting::LOW_PASS, setting::HIGH_PASS].map(|o| ls.w(p.settings + o));
    let on = |least: u32, x: u32| u32::from(float::fcgt(least, x) == 0);
    [
        filter::LOW_PASS * on(low, 0x3F5C_28F5),
        filter::HIGH_PASS * on(0x3AB7_8034, high),
    ]
}

/// Runs the filter whose coefficients and past are at `at` over `x`, unless it is off.
fn biquad(ls: &mut Ls, f: Fpu, kinds: W, at: u32, x: &mut Four) {
    if kinds != [0; 4] {
        let (was, stage) = (*x, stage_at(ls, at));
        let to = std::array::from_mut(x);
        let [past] = watched!(f, |o| filter::pass(o, [&stage], [was.each_ref()], to));
        keep_past(ls, at, &past);
    }
}

fn stage_at(ls: &Ls, at: u32) -> Stage {
    Stage {
        coefs: quads(ls, at),
        past: quads(ls, at + PAST),
    }
}

fn keep_past(ls: &mut Ls, at: u32, past: &[W; 4]) {
    set_quads(ls, at + PAST, past);
}

/// A filter's last samples, after its coefficients.
const PAST: u32 = 0x50;

/// The echo and the lines: from `input` to `out`, which is silent.
fn echo(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    p: Places,
    (input, out): (&Plane, &mut Four),
    (taps, starts): (Option<W>, bool),
    work: &mut Work,
) {
    let mut heard = [0; 4];
    let mut fresh = [input; 4];
    if taps.is_some() {
        heard = early(ls, mfc, f, p, input, &mut work.echoes, &mut work.tapped);
        fresh = work.echoes.each_ref();
    }
    let set = |o: u32| ls.w(p.settings + o);
    let gain = f.fm(set(setting::LEVEL), set(setting::LATE_LEVEL));
    let on = float::fcgt(set(setting::DECAY), 0) != 0 && float::fcgt(gain, 0) != 0;
    if on || starts {
        let from = (fresh, heard, gain);
        late(
            ls,
            mfc,
            f,
            p,
            from,
            out,
            (&mut work.groups, &mut work.lines),
        );
    } else if taps.is_some() {
        watched!(f, |o| louder(o, &work.echoes, heard, out));
    }
    let [low, high] = kinds(ls, p);
    biquad(ls, f, [low; 4], p.state + state::LOW_PASS, out);
    biquad(ls, f, [high; 4], p.state + state::HIGH_PASS, out);
}

/// The echo's taps, filtered, to `echoes`, and how loud each is heard. Its ring takes `input`.
fn early(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    p: Places,
    input: &Plane,
    echoes: &mut Four,
    rooms: &mut [Raw; 4],
) -> W {
    /// How the taps are heard.
    const EARLY: W = [0x3F6B_851E, 0xBF1E_B851, 0xBF1E_B851, 0x3F6B_851E];
    let [level, early_level, back] =
        [setting::LEVEL, setting::EARLY_LEVEL, setting::FEEDBACK].map(|o| ls.w(p.settings + o));
    let [early, filter] = [state::EARLY, state::EARLY_FILTER].map(|o| p.state + o);
    let at = tapped::read(ls, mfc, early, p.room);
    let stage = stage_at(ls, filter);
    let x = tapped::views(ls, at, rooms);
    let to = std::array::from_mut(&mut *echoes);
    let [past] = watched!(f, |o| filter::pass(o, [&stage], [x], to));
    keep_past(ls, filter, &past);
    // What the echo repeats: its input, with some of its last tap.
    let mut from = p.sends + PLANE * p.input as u32;
    if float::fcgt(back, 0) != 0 {
        from = p.room;
        let y = view_mut(ls, from, &mut rooms[0]);
        watched!(f, |o| add(o, [&echoes[3]], input, y, [back; 4], 0));
        put_back(ls, from, &rooms[0]);
    }
    tapped::write(ls, mfc, early, from);
    let gain = f.fm(level, early_level);
    EARLY.map(|g| f.fm(g, gain))
}

/// The lines, which take `fresh`: their sound at `gain` to `out`, with `fresh` as it is `heard`.
fn late(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    p: Places,
    (fresh, heard, gain): ([&Plane; 4], W, u32),
    out: &mut Four,
    (x, rooms): (&mut [Four; 4], &mut [Raw; 16]),
) {
    /// Where the lines' windows end in the room (they go down from there), and what the program
    /// keeps free below the first group's.
    const TOP: u32 = 0xDC00;
    const BETWEEN: u32 = 0x4000;
    let set_up = lines(ls, p);
    let at = |n: usize| p.state + state::LINES + state::LINE * n as u32;
    let places = |g: usize| {
        [
            (state::BETWEEN, state::POLE),
            (state::BLOCKS, state::POLE),
            (state::TONES, state::TONE),
        ]
        .map(|(o, each)| p.state + o + each * g as u32)
    };
    let mut base = ls.w(p.settings + setting::LINES);
    base = base.wrapping_add(ls.w(p.state + state::EARLY + tapped::BYTES));
    let mut windows = [line::Window::default(); 16];
    let mut top = p.room + TOP;
    for (g, longest) in LENGTHS.into_iter().enumerate() {
        let lengths = sway::next(ls, f, p.state + state::SWAYS + state::SWAY * g as u32);
        for k in 0..4 {
            let n = 4 * g + k;
            let line = [base, f.fa(longest[k], SWAY), lengths[k], n as u32, top];
            windows[n] = line::open(ls, mfc, f, at(n), line);
            top = windows[n].at; // the next one goes below it
            base = base.wrapping_add(ls.w(at(n) + line::ROOM));
        }
        if g == 0 {
            top -= BETWEEN;
        }
        let part = std::array::from_fn(|k| ls.w(at(4 * g + k) + line::PART));
        pole::aim(ls, f, places(g)[0], pole::between(f, part));
    }
    let groups = [0, 1, 2, 3].map(|g| {
        let [between, block, tone] = places(g);
        Group {
            between: quads(ls, between),
            block: quads(ls, block),
            tone: stage_at(ls, tone),
        }
    });
    let settled = groups.each_ref().map(|g| set_up && g.settled(f));
    let mut windows = windows.into_iter().enumerate().cycle();
    let mut next = || windows.next().expect("it goes round");
    let from = rooms.each_mut().map(|room| {
        let (n, window) = next();
        line::read(ls, at(n), window, room)
    });
    let from = from.as_chunks::<4>().0;
    let groups = watched!(f, |o| {
        let mut now = groups;
        for g in 0..4 {
            now[g] = if settled[g] {
                groups[g].pass::<_, true>(o, from[g], &mut x[g], true)
            } else {
                groups[g].pass::<_, false>(o, from[g], &mut x[g], set_up)
            };
        }
        now
    });
    for (g, now) in groups.iter().enumerate() {
        let [between, block, tone] = places(g);
        pole::write(ls, between, &now.between);
        pole::write(ls, block, &now.block);
        // Starting without the lines, their filter has nothing set.
        if set_up {
            keep_past(ls, tone, &now.tone.past);
        }
    }
    let decays = quads(ls, p.state + state::DECAYS);
    let to = rooms.each_mut().map(|room| {
        let (n, window) = next();
        line::target(ls, at(n), window, room)
    });
    let from = (fresh, heard, gain);
    // SAFETY: each is a plane of `rooms` or, whole, of the store, and `ls` and `rooms` aren't
    // used meanwhile.
    watched!(f, |o| unsafe { scatter(o, &decays, x, from, out, &to) });
    for room in rooms {
        let (n, window) = next();
        line::close(ls, mfc, at(n), window, room);
    }
}

/// Aims the output's gains, one for each speaker, and shares the reverb's parts out to them.
fn aim_outputs(ls: &mut Ls, f: Fpu, p: Places, starts: bool) {
    let setting = p.settings + setting::PLACE;
    if ls.w(setting + 0x18) == PLACED {
        let mut speakers = Speakers::read(ls, p.speakers);
        let how = ls.w(setting + 8);
        speakers.choose(ls, f, ls.w(setting + 12), how != 0);
        for (i, part) in (0..).zip(shares(speakers.mask(), how)) {
            ls.set_w(p.state + state::OUTPUTS + 4 * i, part);
        }
        place(ls, f, FADE, setting, &mut speakers);
    }
    gains::aim(ls, f, [setting, p.state + state::PLACE], PER_FRAME, starts);
}

/// Adds the reverb to the output's channels, each its own part; the low channel, the last one,
/// takes the loudest one's.
fn mix(ls: &mut Ls, f: Fpu, p: Places, x: &Four) {
    const LOW: u32 = 7;
    let at = p.state + state::PLACE;
    let (mut loudest, mut most) = (None, 0);
    let mut to = p.bus & !15;
    for k in (0..8).filter(|k| p.mask >> k & 1 != 0) {
        let part = ls.w(p.state + state::OUTPUTS + 4 * k);
        let part = if k == LOW { loudest } else { Some(part) };
        if let Some(part) = part.filter(|part| *part < 4 && gains::open(ls, at, k)) {
            let [gain, slope] = gains::get(ls, at, k);
            let four = [
                gain,
                f.fa(gain, slope),
                f.fa(gain, f.fa(slope, slope)),
                f.fma(slope, 0x4040_0000, gain),
            ];
            let gain = add_to(ls, f, [&x[part as usize]], to, four, slope);
            ls.set_w(at + 4 * k, gain);
            if float::fcgt(gain, most) != 0 {
                (loudest, most) = (Some(part), gain);
            }
        }
        to += PLANE;
    }
}

/// Adds the reverb's sum to the channels sent on, from `to` on, at the gains at `at`.
fn send_on(ls: &mut Ls, f: Fpu, at: u32, x: &Four, to: u32) {
    for k in 0..8 {
        if !gains::open(ls, at, k) {
            continue;
        }
        let [gain, slope] = gains::get(ls, at, k).map(|g| f.fm(g, 0x3E80_0000));
        let two = f.fa(f.fa(gain, slope), slope);
        let four = [gain, f.fa(gain, slope), two, f.fa(two, slope)];
        let gain = add_to(ls, f, x.each_ref(), (to & !15) + PLANE * k, four, slope);
        ls.set_w(at + 4 * k, f.fm(gain, 0x4080_0000));
    }
}

/// [`add`]s to a channel in the local store.
fn add_to<const N: usize>(
    ls: &mut Ls,
    f: Fpu,
    parts: [&Plane; N],
    at: u32,
    gain: W,
    slope: u32,
) -> u32 {
    let mut room = SILENT;
    let was = *view(ls, at, &mut room);
    let to = view_mut(ls, at, &mut room);
    let gain = watched!(f, |o| add(o, parts, &was, to, gain, slope));
    put_back(ls, at, &room);
    gain
}

/// Where a run works. Each thread keeps its own, so that no run has to clear it: nothing is read
/// before the run that reads it wrote it.
struct Work {
    /// The echo's four taps, and each group of lines.
    echoes: Four,
    groups: [Four; 4],
    /// Samples that don't lie in one piece in the local store.
    tapped: [Raw; 4],
    lines: [Raw; 16],
}

thread_local! {
    static WORK: RefCell<Box<Work>> = RefCell::new(Box::new(Work {
        echoes: [[[0; 4]; QUADS]; 4],
        groups: [[[[0; 4]; QUADS]; 4]; 4],
        tapped: [SILENT; 4],
        lines: [SILENT; 16],
    }));
}
