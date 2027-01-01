//! Compiles the lifted PPU functions the recorded calls can reach, from a game build's lift,
//! into a library the replay bench calls (src/lib.rs, docs/replay-benchmarks.md).
//!
//! The lifted sources are generated from the game's executable, so they are never in the
//! repository. Inputs, all optional:
//!
//! - `APH_PPU_RECOMP`: the lift (`out/<profile>/recomp`). Default: this checkout's
//!   `games/acit/out/BCUS98124-1.20/recomp`.
//! - `APH_PPU_REPLAY_DIR`: the recorded calls (one folder per function, what `APH_PPU_RECORD`
//!   writes). Default: `games/acit/out/BCUS98124-1.20/ppu-replay`.
//! - `APH_PS3RECOMP`: the runtime checkout whose headers the lift needs. Default
//!   `games/acit/tools/perihelion/ps3recomp`.
//! - `APH_PPU_HEADER`: a `ppu_recomp.h` to use instead of the lift's (a change to the lifter's
//!   header template, measured without lifting again).
//! - `APH_PPU_CFLAGS`: more compiler flags, after the game's (`-fprofile-instr-use=FILE` for a
//!   PGO build, `-O2`, `-mcpu=...`), separated by spaces. The `-Wl,` ones go to the link too.
//! - `APH_PPU_LTO`: `thin` (default, as the game links on macOS) or `off`.
//! - `APH_PPU_CXX`: another clang for the lifted code, such as the Android NDK's (with
//!   `APH_PPU_LTO=off`, since Apple's linker can't read its bitcode).
//!
//! `cargo build --target x86_64-apple-darwin` compiles it as the PC build does (AVX2, FMA, BMI2)
//! and runs under Rosetta: a check of what the code computes there, not of its speed.
//! Rosetta (macOS 27.2) gets one AVX pattern wrong: VCVTSD2SS of a register, a new value
//! loaded in that register, VCVTSD2SS again gives the first result again. 00552CEC's calls
//! differ there for that alone (-352 comes out as 480); they match with
//! `APH_PPU_CFLAGS=-mno-avx2 -mno-avx -mno-fma -msse4.2`.
//!
//! What gets compiled: every recorded function, every indirect-call target a recorded call
//! took, and every lifted function those name (src/lift.rs), each file's functions after
//! that file's own preamble, with the game's flags for lifted code on Apple arm64
//! (games/acit/game/CMakeLists.txt). A stub runtime (stub/rt.rs) stands in for the console
//! runtime: guest memory is one arena, and anything else the code asks of the runtime (a
//! system call, a firmware import, a game hook, the clock) ends the call as unsupported.
//! Without a lift or recordings nothing is compiled and the bench says so.

#[path = "src/lift.rs"]
mod lift;

/// The layout of the recorded calls, as the engine writes them.
#[path = "../engine/src/ppu_record/format.rs"]
#[allow(dead_code)]
mod format;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn env_path(var: &str, default: PathBuf) -> PathBuf {
    println!("cargo:rerun-if-env-changed={var}");
    std::env::var_os(var).map(PathBuf::from).unwrap_or(default)
}

/// The runtime's include folders, relative to ps3recomp/.
const RUNTIME_INCLUDES: [&str; 7] = [
    "include",
    "runtime/ppu",
    "runtime/spu",
    "runtime/memory",
    "runtime/syscalls",
    "runtime/prx",
    "runtime/platform",
];

/// The PGO profiles `-fprofile-instr-use=FILE` / `-fprofile-use=FILE` in the flags name: a
/// new profile at the same path rebuilds the bench.
fn profile_files(cflags: &[String]) -> Vec<&str> {
    cflags
        .iter()
        .filter_map(|f| {
            f.strip_prefix("-fprofile-instr-use=")
                .or_else(|| f.strip_prefix("-fprofile-use="))
        })
        .collect()
}

fn off(why: String) {
    println!("cargo:warning={why}: the PPU replay bench is off");
}

/// The recorded functions and the indirect-call targets their calls took, from the
/// records' headers.
fn recorded(dir: &Path) -> BTreeMap<u32, BTreeSet<u32>> {
    use crate::format::{HEADER, Header};
    let mut funcs: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return funcs;
    };
    for e in rd.flatten() {
        let Some(func) = e
            .file_name()
            .to_str()
            .and_then(|n| u32::from_str_radix(n, 16).ok())
        else {
            continue;
        };
        println!("cargo:rerun-if-changed={}", e.path().display());
        let Ok(files) = std::fs::read_dir(e.path()) else {
            continue;
        };
        for f in files.flatten() {
            let p = f.path();
            if p.extension().is_none_or(|x| x != "ppurec") {
                continue;
            }
            let Ok(mut file) = std::fs::File::open(&p) else {
                continue;
            };
            use std::io::Read;
            let mut head = [0u8; HEADER];
            if file.read_exact(&mut head).is_err() {
                continue;
            }
            let Some(h) = Header::parse(&head) else {
                continue;
            };
            let icalls = funcs.entry(func).or_default();
            let skip = 2 * h.ctx_size as usize;
            let mut rest = vec![0u8; skip + 4 * h.n_icall as usize];
            if file.read_exact(&mut rest).is_ok() {
                for w in rest[skip..].as_chunks::<4>().0 {
                    icalls.insert(u32::from_le_bytes(*w));
                }
            }
        }
    }
    funcs
}

fn run(cmd: &mut Command, what: &str) -> std::process::Output {
    cmd.output().unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(lifted)");
    println!("cargo:rerun-if-changed=stub/rt.rs");
    println!("cargo:rerun-if-changed=src/lift.rs");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out120 = root.join("games/acit/out/BCUS98124-1.20");
    let recomp = env_path("APH_PPU_RECOMP", out120.join("recomp"));
    let records = env_path("APH_PPU_REPLAY_DIR", out120.join("ppu-replay"));
    let rt = env_path(
        "APH_PS3RECOMP",
        root.join("games/acit/tools/perihelion/ps3recomp"),
    );
    let header = env_path("APH_PPU_HEADER", recomp.join("ppu_recomp.h"));
    println!("cargo:rerun-if-env-changed=APH_PPU_CFLAGS");
    println!("cargo:rerun-if-env-changed=APH_PPU_LTO");
    println!("cargo:rerun-if-changed={}", records.display());
    println!(
        "cargo:rustc-env=APH_PPU_REPLAY_DIR_BUILT={}",
        records.display()
    );
    let cflags: Vec<String> = std::env::var("APH_PPU_CFLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(String::from)
        .collect();
    let lto = std::env::var("APH_PPU_LTO").unwrap_or_else(|_| "thin".into()) != "off";
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return off("not a macOS build".into());
    }
    let x86 = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64");
    let arch = if x86 { "x86_64" } else { "arm64" };
    println!("cargo:rerun-if-env-changed=APH_PPU_CXX");
    let cxx = std::env::var("APH_PPU_CXX").unwrap_or_else(|_| "clang++".into());
    // Before any early return, so a lift or runtime that appears after the first build turns
    // the bench on (a missing path reruns this script each build, which then returns at once).
    // Folders count recursively: a runtime header (a pin bump) or a lift file rebuilds it.
    println!("cargo:rerun-if-changed={}", recomp.display());
    println!("cargo:rerun-if-changed={}", header.display());
    for d in RUNTIME_INCLUDES {
        println!("cargo:rerun-if-changed={}", rt.join(d).display());
    }
    for p in profile_files(&cflags) {
        println!("cargo:rerun-if-changed={p}");
    }
    if !header.exists() || !rt.join("runtime/ppu").exists() {
        return off(format!(
            "no lift at {} (or no runtime at {})",
            recomp.display(),
            rt.display()
        ));
    }
    let funcs = recorded(&records);
    let icalls: BTreeSet<u32> = funcs.values().flatten().copied().collect();
    if funcs.is_empty() {
        return off(format!("no recorded calls in {}", records.display()));
    }
    let l = lift::Lift::index(&recomp).unwrap_or_else(|e| panic!("{}: {e}", recomp.display()));
    // The functions are copied out of every lift file: an edited lift rebuilds the bench
    // (`recomp`, printed above, covers them).
    let set = l.closure(funcs.keys().chain(&icalls).copied());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let src_dir = out.join("src");
    let _ = std::fs::remove_dir_all(&src_dir);
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::copy(&header, src_dir.join("ppu_recomp.h")).unwrap();

    // One translation unit per lift file: its preamble, then its functions in the closure.
    let mut tus = Vec::new();
    for (fi, fs) in l.by_file(&set) {
        let text = std::fs::read(&l.files[fi]).unwrap();
        let mut tu = text[..l.preamble[fi]].to_vec();
        for (_, s, e) in fs {
            tu.extend_from_slice(&text[s..e]);
            tu.push(b'\n');
        }
        let p = src_dir.join(format!("tu_{fi:03}.cpp"));
        std::fs::write(&p, tu).unwrap();
        tus.push(p);
    }
    // The table the stub's indirect calls and the bench look functions up in.
    let mut table = String::from(
        "#include <stddef.h>\n#include \"ppu_recomp.h\"\ntypedef struct { uint32_t addr; void (*fn)(void*); } lh_func;\nextern \"C\" const lh_func lh_funcs[] = {\n",
    );
    for a in &set {
        writeln!(
            table,
            "    {{ 0x{a:08X}u, (void (*)(void*))func_{a:08X} }},"
        )
        .unwrap();
    }
    table += "};\nextern \"C\" const size_t lh_nfuncs = sizeof lh_funcs / sizeof lh_funcs[0];\n";
    table += "extern \"C\" size_t lh_ctx_size(void) { return sizeof(ppu_context); }\n";
    // The fields stub/rt.rs reads, where it has them.
    for (field, at) in [("ctr", 1040), ("tramp", 1080)] {
        writeln!(
            table,
            "static_assert(offsetof(ppu_context, {field}) == {at}, \"stub/rt.rs's Context\");"
        )
        .unwrap();
    }
    let tp = src_dir.join("lh_table.cpp");
    std::fs::write(&tp, table).unwrap();
    tus.push(tp);

    // The game's flags for lifted code on Apple arm64 (out/<profile>/build flags.make), and
    // on a PC.
    let mut flags: Vec<String> = [
        "-O3",
        "-DNDEBUG",
        "-std=gnu++20",
        "-arch",
        arch,
        "-mmacosx-version-min=14.0",
        "-fno-strict-aliasing",
        "-w",
        "-ffp-contract=off",
        "-DPS3RECOMP_RSX_VULKAN",
        "-DPPU_RECOMP_INLINE_VM",
        "-DPPU_INL_NO_HOLE",
        "-DPPU_SO_ALWAYS_ZERO",
        "-mllvm",
        "-capture-tracking-max-uses-to-explore=2000",
        "-mllvm",
        "-dse-memoryssa-scanlimit=2000",
        "-mllvm",
        "-dse-memoryssa-walklimit=2000",
        "-mllvm",
        "-inline-threshold=500",
    ]
    .map(String::from)
    .to_vec();
    let platform: &[&str] = if x86 {
        &["-mavx2", "-mfma", "-mbmi2"]
    } else {
        &["-DPPU_FAST_FP"]
    };
    flags.extend(platform.iter().map(|f| (*f).to_string()));
    if lto {
        flags.push("-flto=thin".into());
    }
    for d in RUNTIME_INCLUDES {
        flags.push(format!("-I{}", rt.join(d).display()));
    }
    flags.push(format!("-I{}", src_dir.display()));
    flags.push(format!("-I{}", recomp.display()));
    // The build's own generated headers.
    let lift_out = recomp.parent().unwrap_or(&recomp);
    for d in [lift_out.join("host"), lift_out.join("build")] {
        println!("cargo:rerun-if-changed={}", d.display());
        flags.push(format!("-I{}", d.display()));
    }
    flags.extend(cflags.iter().cloned());

    let obj_dir = out.join("obj");
    let _ = std::fs::remove_dir_all(&obj_dir);
    std::fs::create_dir_all(&obj_dir).unwrap();
    let jobs = std::thread::available_parallelism().map_or(4, |n| n.get().min(6));
    let objs: Vec<PathBuf> = tus
        .iter()
        .map(|t| obj_dir.join(t.file_name().unwrap()).with_extension("o"))
        .collect();
    let work: Vec<(PathBuf, PathBuf)> = tus.iter().cloned().zip(objs.iter().cloned()).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..jobs {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((src, obj)) = work.get(i) else { break };
                    let o = run(
                        Command::new(&cxx)
                            .args(&flags)
                            .arg("-c")
                            .arg(src)
                            .arg("-o")
                            .arg(obj),
                        &cxx,
                    );
                    assert!(
                        o.status.success(),
                        "{}: {}",
                        src.display(),
                        String::from_utf8_lossy(&o.stderr)
                    );
                }
            });
        }
    });
    // The stub runtime, in Rust: machine code, not LTO's, so its symbols stay what the lifted
    // code links against.
    let stub_obj = obj_dir.join("rt.o");
    let o = run(
        Command::new(std::env::var_os("RUSTC").unwrap())
            .env("MACOSX_DEPLOYMENT_TARGET", "14.0")
            .args(["--edition", "2024", "--target"])
            .arg(std::env::var_os("TARGET").unwrap())
            .args([
                "--crate-type",
                "rlib",
                "--emit",
                "obj",
                "--crate-name",
                "lh_rt",
            ])
            .args(["-Copt-level=3", "-Cpanic=abort", "-Ccodegen-units=1"])
            .args(["-Dwarnings", "stub/rt.rs", "-o"])
            .arg(&stub_obj),
        "rustc",
    );
    assert!(
        o.status.success(),
        "stub: {}",
        String::from_utf8_lossy(&o.stderr)
    );

    // Link once to learn what the lifted code needs that nothing defines; each of those
    // becomes a stub that ends the call as unsupported. Then link for real.
    let dylib = out.join("liblifted_ppu.dylib");
    let link = |extra: &[PathBuf]| {
        let mut c = Command::new("clang++");
        c.args([
            "-dynamiclib",
            "-arch",
            arch,
            "-mmacosx-version-min=14.0",
            "-O3",
        ]);
        if lto {
            c.arg("-flto=thin")
                .arg(format!(
                    "-Wl,-cache_path_lto,{}",
                    out.join("lto-cache").display()
                ))
                .arg("-Wl,-mllvm,-capture-tracking-max-uses-to-explore=2000")
                .arg("-Wl,-mllvm,-dse-memoryssa-scanlimit=2000")
                .arg("-Wl,-mllvm,-dse-memoryssa-walklimit=2000")
                .arg("-Wl,-mllvm,-inline-threshold=500");
        }
        c.args(
            cflags
                .iter()
                .filter(|f| f.starts_with("-fprofile") || f.starts_with("-Wl,")),
        );
        c.arg("-install_name")
            .arg("@rpath/liblifted_ppu.dylib")
            .arg("-o")
            .arg(&dylib)
            .args(&objs)
            .arg(&stub_obj)
            .args(extra);
        run(&mut c, "link")
    };
    let first = link(&[]);
    let mut extra = Vec::new();
    if !first.status.success() {
        let err = String::from_utf8_lossy(&first.stderr);
        let undef: BTreeSet<String> = err
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                let rest = l.strip_prefix('"')?;
                let (name, tail) = rest.split_once('"')?;
                tail.starts_with(", referenced from")
                    .then(|| name.to_string())
            })
            .collect();
        assert!(!undef.is_empty(), "link: {err}");
        let mut c = String::from("extern \"C\" void lh_unsupported(const char* why);\n");
        for (i, n) in undef.iter().enumerate() {
            if n.trim_start_matches('_').starts_with("aph_ppu_") {
                // A native PPU function's entry (crates/engine ppu_native): declined, so the
                // lifted code is what runs here (the tool runs the Rust versions itself).
                writeln!(
                    c,
                    "extern \"C\" int lh_stub_{i}(void*, unsigned, void*) __asm__(\"{n}\");\nextern \"C\" int lh_stub_{i}(void*, unsigned, void*) {{ return 0; }}"
                )
                .unwrap();
                continue;
            }
            writeln!(
                c,
                "extern \"C\" void lh_stub_{i}(void) __asm__(\"{n}\");\nextern \"C\" void lh_stub_{i}(void) {{ lh_unsupported(\"{n}\"); }}"
            )
            .unwrap();
        }
        let sp = src_dir.join("lh_undef.cpp");
        std::fs::write(&sp, c).unwrap();
        let so = obj_dir.join("lh_undef.o");
        let o = run(
            Command::new("clang++")
                .args(["-O2", "-arch", arch, "-mmacosx-version-min=14.0", "-c"])
                .arg(&sp)
                .arg("-o")
                .arg(&so),
            "clang++",
        );
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        extra.push(so);
        let second = link(&extra);
        assert!(
            second.status.success(),
            "link: {}",
            String::from_utf8_lossy(&second.stderr)
        );
        println!(
            "cargo:warning=PPU replay: {} runtime symbols stubbed as unsupported: {}",
            undef.len(),
            undef.iter().cloned().collect::<Vec<_>>().join(" ")
        );
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib=lifted_ppu");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", out.display());
    println!("cargo:rustc-cfg=lifted");
    // A recorded function another recorded function can reach: its time is inside the
    // other's, so the weighted total leaves it out.
    let nested: Vec<String> = funcs
        .keys()
        .filter(|&&f| {
            funcs.iter().any(|(&g, gi)| {
                g != f
                    && l.closure(std::iter::once(g).chain(gi.iter().copied()))
                        .contains(&f)
            })
        })
        .map(|f| format!("0x{f:08X}"))
        .collect();
    std::fs::write(
        out.join("nested.rs"),
        format!("pub const NESTED: &[u32] = &[{}];\n", nested.join(", ")),
    )
    .unwrap();
    let bytes: usize = set.iter().map(|a| l.funcs[a].end - l.funcs[a].start).sum();
    println!(
        "cargo:warning=PPU replay: {} recorded functions, {} indirect targets, {} lifted functions compiled ({} KB of source), LTO {}, extra flags [{}]",
        funcs.len(),
        icalls.len(),
        set.len(),
        bytes >> 10,
        if lto { "thin" } else { "off" },
        cflags.join(" ")
    );
}
