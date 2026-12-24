//! settings.txt as the Windows launch reads it, as plain functions checked on any host.

/// A `NAME=value` line: trailing newline and blanks trimmed, `#` comments and lines without
/// `=` skipped, the value without its surrounding blanks-before and quotes.
pub fn line(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = raw
        .iter()
        .rposition(|&b| !matches!(b, b'\n' | b'\r' | b' '))
        .map_or(0, |i| i + 1);
    let line = &raw[..end];
    if line.is_empty() || line[0] == b'#' {
        return None;
    }
    let eq = line.iter().position(|&b| b == b'=')?;
    let mut v = &line[eq + 1..];
    while let [b' ' | b'"', rest @ ..] = v {
        v = rest;
    }
    while let [rest @ .., b'"'] = v {
        v = rest;
    }
    Some((&line[..eq], v))
}

/// Where the game's program may be: `GAME` may name the folder holding PS3_GAME, PS3_GAME
/// itself, or USRDIR; without it, a PS3_GAME folder beside the exe.
pub fn candidates(game: Option<&str>, exe_dir: &str) -> Vec<String> {
    match game {
        Some(g) => vec![
            format!("{g}\\PS3_GAME\\USRDIR\\EBOOT.elf"),
            format!("{g}\\USRDIR\\EBOOT.elf"),
            format!("{g}\\EBOOT.elf"),
        ],
        None => vec![format!("{exe_dir}\\PS3_GAME\\USRDIR\\EBOOT.elf")],
    }
}

/// The message when none of them is there.
pub fn not_found(game: Option<&str>) -> String {
    format!(
        "Could not find the game.\n\nEdit settings.txt next to ACIT.exe so the GAME= line points at the folder \
         that contains PS3_GAME (your disc dump), e.g.\n\nGAME=C:\\Games\\Ratchet & Clank Future - A Crack in \
         Time\n\nPS3_GAME\\USRDIR must contain the decrypted EBOOT.elf.{}{}",
        if game.is_some() {
            "\n\nCurrently: "
        } else {
            ""
        },
        game.unwrap_or("")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_parse_as_before() {
        assert_eq!(
            line(b"GAME=C:\\Games\\RC \r\n"),
            Some((&b"GAME"[..], &b"C:\\Games\\RC"[..]))
        );
        assert_eq!(
            line(b"GAME= \"C:\\x y\"\n"),
            Some((&b"GAME"[..], &b"C:\\x y"[..]))
        );
        assert_eq!(line(b"A=b=c"), Some((&b"A"[..], &b"b=c"[..])));
        assert_eq!(line(b"A="), Some((&b"A"[..], &b""[..])));
        assert_eq!(line(b"# GAME=x"), None);
        assert_eq!(line(b"   \r\n"), None);
        assert_eq!(line(b"noequals"), None);
    }

    #[test]
    fn game_candidates() {
        assert_eq!(
            candidates(Some("D:\\RC"), "C:\\A")[1],
            "D:\\RC\\USRDIR\\EBOOT.elf"
        );
        assert_eq!(
            candidates(None, "C:\\A"),
            ["C:\\A\\PS3_GAME\\USRDIR\\EBOOT.elf"]
        );
        assert!(not_found(Some("D:\\x")).ends_with("Currently: D:\\x"));
        assert!(not_found(None).ends_with("decrypted EBOOT.elf."));
    }
}
