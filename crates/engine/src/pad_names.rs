//! A controller's own names for its inputs, for the prompts that draw a name instead of a
//! picture: the HUD and font glyphs without a picture ([`crate::prompts`]) and the Scaleform
//! menus' keycaps ([`crate::menu_keycaps`]).
//!
//! Inputs are SDL's, as `aph_pad_input_for` (cellPad.c) returns them: 0-20 its buttons by
//! position (0 the bottom face button), 21 and 22 the left and right trigger. Families are
//! cellPad.c's `g_aph_pad_family`: 1 Xbox-style, 2 Nintendo Switch, 3 PlayStation remapped.

/// The number of named inputs (SDL's 21 buttons and the two triggers).
pub const INPUTS: usize = 23;

const XBOX: [&str; INPUTS] = [
    "A", "B", "X", "Y", "VIEW", "XBOX", "MENU", "LS", "RS", "LB", "RB", "UP", "DOWN", "LEFT",
    "RIGHT", "SHARE", "P1", "P2", "P3", "P4", "TPAD", "LT", "RT",
];
const SWITCH: [&str; INPUTS] = [
    "B", "A", "Y", "X", "-", "HOME", "+", "LS", "RS", "L", "R", "UP", "DOWN", "LEFT", "RIGHT",
    "CAP", "P1", "P2", "P3", "P4", "TPAD", "ZL", "ZR",
];
const PLAYSTATION: [&str; INPUTS] = [
    "X", "O", "SQ", "TRI", "SEL", "PS", "START", "L3", "R3", "L1", "R1", "UP", "DOWN", "LEFT",
    "RIGHT", "MUTE", "P1", "P2", "P3", "P4", "TPAD", "L2", "R2",
];

/// `family`'s name for SDL input `input`, or `None` when `input` isn't one (a family outside
/// 1-3 gets the Xbox names, as the prompts always drew them).
#[must_use]
pub fn input_name(family: i32, input: i32) -> Option<&'static str> {
    let i = usize::try_from(input).ok().filter(|&i| i < INPUTS)?;
    Some(match family {
        2 => SWITCH[i],
        3 => PLAYSTATION[i],
        _ => XBOX[i],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_family_names_the_bottom_face_button_and_triggers() {
        assert_eq!(input_name(1, 0), Some("A"));
        assert_eq!(input_name(2, 0), Some("B"));
        assert_eq!(input_name(3, 0), Some("X"));
        assert_eq!(input_name(1, 22), Some("RT"));
        assert_eq!(input_name(2, 21), Some("ZL"));
        assert_eq!(input_name(3, 22), Some("R2"));
    }

    #[test]
    fn other_families_get_the_xbox_names() {
        assert_eq!(input_name(0, 9), Some("LB"));
        assert_eq!(input_name(7, 9), Some("LB"));
    }

    #[test]
    fn inputs_outside_the_table_have_no_name() {
        assert_eq!(input_name(1, -1), None);
        assert_eq!(input_name(1, -2), None);
        assert_eq!(input_name(1, 23), None);
    }
}
