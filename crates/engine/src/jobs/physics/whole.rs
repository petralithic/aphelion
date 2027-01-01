//! The job from its start: brings what the run works on, takes a step or two, and says how it went.

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::islands::{Solver, solve};
use super::load::{Heap, Pass, Tests, bring, byte, get, put};
use super::poses::put_back;
use crate::jobs::fields::LockMfc;
use crate::jobs::spu_ops::fcgt;

/// Where the modules the game adds itself are loaded, and what they keep between them.
pub const ADDED: u32 = 0x1_CB80;
const KEPT: u32 = 0x1_CB90;
const ADDED_ROOM: u32 = 0x1400;
const ROOMS: u32 = 0x1600;
/// The first address the job's image leaves free, unless the loader gave it less, and how much is
/// from there on.
const FREE: u32 = 0x1_CD20;
const FREE_SIZE: u32 = 0x50;

/// The run's state.
pub const STATE: u32 = 6528;
const SHARED: u32 = 0x18AC;
const LEFT: u32 = 0x1894;
const STEP: u32 = 0x1898;
const RESULT: u32 = 0x18B0;
const WANTED: u32 = 0x18B8;
const MODE: u32 = 0x18C4;

/// What the runs share: the solver's modules by kind of joint, the solvers, and the modules the game
/// adds.
pub const COMMON: u32 = 0x1_CA00;
const COMMON_SIZE: u32 = 112;
const ADDED_AT: u32 = 0x58;
const ADDED_COUNT: u32 = 0x5C;
/// Where the job's second argument goes, and which step this is.
const SETTINGS: u32 = 0x1_C390;
const SETTINGS_SIZE: u32 = 480;
const STEPS: u32 = 0x1_C380;

pub const CONTACTS: u32 = 0x9010;
const FRAME: u32 = 208;
const HEAP: u32 = 0x40;

/// The solver's modules by kind of joint, contacts among them, then their sizes: what fills the first
/// of each, then each word of the shared data and where it goes.
const NONE: u32 = 0xBEEF_CAEF;
const KINDS: u32 = 0x1_CB00;
const PLACES: [u32; 22] = [
    0x04, 0x3C, 0x08, 0x24, 0x10, 0x18, 0x28, 0x30, 0x14, 0x1C, 0x2C, 0x44, 0x7C, 0x48, 0x64, 0x50,
    0x58, 0x68, 0x70, 0x54, 0x5C, 0x6C,
];

/// What the job calls in modules that are loaded as it runs.
pub trait Modules: Tests + Solver {
    /// A module the game adds, at [`ADDED`], with the functions it may call and its own argument.
    fn added(&mut self, ls: &mut Ls, mfc: &mut dyn LockMfc, calls: u32, arg: u32, stack: u32);
    /// Told how many contacts each step found. The original has no such call.
    fn touching(&mut self, _contacts: u32) {}
}

/// How the bodies are moved: 1 is without speeds.
pub fn mode(ls: &Ls, state: u32) -> u32 {
    byte(ls, state.wrapping_add(MODE)) & 3
}

/// Where the free part of local store starts, and its size (0x11040).
fn free(ls: &Ls) -> [u32; 2] {
    let size = ls.w(FREE_SIZE);
    [if size as i32 > 0 { FREE } else { 0 }, size]
}

/// Lays the solver's modules out by kind of joint (0xC4A0).
pub fn kinds(ls: &mut Ls) {
    ls.set_w(KINDS, NONE);
    ls.set_w(KINDS + 0x40, NONE);
    for (from, to) in (COMMON..).step_by(4).zip(PLACES) {
        let word = ls.w(from);
        ls.set_w(KINDS + to, word);
    }
}

/// Runs the modules the game adds for a step (0x10BC8).
pub fn added(ls: &mut Ls, mfc: &mut dyn LockMfc, at: &Pass, modules: &mut dyn Modules) {
    const RECORD: u32 = 16;
    let start = at.heap.mark(ls);
    let count = ls.w(COMMON + ADDED_COUNT);
    let from = ls.w(COMMON + ADDED_AT);
    let list = bring(ls, mfc, at.heap, from, RECORD * count);
    mfc.wait_all(1);
    let frame = at.stack.wrapping_sub(240);
    let kept = ls.w(KEPT);
    let calls = [
        0x1_0958,
        0x1_0B58,
        0x1_0AE8,
        kept,
        1,
        2,
        3,
        4,
        at.contacts,
        512,
        0,
    ];
    let table = frame.wrapping_add(0x20);
    for (to, x) in (table..).step_by(4).zip(calls) {
        ls.set_w(to, x);
    }
    let mut i = 0;
    while i < ls.w(COMMON + ADDED_COUNT) {
        let [when, from, size, arg] =
            [0, 4, 8, 12].map(|by| ls.w(list.wrapping_add(RECORD * i + by)));
        i += 1;
        if when != 0 || mode(ls, at.state) != 0 {
            continue;
        }
        let to = ls.w(ADDED);
        get(ls, mfc, to, from, size);
        mfc.wait_all(1);
        modules.added(ls, mfc, table, arg, frame);
    }
    at.heap.back(ls, start);
}

/// One step: what touches what, then where that leaves the bodies (0xB108).
fn step(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    state: u32,
    heap: Heap,
    stack: u32,
    modules: &mut dyn Modules,
) {
    const STEP_FRAME: u32 = 128;
    let start = heap.mark(ls);
    let at = Pass {
        state,
        heap,
        contacts: heap.take(ls, CONTACTS),
        stack: stack.wrapping_sub(STEP_FRAME),
    };
    at.planes(ls, mfc, f, modules);
    at.objects(ls, mfc, f, modules);
    at.bodies(ls, mfc, f, modules);
    at.shapes(ls, mfc, f, modules);
    at.marked(ls, mfc, f, modules);
    at.world(ls, mfc, f, modules);
    modules.touching(ls.w(at.contacts.wrapping_add(4)));
    added(ls, mfc, &at, modules);
    solve(
        ls,
        mfc,
        f,
        state,
        heap,
        COMMON,
        at.contacts,
        at.stack,
        modules,
    );
    put_back(ls, mfc, f, state, heap, at.stack);
    heap.back(ls, start);
}

/// The job (0xB288): the state is at `from` in main memory, and its settings at `settings`.
pub fn play(
    ls: &mut Ls,
    mfc: &mut dyn LockMfc,
    f: Fpu,
    stack: u32,
    [from, settings]: [u32; 2],
    modules: &mut dyn Modules,
) {
    const MOST: u32 = 2;
    let frame = stack.wrapping_sub(FRAME);
    let [base, size] = free(ls);
    ls.set_w(frame.wrapping_add(0x20), base);
    ls.set_w(frame.wrapping_add(0x30), size);
    for by in (0..16).step_by(4) {
        ls.set_w(ADDED + by, base);
        ls.set_w(KEPT + by, base.wrapping_add(ADDED_ROOM));
    }
    let state = base.wrapping_add(ROOMS + 127) & !127;
    let part = |by: u32| state.wrapping_add(by);
    get(ls, mfc, state, from, STATE);
    mfc.wait_all(1);
    get(ls, mfc, SETTINGS, settings, SETTINGS_SIZE);
    mfc.wait_all(1);
    let heap = Heap(frame.wrapping_add(HEAP));
    for (by, x) in (0..)
        .step_by(4)
        .zip([0, size.wrapping_sub(STATE), part(STATE)])
    {
        ls.set_w(heap.0.wrapping_add(by), x);
    }
    let shared = ls.w(part(SHARED));
    get(ls, mfc, COMMON, shared, COMMON_SIZE);
    mfc.wait_all(1);
    kinds(ls);

    let mut left = ls.w(part(LEFT));
    if mode(ls, state) == 1 {
        step(ls, mfc, f, state, heap, frame, modules);
    } else {
        let mut taken = 0;
        while taken < MOST && fcgt([ls.w(part(STEP)); 4], [left; 4])[0] == 0 {
            ls.set_w(STEPS, 0);
            ls.set_w(STEPS + 4, 329);
            taken += 1;
            step(ls, mfc, f, state, heap, frame, modules);
            left = f.fs(left, ls.w(part(STEP)));
        }
    }
    if ls.w(part(WANTED)) != 0 {
        put(ls, mfc, part(RESULT), from.wrapping_add(RESULT), 16);
        mfc.wait_all(1);
    }
}
