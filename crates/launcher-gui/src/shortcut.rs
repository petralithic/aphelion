//! "Make a shortcut": one on the desktop (Linux: in the applications menu too) that starts a game
//! with `--play`. It names the launcher, whose place an update keeps, and never a build. Its name
//! and icon are the launcher's own.

use crate::profile::GameProfile;
use crate::sys;
use crate::util::u8p;
use std::io;
use std::path::{Path, PathBuf};

/// The launcher program, in its `.app` on macOS.
fn program() -> PathBuf {
    let app = sys::app_bundle_path();
    if cfg!(target_os = "macos") && app.is_dir() {
        app.join("Contents/MacOS/Aphelion")
    } else {
        app
    }
}

/// Where the shortcut to `game` is, or goes.
pub fn place(game: &GameProfile) -> Option<PathBuf> {
    #[cfg(windows)]
    let at = Some(win::desktop()?.join(format!("{}.lnk", game.name)));
    #[cfg(target_os = "macos")]
    let at = Some(sys::desktop_dir()?.join(format!("{}.app", game.name)));
    #[cfg(target_os = "linux")]
    let at = Some(linux::menu()?.join(linux::file(game)));
    at
}

/// Makes it, over an earlier one. What to tell the player: title, text.
pub fn make(game: &GameProfile) -> Result<(String, String), String> {
    let at = place(game).ok_or("The desktop folder can't be found.")?;
    let program = program();
    let on_desktop = write(&at, game, &program).map_err(|e| {
        if cfg!(target_os = "macos") && e.kind() == io::ErrorKind::PermissionDenied {
            // Asked once by macOS, which remembers a no.
            "macOS doesn't let Aphelion put it on your desktop. Turn on Desktop Folder for Aphelion in System Settings > Privacy & Security > Files & Folders, then make the shortcut again.".to_owned()
        } else {
            format!("{}: {e}", u8p(&at))
        }
    })?;
    let steam = if cfg!(target_os = "macos") {
        format!("choose {}", u8p(&at))
    } else {
        format!(
            "choose {}. Then open its Properties and enter this under Launch Options:\n--play {}",
            u8p(&program),
            game.game.id
        )
    };
    Ok((
        if on_desktop {
            "The shortcut is on your desktop"
        } else {
            "The shortcut is with your applications"
        }
        .into(),
        format!(
            "It starts {} without this window. If you move the Aphelion folder, make it again.\n\nFor Steam: in your library, use Add a Game > Add a Non-Steam Game, and {steam}",
            game.name
        ),
    ))
}

/// True when it is on the desktop.
#[cfg(windows)]
fn write(at: &Path, game: &GameProfile, program: &Path) -> io::Result<bool> {
    win::link(at, program, &format!("--play {}", game.game.id))?;
    Ok(true)
}

#[cfg(windows)]
mod win {
    use std::io;
    use std::path::{Path, PathBuf};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, IPersistFile,
    };
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink,
    };
    use windows::core::{HSTRING, Interface};

    /// Also when it was moved, as `OneDrive` does.
    pub fn desktop() -> Option<PathBuf> {
        // SAFETY: the string is read before it is freed, once.
        unsafe {
            let p = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
            let dir = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0.cast()));
            dir
        }
    }

    pub fn link(at: &Path, program: &Path, args: &str) -> io::Result<()> {
        let dir = program.parent().unwrap_or(program);
        // SAFETY: COM calls on this thread with strings that outlive them. The window's thread has
        // COM already, which the first call then only says.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.SetPath(&HSTRING::from(program))?;
            l.SetArguments(&HSTRING::from(args))?;
            l.SetWorkingDirectory(&HSTRING::from(dir))?;
            l.SetIconLocation(&HSTRING::from(program), 0)?;
            l.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)?;
        }
        Ok(())
    }

    /// The program and arguments a shortcut has.
    #[cfg(test)]
    pub fn read(at: &Path) -> (String, String) {
        use windows::Win32::System::Com::STGM_READ;
        let (mut path, mut args) = ([0u16; 520], [0u16; 520]);
        // SAFETY: as above; the buffers are the lengths they are passed with.
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            let f: IPersistFile = l.cast().unwrap();
            f.Load(&HSTRING::from(at), STGM_READ).unwrap();
            l.GetPath(&mut path, std::ptr::null_mut(), 0).unwrap();
            l.GetArguments(&mut args).unwrap();
        }
        (
            crate::sys::win::from_wide(&path),
            crate::sys::win::from_wide(&args),
        )
    }
}

/// True when it is on the desktop too. In the menu it always is.
#[cfg(target_os = "linux")]
fn write(at: &Path, game: &GameProfile, program: &Path) -> io::Result<bool> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let text = desktop_entry(game.name, program, game.game.id);
    let put = |f: &Path| {
        fs::create_dir_all(f.parent().unwrap_or(f))?;
        fs::write(f, &text)?;
        fs::set_permissions(f, fs::Permissions::from_mode(0o755))
    };
    if let Some(icon) = linux::data().map(|d| d.join("icons/hicolor/256x256/apps/aphelion.png")) {
        fs::create_dir_all(icon.parent().unwrap_or(&icon))?;
        fs::write(
            &icon,
            include_bytes!("../../../games/acit/launcher/assets/emblem_256.png"),
        )?;
    }
    put(at)?;
    let Some(desk) = linux::desktop().map(|d| d.join(linux::file(game))) else {
        return Ok(false);
    };
    if put(&desk).is_err() {
        return Ok(false);
    }
    // GNOME starts only what is marked as trusted. Elsewhere this fails, and isn't needed.
    let _ = std::process::Command::new("gio")
        .arg("set")
        .arg(&desk)
        .args(["metadata::trusted", "true"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    Ok(true)
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::profile::GameProfile;
    use std::path::PathBuf;

    pub fn file(game: &GameProfile) -> String {
        format!("aphelion-{}.desktop", game.game.id)
    }

    pub fn data() -> Option<PathBuf> {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
    }

    pub fn menu() -> Option<PathBuf> {
        Some(data()?.join("applications"))
    }

    /// Under its name in the player's language. `None`: there isn't one.
    pub fn desktop() -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        std::process::Command::new("xdg-user-dir")
            .arg("DESKTOP")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| p.is_absolute())
            .or_else(crate::sys::desktop_dir)
            .filter(|p| p.is_dir() && *p != home)
    }
}

/// A freedesktop.org desktop entry.
#[cfg(any(target_os = "linux", test))]
fn desktop_entry(name: &str, program: &Path, id: &str) -> String {
    // Quoted for the command line, then as a string of the file, then for its % codes.
    let mut quoted = String::new();
    for c in u8p(program).chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    let quoted = quoted.replace('\\', "\\\\").replace('%', "%%");
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec=\"{quoted}\" --play {id}\nIcon=aphelion\nTerminal=false\nCategories=Game;\n"
    )
}

/// A small app around one line of shell: a `.app` of its own can be on the desktop, in the Dock and
/// in Steam, and an alias can't carry `--play`.
#[cfg(target_os = "macos")]
fn write(at: &Path, game: &GameProfile, program: &Path) -> io::Result<bool> {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let (plist, script) = mac_app(game.name, program, game.game.id);
    if at.exists() {
        ours(fs::read_to_string(at.join("Contents/Info.plist")))?;
        fs::remove_dir_all(at)?;
    }
    let contents = at.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(contents.join("Resources"))?;
    if let Some(own) = program.parent().and_then(Path::parent) {
        let _ = fs::copy(
            own.join("Resources/icon.icns"),
            contents.join("Resources/icon.icns"),
        );
    }
    let play = contents.join("MacOS/play");
    fs::write(&play, script)?;
    fs::set_permissions(&play, fs::Permissions::from_mode(0o755))?;
    // Last: an app without it isn't one.
    fs::write(contents.join("Info.plist"), plist)?;
    Ok(true)
}

/// Only a shortcut of ours is replaced: `plist` is what is there. One macOS doesn't let us read
/// may well be ours, so that is what the player hears.
#[cfg(any(target_os = "macos", test))]
fn ours(plist: io::Result<String>) -> io::Result<()> {
    match plist {
        Ok(p) if p.contains("dev.aphelion.play.") => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Err(e),
        _ => Err(io::Error::other("something else has this name")),
    }
}

/// Its Info.plist and its script. Without the architecture keys macOS takes a script for an Intel
/// program and asks for Rosetta.
#[cfg(any(target_os = "macos", test))]
fn mac_app(name: &str, program: &Path, id: &str) -> (String, String) {
    let quoted = u8p(program).replace('\'', r"'\''");
    (
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>{name}</string>
    <key>CFBundleExecutable</key><string>play</string>
    <key>CFBundleIdentifier</key><string>dev.aphelion.play.{id}</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.games</string>
    <key>LSArchitecturePriority</key><array><string>arm64</string></array>
    <key>LSRequiresNativeExecution</key><true/>
    <key>LSUIElement</key><true/>
</dict>
</plist>
"#
        ),
        format!("#!/bin/sh\nexec '{quoted}' --play {id}\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_folder_names_survive_the_quoting() {
        let e = desktop_entry(
            "A Crack in Time",
            Path::new("/a $b/50%/aphelion-launcher"),
            "acit",
        );
        assert!(e.contains("\nName=A Crack in Time\n"));
        assert!(
            e.contains("\nExec=\"/a \\\\$b/50%%/aphelion-launcher\" --play acit\n"),
            "{e}"
        );
        let (plist, script) = mac_app("Into the Nexus", Path::new("/it's here/Aphelion"), "nexus");
        assert!(plist.contains("<string>dev.aphelion.play.nexus</string>"));
        assert_eq!(
            script,
            "#!/bin/sh\nexec '/it'\\''s here/Aphelion' --play nexus\n"
        );
    }

    #[test]
    fn only_a_shortcut_of_ours_is_replaced() {
        use io::ErrorKind::{NotFound, Other, PermissionDenied};
        let kind = |plist| ours(plist).map_err(|e| e.kind());
        let (plist, _) = mac_app("A Crack in Time", Path::new("/Aphelion"), "acit");
        assert_eq!(kind(Ok(plist)), Ok(()));
        assert_eq!(kind(Ok("another app".into())), Err(Other));
        assert_eq!(kind(Err(NotFound.into())), Err(Other));
        // Refused by macOS: said as that, not as another app's name.
        assert_eq!(kind(Err(PermissionDenied.into())), Err(PermissionDenied));
    }

    #[cfg(windows)]
    #[test]
    fn a_shortcut_names_the_launcher_and_the_game() {
        let t = std::env::temp_dir().join(format!("aph-link-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let (at, exe) = (
            t.join("A Crack in Time.lnk"),
            t.join("Aphelion Launcher.exe"),
        );
        std::fs::write(&exe, "MZ").unwrap();
        for id in ["qfb", "acit"] {
            win::link(&at, &exe, &format!("--play {id}")).unwrap();
            let (program, args) = win::read(&at);
            assert!(program.ends_with("Aphelion Launcher.exe"), "{program}");
            assert_eq!(args, format!("--play {id}"));
        }
        assert!(win::desktop().is_some_and(|d| d.is_absolute()));
        std::fs::remove_dir_all(&t).unwrap();
    }
}
