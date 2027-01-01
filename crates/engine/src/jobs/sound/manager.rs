//! What the sound programs' job manager keeps for them in the local store: the command and the
//! buffers, each found by its kind.

use perihelion_runtime::spu::ls::Ls;

/// The program's buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The output's channels.
    Bus = 1,
    /// The channels sent on to the reverb.
    Send = 2,
    /// The voices' settings and states.
    Voices = 3,
    /// Room to work in.
    Scratch = 4,
    /// The output's settings.
    Output = 5,
}

/// A buffer: its place in the local store and what it holds there.
#[derive(Clone, Copy, Debug)]
pub struct Buffer {
    pub at: u32,
    pub room: u32,
    pub ea: u32,
}

/// The manager's tables.
const SLOT: u32 = 0x12E0;
const OTHER_SLOT: u32 = 0x12D0;
const TABLES: u32 = 0x0DF0;
const DESCRIPTORS: u32 = 0x0EB0;
const REMAP: u32 = 0x11B0;
/// The descriptor belongs to the other slot's program.
const ELSEWHERE: u32 = 1 << 28;

/// The program's buffer of a kind.
pub fn buffer(ls: &Ls, kind: Kind) -> Buffer {
    let table = |slot: u32| ls.w(TABLES + 64 * slot + 4 * kind as u32);
    let [page, each, _, base] = table(ls.w(SLOT)).to_be_bytes().map(u32::from);
    let remap = super::super::fields::byte(ls, REMAP + base);
    let mut at = DESCRIPTORS + 8 * (base + remap);
    if ls.w(at) & ELSEWHERE != 0 {
        let other = table(ls.w(OTHER_SLOT)) & 0xFF;
        at = DESCRIPTORS + 8 * (other + remap);
    }
    Buffer {
        at: (page + remap * each) << 10,
        room: each << 10,
        ea: ls.w(at + 4) & !15,
    }
}
