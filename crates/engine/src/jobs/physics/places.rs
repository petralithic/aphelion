//! Puts an island's bodies where its joints and contacts want them (the module at 0xB36600), when
//! the state asks for that first. It goes through the same rows as the solver, but what they put
//! right is the places alone: the speeds stay as they are, every body weighs the same, and nothing
//! moves for as long as a step takes.

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::Ls;

use super::angles::{ONE, div, dot, over_root, sum3};
use super::load::{BODY, get, set_byte};
use super::solver::{
    AIM, ANSWER, Aim, EIGHT, FIRM, FRAME, GIVE, HERE, Island, MOVED, MOVES, NOBODY, PLACE,
    RAGDOLL_OF, REACH, ROW, Rows, SOFT, TURN, WHAT, chain, go_through, h, lay_out, put_back, q,
    room, set, set_q, spin, w,
};
use crate::jobs::fields::LockMfc;

/// How much of what's wrong a round puts right: more than all of it, to be there sooner.
const PAST: u32 = 0x3FA6_6666;
const ROUNDS: u32 = 20;

/// Works the island's places out and puts its bodies back.
pub fn solve(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, it: Island, stack: u32) {
    let Island { state, heap, .. } = it;
    let start = heap.mark(ls);
    let frame = stack.wrapping_sub(FRAME);
    let far = room(ls, mfc, &it, frame);
    let nodes = chain(ls, ls.w(it.island));
    let bodies = nodes.len() as u32;
    let at = heap.take(ls, BODY * bodies);
    for (j, &node) in (0..).zip(&nodes) {
        let b = at.wrapping_add(BODY * j);
        let from = w(ls, node, 4);
        get(ls, mfc, b, from, BODY);
        mfc.wait_all(1);
        set(ls, b, GIVE, FIRM);
        set(ls, b, REACH, ONE);
        set_byte(ls, b.wrapping_add(HERE), j);
        let ragdoll = w(ls, node, 0x10);
        set_byte(ls, b.wrapping_add(RAGDOLL_OF), ragdoll);
        set_byte(ls, b.wrapping_add(MOVED), 0);
    }

    let own = [at, bodies, frame, far];
    let Some((mut rows, _)) = lay_out(ls, mfc, f, &it, own, Aim::Places) else {
        put_back(ls, mfc, at, &nodes, Some(state));
        heap.back(ls, start);
        return;
    };
    for part in [1, 2] {
        rows.here[part] = heap.take(ls, EIGHT * ANSWER);
    }
    let own = [4 * rows.count; 2].map(|size| heap.take(ls, size));
    prepare(ls, mfc, f, &rows, own);
    let [moves, turns] = go_through(ls, mfc, f, &rows, heap, own, [bodies, ROUNDS]);

    for j in 0..bodies {
        let b = at.wrapping_add(BODY * j);
        if h(ls, b.wrapping_add(WHAT)) & MOVES == 0 {
            continue;
        }
        let place = f.fa4(q(ls, b, PLACE), q(ls, moves, 16 * j));
        set_q(ls, b, PLACE, place);
        let turn = q(ls, b, TURN);
        let turn = f.fa4(turn, spin(f, q(ls, turns, 16 * j), turn));
        let square = f.fm4(turn, turn);
        let long = f.fa(sum3(f, square), square[3]);
        set_q(ls, b, TURN, f.fm4(turn, [over_root(f, long); 4]));
        set_byte(ls, b.wrapping_add(MOVED), 1);
    }
    put_back(ls, mfc, at, &nodes, None);
    heap.back(ls, start);
}

/// Turns every row's lines into shares of the push that answers it. What a push does to a body is
/// the line itself. `aims` and `softs` get a word a row.
fn prepare(ls: &mut Ls, mfc: &mut dyn LockMfc, f: Fpu, rows: &Rows, [aims, softs]: [u32; 2]) {
    rows.bring_part(ls, mfc, 0, 0, ROW);
    let mut block = 0;
    for i in 0..rows.count {
        let row = rows.row(ls, i);
        let [_, b] = rows.pair(ls, i);
        let mut stiff = 0;
        for side in 0..if b == NOBODY { 1 } else { 2 } {
            let answer = rows.answer(i, side as usize + 1);
            for by in [0, 16] {
                let line = q(ls, row, 32 * side + by);
                set_q(ls, answer, by, line);
                stiff = f.fa(stiff, dot(f, line, line));
            }
        }
        let soft = w(ls, row, SOFT);
        let share = div(f, PAST, f.fa(stiff, soft));
        for by in [0, 16, 32, 48] {
            let to = f.fm4(q(ls, row, by), [share; 4]);
            set_q(ls, row, by, to);
        }
        let aim = f.fm(w(ls, row, AIM), share);
        set(ls, aims, 4 * i, aim);
        set(ls, softs, 4 * i, f.fm(share, soft));
        if i % EIGHT == EIGHT - 1 {
            rows.send(ls, mfc, block);
            block = i + 1;
            rows.bring_part(ls, mfc, block, 0, ROW);
        }
    }
    rows.send(ls, mfc, block);
}
