//! The modules the particle job loads, by the game's own numbers for them.
//!
//! The rest of the code names a module by where it is in the executable of the disc. An update moves
//! them all, so where the job loads one from doesn't say which it is; its number does.

use super::blocks::Module;
use super::place;

/// A module's number, its size as loaded, and its name.
type Numbered = (u32, u32, u32);

/// Those that move particles.
const MOVERS: [Numbered; 15] = [
    (1, 0x710, 0xBB_7500),
    (3, 0x490, 0xBB_7C80),
    (5, 0xA90, 0xBB_8180),
    (13, 0xB90, 0xBB_8C80),
    (21, 0x910, 0xBB_9880),
    (22, 0xD90, 0xBB_A200),
    (23, 0xF10, 0xBB_B000),
    (24, 0x990, 0xBB_BF80),
    (37, 0x1090, 0xBB_C980),
    (38, 0x1190, 0xBB_DA80),
    (39, 0x1490, 0xBB_EC80),
    (40, 0x1510, 0xBC_0180),
    (41, 0x1990, 0xBC_1700),
    (42, 0x1410, 0xBC_3100),
    (43, 0xE90, 0xBC_4580),
];

/// Those that draw.
const DRAWERS: [Numbered; 15] = [
    (5, 0x590, 0xBC_6180),
    (6, 0x610, 0xBC_5B00),
    (7, 0x610, 0xBC_5480),
    (37, 0x510, 0xBC_6D80),
    (38, 0x510, 0xBC_8700),
    (39, 0x510, 0xBC_8180),
    (40, 0x590, 0xBC_6780),
    (41, 0x790, 0xBC_8C80),
    (42, 0xE10, 0xBC_A600),
    (43, 0x1110, 0xBC_9480),
    (44, 0x590, 0xBC_7B80),
    (45, 0x890, 0xBC_B480),
    (46, 0xC90, 0xBC_BD80),
    (47, 0x810, 0xBC_7300),
    (48, 0xB90, 0xBC_CA80),
];

/// The name of the module of a kind that is `number` and has `size` bytes; 0 if it isn't one of
/// the game's.
pub fn named(kind: Module, number: u32, size: u32) -> u32 {
    let list = match kind {
        Module::Own | Module::Update => &MOVERS,
        Module::OwnDraw | Module::Draw => &DRAWERS,
        Module::Place => return place::NUMBERED.get(number as usize).copied().unwrap_or(0),
    };
    list.iter()
        .find(|m| (m.0, m.1) == (number, size))
        .map_or(0, |m| m.2)
}
