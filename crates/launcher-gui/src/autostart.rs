//! Starting the save sync helper with the computer: a file or an entry of the player's own
//! account, as each system has for it. No service, and nothing that needs an administrator.

use sha2::{Digest, Sha256};
use std::io;
use std::path::Path;

/// The entry's name for the launcher in `root`. Each Aphelion folder has its own: they have
/// their own saves, and one without a second device must not take away another's.
fn named(what: &str, sep: char, root: &Path) -> String {
    let mut root = root.to_string_lossy().into_owned();
    if cfg!(windows) {
        root = root.to_lowercase();
    }
    let id = Sha256::digest(root.trim_end_matches(['/', '\\']));
    format!(
        "{what}{sep}{:02x}{:02x}{:02x}{:02x}",
        id[0], id[1], id[2], id[3]
    )
}

/// Has `exe --save-sync --root ROOT` start when the player signs in, or not. Changes nothing that
/// is already so.
pub fn set(on: bool, exe: &Path, root: &Path) -> io::Result<()> {
    imp::set(on, exe, root)
}

#[cfg(not(windows))]
fn put(file: &Path, text: Option<String>) -> io::Result<()> {
    let there = std::fs::read_to_string(file).ok();
    if there == text {
        return Ok(());
    }
    let Some(text) = text else {
        return std::fs::remove_file(file);
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, text)
}

#[cfg(target_os = "macos")]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    const NAME: &str = "dev.aphelion.save-sync";

    fn xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    /// A launch agent of the player's: it starts at the next sign-in, at a low priority.
    pub fn plist(exe: &Path, root: &Path) -> String {
        let name = super::named(NAME, '.', root);
        let args = [
            exe.to_string_lossy().as_ref(),
            "--save-sync",
            "--root",
            root.to_string_lossy().as_ref(),
        ]
        .iter()
        .map(|a| format!("        <string>{}</string>", xml(a)))
        .collect::<Vec<_>>()
        .join("\n");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{name}</string>
    <key>ProgramArguments</key>
    <array>
{args}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Background</string>
</dict>
</plist>
"#
        )
    }

    pub fn set(on: bool, exe: &Path, root: &Path) -> io::Result<()> {
        let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("no home folder"))?;
        let file = PathBuf::from(home)
            .join("Library/LaunchAgents")
            .join(format!("{}.plist", super::named(NAME, '.', root)));
        super::put(&file, on.then(|| plist(exe, root)))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    /// An argument of a desktop file's Exec line.
    fn quoted(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                // Twice: once for the quotes, once for the file's own strings.
                '"' | '`' | '$' => out.push_str("\\\\"),
                '\\' => out.push_str("\\\\\\"),
                '%' => out.push('%'),
                _ => {}
            }
            out.push(c);
        }
        out.push('"');
        out
    }

    pub fn desktop(exe: &Path, root: &Path) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName=Aphelion save sync\nExec={} --save-sync --root {}\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
            quoted(&exe.to_string_lossy()),
            quoted(&root.to_string_lossy())
        )
    }

    pub fn set(on: bool, exe: &Path, root: &Path) -> io::Result<()> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|c| !c.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .ok_or_else(|| io::Error::other("no home folder"))?;
        let name = super::named("aphelion-save-sync", '-', root);
        let file = config.join("autostart").join(format!("{name}.desktop"));
        super::put(&file, on.then(|| desktop(exe, root)))
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Mutex;

    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "Aphelion save sync";

    /// What was set last (empty: none), so the registry's own program isn't started each time.
    static LAST: Mutex<Option<String>> = Mutex::new(None);

    /// A path never holds a quote on Windows; a last backslash (a drive's own folder) would take
    /// the one after it.
    pub fn line(exe: &Path, root: &Path) -> String {
        let mut root = root.display().to_string();
        if root.ends_with('\\') {
            root.push('.');
        }
        format!("\"{}\" --save-sync --root \"{root}\"", exe.display())
    }

    pub fn set(on: bool, exe: &Path, root: &Path) -> io::Result<()> {
        let want = if on { line(exe, root) } else { String::new() };
        let mut last = LAST
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.as_ref() == Some(&want) {
            return Ok(());
        }
        let name = super::named(NAME, ' ', root);
        let mut c = Command::new("reg");
        if on {
            c.args(["add", KEY, "/v", &name, "/t", "REG_SZ", "/d", &want, "/f"]);
        } else {
            // Fails when there is none, which is what is wanted.
            c.args(["delete", KEY, "/v", &name, "/f"]);
        }
        crate::sys_hidden(&mut c);
        let done = c.output()?;
        if on && !done.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&done.stderr).trim().to_owned(),
            ));
        }
        *last = Some(want);
        drop(last);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_folder_has_an_entry_of_its_own() {
        let name = |root| named("Aphelion save sync", ' ', Path::new(root));
        assert_ne!(name("/Games/Aphelion"), name("/Games/Aphelion 2"));
        assert_eq!(name("/Games/Aphelion"), name("/Games/Aphelion/"));
        assert_eq!(
            name("/Games/Aphelion").len(),
            "Aphelion save sync".len() + 9
        );
        // Windows doesn't tell them apart.
        assert_eq!(
            name("/games/aphelion") == name("/Games/Aphelion"),
            cfg!(windows)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_launch_agent_names_the_program_and_its_folder() {
        let p = imp::plist(
            Path::new("/Games/Tom & Co/Aphelion.app/Contents/MacOS/Aphelion"),
            Path::new("/Games/Tom & Co"),
        );
        assert!(p.contains("<string>/Games/Tom &amp; Co</string>"));
        assert!(p.contains("<string>--save-sync</string>\n        <string>--root</string>"));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_desktop_file_quotes_its_folders() {
        let d = imp::desktop(Path::new("/g/My games/aphelion"), Path::new("/g/100% $x"));
        assert!(
            d.contains("Exec=\"/g/My games/aphelion\" --save-sync --root \"/g/100%% \\\\$x\"\n"),
            "{d}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_drives_own_folder_keeps_its_closing_quote() {
        assert_eq!(
            imp::line(Path::new(r"D:\Aphelion.exe"), Path::new(r"D:\")),
            r#""D:\Aphelion.exe" --save-sync --root "D:\.""#
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn the_file_is_written_once_and_goes_when_turned_off() {
        let d = std::env::temp_dir().join(format!("aph-autostart-{}", std::process::id()));
        let f = d.join("a/b");
        put(&f, None).unwrap();
        put(&f, Some("x".into())).unwrap();
        let was = std::fs::metadata(&f).unwrap().modified().unwrap();
        put(&f, Some("x".into())).unwrap();
        assert_eq!(std::fs::metadata(&f).unwrap().modified().unwrap(), was);
        put(&f, None).unwrap();
        assert!(!f.exists());
        std::fs::remove_dir_all(d).unwrap();
    }
}
