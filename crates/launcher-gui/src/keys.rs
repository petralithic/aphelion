//! Keys by position, named as the game reads its bindings: SDL's scan code names (`Left
//! Shift`, `Return`, `W`), the comma key as "Comma" (a "," would split the key list).

use winit::keyboard::KeyCode as K;

/// (SDL scan code, winit key, SDL name).
const KEYS: &[(u32, K, &str)] = &[
    (4, K::KeyA, "A"),
    (5, K::KeyB, "B"),
    (6, K::KeyC, "C"),
    (7, K::KeyD, "D"),
    (8, K::KeyE, "E"),
    (9, K::KeyF, "F"),
    (10, K::KeyG, "G"),
    (11, K::KeyH, "H"),
    (12, K::KeyI, "I"),
    (13, K::KeyJ, "J"),
    (14, K::KeyK, "K"),
    (15, K::KeyL, "L"),
    (16, K::KeyM, "M"),
    (17, K::KeyN, "N"),
    (18, K::KeyO, "O"),
    (19, K::KeyP, "P"),
    (20, K::KeyQ, "Q"),
    (21, K::KeyR, "R"),
    (22, K::KeyS, "S"),
    (23, K::KeyT, "T"),
    (24, K::KeyU, "U"),
    (25, K::KeyV, "V"),
    (26, K::KeyW, "W"),
    (27, K::KeyX, "X"),
    (28, K::KeyY, "Y"),
    (29, K::KeyZ, "Z"),
    (30, K::Digit1, "1"),
    (31, K::Digit2, "2"),
    (32, K::Digit3, "3"),
    (33, K::Digit4, "4"),
    (34, K::Digit5, "5"),
    (35, K::Digit6, "6"),
    (36, K::Digit7, "7"),
    (37, K::Digit8, "8"),
    (38, K::Digit9, "9"),
    (39, K::Digit0, "0"),
    (40, K::Enter, "Return"),
    (41, K::Escape, "Escape"),
    (42, K::Backspace, "Backspace"),
    (43, K::Tab, "Tab"),
    (44, K::Space, "Space"),
    (45, K::Minus, "-"),
    (46, K::Equal, "="),
    (47, K::BracketLeft, "["),
    (48, K::BracketRight, "]"),
    (49, K::Backslash, "\\"),
    (51, K::Semicolon, ";"),
    (52, K::Quote, "'"),
    (53, K::Backquote, "`"),
    (54, K::Comma, ","),
    (55, K::Period, "."),
    (56, K::Slash, "/"),
    (57, K::CapsLock, "CapsLock"),
    (58, K::F1, "F1"),
    (59, K::F2, "F2"),
    (60, K::F3, "F3"),
    (61, K::F4, "F4"),
    (62, K::F5, "F5"),
    (63, K::F6, "F6"),
    (64, K::F7, "F7"),
    (65, K::F8, "F8"),
    (66, K::F9, "F9"),
    (67, K::F10, "F10"),
    (68, K::F11, "F11"),
    (69, K::F12, "F12"),
    (70, K::PrintScreen, "PrintScreen"),
    (71, K::ScrollLock, "ScrollLock"),
    (72, K::Pause, "Pause"),
    (73, K::Insert, "Insert"),
    (74, K::Home, "Home"),
    (75, K::PageUp, "PageUp"),
    (76, K::Delete, "Delete"),
    (77, K::End, "End"),
    (78, K::PageDown, "PageDown"),
    (79, K::ArrowRight, "Right"),
    (80, K::ArrowLeft, "Left"),
    (81, K::ArrowDown, "Down"),
    (82, K::ArrowUp, "Up"),
    (83, K::NumLock, "Numlock"),
    (84, K::NumpadDivide, "Keypad /"),
    (85, K::NumpadMultiply, "Keypad *"),
    (86, K::NumpadSubtract, "Keypad -"),
    (87, K::NumpadAdd, "Keypad +"),
    (88, K::NumpadEnter, "Keypad Enter"),
    (89, K::Numpad1, "Keypad 1"),
    (90, K::Numpad2, "Keypad 2"),
    (91, K::Numpad3, "Keypad 3"),
    (92, K::Numpad4, "Keypad 4"),
    (93, K::Numpad5, "Keypad 5"),
    (94, K::Numpad6, "Keypad 6"),
    (95, K::Numpad7, "Keypad 7"),
    (96, K::Numpad8, "Keypad 8"),
    (97, K::Numpad9, "Keypad 9"),
    (98, K::Numpad0, "Keypad 0"),
    (99, K::NumpadDecimal, "Keypad ."),
    (101, K::ContextMenu, "Application"),
    (224, K::ControlLeft, "Left Ctrl"),
    (225, K::ShiftLeft, "Left Shift"),
    (226, K::AltLeft, "Left Alt"),
    (227, K::SuperLeft, "Left GUI"),
    (228, K::ControlRight, "Right Ctrl"),
    (229, K::ShiftRight, "Right Shift"),
    (230, K::AltRight, "Right Alt"),
    (231, K::SuperRight, "Right GUI"),
];

/// The binding name of a key by its position on the keyboard.
pub fn name_of(code: K) -> Option<String> {
    KEYS.iter().find(|k| k.1 == code).map(|k| fix(k.2))
}

fn fix(n: &str) -> String {
    if n == "," { "Comma".into() } else { n.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_the_game() {
        assert_eq!(name_of(K::ShiftLeft).as_deref(), Some("Left Shift"));
        assert_eq!(name_of(K::Comma).as_deref(), Some("Comma"));
    }
}
