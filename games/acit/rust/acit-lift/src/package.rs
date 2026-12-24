//! What the release packagers (package-macos, package-pc) share: running tools, copying a
//! checkout's files, the kit's sources and firmware import table, and the check that a
//! release carries no game.

use crate::Result;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn run(c: &mut Command) -> Result<()> {
    let status = c
        .status()
        .map_err(|e| format!("{:?}: {e}", c.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{c:?} failed ({status})"))
    }
}

pub fn output(c: &mut Command) -> Result<String> {
    let out = c
        .output()
        .map_err(|e| format!("{:?}: {e}", c.get_program()))?;
    if !out.status.success() {
        return Err(format!(
            "{c:?} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::copy(from, to)
        .map(drop)
        .map_err(|e| format!("{} -> {}: {e}", from.display(), to.display()))
}

/// Copies the tree at `from` into `to` (merging), files and directories only.
pub fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for p in walk(from)? {
        let rel = p.strip_prefix(from).map_err(|e| e.to_string())?;
        let ft = fs::symlink_metadata(&p)
            .map_err(|e| e.to_string())?
            .file_type();
        if ft.is_file() {
            copy(&p, &to.join(rel))?;
        } else if ft.is_dir() {
            fs::create_dir_all(to.join(rel)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Copies the files git tracks under `repo`'s `paths` into `dest`, keeping their layout.
pub fn tracked(repo: &Path, paths: &[&str], skip: &[&str], dest: &Path) -> Result<usize> {
    let list = output(
        Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["ls-files", "-z", "--"])
            .args(paths),
    )?;
    let mut n = 0;
    for f in list.split('\0').filter(|f| !f.is_empty()) {
        if skip.iter().any(|s| f.starts_with(s)) {
            continue;
        }
        let src = repo.join(f);
        // A submodule or a deleted-but-tracked file has nothing to copy.
        if src.is_file() {
            copy(&src, &dest.join(f))?;
            n += 1;
        }
    }
    Ok(n)
}

/// A checkout's files, tracked and not ignored (so a patch's new files come too), under
/// `sub` (empty: all), into `dest`.
pub fn checkout_files(dir: &Path, sub: &str, dest: &Path) -> Result<usize> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]);
    if !sub.is_empty() {
        cmd.args(["--", sub]);
    }
    let list = output(&mut cmd)?;
    let mut n = 0;
    for f in list.split('\0').filter(|f| !f.is_empty()) {
        let src = dir.join(f);
        if src.is_file() {
            copy(&src, &dest.join(f))?;
            n += 1;
        }
    }
    Ok(n)
}

pub fn walk(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d)
            .map_err(|e| format!("{}: {e}", d.display()))?
            .flatten()
        {
            let p = e.path();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    Ok(out)
}

/// The launcher's version (crates/launcher-gui/Cargo.toml), which names the release.
pub fn launcher_version(repo: &Path) -> Result<String> {
    let manifest = repo.join("crates/launcher-gui/Cargo.toml");
    let toml = fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    toml.lines()
        .find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"'))
        .map(str::to_string)
        .ok_or_else(|| "no version in crates/launcher-gui/Cargo.toml".into())
}

/// The Perihelion checkout under `root` (games/acit), or what's wrong.
pub fn perihelion(root: &Path, setup: &str) -> Result<PathBuf> {
    let p = root.join("tools/perihelion");
    if p.join("ps3recomp/CMakeLists.txt").is_file() {
        Ok(p)
    } else {
        Err(format!(
            "no Perihelion checkout at {} ({setup})",
            p.display()
        ))
    }
}

/// The runtime's documentation, which stays out of a kit.
pub const RUNTIME_DOCS: &str = "ps3recomp/docs/";

/// kit/source: the repository's build inputs and Perihelion's runtime, no game files.
pub fn kit_source(repo: &Path, perihelion: &Path, kit: &Path) -> Result<()> {
    let n = tracked(
        repo,
        &["games/acit"],
        &[
            "games/acit/launcher/",
            "games/acit/assets/",
            "games/acit/.github/",
        ],
        &kit.join("source"),
    )?;
    let m = tracked(
        perihelion,
        &[
            "ps3recomp",
            "crates/compiler",
            "Cargo.toml",
            "Cargo.lock",
            "LICENSE",
        ],
        // No build reads the runtime's documentation, and some of it is other people's.
        &[RUNTIME_DOCS],
        &kit.join("source/games/acit/tools/perihelion"),
    )?;
    println!("kit/source: {n} Aphelion files, {m} Perihelion files");
    Ok(())
}

/// kit/hle/ppu_hle_nids.cpp, the firmware import table (Perihelion's `hle_nids`).
pub fn hle_table(perihelion: &Path, kit: &Path) -> Result<()> {
    let said = perihelion_compiler::tools::hle_nids::run(
        &perihelion.join("ps3recomp"),
        true,
        &[],
        &kit.join("hle/ppu_hle_nids.cpp"),
    )?;
    println!("{said}");
    Ok(())
}

/// The acit-lift tools `aphelion build` runs (crates/launcher/src/build/kit.rs).
pub const KIT_TOOLS: [&str; 7] = [
    "patch-lift",
    "lift-spu-jobs",
    "lift-stamp",
    "prepare-game-host",
    "check-lift-hooks",
    "lift-libsre",
    "android-build",
];

/// Perihelion's own Markdown (`tools/perihelion/ps3recomp/docs/*.md`, such as PPU_RECOMP.md)
/// with no lifted function in it: the one exemption from the `ppu_recomp` name rule.
fn is_runtime_doc(path: &Path) -> bool {
    let p = path.to_string_lossy().replace('\\', "/");
    let Some((_, rest)) = p.rsplit_once("/tools/perihelion/ps3recomp/docs/") else {
        return false;
    };
    if rest.contains('/') || !rest.to_ascii_lowercase().ends_with(".md") {
        return false;
    }
    // A lifted function: `void func_0008A7A0(ppu_context* ...)`.
    let lifted = regex::Regex::new(r"func_[0-9A-Fa-f]{8}\s*\(\s*ppu_context").expect("pattern");
    fs::read(path).is_ok_and(|b| !lifted.is_match(&String::from_utf8_lossy(&b)))
}

/// Takes the packager's user name out of the paths in every file under `rel`: the release's
/// `--remap-path-prefix` misses what `env!` builds in and what C compilers note in their objects.
/// Returns the files it changed, whose signatures no longer hold.
pub fn hide_home(rel: &Path) -> Result<Vec<PathBuf>> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let name = home.as_deref().and_then(Path::file_name);
    match name.and_then(|n| n.to_str()) {
        // Too short to be told from an ordinary folder.
        Some(n) if n.len() > 3 && n != "root" => hide_name(rel, n),
        _ => Ok(Vec::new()),
    }
}

/// The same length in and out, so offsets in programs and archives stay right.
fn hide_name(rel: &Path, name: &str) -> Result<Vec<PathBuf>> {
    let find = regex::bytes::Regex::new(&format!(r"(?-u)([/\\]){}", regex::escape(name)))
        .map_err(|e| e.to_string())?;
    let neutral: String = "builder".chars().cycle().take(name.len()).collect();
    let mut changed = Vec::new();
    for f in walk(rel)? {
        if !f.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let was = fs::read(&f).map_err(|e| format!("{}: {e}", f.display()))?;
        if !find.is_match(&was) {
            continue;
        }
        let now = find.replace_all(&was, format!("${{1}}{neutral}").as_bytes());
        // Written in place: the file keeps its mode.
        fs::write(&f, &now).map_err(|e| format!("{}: {e}", f.display()))?;
        changed.push(f);
    }
    Ok(changed)
}

/// No game in a release: no file named like the game binary, no lifted code.
pub fn refuse_game_files(rel: &Path) -> Result<()> {
    for e in walk(rel)?.into_iter().filter(|p| p.is_file()) {
        let n = e
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let stem = n.strip_suffix(".exe").unwrap_or(&n);
        if stem == "acit"
            || stem == "acit_compat"
            || (n.starts_with("ppu_recomp") && !is_runtime_doc(&e))
            || n == "eboot.elf"
        {
            return Err(format!(
                "{} looks like game code; a release can't carry it",
                e.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod refuse_tests {
    use super::{hide_name, refuse_game_files};
    use std::fs;

    #[test]
    fn a_packagers_name_leaves_every_file_at_its_length() {
        let d = std::env::temp_dir().join(format!("acit-name-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("kit")).unwrap();
        let was = b"\xff\x00a/work/somebody/x\x00C:\\work\\somebody\\y\xfe somebody".to_vec();
        fs::write(d.join("kit/a.exe"), &was).unwrap();
        fs::write(d.join("b.txt"), "/work/nobody/x").unwrap();
        let changed = hide_name(&d, "somebody").unwrap();
        assert_eq!(changed, [d.join("kit/a.exe")]);
        let now = fs::read(d.join("kit/a.exe")).unwrap();
        assert_eq!(
            now,
            b"\xff\x00a/work/builderb/x\x00C:\\work\\builderb\\y\xfe somebody"
        );
        assert_eq!(now.len(), was.len());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn lifted_code_is_refused_and_only_the_runtime_docs_are_not() {
        let d = std::env::temp_dir().join(format!("acit-refuse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let docs = d.join("kit/source/games/acit/tools/perihelion/ps3recomp/docs");
        fs::create_dir_all(&docs).unwrap();
        fs::write(docs.join("PPU_RECOMP.md"), "How the lifter works.").unwrap();
        assert!(refuse_game_files(&d).is_ok());
        // Markdown carrying a lifted function, even in that folder.
        fs::write(
            docs.join("ppu_recomp_dump.md"),
            "void func_0008A7A0(ppu_context* ctx) {}",
        )
        .unwrap();
        assert!(refuse_game_files(&d).is_err());
        fs::remove_file(docs.join("ppu_recomp_dump.md")).unwrap();
        // Markdown named like lifted output anywhere else.
        fs::write(d.join("kit/ppu_recomp_000.md"), "notes").unwrap();
        assert!(refuse_game_files(&d).is_err());
        fs::remove_file(d.join("kit/ppu_recomp_000.md")).unwrap();
        // Lifted output in the kit input.
        for f in ["ppu_recomp_000.c", "ppu_recomp_000.cpp", "ppu_recomp.h"] {
            fs::write(d.join("kit").join(f), "").unwrap();
            assert!(refuse_game_files(&d).is_err(), "{f}");
            fs::remove_file(d.join("kit").join(f)).unwrap();
        }
        fs::write(docs.join("ppu_recomp_000.c"), "").unwrap();
        assert!(refuse_game_files(&d).is_err());
        fs::remove_dir_all(&d).unwrap();
    }
}
