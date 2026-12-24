//! `aphelion install-build BINARY [--note TEXT]` and (macOS) `aphelion install-release DIR`:
//! put play builds into the data home. The build being replaced is kept one step back
//! (`previous`, `release.previous`); the one before that is removed.

use crate::home::Home;
use crate::import::local_time;
use crate::os;
use crate::tree;
use crate::tree::sha256;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::Path;

/// The DLLs a Windows build bundles beside `acit.exe` (`aphelion build` copies these and no
/// others; install-build takes and accepts only these).
pub const GAME_DLLS: &[&str] = &["SDL2.dll", "SDL3.dll"];

/// Checks that a folder the installer made holds only `allowed` names (and, on Windows, the
/// game's DLLs), so that it may be removed.
fn check_slot(dir: &Path, allowed: &[&str]) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        let dll = cfg!(windows)
            && GAME_DLLS
                .iter()
                .any(|d| name.to_str().is_some_and(|n| n.eq_ignore_ascii_case(d)));
        if !dll && !allowed.iter().any(|a| name == *a) {
            return Err(io::Error::other(format!(
                "{} holds {name:?}, which install-build didn't put there; move it away first",
                dir.display()
            )));
        }
    }
    Ok(())
}

/// Puts `stage` in `current`'s place and `current` in `previous`'s. Nothing is deleted before
/// both have moved, and when one can't (Windows moves no folder with a running program in it)
/// everything is put back.
fn rotate(stage: &Path, current: &Path, previous: &Path) -> io::Result<()> {
    let aside = stage.with_extension("replaced");
    let busy = |e: io::Error| {
        io::Error::new(
            e.kind(),
            format!(
                "{e}: nothing was installed or removed. If the game is running, close it and try again"
            ),
        )
    };
    let had = (current.exists(), previous.exists());
    if had.0 && had.1 {
        fs::rename(previous, &aside).map_err(|e| {
            let _ = fs::remove_dir_all(stage);
            busy(e)
        })?;
    }
    let moved = (|| {
        if had.0 {
            fs::rename(current, previous)?;
        }
        fs::rename(stage, current).inspect_err(|_| {
            if had.0 {
                let _ = fs::rename(previous, current);
            }
        })
    })();
    if let Err(e) = moved {
        if had.0 && had.1 {
            let _ = fs::rename(&aside, previous);
        }
        let _ = fs::remove_dir_all(stage);
        return Err(busy(e));
    }
    if had.0 && had.1 {
        // Installed by now, whether the oldest build goes or not.
        let _ = fs::remove_dir_all(&aside);
    }
    Ok(())
}

pub fn install_build(args: &[OsString]) -> io::Result<()> {
    let usage = || io::Error::other("usage: aphelion install-build BINARY [--note TEXT]");
    // Old commands named the version after the binary; 1.20 is the only one now.
    let args = match args {
        [b, v, rest @ ..] if v == "1.20" || v == "u120" => [std::slice::from_ref(b), rest].concat(),
        _ => args.to_vec(),
    };
    let (binary, note) = match args.as_slice() {
        [b] => (b, None),
        [b, flag, n] if flag == "--note" => (b, n.to_str()),
        _ => return Err(usage()),
    };
    install(Path::new(binary), None, note)
}

/// `aphelion build`'s result: `bundle/acit` with the libraries it loads in `bundle/lib`
/// (macOS), or `bundle/acit.exe` with its DLLs beside it (Windows), or `bundle/acit` alone
/// (Linux, whose libraries come from the system).
pub fn install_bundle(bundle: &Path, note: &str) -> io::Result<()> {
    let lib = bundle.join("lib");
    install(
        &bundle.join(os::game_exe()),
        lib.is_dir().then_some(lib.as_path()),
        Some(note),
    )
}

/// The game's DLLs (`GAME_DLLS`) beside a Windows game binary (none elsewhere). Any other
/// DLL in that folder is not the build's and stays out.
fn dlls_beside(binary: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    if !cfg!(windows) {
        return Ok(Vec::new());
    }
    let Some(dir) = binary.parent() else {
        return Ok(Vec::new());
    };
    Ok(GAME_DLLS
        .iter()
        .map(|d| dir.join(d))
        .filter(|p| p.is_file())
        .collect())
}

/// Installs `binary` (and `lib`, its libraries) as `builds/latest`, keeping the one it
/// replaces as `builds/previous`.
fn install(binary: &Path, lib: Option<&Path>, note: Option<&str>) -> io::Result<()> {
    let binary = os::canonical(binary)?;
    if !os::is_native_executable(&binary)? {
        return Err(io::Error::other(format!(
            "{} is not a {} executable",
            binary.display(),
            os::EXECUTABLE_KIND
        )));
    }
    let home = Home::load()?;
    let builds = home.builds();
    fs::create_dir_all(&builds)?;
    let hash = sha256(&binary)?;
    let latest = builds.join("latest");
    let current = fs::read_to_string(latest.join("build.txt")).unwrap_or_default();
    if crate::home::value(&current, "sha256").as_deref() == Some(hash.as_str()) {
        println!(
            "{} is already the latest build; nothing changed",
            binary.display()
        );
        return Ok(());
    }
    let stage = builds.join(format!(".incoming-{}", std::process::id()));
    fs::create_dir(&stage)?;
    let staged = (|| -> io::Result<()> {
        let dest = stage.join(os::game_exe());
        fs::copy(&binary, &dest)?;
        os::set_mode(&dest, 0o755)?;
        for dll in dlls_beside(&binary)? {
            let to = stage.join(dll.file_name().unwrap());
            fs::copy(&dll, &to)?;
            if sha256(&to)? != sha256(&dll)? {
                return Err(io::Error::other(format!(
                    "the copied {} doesn't match its source",
                    to.display()
                )));
            }
        }
        if sha256(&dest)? != hash {
            return Err(io::Error::other(
                "the copied build doesn't match its source",
            ));
        }
        if let Some(lib) = lib {
            tree::copy(lib, &stage.join("lib"))?;
            tree::verify(lib, &stage.join("lib"))?;
        }
        let quote = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        fs::write(
            stage.join("build.txt"),
            format!(
                "source = \"{}\"\nsha256 = \"{hash}\"\nbytes = \"{}\"\ninstalled = \"{}\"\nnote = \"{}\"\n",
                quote(&binary.display().to_string()),
                fs::metadata(&dest)?.len(),
                local_time(),
                quote(note.unwrap_or(""))
            ),
        )
    })();
    if let Err(e) = staged {
        let _ = fs::remove_dir_all(&stage);
        return Err(e);
    }
    let previous = builds.join("previous");
    if let Err(e) = check_slot(&previous, &[os::game_exe().as_str(), "build.txt", "lib"]) {
        let _ = fs::remove_dir_all(&stage);
        return Err(e);
    }
    rotate(&stage, &latest, &previous)?;
    println!(
        "Installed {} as the latest build ({}){}",
        binary.display(),
        &hash[..12],
        if previous.exists() {
            "; the one it replaced is `aphelion play --previous`"
        } else {
            ""
        }
    );
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn install_release(args: &[OsString]) -> io::Result<()> {
    let [dir] = args else {
        return Err(io::Error::other(
            "usage: aphelion install-release DIR (an unpacked Mac release folder)",
        ));
    };
    let dir = os::canonical(Path::new(dir))?;
    let builds = dir.join("builds");
    let mut found = false;
    for entry in fs::read_dir(&builds)? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.starts_with('v') && os::is_native_executable(&path.join("ACIT")).unwrap_or(false) {
            found |= name.ends_with("-u120");
        }
    }
    if !found {
        return Err(io::Error::other(format!(
            "{} needs builds/vNNN-u120/ACIT",
            dir.display()
        )));
    }
    let home = Home::load()?;
    let release = home.release();
    let parent = release.parent().unwrap();
    fs::create_dir_all(parent)?;
    let stage = parent.join(format!(".incoming-release-{}", std::process::id()));
    if let Err(e) = tree::copy(&dir, &stage).and_then(|()| tree::verify(&dir, &stage)) {
        let _ = fs::remove_dir_all(&stage);
        return Err(e);
    }
    fs::write(
        stage.join("aphelion-install.txt"),
        format!(
            "source = \"{}\"\ninstalled = \"{}\"\n",
            dir.display(),
            local_time()
        ),
    )?;
    let previous = parent.join("release.previous");
    if previous.exists() && !previous.join("aphelion-install.txt").is_file() {
        let _ = fs::remove_dir_all(&stage);
        return Err(io::Error::other(format!(
            "{} wasn't installed by install-release; move it away first",
            previous.display()
        )));
    }
    rotate(&stage, &release, &previous)?;
    println!("Installed the release from {} for --release", dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_that_cant_go_in_leaves_the_others() {
        let d = std::env::temp_dir().join(format!("aphelion-builds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let slot = |name: &str, build: &str| {
            fs::create_dir_all(d.join(name)).unwrap();
            fs::write(d.join(name).join("acit"), build).unwrap();
        };
        let build = |name: &str| fs::read_to_string(d.join(name).join("acit")).ok();
        let (stage, latest, previous) =
            (d.join(".incoming-1"), d.join("latest"), d.join("previous"));
        slot("latest", "2");
        slot("previous", "1");
        // As when Windows won't move a running game's folder: one of the renames fails.
        assert!(rotate(&stage, &latest, &previous).is_err());
        // The first of them: something is in the way of the oldest build.
        slot(".incoming-1", "3");
        slot(".incoming-1.replaced", "0");
        assert!(rotate(&stage, &latest, &previous).is_err());
        assert!(!stage.exists(), "the staged build is cleared away");
        fs::remove_dir_all(d.join(".incoming-1.replaced")).unwrap();
        assert_eq!(
            (build("latest"), build("previous")),
            (Some("2".into()), Some("1".into()))
        );

        slot(".incoming-1", "3");
        rotate(&stage, &latest, &previous).unwrap();
        assert_eq!(
            (build("latest"), build("previous")),
            (Some("3".into()), Some("2".into()))
        );
        assert_eq!(fs::read_dir(&d).unwrap().count(), 2, "nothing left over");
        fs::remove_dir_all(&d).unwrap();
    }
}
