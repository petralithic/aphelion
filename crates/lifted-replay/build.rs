//! Compiles the lifted SPU job sources a game build made, with a stub runtime
//! (src/stub.rs), so the benchmark can run them outside the game.
//!
//! The sources are generated from the game's executable, so they are never in the
//! repository: `APH_LIFTED_SPU` names the build's `spu` folder (default: this checkout's
//! `games/acit/out/BCUS98124-1.20/spu`; the physics tests need the one `lift-spu-jobs --replay`
//! makes) and `APH_PS3RECOMP` the runtime checkout whose headers
//! they need (default `games/acit/tools/perihelion/ps3recomp`). A job whose source isn't there is left
//! out, and the benchmark skips it. The narrow job's callback overlays come too, with their
//! bytes from the build's `spu_jobs` folder, so the stub can tell which one is loaded.
//! `APH_LIFTED_SPU_NEXUS` is the `spu` folder of an Into the Nexus build (default:
//! `games/nexus/out/BCUS99245-1.00/spu`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The recorded functions (aphelion_engine::replay::Job, in order): the lifted image and the
/// function the recorder wraps.
const JOBS: [(&str, u32); 28] = [
    ("job_B89800", 0x168),
    ("job_B63680", 0x168),
    ("job_B9B580", 0x4B80),
    ("job_B9B580", 0x6E0),
    ("job_B9B580", 0x1D08),
    ("job_B9B580", 0x1128),
    ("job_B8A980", 0xF830),
    ("job_B5A280", 0x818),
    ("job_B5FC80", 0x14A0),
    ("job_AFA200", 0x900),
    ("job_AFA200", 0x120),
    ("job_AFA200", 0x3D0),
    ("job_BA8800", 0x760),
    ("job_BA7C00", 0x818),
    ("job_B61B00", 0x15A8),
    ("job_B68E80", 0xD9C0),
    ("job_B39700", 0xB288),
    ("job_B87D00", 0x1380),
    ("job_B5E400", 0xE50),
    ("job_BB3980", 0x3078),
    ("job_B55980", 0x3778),
    ("job_BAEB80", 0x1DC8),
    ("job_BA9700", 0x1E8),
    ("job_B25480", 0x5610),
    ("job_B18180", 0x4B58),
    ("job_B04E80", 0x11E78),
    // The sound programs, which their job manager calls (jobs::sound).
    ("spu_0001_at_00BECF80", 0x4080),
    ("spu_0002_at_00BFB680", 0x4080),
];

/// Into the Nexus's functions with a Rust version, after [`JOBS`] in the stub's table: only the tests
/// run them (src/vertex.rs).
const NEXUS_JOBS: [(&str, u32); 2] = [("job_C7CA00", 0x120), ("job_C7CA00", 0x3C0)];

/// Code the recorded functions load into local store and call: the narrow job's (B8A980)
/// callback overlays and the particle job's modules, by lifted name (its EBOOT address and the LS base it loads at). The stub
/// finds which one is loaded by comparing local store with its bytes (`spu_jobs/<name>.bin`
/// beside the `spu` folder).
const OVERLAYS: [&str; 102] = [
    // The sound programs' job manager, whose services they call. It is always loaded.
    MANAGER,
    "sub_DB9580_10D00",
    "sub_DB9B00_11280",
    "sub_DBA980_10D00",
    "sub_DBBB80_11F00",
    "sub_DBDB00_10D00",
    "sub_DBDE80_11080",
    "sub_DBF400_10D00",
    "sub_DBFC80_11580",
    "sub_DC1880_10D00",
    "sub_DC2800_11C80",
    // The particle job's update modules (jobs::particles::update).
    "sub_BB7500_25000",
    "sub_BB7C80_25000",
    "sub_BB8180_25000",
    "sub_BB8C80_25000",
    "sub_BB9880_25000",
    "sub_BBA200_25000",
    "sub_BBB000_25000",
    "sub_BBBF80_25000",
    "sub_BBC980_26C00",
    "sub_BBDA80_26C00",
    "sub_BBEC80_26C00",
    "sub_BC0180_26C00",
    "sub_BC1700_26C00",
    "sub_BC3100_26C00",
    "sub_BC4580_29C00",
    "sub_BC7B80_28A00",
    "sub_BC9480_28A00",
    "sub_BCA600_28A00",
    // The particle job's placement modules (jobs::particles::place).
    "sub_BCD680_29C00",
    "sub_BCDC00_29C00",
    "sub_BCE180_29C00",
    "sub_BCE780_29C00",
    "sub_BCED80_29C00",
    "sub_BCF400_29C00",
    "sub_BCF980_29C00",
    "sub_BCFF00_29C00",
    "sub_BD0480_29C00",
    "sub_BD0A00_29C00",
    "sub_BC5480_26200",
    "sub_BC5B00_26200",
    "sub_BC6180_26200",
    "sub_BC6780_28A00",
    "sub_BC6D80_28A00",
    "sub_BC7300_28A00",
    "sub_BC8180_29C00",
    "sub_BC8700_29C00",
    "sub_BC8C80_28A00",
    "sub_BCB480_28A00",
    "sub_BCBD80_28A00",
    "sub_BCCA80_29C00",
    "sub_BD1080_29C00",
    "sub_BD1300_29C00",
    "sub_BD1600_29C00",
    "sub_BD1900_29C00",
    "sub_BD1C00_29C00",
    "sub_BD2200_29C00",
    "sub_BD2480_29C00",
    "sub_BD2700_29C00",
    "sub_BD2980_29C00",
    "sub_BD2C80_29C00",
    "sub_BD3200_29C00",
    "sub_BD3580_29C00",
    "sub_BD3900_29C00",
    "sub_BD3D00_29C00",
    "sub_BD4080_29C00",
    "sub_BD4400_29C00",
    "sub_BD4880_29C00",
    "sub_BD4D00_29C00",
    "sub_BD5100_29C00",
    "sub_BD5500_29C00",
    "sub_BD5880_29C00",
    "sub_BD5C00_29C00",
    "sub_BD5F80_29C00",
    "sub_BD6300_29C00",
    "sub_BD6680_29C00",
    "sub_BD6A80_29C00",
    "sub_BD6F00_29C00",
    "sub_BD7380_29C00",
    "sub_BD7780_29C00",
    "sub_BD7B00_29C00",
    "sub_BD7F80_29C00",
    "sub_BD8400_29C00",
    "sub_BD8980_29C00",
    "sub_BD8E80_29C00",
    "sub_BD9480_29C00",
    "sub_BD9800_29C00",
    "sub_BD9B00_29C00",
    "sub_BD9E00_29C00",
    "sub_BDA400_29C00",
    "sub_BDA600_29C00",
    "sub_BDA800_29C00",
    "sub_BDAA00_29C00",
    "sub_BDAC00_29C00",
    "sub_BDAF00_29C00",
    "sub_BDB180_29C00",
    "sub_BDB400_29C00",
    "sub_BDB700_29C00",
    "sub_BDB980_29C00",
    "sub_BDBC00_29C00",
    "sub_BDBE80_29C00",
    "sub_BDC180_29C00",
];

const MANAGER: &str = "pm_wwsjob";

/// The physics job's solvers and shape tests, which it loads wherever it has room: lifted to run at any base.
const RELOCATABLE: [&str; 45] = [
    "sub_B28D00_1CD20",
    "sub_B33480_28D50",
    "sub_B36A80_28D50",
    "sub_DC5700_2A410",
    "sub_DC6080_2A410",
    "sub_DC6A00_2AE90",
    "sub_DC8C00_2AE90",
    "sub_DCAE00_29490",
    "sub_DCB200_29490",
    "sub_DCB600_29990",
    "sub_DCC000_29990",
    "sub_DCCA00_29010",
    "sub_DCCD80_29010",
    "sub_DCD180_29010",
    "sub_DCD380_29010",
    "sub_DCD580_2A740",
    "sub_DCDD80_2A740",
    "sub_DCE580_2B040",
    "sub_DCF280_2B040",
    "sub_DCFF80_2BE40",
    "sub_DD1480_2D340",
    "sub_DD2A80_29010",
    "sub_DD2B00_29010",
    "sub_DD2C00_29010",
    "sub_DD2D80_29010",
    "sub_DD2F00_29010",
    "sub_DC1880_10D00",
    "sub_DC2800_11C80",
    // The physics job's joints and contacts (jobs::physics::kinds).
    "sub_B30A80_2C890",
    "sub_B2F380_2C890",
    "sub_B2E900_2C890",
    "sub_B2DC80_2C890",
    "sub_B2D400_2C890",
    "sub_B2C880_2C890",
    "sub_B31780_2C890",
    "sub_B2FA80_2C890",
    "sub_B30980_2C890",
    "sub_B32480_2C890",
    "sub_B31180_2C890",
    // The effects job's programs (jobs::effects).
    "sub_DD3100_05660",
    "sub_BF2200_10680",
    "sub_BEB600_10680",
    "sub_BE3880_10680",
    "sub_BE7280_10680",
    // The physics groups' search of the level (jobs::groups::search).
    "sub_AF7200_0ACB0",
];

fn env_path(var: &str, default: PathBuf) -> PathBuf {
    println!("cargo:rerun-if-env-changed={var}");
    std::env::var_os(var).map(PathBuf::from).unwrap_or(default)
}

/// The `aph_` names a lifted source uses (the kernel calls and the recorder's wrapper). They
/// are renamed to `lh_`-prefixed stubs so the lifted code runs alone, whatever the engine
/// linked beside it defines.
fn aph_names(src: &str, into: &mut BTreeSet<String>) {
    let b = src.as_bytes();
    let mut i = 0;
    while let Some(k) = src[i..].find("aph_") {
        let s = i + k;
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        let mut e = s;
        while e < b.len() && word(b[e]) {
            e += 1;
        }
        let mut st = s;
        while st > 0 && word(b[st - 1]) {
            st -= 1;
        }
        let name = &src[st..e];
        if name.starts_with("aph_") || name == "g_aph_record" {
            into.insert(name.to_string());
        }
        i = e;
    }
}

/// The Rust loop kernels the lifted code calls (games/acit/rust/acit-lift, `NATIVE_LOOPS`):
/// these run the engine's kernels, so the replay checks them against the recordings.
const FORWARDED: [&str; 19] = [
    "aph_tie_list",
    "aph_tie_filter",
    "aph_tie_cull",
    "aph_tie_box",
    "aph_narrow_xform",
    "aph_narrow_gather",
    "aph_narrow_mesh",
    "aph_narrow_mesh_check",
    "aph_narrow_closest",
    "aph_narrow_capsule",
    "aph_narrow_tri",
    "aph_narrow_tris",
    "aph_narrow_rays",
    "aph_narrow_sphere",
    "aph_narrow_box",
    "aph_narrow_obb",
    "aph_narrow_path",
    "aph_vtx_xform",
    "aph_vtx_cull",
];

/// Whether src/stub.rs answers `name`; a comment can hold words that are no symbol (`aph_native`).
/// A call to an `aph_` function it doesn't answer keeps its name, and fails the link.
fn answered(name: &str) -> bool {
    FORWARDED.contains(&name) || OFF.contains(&name) || declined(name)
}

/// A whole-function kernel's entry, or its check.
fn declined(name: &str) -> bool {
    !FORWARDED.contains(&name) && (name.ends_with("_batch") || name.ends_with("_check"))
}

/// The recorder's wrapper and the broad phase's hand-over, which do nothing here.
const OFF: [&str; 6] = [
    "g_aph_record",
    "aph_record_begin",
    "aph_record_end",
    "aph_bp_defer",
    "aph_bp_items",
    "aph_bp_flush",
];

/// The runtime names lifted code uses, which src/stub.rs defines as `lh_...`: under their own
/// names they would meet the real runtime's in the link. A `bisl` goes to the resolver itself.
const RUNTIME: [&str; 18] = [
    "g_spu_chhist_wr",
    "g_spu_ls_in_context",
    "g_spu_depth_guard_limit",
    "g_spu_direct",
    "g_spu_stack_reset_count",
    "g_spu_stack_reset_hint",
    "spu_depth_guard",
    "spu_drain_call_full",
    "spu_halt",
    "spu_img_restore",
    "spu_indirect_branch",
    "spu_indirect_branch_mt",
    "spu_rchcnt",
    "spu_rdch",
    "spu_register_function",
    "spu_stop",
    "spu_wrch",
    "spu_call_indirect",
];

fn main() {
    println!("cargo:rustc-check-cfg=cfg(lifted, lifted_x86)");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let spu = env_path(
        "APH_LIFTED_SPU",
        root.join("games/acit/out/BCUS98124-1.20/spu"),
    );
    // The tests read the modules' bytes there. Only a folder that was asked for: the game's own
    // lift lacks some.
    if std::env::var_os("APH_LIFTED_SPU").is_some() {
        println!("cargo:rustc-env=APH_LIFTED_AT={}", spu.display());
    }
    let nexus = env_path(
        "APH_LIFTED_SPU_NEXUS",
        root.join("games/nexus/out/BCUS99245-1.00/spu"),
    );
    if nexus.is_dir() {
        println!("cargo:rustc-env=APH_LIFTED_NEXUS_AT={}", nexus.display());
    }
    let rt = env_path(
        "APH_PS3RECOMP",
        root.join("games/acit/tools/perihelion/ps3recomp"),
    );
    let inc = rt.join("runtime/spu");
    // The lifted code is compiled with these headers: another runtime needs it compiled again.
    for h in [
        "runtime/spu",
        "runtime/platform/win32_compat.h",
        "include/ps3emu/endian.h",
        "include/ps3emu/log_first.h",
        "include/ps3emu/ps3types.h",
    ] {
        println!("cargo:rerun-if-changed={}", rt.join(h).display());
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let apple_arm = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64");

    let all: Vec<(&Path, &str, u32)> = (JOBS.iter().map(|&(j, at)| (spu.as_path(), j, at)))
        .chain(NEXUS_JOBS.iter().map(|&(j, at)| (nexus.as_path(), j, at)))
        .collect();
    let found: Vec<Option<PathBuf>> = all
        .iter()
        .map(|(spu, j, _)| {
            let p = spu.join(j).join("spu_recomp.c");
            println!("cargo:rerun-if-changed={}", p.display());
            p.exists().then_some(p)
        })
        .collect();
    if !inc.join("spu_context.h").exists() || found.iter().all(Option::is_none) {
        println!(
            "cargo:warning=no lifted SPU sources at {} (or no runtime at {}): the lifted replay is off",
            spu.display(),
            rt.display()
        );
        return;
    }

    // The overlays whose source and bytes are both there: (name, base, source, bytes).
    let jobs_dir = spu.parent().map(|p| p.join("spu_jobs")).unwrap_or_default();
    let overlays: Vec<(&str, u32, PathBuf, PathBuf)> = OVERLAYS
        .iter()
        .chain(&RELOCATABLE)
        .filter_map(|&n| {
            let base = match n {
                MANAGER => 0xA00,
                _ => u32::from_str_radix(n.rsplit('_').next()?, 16).ok()?,
            };
            let (src, bin) = (
                spu.join(n).join("spu_recomp.c"),
                jobs_dir.join(format!("{n}.bin")),
            );
            println!("cargo:rerun-if-changed={}", src.display());
            println!("cargo:rerun-if-changed={}", bin.display());
            (src.exists() && bin.exists()).then_some((n, base, src, bin))
        })
        .collect();

    let mut words = BTreeSet::new();
    for p in found.iter().flatten().chain(overlays.iter().map(|o| &o.2)) {
        aph_names(&std::fs::read_to_string(p).unwrap(), &mut words);
    }
    words.retain(|n| answered(n));
    let kernels = |end: &str| -> String {
        let of = words.iter().filter(|n| declined(n) && n.ends_with(end));
        of.map(|n| format!(" lh_{n}")).collect()
    };
    let text = format!(
        "declined!(batch:{}; check:{};);\n",
        kernels("_batch"),
        kernels("_check")
    );
    std::fs::write(out.join("declined.rs"), text).unwrap();
    // The recorded functions and the overlays, for src/stub.rs.
    let mut externs = String::new();
    let mut jobs = String::new();
    let mut registers = BTreeSet::new();
    for ((_, job, entry), p) in all.iter().zip(&found) {
        if p.is_some() {
            externs += &format!("    fn {job}_spu_func_{entry:08X}(c: *mut SpuCtx);\n");
            registers.insert(format!("{job}_spu_recomp_register"));
            jobs += &format!(
                "    Some(Entry {{ fun: {job}_spu_func_{entry:08X}, register: {job}_spu_recomp_register, at: 0x{entry:X} }}),\n"
            );
        } else {
            jobs += "    None,\n";
        }
    }
    let mut table = String::new();
    for (n, base, _, bin) in &overlays {
        registers.insert(format!("{n}_spu_recomp_register"));
        table += &format!(
            "    Overlay {{ base: 0x{base:X}, moves: {}, bytes: include_bytes!({:?}), register: {n}_spu_recomp_register }},\n",
            RELOCATABLE.contains(n),
            bin.display().to_string()
        );
    }
    let registers: String = registers
        .iter()
        .map(|r| format!("    fn {r}();\n"))
        .collect();
    let rust = format!(
        "unsafe extern \"C-unwind\" {{\n{externs}}}\nunsafe extern \"C\" {{\n{registers}}}\n\
         /// A recorded function each, `None` without its lifted source.\n\
         static JOBS: [Option<Entry>; {}] = [\n{jobs}];\n\
         /// The overlays the recorded code loads and calls.\n\
         static OVERLAYS: [Overlay; {}] = [\n{table}];\n",
        all.len(),
        overlays.len()
    );
    std::fs::write(out.join("lifted.rs"), rust).unwrap();

    // As the game compiles them on Apple arm64 (games/acit/game/CMakeLists.txt).
    let mut b = cc::Build::new();
    b.include(&inc)
        .opt_level(3)
        .flag("-fno-strict-aliasing")
        .flag("-w")
        // A stop unwinds through the lifted code (src/stub.rs).
        .flag("-funwind-tables")
        // The transfer a lifted function queues is a variable of src/stub.rs, and Rust can
        // define no thread-local that C would find.
        .define("__thread", "")
        .define("SPU_LS_DIAG", "0");
    for n in RUNTIME {
        let to = match n {
            "spu_call_indirect" | "spu_indirect_branch_mt" => "spu_indirect_branch",
            _ => n,
        };
        b.define(n, format!("lh_{to}").as_str());
    }
    if apple_arm {
        b.define("SPU_LS_IN_CONTEXT", "1");
    }
    // On x86-64 as the game's AVX2 build has them (Windows and Linux only take the fast float path,
    // so a Mac's build says it is Linux: these sources include nothing that asks).
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") {
        for f in ["-mavx2", "-mfma", "-mbmi2", "-ffp-contract=off"] {
            b.flag(f);
        }
        b.define("__linux__", "1");
        b.define("g_spu_float_flag", "lh_g_spu_float_flag");
        println!("cargo:rustc-cfg=lifted_x86");
    }
    for n in &words {
        b.define(n, format!("lh_{n}").as_str());
    }
    // Code that moves works out where a call returns to after it (src/stub.rs); the last one counts.
    let mut moves = b.clone();
    moves.define("spu_call_indirect", "lh_spu_call_indirect");
    // One image can have several recorded functions: compile each source once.
    for p in found.iter().flatten().collect::<BTreeSet<_>>() {
        b.file(p);
    }
    for (n, _, src, _) in &overlays {
        if RELOCATABLE.contains(n) {
            moves.file(src);
        } else {
            b.file(src);
        }
    }
    b.compile("lifted_spu");
    moves.compile("lifted_spu_moves");
    println!("cargo:rustc-cfg=lifted");
    let have: Vec<String> = JOBS
        .iter()
        .zip(&found)
        .filter(|(_, p)| p.is_some())
        .map(|((j, _), _)| j.to_string())
        .collect();
    println!("cargo:rustc-env=APH_LIFTED_JOBS={}", have.join(","));
}
