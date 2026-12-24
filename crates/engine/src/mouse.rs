//! When the game window takes the mouse for the camera (relative mode, cursor hidden) without a
//! click: back in the window after Cmd-Tab or Alt-Tab, and when the Settings menu (F1) closes
//! back to play. The host menu (rsx_host_ui.c) calls [`decide`] through
//! [`crate::ffi::aph_mouse_focus`] and does what it says; a click still captures as before.

/// Why the host asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The window lost the keyboard focus.
    FocusLost,
    /// The window got it back.
    FocusGained,
    /// The Settings menu closed.
    MenuClosed,
    /// Any other window event: a capture put off until play resumed can happen now.
    Event,
}

impl Why {
    /// From the C hook's number (0 to 3, in the order above); anything else is [`Why::Event`].
    pub fn from_c(n: i32) -> Self {
        match n {
            0 => Self::FocusLost,
            1 => Self::FocusGained,
            2 => Self::MenuClosed,
            _ => Self::Event,
        }
    }
}

/// The host's state when it asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// The window has the keyboard focus.
    pub focused: bool,
    /// Keyboard and mouse play is on.
    pub kbm: bool,
    /// The Settings menu or the save screen is up (they use the cursor).
    pub host_menu: bool,
    /// The game is in play: a camera updated lately (not the game's pause menu, map, main
    /// menu, a cutscene or a load; game/desktop_mouse.cpp `aph_camera_active`).
    pub in_play: bool,
    /// The mouse is captured now.
    pub captured: bool,
}

/// What the host does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    Capture,
    Release,
}

/// The action for `why` in `s`, and whether a capture is still owed (`pending` is the owed
/// one from before). Focus back or the menu closed while the game's own menu is up owes a
/// capture for when play resumes; losing the focus, or keyboard and mouse off, drops it.
pub fn decide(why: Why, s: State, pending: bool) -> (Action, bool) {
    if why == Why::FocusLost {
        return (Action::Release, false);
    }
    let wanted = match why {
        Why::FocusGained | Why::MenuClosed => true,
        _ => pending,
    };
    if !wanted || !s.kbm || s.captured {
        return (Action::Nothing, false);
    }
    if !s.focused || s.host_menu || !s.in_play {
        return (Action::Nothing, true);
    }
    (Action::Capture, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAY: State = State {
        focused: true,
        kbm: true,
        host_menu: false,
        in_play: true,
        captured: false,
    };

    #[test]
    fn captures_on_return_to_play() {
        assert_eq!(
            decide(Why::FocusGained, PLAY, false),
            (Action::Capture, false)
        );
        assert_eq!(
            decide(Why::MenuClosed, PLAY, false),
            (Action::Capture, false)
        );
        assert_eq!(decide(Why::Event, PLAY, false), (Action::Nothing, false));
    }

    #[test]
    fn releases_on_focus_loss_and_forgets() {
        assert_eq!(decide(Why::FocusLost, PLAY, true), (Action::Release, false));
    }

    #[test]
    fn waits_for_play_while_a_menu_is_up() {
        let paused = State {
            in_play: false,
            ..PLAY
        };
        assert_eq!(
            decide(Why::FocusGained, paused, false),
            (Action::Nothing, true)
        );
        assert_eq!(decide(Why::Event, paused, true), (Action::Nothing, true));
        assert_eq!(decide(Why::Event, PLAY, true), (Action::Capture, false));
        let settings = State {
            host_menu: true,
            ..PLAY
        };
        assert_eq!(
            decide(Why::FocusGained, settings, false),
            (Action::Nothing, true)
        );
    }

    #[test]
    fn leaves_it_alone_without_keyboard_and_mouse_or_when_captured() {
        assert_eq!(
            decide(Why::FocusGained, State { kbm: false, ..PLAY }, false),
            (Action::Nothing, false)
        );
        assert_eq!(
            decide(Why::Event, State { kbm: false, ..PLAY }, true),
            (Action::Nothing, false)
        );
        assert_eq!(
            decide(
                Why::MenuClosed,
                State {
                    captured: true,
                    ..PLAY
                },
                false
            ),
            (Action::Nothing, false)
        );
    }

    #[test]
    fn why_from_c() {
        assert_eq!(Why::from_c(0), Why::FocusLost);
        assert_eq!(Why::from_c(2), Why::MenuClosed);
        assert_eq!(Why::from_c(9), Why::Event);
    }
}
