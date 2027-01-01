//! The lift: update 1.20's executable and libsre to C, patched with the game's hooks.
//! What the shell pipeline (now acit-lift's `pipeline`) did before its desktop build, for update 1.20's
//! layout (`out/BCUS98124-1.20`), with the same tools and arguments in the same order, so the
//! generated tree is the same byte for byte.
//!
//! The loader, the function finder, the SPU image extract and the PPU lifter are Perihelion's
//! (`perihelion_compiler::tools`, `perihelion_compiler::ppu`), called in process.

use super::exec;
use super::kit::Kit;
use super::progress::Progress;
use super::{Error, Result};
use aphelion_games::Game;
use perihelion_compiler::ppu::{find_functions, lift as ppu_lift};
use perihelion_compiler::tools;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Inputs<'a> {
    pub kit: &'a Kit,
    pub elf: &'a Path,
    pub libsre: &'a Path,
    pub work: &'a Path,
    pub jobs: Option<usize>,
    pub relift: bool,
    /// Whether guest registers go in locals (acit-lift's `reg_locals`): for arm64 targets
    /// whose code has passed the replay check with them.
    pub reg_locals: bool,
}

/// Where a lift lives: what the compile stage reads.
pub struct Lifted {
    pub profile: String,
    pub elf: PathBuf,
    pub out: PathBuf,
    pub recomp: PathBuf,
    pub spu: PathBuf,
    pub prx: PathBuf,
    pub host: PathBuf,
}

/// Steps of a stage, each weighed by its usual share of the stage's time.
struct Steps {
    done: f64,
    total: f64,
}

impl Steps {
    fn finish(&mut self, weight: f64, progress: &mut Progress) {
        self.done += weight;
        progress.percent(self.done * 100.0 / self.total);
    }
}

fn tool(kit: &Kit, name: &str) -> Command {
    let mut c = Command::new(kit.tool(name));
    c.arg("--root").arg(kit.source());
    c
}

fn output(what: &str, cmd: &mut Command) -> Result<String> {
    let out = cmd
        .output()
        .map_err(|e| Error::msg(format!("couldn't start {what}: {e}")))?;
    if !out.status.success() {
        return Err(Error::msg(format!(
            "{what} failed ({}): {}{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Python's text mode writes "\r\n" on Windows, and the Rust passes after it (patch-lift's
/// markers, the hooks) match "\n": rewrites each file under `dir` holding a "\r\n" to "\n",
/// so a Windows lift is the same tree as everywhere else. Returns how many files changed.
/// Only the lifters' text outputs (sources, headers, lists, JSON), never their binary ones
/// (`*_image.bin`, `bodies`, ELF copies); acit-lift's `TEXT_OUTPUT` holds the same list.
fn lf_endings(dir: &Path) -> Result<usize> {
    const TEXT: &[&str] = &[
        "c", "cc", "cpp", "h", "hpp", "inc", "s", "ld", "def", "txt", "json", "csv", "cmake", "md",
        "map", "list", "log", "toml", "yaml", "yml", "py", "rs",
    ];
    let mut changed = 0;
    for e in fs::read_dir(dir).map_err(|e| Error::io(dir, &e))? {
        let path = e?.path();
        if path.is_dir() {
            changed += lf_endings(&path)?;
            continue;
        }
        if !path
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| TEXT.iter().any(|t| x.eq_ignore_ascii_case(t)))
        {
            continue;
        }
        let bytes = fs::read(&path).map_err(|e| Error::io(&path, &e))?;
        if !bytes.windows(2).any(|w| w == b"\r\n") {
            continue;
        }
        let mut out = Vec::with_capacity(bytes.len());
        for (i, &b) in bytes.iter().enumerate() {
            if !(b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
                out.push(b);
            }
        }
        fs::write(&path, out).map_err(|e| Error::io(&path, &e))?;
        changed += 1;
    }
    Ok(changed)
}

/// Moves every staged file that differs from its published copy into place (the pipeline's
/// publish_lift): unchanged files keep their times, so CMake reuses their objects.
fn publish(staged: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest).map_err(|e| Error::io(dest, &e))?;
    let mut entries: Vec<_> = fs::read_dir(staged)
        .map_err(|e| Error::io(staged, &e))?
        .collect::<std::io::Result<_>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for e in entries {
        let source = e.path();
        let target = dest.join(e.file_name());
        if e.file_type()?.is_dir() {
            publish(&source, &target)?;
        } else if fs::read(&target).ok() != Some(fs::read(&source)?) {
            fs::rename(&source, &target).map_err(|e| Error::io(&target, &e))?;
        }
    }
    Ok(())
}

/// Removes published compiler inputs the new lift no longer has (the pipeline's prune_stale).
/// `published` holds them `depth` folders down (0: directly, 1: one per subfolder), named by
/// `keep_name`.
fn prune(
    published: &Path,
    staged: &Path,
    depth: u8,
    is_input: &dyn Fn(&str) -> bool,
) -> Result<()> {
    let Ok(rd) = fs::read_dir(published) else {
        return Ok(());
    };
    for e in rd.flatten() {
        let path = e.path();
        let name = e.file_name();
        let name = name.to_string_lossy();
        if depth > 0 {
            if path.is_dir() {
                prune(&path, &staged.join(&*name), depth - 1, is_input)?;
            }
        } else if path.is_file() && is_input(&name) && !staged.join(&*name).is_file() {
            fs::remove_file(&path).map_err(|e| Error::io(&path, &e))?;
        }
    }
    Ok(())
}

/// Another game than A Crack in Time, by its own description: the pipeline's lift, whole.
pub fn run_game(
    kit: &Kit,
    game: &Game,
    elf: &Path,
    out: &Path,
    jobs: Option<usize>,
    relift: bool,
    progress: &mut Progress,
) -> Result<Lifted> {
    fs::create_dir_all(out).map_err(|e| Error::io(out, &e))?;
    let mut c = tool(kit, "pipeline");
    c.arg("--game")
        .arg(kit.game(game))
        .arg("--tools")
        .arg(&kit.tools)
        .arg("--out")
        .arg(out)
        .arg(elf);
    for k in ["LIBSRE", "APH_GAME_PROFILE", "CMAKE_BUILD_PARALLEL_LEVEL"] {
        c.env_remove(k);
    }
    match jobs {
        Some(n) => c.env("JOBS", n.to_string()),
        None => c.env_remove("JOBS"),
    };
    if relift {
        c.env("APH_RELIFT", "1");
    }
    exec::logged("pipeline", &mut c, progress)?;
    progress.percent(100.0);
    Ok(Lifted {
        profile: super::profile(game),
        elf: elf.to_path_buf(),
        out: out.to_path_buf(),
        recomp: out.join("recomp"),
        spu: out.join("spu"),
        prx: out.join("prx"),
        host: out.join("host"),
    })
}

#[allow(clippy::too_many_lines, reason = "the pipeline's lift, step by step")]
pub fn run(i: &Inputs, progress: &mut Progress) -> Result<Lifted> {
    let kit = i.kit;
    let elf = i.elf.to_path_buf();
    output(
        "patch-lift --check-profile",
        tool(kit, "patch-lift")
            .arg("--check-profile")
            .arg(&elf)
            .arg("auto"),
    )?;
    let profile = output(
        "patch-lift --identify-profile",
        tool(kit, "patch-lift")
            .arg("--identify-profile")
            .arg(&elf)
            .arg("auto"),
    )?;
    if profile.ends_with("-1.00") {
        return Err(Error::msg(format!(
            "{} is the disc's executable ({profile}); Aphelion builds update 1.20",
            elf.display()
        )));
    }
    let out = i.work.to_path_buf();
    let lifted = Lifted {
        recomp: out.join("recomp"),
        spu: out.join("spu"),
        prx: out.join("prx"),
        host: out.join("host"),
        profile,
        elf: elf.clone(),
        out: out.clone(),
    };
    for d in [&out, &lifted.recomp, &lifted.spu, &lifted.prx, &lifted.host] {
        fs::create_dir_all(d).map_err(|e| Error::io(d, &e))?;
    }
    let jobs: Vec<String> = i
        .jobs
        .map(|n| vec!["--jobs".into(), n.to_string()])
        .unwrap_or_default();
    // The environment the pipeline exported for its tools.
    let set_env = |c: &mut Command, spu: &Path, prx: &Path| {
        c.env("APH_GAME_PROFILE", &lifted.profile)
            .env("APH_OUT", &out)
            .env("APH_SPU_DIR", spu)
            .env("APH_PRX_DIR", prx)
            .env("APH_ELF", &elf)
            .env("APH_ELF_STEM", elf.file_stem().unwrap_or_default());
        if i.jobs.is_none() {
            c.env_remove("JOBS")
                .env_remove("CMAKE_BUILD_PARALLEL_LEVEL");
        }
    };
    exec::logged(
        "prepare-game-host",
        tool(kit, "prepare-game-host")
            .arg(&elf)
            .arg(&lifted.host)
            .arg("--profile")
            .arg(&lifted.profile),
        progress,
    )?;

    let stamp = out.join(".lift-stamp");
    let locals_env = |c: &mut Command| {
        if env::var_os("APH_REG_LOCALS").is_none() {
            c.env("APH_REG_LOCALS", if i.reg_locals { "1" } else { "0" });
        }
    };
    let stamp_args = |c: &mut Command| {
        locals_env(c);
        c.arg("--root")
            .arg(kit.source())
            .arg("--elf")
            .arg(&elf)
            .arg("--libsre")
            .arg(i.libsre)
            .arg("--profile")
            .arg(&lifted.profile)
            .arg(&lifted.recomp)
            .arg(&lifted.spu)
            .arg(&lifted.prx);
    };
    let mut check = Command::new(kit.tool("lift-stamp"));
    check.arg("check").arg(&stamp);
    stamp_args(&mut check);
    if !i.relift
        && env::var_os("APH_RELIFT").is_none_or(|v| v != "1")
        && check.status().is_ok_and(|s| s.success())
    {
        progress.skipped("the lift is unchanged since the last build (--relift lifts anyway)");
        return Ok(lifted);
    }
    let _ = fs::remove_file(&stamp);
    let mut steps = Steps {
        done: 0.0,
        total: 100.0,
    };

    let loaded = tools::ppu_loader::run(&elf, &out).map_err(Error::msg)?;
    progress.log(&format!(
        "loader: {} functions, {} firmware imports, {} KB of data after the code left out",
        loaded.functions,
        loaded.imports,
        loaded.data_after_code / 1024
    ));
    let base = elf
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut funcs = out.join(format!("{base}.functions.json"));
    let listed = fs::read_to_string(&funcs).unwrap_or_default();
    if !listed.contains('{') {
        progress.log("the loader found no OPD functions; falling back to find_functions");
        funcs = out.join(format!("{base}.found_functions.json"));
        let (code, said) = find_functions::main(&find_functions::Args {
            input: elf.to_string_lossy().into_owned(),
            min_size: 8,
            output: Some(funcs.to_string_lossy().into_owned()),
            ..find_functions::Args::default()
        })
        .map_err(|e| Error::msg(format!("find_functions: {e}")))?;
        progress.log(said.trim_end());
        if code != 0 {
            return Err(Error::msg(format!("find_functions failed ({code})")));
        }
    }
    steps.finish(2.0, progress);

    // The pipeline's mktemp -d "$OUT/.lift.XXXXXXXX", removed however the lift ends.
    let stage = out.join(format!(".lift.{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage);
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Remove(stage.clone());
    let (ppu_stage, spu_stage, prx_stage) =
        (stage.join("recomp"), stage.join("spu"), stage.join("prx"));
    for d in [&ppu_stage, &spu_stage, &prx_stage] {
        fs::create_dir_all(d).map_err(|e| Error::io(d, &e))?;
    }

    progress.log("PPU lift");
    let names = out.join("names.json");
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let mut args = ppu_lift::Args {
        input: path(&elf),
        output: path(&ppu_stage),
        functions: Some(path(&funcs)),
        hle_stubs: Some(path(&out.join(format!("{base}.imports.json")))),
        names: names.is_file().then(|| path(&names)),
        chunk_lines: env::var("PS3RECOMP_CHUNK_LINES")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(100_000),
        // Byte for byte what ppu_lifter.py wrote: the 1.20 hook recipes hash it.
        compat: true,
        ..ppu_lift::Args::default()
    };
    if let Some(n) = i.jobs {
        args.jobs = n;
    }
    // PS3RECOMP_STRAIGHT_MIN (4000 unless set) comes from the environment `main` set up.
    ppu_lift::run(&args).map_err(|e| Error::msg(format!("PPU lift: {e}")))?;
    let lf = |dirs: &[&PathBuf], progress: &mut Progress| -> Result<()> {
        if cfg!(windows) {
            let n = dirs.iter().map(|d| lf_endings(d)).sum::<Result<usize>>()?;
            if n > 0 {
                progress.log(&format!("{n} lifted files rewritten with \\n line endings"));
            }
        }
        Ok(())
    };
    steps.finish(30.0, progress);

    let patch = |progress: &mut Progress| {
        let mut c = tool(kit, "patch-lift");
        c.arg(&ppu_stage)
            .arg("--elf")
            .arg(&elf)
            .arg("--profile")
            .arg(&lifted.profile);
        set_env(&mut c, &spu_stage, &prx_stage);
        exec::logged("patch-lift", &mut c, progress)
    };
    patch(progress)?;
    steps.finish(8.0, progress);

    progress.log("SPU images");
    match tools::spu_image::extract(&elf, &out.join("spu_images")) {
        Ok(n) if n > 0 => progress.log(&format!("{n} embedded SPU images")),
        _ => progress.log("no embedded SPU images extracted"),
    }
    let mut libsre = tool(kit, "lift-libsre");
    libsre.arg(i.libsre);
    set_env(&mut libsre, &spu_stage, &prx_stage);
    if let Some(n) = i.jobs {
        libsre.env("JOBS", n.to_string());
    }
    exec::logged("lift-libsre", &mut libsre, progress)?;
    // lift-spu-jobs reads the SPU registry and libsre's lift that its Python tools wrote.
    lf(&[&spu_stage, &prx_stage], progress)?;
    steps.finish(4.0, progress);

    for mode in [Some("--policy"), None, Some("--extra"), Some("--sub")] {
        let mut c = tool(kit, "lift-spu-jobs");
        c.args(&jobs).arg(&elf).args(mode);
        set_env(&mut c, &spu_stage, &prx_stage);
        exec::logged("lift-spu-jobs", &mut c, progress)?;
        steps.finish(2.0, progress);
    }
    lf(&[&ppu_stage, &spu_stage, &prx_stage], progress)?;
    patch(progress)?;
    // Last: the hook recipes match the lifter's own text.
    let mut locals = tool(kit, "patch-lift");
    locals.arg("--locals").arg(&ppu_stage).arg(&lifted.profile);
    locals_env(&mut locals);
    exec::logged("patch-lift --locals", &mut locals, progress)?;
    steps.finish(46.0, progress);

    let ppu_input = |n: &str| {
        n == "ppu_recomp.c"
            || (n.starts_with("ppu_recomp_") && (n.ends_with(".c") || n.ends_with(".cpp")))
    };
    prune(&lifted.recomp, &ppu_stage, 0, &ppu_input)?;
    prune(&lifted.spu, &spu_stage, 1, &|n| n == "spu_recomp.c")?;
    prune(
        &lifted.prx.join("libsre"),
        &prx_stage.join("libsre"),
        0,
        &|n| n.ends_with(".cpp"),
    )?;
    publish(&ppu_stage, &lifted.recomp)?;
    publish(&spu_stage, &lifted.spu)?;
    publish(&prx_stage, &lifted.prx)?;
    let mut write = Command::new(kit.tool("lift-stamp"));
    write.arg("write").arg(&stamp);
    stamp_args(&mut write);
    exec::logged("lift-stamp write", &mut write, progress)?;
    steps.finish(2.0, progress);
    Ok(lifted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_line_endings_become_unix_ones() {
        let base = env::temp_dir().join(format!("aph-build-lf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("sub")).unwrap();
        fs::write(base.join("a.h"), "#ifndef X\r\n#endif\r\nlone\rcr\n").unwrap();
        fs::write(base.join("sub/b.cpp"), "already\nunix\n").unwrap();
        fs::write(base.join("sub/x_image.bin"), b"\x00\r\n").unwrap();
        assert_eq!(lf_endings(&base).unwrap(), 1);
        assert_eq!(fs::read(base.join("sub/x_image.bin")).unwrap(), b"\x00\r\n");
        assert_eq!(
            fs::read_to_string(base.join("a.h")).unwrap(),
            "#ifndef X\n#endif\nlone\rcr\n"
        );
        assert_eq!(lf_endings(&base).unwrap(), 0);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn publishes_changed_files_and_prunes_stale_ones() {
        let base = env::temp_dir().join(format!("aph-build-lift-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (staged, published) = (base.join("staged"), base.join("published"));
        fs::create_dir_all(staged.join("a")).unwrap();
        fs::create_dir_all(published.join("a")).unwrap();
        fs::write(staged.join("ppu_recomp_000.cpp"), "new").unwrap();
        fs::write(staged.join("a/same.c"), "same").unwrap();
        fs::write(published.join("a/same.c"), "same").unwrap();
        fs::write(published.join("ppu_recomp_001.cpp"), "stale").unwrap();
        fs::write(published.join("notes.txt"), "kept").unwrap();
        prune(&published, &staged, 0, &|n| n.starts_with("ppu_recomp_")).unwrap();
        publish(&staged, &published).unwrap();
        assert_eq!(
            fs::read_to_string(published.join("ppu_recomp_000.cpp")).unwrap(),
            "new"
        );
        assert!(!published.join("ppu_recomp_001.cpp").exists());
        assert!(published.join("notes.txt").exists());
        // An unchanged file stays where it was staged (it isn't moved).
        assert!(staged.join("a/same.c").exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
