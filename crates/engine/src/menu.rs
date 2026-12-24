//! The rows Aphelion adds to the game's own menus: QUIT GAME and RESTART GAME in the pause menu
//! and on the main menu. Each row sends the game's menu code a command string
//! (`FSCommand:AphQuitGame`, `AphRestartGame`, menu_prepare.rs);
//! thin hooks on the game's two command handlers (crates/engine/src/acit/menus.rs) pass the string's
//! guest address to [`crate::acit::menus`], which has the Settings menu confirm.

/// What a menu row asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// Quit Game: saves flushed, then a clean exit.
    Quit,
    /// Restart Game: the quit path, then the game starts again (its own executable on a
    /// desktop; on Android the launcher starts the game activity again, android_restart.rs).
    Restart,
}

/// The longest command string, with its terminating NUL: how many guest bytes to read.
pub const MAX_COMMAND: usize = b"AphRestartGame\0".len();

/// The pick a command string asks for, from the bytes at its guest address (NUL-terminated,
/// or cut at [`MAX_COMMAND`]). Every other command is the game's own and is left to it.
pub fn pick(bytes: &[u8]) -> Option<Pick> {
    let end = bytes.iter().position(|&b| b == 0)?;
    match &bytes[..end] {
        b"AphQuitGame" => Some(Pick::Quit),
        b"AphRestartGame" => Some(Pick::Restart),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_only_our_commands() {
        assert_eq!(pick(b"AphQuitGame\0"), Some(Pick::Quit));
        assert_eq!(pick(b"AphRestartGame\0"), Some(Pick::Restart));
        assert_eq!(pick(b"AphQuitGame\0junk"), Some(Pick::Quit));
        assert_eq!(pick(b"AphQuitGameX\0"), None);
        assert_eq!(pick(b"AphQuit\0"), None);
        assert_eq!(pick(b"LoadGame\0"), None);
        assert_eq!(pick(b"\0"), None);
        // Cut before the NUL: not a whole command.
        assert_eq!(pick(b"AphRestartGame"), None);
    }

    #[test]
    fn reads_enough_bytes() {
        assert_eq!(MAX_COMMAND, 15);
        assert_eq!(
            pick(&b"AphRestartGame\0"[..MAX_COMMAND]),
            Some(Pick::Restart)
        );
    }
}
