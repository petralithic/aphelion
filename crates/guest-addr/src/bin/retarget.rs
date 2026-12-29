//! `retarget <TITLE_ID> [--root games/acit] [--build [--jobs N]] [--preview DIR]`: a build tree
//! for another disc of the game; with `--build`, its Windows build too (was
//! `scripts/build_version.sh`).
//!
//! The sources name the USA disc's addresses. Rust code that runs in the game reads another
//! disc's through `guest_addr::Map` at run time; the lifter's own tools (patch-lift,
//! lift-spu-jobs, name-pass, find-submodules) and the build's address lists (game/*.txt) do not
//! yet, so this writes a copy of what the build uses into `build/<TITLE_ID>/` with the guest
//! addresses in those files moved, and the build runs there (tools/ is shared). Each file leaves
//! the list once it converts through guest-addr itself.
//!
//! With the USA executable in input/EBOOT.ELF as well, every converted code address is
//! checked against both executables (`guest_addr::check`); a mismatch stops here, before
//! anything is built. Without it the conversion is not checked, and says so.
//!
//! The copy's patch-lift stops the build if a hook did not land (versions/required-hooks.txt):
//! most of its patches skip in silence when their target is not found.
//!
//! Replaces scripts/retarget.py (contributed by Norby99 as public PR #26).

use guest_addr::{Converted, Elf, Map, check};
use regex::{Captures, Regex};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Files that hold guest addresses (relative to games/acit); missing ones are skipped (ported
/// to Rust that reads guest-addr).
const ADDRESS_FILES: &[&str] = &[
    "game/hot_ppu.txt",
    "game/hot_spu_modules.cmake",
    "rust/acit-lift/src/bin/patch-lift.rs",
    "rust/acit-lift/src/bin/name-pass.rs",
    "rust/acit-lift/src/bin/find-submodules.rs",
    "rust/acit-lift/src/bin/lift-spu-jobs/main.rs",
    "rust/acit-lift/src/bin/lift-spu-jobs/kernels.rs",
    "rust/acit-lift/src/bin/lift-spu-jobs/policy.rs",
    "scripts/spu_submodules.txt",
];
/// What the build needs from the repository; generated folders are left out.
const COPY_DIRS: &[&str] = &["game", "scripts", "windows", "versions", "rust"];
/// The two copied files that differ for the disc besides [`ADDRESS_FILES`].
const PROFILES: &str = "versions/profiles.json";
const CMAKE: &str = "windows/CMakeLists.txt";
const SKIP_DIRS: &[&str] = &["src", "spu", "prx", "__pycache__", "target"]; // rust/ keeps its src

/// Every hook patch-lift puts into the USA lift (add a new hook's name here), written to the
/// copy's versions/required-hooks.txt: on another disc a wrong address must stop the build.
const REQUIRED_HOOKS: &[&str] = &[
    "acit_armor_look",
    "acit_bink_opened",
    "acit_bonus_grant",
    "acit_bonus_owned",
    "acit_caster_box",
    "acit_equip_skin",
    "aph_follow_dist",
    "acit_follow_dist_unscale",
    "acit_photo_lens",
    "acit_photo_view",
    "aph_follow_fov",
    "acit_follow_fov_unscale",
    "acit_force_abort",
    "acit_front_end_cards",
    "acit_gcm_put_moved",
    "acit_jb_pop",
    "acit_jb_push",
    "acit_level_change",
    "acit_longjmp",
    "acit_lua_exec_hook",
    "acit_lua_throw_hook",
    "acit_luac_trace",
    "acit_movie_update_hook",
    "acit_skillpoint_blocked",
    "acit_skin_armor_rows",
    "acit_skin_armor_selected",
    "acit_snd_play_hook",
    "acit_snd_start_end",
    "acit_snd_stop_hook",
    "acit_stream_pause_hook",
    "aph_wait_begin",
    "aph_wait_end",
    "acit_camera_peek",
    "acit_camera_turn",
    "acit_publish_menu_keyboard",
    "acit_igpm_push",
    "acit: get re-read",
    "acit: on the disc",
];

type Result<T> = std::result::Result<T, String>;

/// Rewrites one file's guest addresses, as scripts/retarget.py did.
struct Rewriter<'a> {
    map: &'a Map,
    seen: Converted,
    named: Regex,
    named_str: Regex,
    job: Regex,
    spu_at: Regex,
    long: Regex,
    short: Regex,
    submodule: Regex,
    listed: Regex,
}

impl<'a> Rewriter<'a> {
    fn new(map: &'a Map) -> Self {
        let re = |s: &str| Regex::new(s).unwrap();
        Self {
            map,
            seen: Converted::default(),
            named: re(r"\b(func_|loc_)([0-9A-Fa-f]{8})\b()"),
            named_str: re(r"(\\nloc_)([0-9A-Fa-f]{8})\b()"),
            job: re(r"\b(job_|sub_)([0-9A-F]{6})(_|\b)"),
            spu_at: re(r"\b(spu_\d{4}_at_00)([0-9A-F]{6})\b()"),
            long: re(r"\b(0x00)([0-9A-Fa-f]{6})(u?)\b"),
            // A 5- or 6-digit literal not inside an identifier: the lead char is kept.
            short: re(r"(^|[^0-9A-Za-z_])(0x)([0-9A-F]{5,6})(u?)\b"),
            submodule: re(r"(?m)^()([0-9A-F]{6})( )"),
            listed: re(r"(?m)^()([0-9A-F]{8})( )"),
        }
    }

    /// The token with its digits converted (same width, upper case), or as it was.
    fn token(&mut self, pre: &str, digits: &str, post: &str, whole: &str) -> String {
        let Ok(a) = u32::from_str_radix(digits, 16) else {
            return whole.into();
        };
        self.seen.convert(self.map, a).map_or_else(
            || whole.into(),
            |n| format!("{pre}{n:0w$X}{post}", w = digits.len()),
        )
    }

    /// Like [`Self::token`], but sizes and masks (below 64 KB, or ending 000/FFF) stay.
    fn literal(&mut self, pre: &str, digits: &str, post: &str, whole: &str) -> String {
        let a = u32::from_str_radix(digits, 16).unwrap_or(0);
        if a < 0x10000 || matches!(a & 0xFFF, 0 | 0xFFF) {
            return whole.into();
        }
        self.token(pre, digits, post, whole)
    }

    fn sub(
        &mut self,
        re: &Regex,
        t: &str,
        mut f: impl FnMut(&mut Self, &Captures) -> String,
    ) -> String {
        let re = re.clone();
        re.replace_all(t, |c: &Captures| f(self, c)).into_owned()
    }

    fn text(&mut self, name: &str, t: &str) -> String {
        let g = |c: &Captures, i: usize| c.get(i).map_or("", |m| m.as_str()).to_owned();
        if name == "scripts/spu_submodules.txt" {
            let re = self.submodule.clone();
            return self.sub(&re, t, |s, c| {
                s.token(&g(c, 1), &g(c, 2), &g(c, 3), &g(c, 0))
            });
        }
        if name == "game/hot_ppu.txt" {
            let re = self.listed.clone();
            return self.sub(&re, t, |s, c| {
                s.token(&g(c, 1), &g(c, 2), &g(c, 3), &g(c, 0))
            });
        }
        let mut n = t.to_owned();
        for re in [
            self.named.clone(),
            self.named_str.clone(),
            self.job.clone(),
            self.spu_at.clone(),
        ] {
            n = self.sub(&re, &n, |s, c| {
                s.token(&g(c, 1), &g(c, 2), &g(c, 3), &g(c, 0))
            });
        }
        let long = self.long.clone();
        n = self.sub(&long, &n, |s, c| {
            s.literal(&g(c, 1), &g(c, 2), &g(c, 3), &g(c, 0))
        });
        let short = self.short.clone();
        let lead = |c: &Captures| g(c, 1);
        let spu_rule = name.starts_with("rust/acit-lift/src/bin/lift-spu-jobs/")
            || name == "rust/acit-lift/src/bin/find-submodules.rs";
        if name == "rust/acit-lift/src/bin/name-pass.rs"
            || spu_rule
            || matches!(name, "rust/acit-lift/src/bin/patch-lift.rs")
        {
            let six_only = !name.ends_with("name-pass.rs") && !spu_rule;
            let low = self.map.rules.ranges[0].0;
            n = self.sub(&short, &n, |s, c| {
                let digits = g(c, 3);
                let a = u32::from_str_radix(&digits, 16).unwrap_or(0);
                if (six_only && digits.len() != 6) || (spu_rule && a < low) {
                    return g(c, 0);
                }
                let pre = format!("{}{}", lead(c), g(c, 2));
                s.literal(&pre, &digits, &g(c, 4), &g(c, 0))
            });
        }
        n
    }
}

fn sha256(path: &Path) -> Result<String> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            use std::fmt::Write;
            let _ = write!(s, "{b:02x}");
            s
        }))
}

fn read_json(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// The disc 1.00 profiles by title id.
fn disc_sha(root: &Path, title: &str) -> Result<String> {
    let prof = read_json(&root.join("versions/profiles.json"))?;
    prof["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["title_id"] == title && p["app_version"] == "1.00")
        .and_then(|p| p["elf_sha256"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("versions/profiles.json has no {title} disc 1.00"))
}

/// Every converted code address against both executables; `None` without the USA one.
fn verify(root: &Path, map: &Map, seen: &Converted, target: &Path) -> Result<Option<usize>> {
    if sha256(target)? != disc_sha(root, map.rules.title)? {
        return Err(format!(
            "input/{t}/EBOOT.ELF is not the {t} disc 1.00 executable (SHA-256 differs).",
            t = map.rules.title
        ));
    }
    let usa = root.join("input/EBOOT.ELF");
    if !usa.is_file() || sha256(&usa)? != disc_sha(root, "BCUS98124")? {
        return Ok(None);
    }
    let (ub, tb) = (
        fs::read(&usa).map_err(|e| e.to_string())?,
        fs::read(target).map_err(|e| e.to_string())?,
    );
    let pairs = seen.pairs.iter().map(|(&a, &b)| (a, b));
    check(map, &Elf::parse(&ub)?, &Elf::parse(&tb)?, pairs).map(Some)
}

/// Unchanged files keep their date, so a rebuild stays incremental.
fn write_if_changed(path: &Path, text: &[u8]) -> Result<()> {
    if fs::read(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

fn copy_if_changed(src: &Path, dst: &Path) -> Result<()> {
    let data = fs::read(src).map_err(|e| format!("{}: {e}", src.display()))?;
    write_if_changed(dst, &data)
}

/// Copies `dir` into `work`, except the files [`retarget`] writes itself (`own`): the original
/// in place of the converted copy would give it a new date on every run, and rebuild everything.
fn copy_tree(root: &Path, work: &Path, top: &str, dir: &Path, own: &[&str]) -> Result<()> {
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = path.strip_prefix(root).unwrap_or(&path);
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            let skip = (SKIP_DIRS.contains(&name.as_str()) && !(top == "rust" && name == "src"))
                || name.starts_with("build");
            if !skip {
                copy_tree(root, work, top, &path, own)?;
            }
        } else if e.file_type().is_ok_and(|t| t.is_file())
            && !own.iter().any(|o| Path::new(o) == rel)
        {
            copy_if_changed(&path, &work.join(rel))?;
        }
    }
    Ok(())
}

fn link_folder(link: &Path, target: &Path) -> Result<()> {
    if link.symlink_metadata().is_ok() {
        return Ok(());
    }
    #[cfg(unix)]
    let r = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let r = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(std::io::Error::other)
        .and_then(|s| {
            if s.success() {
                Ok(())
            } else {
                Err(std::io::Error::other("mklink failed"))
            }
        });
    r.map_err(|e| format!("{}: {e}", link.display()))
}

fn retarget(root: &Path, title: &str, preview: Option<&Path>) -> Result<()> {
    let map = Map::for_title(title).ok_or_else(|| {
        let known: Vec<&str> = guest_addr::DISCS.iter().map(|r| r.title).collect();
        format!(
            "usage: retarget <{}> [--root DIR] [--preview DIR]",
            known.join("|")
        )
    })?;
    let mut rw = Rewriter::new(map);
    let mut out = Vec::new();
    for name in ADDRESS_FILES {
        let Ok(text) = fs::read_to_string(root.join(name)) else {
            continue;
        };
        out.push((*name, rw.text(name, &text)));
    }
    // --preview: only the converted files, into DIR, with no inputs needed.
    if let Some(dir) = preview {
        for (name, text) in &out {
            write_if_changed(&dir.join(name), text.as_bytes())?;
        }
        println!("{} files converted into {}", out.len(), dir.display());
        return Ok(());
    }
    let work = root.join("build").join(title);
    let input = root.join("input").join(title);
    for name in ["EBOOT.ELF", "libsre.prx"] {
        if !input.join(name).is_file() {
            return Err(format!("No {name} in input/{title}/"));
        }
    }
    let checked = verify(root, map, &rw.seen, &input.join("EBOOT.ELF"))?;

    let mut own: Vec<&str> = out.iter().map(|(name, _)| *name).collect();
    own.extend([PROFILES, CMAKE]);
    for top in COPY_DIRS {
        let dir = root.join(top);
        if dir.is_dir() {
            copy_tree(root, &work, top, &dir, &own)?;
        }
    }
    for (name, text) in &out {
        write_if_changed(&work.join(name), text.as_bytes())?;
    }
    let mut hooks = String::from(
        "# Written by retarget (crates/guest-addr): patch-lift stops unless the lift has each of these.\n",
    );
    for h in REQUIRED_HOOKS {
        hooks.push_str(h);
        hooks.push('\n');
    }
    write_if_changed(&work.join("versions/required-hooks.txt"), hooks.as_bytes())?;

    // The copy builds this disc and only this disc (the pipeline checks the profile).
    let mut prof = read_json(&root.join(PROFILES))?;
    for p in prof["profiles"].as_array_mut().into_iter().flatten() {
        let mine = p["title_id"] == title && p["app_version"] == "1.00";
        p["buildable"] = mine.into();
        p["status"] = if mine {
            "Converted copy (retarget)"
        } else {
            "Not this copy: build it from the repository root"
        }
        .into();
    }
    let mut text = serde_json::to_string_pretty(&prof).map_err(|e| e.to_string())?;
    text.push('\n');
    write_if_changed(&work.join(PROFILES), text.as_bytes())?;

    // The runtime picks the few addresses it holds with this define.
    let cmake = root.join(CMAKE);
    let text = fs::read_to_string(&cmake).map_err(|e| format!("{}: {e}", cmake.display()))?;
    let line = "project(acit_windows C CXX)";
    if !text.contains(line) {
        return Err(format!("{}: no `{line}`", cmake.display()));
    }
    let text = text.replacen(
        line,
        &format!("{line}\nadd_compile_definitions(APH_{title})"),
        1,
    );
    write_if_changed(&work.join(CMAKE), text.as_bytes())?;

    for name in ["EBOOT.ELF", "libsre.prx"] {
        copy_if_changed(&input.join(name), &work.join("input").join(name))?;
    }
    link_folder(&work.join("tools"), &root.join("tools"))?;

    match checked {
        None => {
            for a in &rw.seen.guessed {
                println!("warning: 0x{a:X} is not in the map, moved with its neighbour");
            }
            println!(
                "warning: the conversion is NOT checked (no USA input/EBOOT.ELF to compare with)"
            );
        }
        Some(n) => println!(
            "checked: {n} converted code addresses land on the same code ({} of them not in the map)",
            rw.seen.guessed.len()
        ),
    }
    println!("build/{title} ready, {} addresses in the map", map.len());
    Ok(())
}

/// Runs a command; an error names it.
fn run(c: &mut std::process::Command) -> Result<()> {
    let s = c.status().map_err(|e| format!("{c:?}: {e}"))?;
    if s.success() {
        Ok(())
    } else {
        Err(format!("{c:?} failed ({s})"))
    }
}

/// `--build`: lifts and builds the copy on Windows, as `scripts/build_version.sh` did: the
/// pipeline (lift only) in build/<TITLE>/, then ACIT_<TITLE>.exe and, unless `NO_COMPAT` is set,
/// the older-processor ACIT_<TITLE>_compat.exe there. Needs acit-lift's setup done.
fn build(root: &Path, title: &str, jobs: &str) -> Result<()> {
    use std::process::Command;
    let work = root.join("build").join(title);
    let tools = root.join("tools");
    let path = std::env::join_paths(std::iter::once(tools.join("venv/Scripts")).chain(
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
    ))
    .map_err(|e| e.to_string())?;
    run(Command::new("cargo")
        .current_dir(&work)
        .env("PATH", &path)
        .env("SKIP_DESKTOP", "1")
        .args([
            "run",
            "-q",
            "--release",
            "--manifest-path",
            "rust/acit-lift/Cargo.toml",
        ])
        .args(["--bin", "pipeline", "--", "--root"])
        .arg(&work))?;
    // The lift's hooks are checked against versions/<TITLE>-1.00-hook-symbols.txt.
    let configure = |dir: &str, extra: &[&str]| {
        run(Command::new("cmake")
            .current_dir(&work)
            .env("PATH", &path)
            .args([
                "-S",
                "windows",
                "-B",
                dir,
                "-G",
                "Ninja",
                "-DCMAKE_BUILD_TYPE=Release",
            ])
            .arg(format!(
                "-DCMAKE_TOOLCHAIN_FILE={}",
                work.join("windows/toolchain/zig-windows.cmake").display()
            ))
            .arg(format!(
                "-DSDL2_DIR={}",
                tools.join("sdl2-win/cmake").display()
            ))
            .arg(format!("-DAPH_GAME_PROFILE={title}-1.00"))
            .arg(format!(
                "-DAPH_ELF={}",
                root.join("input").join(title).join("EBOOT.ELF").display()
            ))
            .args(extra))
    };
    let compile = |dir: &str| {
        run(Command::new("cmake")
            .current_dir(&work)
            .env("PATH", &path)
            .args(["--build", dir, &format!("-j{jobs}")]))
    };
    let copy = |from: &str, to: &str| {
        fs::copy(work.join(from), work.join(to))
            .map(drop)
            .map_err(|e| format!("{from}: {e}"))
    };
    configure("game/build-win", &[])?;
    compile("game/build-win")?;
    copy("game/build-win/game/ACIT.exe", &format!("ACIT_{title}.exe"))?;
    for dll in ["SDL2.dll", "SDL3.dll"] {
        copy(&format!("game/build-win/game/{dll}"), dll)?; // next to the exes
    }
    println!("Done: build/{title}/ACIT_{title}.exe");
    if std::env::var_os("NO_COMPAT").is_none() {
        configure("game/build-win-compat", &["-DAPH_CPU_COMPAT=ON"])?;
        compile("game/build-win-compat")?;
        copy(
            "game/build-win-compat/game/ACIT_compat.exe",
            &format!("ACIT_{title}_compat.exe"),
        )?;
        println!("Done: build/{title}/ACIT_{title}_compat.exe");
    }
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut builds = false;
    let mut title = None;
    let mut preview = None;
    let mut jobs = String::from("6");
    let mut root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../games/acit"));
    while let Some(a) = args.next() {
        match a.as_str() {
            "--root" => root = args.next().map(PathBuf::from).unwrap_or(root),
            "--preview" => preview = args.next().map(PathBuf::from),
            "--build" => builds = true,
            "--jobs" => jobs = args.next().unwrap_or(jobs),
            _ => title = Some(a),
        }
    }
    let title = title.unwrap_or_default();
    let done = retarget(&root, &title, preview.as_deref()).and_then(|()| {
        if builds && preview.is_none() {
            build(&root, &title, &jobs)
        } else {
            Ok(())
        }
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("retarget: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_copy_leaves_the_converted_files_alone() {
        let d = std::env::temp_dir().join(format!("retarget-copy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (root, work) = (d.join("root"), d.join("work"));
        fs::create_dir_all(root.join("game")).unwrap();
        fs::write(root.join("game/stubs.cpp"), "usa").unwrap();
        fs::write(root.join("game/other.cpp"), "same").unwrap();
        fs::create_dir_all(work.join("game")).unwrap();
        fs::write(work.join("game/stubs.cpp"), "eu").unwrap();
        copy_tree(
            &root,
            &work,
            "game",
            &root.join("game"),
            &["game/stubs.cpp"],
        )
        .unwrap();
        let read = |n: &str| fs::read_to_string(work.join(n)).unwrap();
        assert_eq!(
            (read("game/stubs.cpp"), read("game/other.cpp")),
            ("eu".into(), "same".into())
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn rewrites_as_the_script_did() {
        let map = Map::for_title("BCES00511").unwrap();
        let mut rw = Rewriter::new(map);
        // Data literal in patch-lift: 8-digit and 6-digit forms move; sizes and masks stay.
        let t = rw.text(
            "rust/acit-lift/src/bin/patch-lift.rs",
            "a 0x00EF7C90 b 0xEF7C90u c 0x388 d 0x00EF0000 e x0xEF7C90 f 0x1FFFF",
        );
        assert_eq!(
            t,
            "a 0x00EF7D90 b 0xEF7D90u c 0x388 d 0x00EF0000 e x0xEF7C90 f 0x1FFFF"
        );
        // SPU names and the job literal rule: only at or above the SPU range moves.
        let t = rw.text(
            "rust/acit-lift/src/bin/lift-spu-jobs/main.rs",
            "job_B63680 sub_DBF400_10D00 0xAD9780 0x3F580",
        );
        assert_eq!(t, "job_B63E80 sub_DBF500_10D00 0xAD9F80 0x3F580");
        // The build's address lists: the first column only.
        let t = rw.text("game/hot_ppu.txt", "# 0050A83C stays\n0050A83C 1\n");
        let moved = map.convert(0x0050_A83C).unwrap();
        assert_ne!(moved, 0x0050_A83C);
        assert_eq!(t, format!("# 0050A83C stays\n{moved:08X} 1\n"));
        // The European disc's list of hookable functions is the USA one moved.
        let listed = |t: &str| -> Vec<u32> {
            t.lines()
                .filter_map(|l| u32::from_str_radix(l.split_once(' ')?.0, 16).ok())
                .collect()
        };
        let usa = listed(include_str!(
            "../../../../games/acit/versions/BCUS98124-1.00-mod-hookable.txt"
        ));
        assert!(!usa.is_empty());
        assert_eq!(
            usa.iter().map(|&a| map.convert(a)).collect::<Vec<_>>(),
            listed(include_str!(
                "../../../../games/acit/versions/BCES00511-1.00-mod-hookable.txt"
            ))
            .into_iter()
            .map(Some)
            .collect::<Vec<_>>()
        );
        // The submodule table's first column only.
        let t = rw.text("scripts/spu_submodules.txt", "DBF400 10D00 abc\n");
        assert_eq!(t, "DBF500 10D00 abc\n");
    }
}
