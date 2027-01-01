//! lift-libsre: lifts Sony's SPURS library (libsre.prx) for LLE, per docs/FIRMWARE_LLE.md.
//! Ported from scripts/lift_libsre.py; its files come out byte for byte as the Python's.
//!
//! `lift-libsre --root GAMES_ACIT [LIBSRE.prx]`, LIBSRE a DECRYPTED libsre.prx from your own
//! firmware (RPCS3: Utilities > Decrypt PS3 Binaries on dev_flash/sys/external/libsre.sprx).
//! Without it only the game's own SPU programs are lifted (step 5).
//!
//! 1. Relocates it at 0x0C000000 (Perihelion's `prx`, lift_prx.py's port): image, function
//!    seeds and export table under `$APH_OUT/libsre`.
//! 2. Finds libsre's own import glue stubs (`lis r12,hi` / `lwz r12,lo(r12)` against an import
//!    slot) so the lifter turns them into `ps3_hle_call(nid)`.
//! 3. The PPU lifter (`perihelion_compiler::ppu::lift`, raw image at the base, TOC, symbol
//!    prefix `libsre_`, the glue stubs as HLE stubs) into `$APH_PRX_DIR/libsre`.
//! 4. Writes `$APH_PRX_DIR/libsre_module.c`: the embedded image and export table that
//!    the engine (crates/engine/src/prx.rs) loads.
//! 5. Lifts libsre's embedded SPU programs with the game's (Perihelion's build-spu-workloads,
//!    in-process, one registry, `$APH_SPU_DIR/spu_workloads.c`).
//!
//! Everything it writes is firmware-derived and stays local (gitignored).
//! APH_OUT, APH_SPU_DIR, APH_PRX_DIR as the pipeline exports them (defaults out/, game/spu,
//! game/prx); JOBS or CMAKE_BUILD_PARALLEL_LEVEL bounds the lifter. Nothing here runs Python.

use perihelion_compiler::ppu::lift as ppu_lift;
use perihelion_compiler::tools::prx::{self, Prx, be16, be32, cstr};
use perihelion_compiler::tools::pyjson::{self, Json, Obj};
use perihelion_compiler::tools::{spu_image, spu_workloads};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Result<T> = std::result::Result<T, String>;

/// Clear of the EBOOT image, stacks, TLS and heaps.
const BASE: u64 = 0x0C00_0000;

/// The import table's entries: (library, NID table, stub table) per library, as the image
/// holds them.
fn import_libs(prx: &Prx, img: &[u8]) -> Result<Vec<(String, usize, u64, u64)>> {
    let (d, mi) = (&prx.data, prx.modinfo_off);
    let (mut o, end) = (rd32(d, mi + 0x2C)? as usize, rd32(d, mi + 0x30)? as usize);
    let mut out = Vec::new();
    while o < end {
        let size = usize::from(*img.get(o).ok_or_else(not_decrypted)?);
        let nfunc = rd16(img, o + 6)? as usize;
        let ptr = rd32(img, o + 16)?;
        let lib = if ptr == 0 {
            "?".into()
        } else {
            cstr(img, image_off(img, ptr, 1)?)
        };
        out.push((lib, nfunc, rd32(img, o + 20)?, rd32(img, o + 24)?));
        o += if size == 0 { 0x2C } else { size };
    }
    Ok(out)
}

/// What a PRX whose tables point outside its image is: almost always one still encrypted.
fn not_decrypted() -> String {
    "this libsre.prx's tables point outside it: it isn't a decrypted libsre.prx (decrypt \
     dev_flash/sys/external/libsre.sprx with RPCS3's Utilities > Decrypt PS3 Binaries)"
        .into()
}

/// The image offset of `len` bytes at address `ea`, if they lie inside the image.
fn image_off(img: &[u8], ea: u64, len: usize) -> Result<usize> {
    let off = usize::try_from(ea.checked_sub(BASE).ok_or_else(not_decrypted)?)
        .map_err(|_| not_decrypted())?;
    if off.checked_add(len).is_some_and(|e| e <= img.len()) {
        Ok(off)
    } else {
        Err(not_decrypted())
    }
}

fn rd16(b: &[u8], o: usize) -> Result<u64> {
    b.get(o..o + 2).ok_or_else(not_decrypted)?;
    Ok(be16(b, o))
}

fn rd32(b: &[u8], o: usize) -> Result<u64> {
    b.get(o..o + 4).ok_or_else(not_decrypted)?;
    Ok(be32(b, o))
}

/// The `i`th 32-bit word of the table at `ea`.
fn table32(img: &[u8], ea: u64, i: usize) -> Result<u64> {
    rd32(img, image_off(img, ea, (i + 1) * 4)? + i * 4)
}

/// `{slot ea: (library, nid)}`: each import cell, and (where not already a cell) what it holds.
fn import_slots(prx: &Prx, img: &[u8]) -> Result<HashMap<u64, (String, u64)>> {
    let mut out = HashMap::new();
    for (lib, nfunc, nids, stubs) in import_libs(prx, img)? {
        for i in 0..nfunc {
            let nid = table32(img, nids, i)?;
            out.insert(stubs + i as u64 * 4, (lib.clone(), nid));
            out.entry(table32(img, stubs, i)?)
                .or_insert((lib.clone(), nid));
        }
    }
    Ok(out)
}

fn stub(lib: &str, nid: u64, at: u64) -> Json {
    Obj::new()
        .with("library", lib.into())
        .with("nid", format!("0x{nid:08x}").into())
        .with("stub", format!("{at:#x}").into())
        .into()
}

fn find_glue_stubs(img: &[u8], slots: &HashMap<u64, (String, u64)>) -> Vec<Json> {
    let mut stubs = Vec::new();
    let mut off = 0;
    while off + 8 < img.len() {
        let (a, b) = (be32(img, off), be32(img, off + 4));
        // lis r12, hi / lwz r12, lo(r12)
        if a & 0xFFFF_0000 == 0x3D80_0000 && b & 0xFFFF_0000 == 0x818C_0000 {
            let lo = (b & 0xFFFF) as i64;
            let lo = if lo & 0x8000 != 0 { lo - 0x10000 } else { lo };
            let ea = ((((a & 0xFFFF) as i64) << 16) + lo) as u64 & 0xFFFF_FFFF;
            if let Some((lib, nid)) = slots.get(&ea) {
                stubs.push(stub(lib, *nid, BASE + off as u64));
            }
        }
        off += 4;
    }
    stubs
}

fn dir_env(key: &str, default: PathBuf) -> PathBuf {
    env::var_os(key).map_or(default, PathBuf::from)
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[allow(clippy::too_many_lines, reason = "lift_libsre.py's steps in order")]
fn lift(root: &Path, prx_path: &Path) -> Result<()> {
    let out_root = dir_env("APH_OUT", root.join("out"));
    let spu_root = dir_env("APH_SPU_DIR", root.join("game/spu"));
    let prx_root = dir_env("APH_PRX_DIR", root.join("game/prx"));
    let out = out_root.join("libsre");
    let dst = prx_root.join("libsre");
    for d in [&out, &dst] {
        fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let (img, toc_ea) = prx::run(prx_path, BASE, &out)?;
    let toc = format!("0x{toc_ea:08X}");
    let stem = prx_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let module =
        Prx::parse(fs::read(prx_path).map_err(|e| format!("{}: {e}", prx_path.display()))?)?;
    let slots = import_slots(&module, &img)?;
    let mut stubs = find_glue_stubs(&img, &slots);
    if stubs.is_empty() {
        // PRX form: each import entry holds its 0x20-byte glue stub's address.
        for (lib, nfunc, nids, table) in import_libs(&module, &img)? {
            for i in 0..nfunc {
                stubs.push(stub(
                    &lib,
                    table32(&img, nids, i)?,
                    table32(&img, table, i)?,
                ));
            }
        }
    }
    let nimp = slots.values().collect::<HashSet<_>>().len();
    println!("glue stubs found: {} (imports: {nimp})", stubs.len());
    let stub_json = out.join("libsre_hle_stubs.json");
    write(&stub_json, pyjson::dumps(&Json::List(stubs)).as_bytes())?;

    let jobs = env::var("JOBS").ok().filter(|j| !j.is_empty()).or_else(|| {
        env::var("CMAKE_BUILD_PARALLEL_LEVEL")
            .ok()
            .filter(|j| !j.is_empty())
    });
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let mut args = ppu_lift::Args {
        input: path(&out.join(format!("{stem}_image.bin"))),
        output: path(&dst),
        raw: true,
        base: BASE,
        toc: Some(toc_ea),
        functions: Some(path(&out.join(format!("{stem}_functions.json")))),
        symbol_prefix: "libsre_".into(),
        hle_stubs: Some(path(&stub_json)),
        // Byte for byte what ppu_lifter.py wrote.
        compat: true,
        ..ppu_lift::Args::default()
    };
    if let Some(n) = jobs.and_then(|j| j.trim().parse().ok()) {
        args.jobs = n;
    }
    ppu_lift::run(&args).map_err(|e| format!("PPU lift: {e}"))?;

    // The embedded image and exports for the runtime's prx_loader.
    let exp_path = out.join(format!("{stem}_exports.json"));
    let (_, _, exports, _) = module.parse_modinfo(&img, BASE);
    let mut c = String::from(
        "/* Generated by scripts/lift_libsre.py -- FIRMWARE-DERIVED, keep local. */\n\
         #include <stdint.h>\n#include \"prx_loader.h\"\n\n",
    );
    let _ = writeln!(c, "const uint32_t libsre_base = 0x{BASE:08X}u;");
    let _ = writeln!(c, "const uint32_t libsre_toc  = {toc}u;");
    let _ = writeln!(c, "const uint32_t libsre_image_size = {}u;", img.len());
    c.push_str("const uint8_t libsre_image[] = {\n");
    for row in img.chunks(16) {
        c.push_str("  ");
        let bytes: Vec<String> = row.iter().map(|x| format!("0x{x:02X}")).collect();
        c.push_str(&bytes.join(","));
        c.push_str(",\n");
    }
    c.push_str("};\n\nconst prx_export libsre_exports[] = {\n");
    let mut count = 0;
    for (lib, entries) in &exports {
        // A NID listed twice keeps its first place and its last address, as the JSON's dict did.
        let mut unique: Vec<(&str, &str)> = Vec::new();
        for (nid, opd) in entries {
            match unique.iter_mut().find(|(n, _)| n == nid) {
                Some(slot) => slot.1 = opd,
                None => unique.push((nid, opd)),
            }
        }
        for (nid, opd) in unique {
            let hex = |s: &str| {
                u64::from_str_radix(&s[2..], 16).map_err(|e| format!("{exp_path:?}: {e}"))
            };
            let _ = writeln!(
                c,
                "  {{0x{:08X}u, 0x{:08X}u}},  /* {lib} */",
                hex(nid)?,
                hex(opd)? - BASE
            );
            count += 1;
        }
    }
    let _ = write!(c, "}};\nconst uint32_t libsre_export_count = {count}u;\n");
    // The engine (crates/engine/src/prx.rs) loads the module it is handed before main;
    // a build without this file runs HLE cellSpurs.
    c.push_str(
        "\n/* The lifted functions (libsre/, extern \"C\"). */\n\
         extern const prx_func_entry libsre_function_table[];\n\
         extern const uint64_t libsre_function_table_count;\n\
         void aph_prx_offer(const prx_module* m);\n\
         static prx_module libsre_module;\n\
         __attribute__((constructor)) static void libsre_offer(void)\n\
         {\n\
         \x20   libsre_module.name = \"libsre\";\n\
         \x20   libsre_module.base = libsre_base;\n\
         \x20   libsre_module.image = libsre_image;\n\
         \x20   libsre_module.image_size = libsre_image_size;\n\
         \x20   libsre_module.funcs = libsre_function_table;\n\
         \x20   libsre_module.func_count = libsre_function_table_count;\n\
         \x20   libsre_module.exports = libsre_exports;\n\
         \x20   libsre_module.export_count = libsre_export_count;\n\
         \x20   aph_prx_offer(&libsre_module);\n\
         }\n",
    );
    write(&prx_root.join("libsre_module.c"), c.as_bytes())?;
    println!(
        "exports: {count}; image {} bytes; base 0x{BASE:08X} toc {toc}",
        img.len()
    );

    // libsre's own SPU programs (the SPURS kernel, the taskset policy module), lifted with the
    // game's in one registry: build_spu_workloads numbers images from 1 on each run.
    let spu_imgs = out.join("spu_images");
    let found = spu_image::extract(prx_path, &spu_imgs).unwrap_or(0);
    if found > 0 || !listed(&spu_imgs).is_empty() {
        lift_spu_images(&out_root, &spu_root, &listed(&spu_imgs))?;
    }
    Ok(())
}

/// The files in a folder, sorted.
fn listed(d: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(d)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// The game's SPU ELFs (`$APH_OUT/spu_images`) and libsre's, lifted into one registry.
fn lift_spu_images(out_root: &Path, spu_root: &Path, libsre: &[PathBuf]) -> Result<()> {
    let all = out_root.join("spu_images_all");
    let _ = fs::remove_dir_all(&all);
    fs::create_dir_all(&all).map_err(|e| format!("{}: {e}", all.display()))?;
    for f in listed(&out_root.join("spu_images")) {
        fs::copy(&f, all.join(f.file_name().unwrap_or_default()))
            .map_err(|e| format!("{}: {e}", f.display()))?;
    }
    for f in libsre {
        let name = f
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if name.ends_with(".elf") {
            fs::copy(f, all.join(format!("sre_{name}")))
                .map_err(|e| format!("{}: {e}", f.display()))?;
        }
    }
    let argv: Vec<String> = [
        "--images".to_string(),
        all.to_string_lossy().into_owned(),
        "--lifted".into(),
        spu_root.to_string_lossy().into_owned(),
        "--out".into(),
        spu_root
            .join("spu_workloads.c")
            .to_string_lossy()
            .into_owned(),
        "--register-fn".into(),
        "acit_spu_register_all".into(),
        "--constructor".into(),
        "--title".into(),
        "acit".into(),
    ]
    .into();
    if spu_workloads::main(&argv) != 0 {
        return Err("build-spu-workloads failed".into());
    }
    println!(
        "game + libsre SPU images lifted -> {} (one registry)",
        spu_root.display()
    );
    Ok(())
}

/// No libsre.prx: the game's own SPU ELFs, if it has any.
fn game_only(root: &Path) -> Result<()> {
    let out_root = dir_env("APH_OUT", root.join("out"));
    if listed(&out_root.join("spu_images")).is_empty() {
        return Ok(());
    }
    lift_spu_images(
        &out_root,
        &dir_env("APH_SPU_DIR", root.join("game/spu")),
        &[],
    )
}

fn main() -> ExitCode {
    // libsre has no straight-line functions: the engine runs the game's (PS3RECOMP_STRAIGHT_MIN,
    // which the pipeline and `aphelion build` set for the game's lift and this inherits).
    // SAFETY: first thing in main, before any thread.
    unsafe { env::remove_var("PS3RECOMP_STRAIGHT_MIN") };
    let args: Vec<String> = env::args().skip(1).collect();
    let usage = || {
        eprintln!("usage: lift-libsre --root GAMES_ACIT [path/to/libsre.prx]");
        ExitCode::from(2)
    };
    let lifted = match args.as_slice() {
        [flag, root, prx] if flag == "--root" => lift(Path::new(root), Path::new(prx)),
        [flag, root] if flag == "--root" => game_only(Path::new(root)),
        _ => return usage(),
    };
    match lifted {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("lift-libsre: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BASE, image_off, table32};

    #[test]
    fn addresses_outside_the_image_are_errors_not_panics() {
        let img = [0u8; 16];
        assert!(image_off(&img, BASE - 4, 4).is_err());
        assert!(image_off(&img, BASE + 14, 4).is_err());
        assert!(table32(&img, BASE, 4).is_err());
        assert_eq!(image_off(&img, BASE + 12, 4), Ok(12));
        assert_eq!(table32(&img, BASE, 3), Ok(0));
    }
}
