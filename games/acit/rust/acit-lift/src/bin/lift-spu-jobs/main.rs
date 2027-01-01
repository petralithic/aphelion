//! Lift raw SPU job binaries embedded in the EBOOT as content-matched overlays. It replaced
//! scripts/lift_spu_jobs.py and writes the same files (checked on 1.00 and 1.20); the modules are lifted in parallel
//! (each wrapped as an SPU ELF by Perihelion's Rust spu_image::wrap, then lifted in-process
//! by Perihelion's Rust SPU lifter).
//!
//!     lift-spu-jobs [EBOOT.ELF] [--only 0xB9B580,0xB8A980,...] [--root APH] [--jobs N]
//!     lift-spu-jobs [EBOOT.ELF] --extra | --sub | --policy
//!     lift-spu-jobs [EBOOT.ELF] --game DIR [--extra | --sub | --policy]
//!     lift-spu-jobs --merge-starts FILE
//!     lift-spu-jobs --replay DIR [LIFT]
//!
//! Insomniac's igPm SPURS policy module DMAs each job binary into LS 0x100 and branches into
//! it, so dozens of different programs share the same local-store addresses. Each job starts
//! with a 16-byte GUID header (four `ila $r2,...`). This finds those headers, slices each job
//! up to the next header, lifts it at base 0x100 under its own image id, and writes
//! game/spu/spu_jobs.c, which registers the functions and declares each image an overlay
//! (spu_register_overlay_image): the runtime serves a job's lifted code only when the local
//! store holds that job's GUID and code words.
//!
//! --extra: code blocks a policy module copies into LS at run time -> spu_extra.c.
//! --sub: job modules a parent job loads above itself, lifted relocatable -> spu_sub.c.
//! --policy: the raw SPURS policy modules -> policy_modules.c (was lift_policy_modules.py).
//! --replay: a copy of a lift (default: out/BCUS98124-1.20) with what crates/lifted-replay's tests
//! need besides (replay.rs).
//! --game: another game, by the tables of DIR/game.toml (game.rs), DIR as the root.
//!
//! APH_OUT, APH_SPU_DIR: where the raw blocks and the lifts go (as the Python).
//!
//! Guest addresses are written as retarget (crates/guest-addr) rewrites them for another disc
//! (upper-case 0xXXXXXX at or above the SPU code range).

use acit_lift::spu::{self, UpdateInputs};
use acit_lift::{Result, parallel_map, replace_all, write_if_changed};
use perihelion_compiler::tools::{spu_image, spu_lifter};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

mod direct;
mod game;
mod kernels;
mod leaves;
mod listed;
mod nexus;
mod policy;
mod replay;

use kernels::*;
use policy::*;

const JOB_BASE: u64 = 0x100;
const IMAGE_ID_BASE: usize = 200;
// Raw job region (ELF images follow). Starts just past igPm's own runtime and policy module
// (0xAD8F80 / 0xAD9500, handled by EXTRA_BLOCKS / the PM lift): Bink's SPU video decoder
// lives at 0xADB700 and the old 0xB00000 start missed it.
const SCAN_LO: u64 = 0xAD9780;
const SCAN_HI: u64 = 0xBE3C80;
const MAX_SIZE: u64 = 0x30000;
// SPU ELF jobs already lifted by build_spu_workloads (image id, text EA, size, LS base): the
// WWS job manager stages them into a code buffer at LS 0x4000, so they too must be found by
// content. Sealed at boot from guest memory.
const ELF_OVERLAYS: &[(u32, u64, u64, u64)] = &[
    (2, 0xBFD480, 0xDC30, 0x4000), // nextsynth (SCREAM synth job)
    (3, 0xC0BB80, 0xB5D0, 0x4000), // lr1 (reverb job)
];

// Code blocks that a policy module copies somewhere in LS at run time, lifted straight from
// the EBOOT (name, EBOOT EA, size, LS base, image id). igPm puts the 0x580 bytes in front of
// its own image at LS 0x3F580 and calls into them (its job-loading/lock-line polling runtime).
const EXTRA_BLOCKS: &[(&str, u64, u64, u64, u32)] = &[("igpm_rt", 0xAD8F80, 0x580, 0x3F580, 150)];
// Lifter hints per block: job-style entry after the GUID header (not found by
// --auto-functions), and where code ends (variables follow).
fn extra_hints(name: &str) -> Vec<String> {
    match name {
        "igpm_rt" => ["--extra-funcs", "0x3F5A0", "--code-end", "0x3FA00"]
            .map(String::from)
            .to_vec(),
        _ => Vec::new(),
    }
}

const SUB_IMAGE_ID_BASE: usize = 400;
const SUB_ANCHOR: u64 = 0x30;
// Modules found at a second base that have their own lift already.
const SUB_SKIP: &[(u64, u64)] = &[(0xC17B00, 0xA00), (0xAD8F80, 0x3F580)];

/// Where the 16 bytes are that tell module `i` from the others: the first place from [`SUB_ANCHOR`]
/// on where no other module has the same.
///
/// At a module's usual address the runtime compares these and the function it enters, no more
/// (Perihelion, `spu::code`). BD5500 and BD6300 share their first function and what is at
/// [`SUB_ANCHOR`], so with that as both their anchors one ran as the other. BCF400 and BD0480 are
/// alike for their first 0x373 bytes.
fn anchor(modules: &[&[u8]], i: usize) -> Result<usize> {
    let me = modules[i];
    let own = |a: usize| {
        let mut others = (modules.iter().enumerate()).filter(|&(j, _)| j != i);
        others.all(|(_, m)| m.get(a..a + 16) != me.get(a..a + 16))
    };
    (SUB_ANCHOR as usize..me.len().saturating_sub(15))
        .step_by(16)
        .find(|&a| own(a))
        .ok_or_else(|| "two job modules are the same".into())
}

struct Ctx {
    root: PathBuf,
    out_raw: PathBuf,
    spu_dir: PathBuf,
    jobs: usize,
}

/// One module to lift: its name, bytes, LS base, wrap entry and lifter arguments after
/// the usual ones.
struct Block {
    name: String,
    raw: Vec<u8>,
    base: u64,
    entry: u64,
    args: Vec<String>,
}

fn hex(x: u64) -> String {
    format!("{x:#x}")
}

/// The block wrapped as an SPU ELF (Perihelion's `spu_image::wrap`, wrap_spu_elf.py's port),
/// then the SPU lifter on it: Ok(false) when the lifter failed (its log says why).
fn lift(c: &Ctx, b: &Block) -> Result<bool> {
    let bin_p = c.out_raw.join(format!("{}.bin", b.name));
    let elf_p = c.out_raw.join(format!("{}.elf", b.name));
    acit_lift::write(&bin_p, &b.raw)?;
    let (base, entry) = (
        u32::try_from(b.base).map_err(|e| format!("{}: base {e}", b.name))?,
        u32::try_from(b.entry).map_err(|e| format!("{}: entry {e}", b.name))?,
    );
    acit_lift::write(&elf_p, &spu_image::wrap(&b.raw, base, entry, &[]))?;
    let dst = c.spu_dir.join(&b.name);
    fs::create_dir_all(&dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let mut argv = vec![
        "--auto-functions".to_string(),
        elf_p.to_string_lossy().into_owned(),
        "--base".into(),
        hex(b.base),
        "--symbol-prefix".into(),
        format!("{}_", b.name),
        "--output".into(),
        dst.to_string_lossy().into_owned(),
    ];
    argv.extend(b.args.iter().cloned());
    let r = spu_lifter::cli::Args::parse(&argv).and_then(|a| spu_lifter::cli::run(&a));
    let (log, ok) = match r {
        Ok(r) => ([r.stdout, r.stderr].concat(), true),
        Err(e) => (format!("spu_lifter: {e}\n"), false),
    };
    acit_lift::write(
        &c.out_raw.join(format!("{}.lift.log", b.name)),
        log.as_bytes(),
    )?;
    if !ok {
        return Ok(false);
    }
    // Windows: the lifter's text mode wrote "\r\n"; the passes below match "\n".
    if cfg!(windows) {
        acit_lift::lf_tree(&dst)?;
    }
    let src_c = dst.join("spu_recomp.c");
    let mut src = acit_lift::read(&src_c)?;
    for h in ["spu_context.h", "spu_helpers.h"] {
        src = replace_all(
            &src,
            format!("\"../../runtime/spu/{h}\"").as_bytes(),
            format!("\"{h}\"").as_bytes(),
        );
    }
    acit_lift::write(&src_c, &src)?;
    Ok(true)
}

/// Every block lifted on its own thread; results in block order.
/// A requested module whose lift failed stops the run before its registry is written, so a
/// build never silently ships without that SPU code (the registry keeps its last good copy).
fn lifted(name: &str, ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name}: lifter FAILED; registry unchanged. See out/spu_jobs/{name}.lift.log"
        ))
    }
}

fn lift_all(c: &Ctx, blocks: &[Block]) -> Result<Vec<bool>> {
    parallel_map(blocks, c.jobs, |b| lift(c, b))
        .into_iter()
        .collect()
}

fn blob(name: &str, raw: &[u8]) -> String {
    let bytes: Vec<String> = raw.iter().map(|x| x.to_string()).collect();
    format!(
        "static const unsigned char {name}_bytes[{}] = {{{}}};",
        raw.len(),
        bytes.join(",")
    )
}

fn is_header(ws: &[u32]) -> bool {
    ws.iter().all(|w| (w >> 25) == 0x21 && (w & 0x7F) == 2)
}

fn find_headers(d: &[u8], sg: &[(u64, u64, u64)], version: Option<&UpdateInputs>) -> Vec<u64> {
    if let Some(v) = version {
        return v.jobs.iter().map(|j| j.0).collect();
    }
    (SCAN_LO..SCAN_HI)
        .step_by(16)
        .filter(|&a| spu::read(d, sg, a, 16).is_some_and(|b| is_header(&spu::be_words(b))))
        .collect()
}

fn all_headers(d: &[u8], sg: &[(u64, u64, u64)]) -> Vec<u64> {
    let mut hs = Vec::new();
    for &(va, off, fs) in sg {
        let mut a = (va + 15) & !15;
        while a + 16 < va + fs {
            let s = (off + a - va) as usize;
            if is_header(&spu::be_words(&d[s..s + 16])) {
                hs.push(a);
            }
            a += 16;
        }
    }
    hs.sort();
    hs
}

/// Entry points the interpreter was entered at (SPU_INTERP_STARTS=<file>, "<parent guid> <LS
/// addr>" per line), merged into scripts/spu_starts.txt by --merge-starts: indirect-call
/// targets --auto-functions cannot see. {parent guid: {LS addr}}
fn read_starts(root: &Path) -> BTreeMap<String, BTreeSet<u64>> {
    let mut out: BTreeMap<String, BTreeSet<u64>> = BTreeMap::new();
    if let Ok(text) = fs::read_to_string(root.join("scripts/spu_starts.txt")) {
        for line in text.lines() {
            let p: Vec<&str> = line
                .split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect();
            if p.len() >= 2
                && let Ok(a) = u64::from_str_radix(p[1], 16)
            {
                out.entry(p[0].to_string()).or_default().insert(a);
            }
        }
    }
    out
}

/// Entry points of relocatable modules, as offsets into them (scripts/spu_submodule_entries.txt,
/// "<module address> <offset>" per line): {module address: {offset}}
fn read_offsets(root: &Path) -> Result<HashMap<u64, BTreeSet<u64>>> {
    let mut offsets: HashMap<u64, BTreeSet<u64>> = HashMap::new();
    if let Ok(text) = fs::read_to_string(root.join("scripts/spu_submodule_entries.txt")) {
        for line in text.lines() {
            let p: Vec<&str> = line
                .split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect();
            if p.len() >= 2 {
                let (ea, o) = (
                    u64::from_str_radix(p[0], 16).map_err(|e| e.to_string())?,
                    u64::from_str_radix(p[1], 16).map_err(|e| e.to_string())?,
                );
                offsets.entry(ea).or_default().insert(o);
            }
        }
    }
    Ok(offsets)
}

fn merge_starts(root: &Path, path: &Path) -> Result<()> {
    let mut cur = read_starts(root);
    let n0: usize = cur.values().map(BTreeSet::len).sum();
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    for line in text.lines() {
        let p: Vec<&str> = line.split_whitespace().collect();
        if p.len() >= 2 {
            let a = u64::from_str_radix(p[1], 16).map_err(|e| format!("{}: {e}", p[1]))?;
            cur.entry(p[0].to_string()).or_default().insert(a);
        }
    }
    let mut out = String::from(
        "# Addresses the SPU interpreter was entered at: <job GUID at LS 0x100> <LS addr>.\n\
         # From SPU_INTERP_STARTS=<file>, merged by lift-spu-jobs --merge-starts <file>.\n",
    );
    for (g, addrs) in &cur {
        for a in addrs {
            out.push_str(&format!("{g} {a:05X}\n"));
        }
    }
    acit_lift::write(&root.join("scripts/spu_starts.txt"), out.as_bytes())?;
    let n1: usize = cur.values().map(BTreeSet::len).sum();
    println!("{n1} start(s) in scripts/spu_starts.txt ({} new)", n1 - n0);
    Ok(())
}

/// The top of igPm's loop goes to the Rust one (crates/engine `ffi::igpm`), which runs the lanes: the
/// lifted loop only runs what is left of a turn whose job left the call stack behind.
fn patch_igpm_loop(path: &Path) -> Result<()> {
    let text = acit_lift::read(path)?;
    let top: &[u8] = b"void igpm_rt_spu_func_0003F67C(spu_context* SPU_RESTRICT ctx) {";
    if !acit_lift::contains(&text, top) {
        return Err(
            "igpm_rt: no function at its loop's top 0x3F67C: review patch_igpm_loop".into(),
        );
    }
    let mut to = b"extern int aph_igpm_again(void*);\n".to_vec();
    to.extend_from_slice(top);
    to.extend_from_slice(b"\n        if (aph_igpm_again(ctx)) return;");
    acit_lift::write(path, &acit_lift::replace_first(&text, top, &to))
}

/// igPm clears local store 16 bytes a turn before each job: a plain loop, not two
/// trampoline hops per turn (a large part of a busy lane's time).
fn patch_igpm_clear(path: &Path) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    // The lifter names the trampoline slot `g_spu_trampoline_fn`, or
    // `SPU_TRAMP_OF(ctx)` where it keeps the slot in the context.
    let old_for = |slot: &str| {
        [
            "void igpm_rt_spu_func_0003F90C(spu_context* SPU_RESTRICT ctx) {".to_string(),
            "        ctx->gpr[4] = spu_ai(ctx->gpr[4], -1);".to_string(),
            "        ctx->gpr[66] = spu_ceqi(ctx->gpr[4], -1);".to_string(),
            format!("        if (ctx->gpr[66]._u32[0] == 0) {{ ctx->pc = 0x3F904; {slot} = igpm_rt_spu_func_0003F904; return; }}"),
        ]
        .join(eol)
            + eol
    };
    let Some(a) = ["g_spu_trampoline_fn", "SPU_TRAMP_OF(ctx)"]
        .into_iter()
        .map(old_for)
        .find(|a| acit_lift::contains(&text, a.as_bytes()))
    else {
        return Err(
            "igpm_rt: the local store clear loop has changed: review patch_igpm_clear".into(),
        );
    };
    let new = [
        "void igpm_rt_spu_func_0003F90C(spu_context* SPU_RESTRICT ctx) {",
        "        /* The job launch clears local store, 16 bytes a turn: as a plain loop here",
        "         * (scripts/lift_spu_jobs.py), not two trampoline hops per turn. */",
        "        for (;;) {",
        "            ctx->gpr[4] = spu_ai(ctx->gpr[4], -1);",
        "            ctx->gpr[66] = spu_ceqi(ctx->gpr[4], -1);",
        "            if (ctx->gpr[66]._u32[0] != 0) break;",
        "            spu_ls_write128(ctx, ctx->gpr[3]._u32[0] + 0x0, ctx->gpr[5]);",
        "            ctx->gpr[3] = spu_ai(ctx->gpr[3], 16);",
        "        }",
    ];
    let b = new.join(eol) + eol;
    acit_lift::write(
        path,
        &acit_lift::replace_first(&text, a.as_bytes(), b.as_bytes()),
    )
}

fn main_jobs(
    c: &Ctx,
    d: &[u8],
    sg: &[(u64, u64, u64)],
    version: Option<&UpdateInputs>,
    only: Option<&BTreeSet<u64>>,
) -> Result<()> {
    let heads = find_headers(d, sg, version);
    let starts = read_starts(&c.root);
    let env_off = |k: &str| std::env::var(k).is_ok_and(|v| v == "0");
    let mut flags: Vec<String> = Vec::new();
    // One C function per run of blocks between calls: loops keep SPU registers in host
    // registers. Not for --sub modules, which a parent may patch past an entry's validated
    // span (see spu_lookup_fixed).
    if !env_off("APH_SPU_REGIONS") {
        flags.push("--regions".into());
    }
    // SPU registers in C locals where no call sits in a loop: opt-in (APH_SPU_REGCACHE=1).
    if std::env::var("APH_SPU_REGCACHE").is_ok_and(|v| v == "1") {
        flags.push("--reg-cache".into());
    }
    // One float range check per straight-line run of float ops (arm64: SPU_FX_BLOCKS).
    if !env_off("APH_SPU_FXBLOCKS") {
        flags.push("--fx-blocks".into());
    }
    // lqd/shufb/stqd to one address as one fused store
    if !env_off("APH_SPU_STFUSE") {
        flags.push("--st-fuse".into());
    }

    let mut plan: Vec<(usize, u64, u64)> = Vec::new(); // (index, address, size)
    let mut blocks: Vec<Block> = Vec::new();
    for (i, &a) in heads.iter().enumerate() {
        if only.is_some_and(|o| !o.contains(&a)) {
            continue;
        }
        let nxt = heads.get(i + 1).copied().unwrap_or(SCAN_HI);
        let mut size = (nxt - a).min(MAX_SIZE);
        let mut name = format!("job_{a:06X}");
        if let Some(v) = version {
            let j = v
                .jobs
                .iter()
                .find(|j| j.0 == a)
                .ok_or("StopIteration: no update job")?;
            (name, size) = (j.1.clone(), j.2);
        }
        let raw = spu::read(d, sg, a, size)
            .ok_or_else(|| format!("{name}: not in a loaded segment"))?
            .to_vec();
        // igPm enters a job at (header word 6 & 0xFFFF) << 2 -- an indirect call
        // --auto-functions cannot see, so name it, or the job's whole top level runs in the
        // interpreter.
        let entry =
            ((u32::from_be_bytes(raw[0x18..0x1C].try_into().unwrap()) & 0xFFFF) << 2) as u64;
        let mut extra: BTreeSet<u64> = BTreeSet::new();
        if JOB_BASE < entry && entry < JOB_BASE + size {
            extra.insert(entry);
        }
        // ...and so are the places the interpreter was seen entering this job.
        let guid: String = raw[..16].iter().map(|b| format!("{b:02x}")).collect();
        if let Some(s) = starts.get(&guid) {
            extra.extend(
                s.iter()
                    .filter(|&&s| JOB_BASE + 0x20 <= s && s < JOB_BASE + size),
            );
        }
        let mut args = Vec::new();
        if !extra.is_empty() {
            args.push("--extra-funcs".to_string());
            args.push(extra.iter().map(|&x| hex(x)).collect::<Vec<_>>().join(","));
        }
        args.extend(flags.iter().cloned());
        plan.push((i, a, size));
        blocks.push(Block {
            name,
            raw,
            base: JOB_BASE,
            entry: JOB_BASE,
            args,
        });
    }
    let ok = lift_all(c, &blocks)?;
    let (mut decls, mut regs, mut blobs) = (Vec::new(), Vec::new(), Vec::new());
    for ((&(i, a, size), b), ok) in plan.iter().zip(&blocks).zip(ok) {
        let name = &b.name;
        lifted(name, ok)?;
        for &(guid, sha, entry, kernel) in NATIVE_JOBS {
            if b.raw[..4] == guid {
                let got = acit_lift::sha256_hex(&b.raw);
                if got != sha {
                    return Err(format!(
                        "{name}: GUID {guid:02X?} has {kernel}'s kernel, but its image is \
                         {got}, not {sha}; check the kernel against this image first"
                    ));
                }
                patch_native_batch(
                    &c.spu_dir.join(name).join("spu_recomp.c"),
                    name,
                    entry,
                    kernel,
                )?;
            }
        }
        for &(guid, entry, kernel, sha) in NATIVE_FUNCS {
            if b.raw[..4] == guid {
                patch_native_func(
                    &c.spu_dir.join(name).join("spu_recomp.c"),
                    name,
                    entry,
                    kernel,
                    sha,
                )?;
            }
        }
        if b.raw[..4] == NARROW_MESH_GUID {
            for p in &NARROW_MESH_PATHS {
                patch_narrow_mesh(&c.spu_dir.join(name).join("spu_recomp.c"), name, p)?;
            }
        }
        for l in NATIVE_LOOPS {
            if b.raw[..4] == l.guid {
                patch_native_loop(
                    &c.spu_dir.join(name).join("spu_recomp.c"),
                    name,
                    l.label,
                    l.kernel,
                    l.exit,
                    l.head,
                    l.sha,
                )?;
            }
        }
        for &(guid, entry, id, tail) in RECORDED {
            if b.raw[..4] == guid {
                patch_record(
                    &c.spu_dir.join(name).join("spu_recomp.c"),
                    name,
                    entry,
                    id,
                    tail,
                )?;
            }
        }
        // Last, so the kernels' checks above see the lifter's own text.
        leaves::inline_leaf_calls(&c.spu_dir.join(name).join("spu_recomp.c"), name)?;
        // After the inlining: its region hashes are of the final text.
        if b.raw[..4] == BP_PIPE_GUID {
            patch_bp_pipe(&c.spu_dir.join(name).join("spu_recomp.c"), name)?;
        }
        // Last of all: the exits of the text as it stands.
        direct::patch_direct_exits(&c.spu_dir.join(name).join("spu_recomp.c"), name)?;
        let img = IMAGE_ID_BASE + i;
        decls.push(format!("extern void {name}_spu_recomp_register(void);"));
        blobs.push(blob(name, &b.raw));
        regs.push(format!(
            "    spu_begin_image({img}); {name}_spu_recomp_register();\n    spu_register_overlay_image({img}, 0x{JOB_BASE:X}, {name}_bytes, {size});"
        ));
        println!("{name}: 0x{a:X} size 0x{size:X} -> image {img}");
    }
    let mut overlays = String::new();
    for &(i, ea, sz, b) in ELF_OVERLAYS {
        let ea = spu::mapped(version, ea)?;
        overlays.push_str(&format!(
            "    spu_register_overlay_image({i}, 0x{b:X}, vm_base + 0x{ea:X}u, 0x{sz:X});\n"
        ));
    }
    let text = format!(
        "/* Generated by scripts/lift_spu_jobs.py -- igPm job binaries as content-matched overlays. */\n\
         extern void spu_begin_image(int image_id);\n\
         extern void spu_register_overlay_image(int image_id, unsigned base, const unsigned char* bytes, unsigned size);\n\n\
         {}\n\n{}\n\n\
         void acit_jobs_register_all(void)\n{{\n{}\n    spu_begin_image(0);\n}}\n\n\
         /* Called from main() once the EBOOT is in guest memory. */\n\
         extern unsigned char* vm_base;\n\
         void acit_register_elf_overlays(void)\n{{\n{overlays}}}\n\n\
         __attribute__((constructor(200))) static void acit_jobs_register_ctor(void)\n\
         {{\n    acit_jobs_register_all();\n}}\n",
        decls.join("\n"),
        blobs.join("\n"),
        regs.join("\n")
    );
    write_if_changed(&c.spu_dir.join("spu_jobs.c"), text.as_bytes())
}

/// Puts the kernels and the recorder into the lifts of the game's SPU ELF images (lift-libsre has
/// just made them).
fn hook_images(
    c: &Ctx,
    d: &[u8],
    sg: &[(u64, u64, u64)],
    version: Option<&UpdateInputs>,
) -> Result<()> {
    let dirs = fs::read_dir(&c.spu_dir).map_err(|e| format!("{}: {e}", c.spu_dir.display()))?;
    for dir in dirs.flatten() {
        let name = dir.file_name().to_string_lossy().into_owned();
        let file = dir.path().join("spu_recomp.c");
        for &(start, image, sha, entry, kernel) in NATIVE_IMAGES {
            let batch = format!("{kernel}_batch(");
            if !name.starts_with(start)
                || acit_lift::contains(&acit_lift::read(&file)?, batch.as_bytes())
            {
                continue;
            }
            let (_, ea, size, _) = ELF_OVERLAYS[image];
            let code = spu::read(d, sg, spu::mapped(version, ea)?, size)
                .ok_or_else(|| format!("{name}: not in a loaded segment"))?;
            let got = acit_lift::sha256_hex(code);
            if got != sha {
                return Err(format!(
                    "{name}: {kernel} was written for the image {sha}, but this one is {got}; check \
                     the kernel against it first"
                ));
            }
            patch_native_batch(&file, &name, entry, kernel)?;
        }
        for &(start, entry, id) in RECORDED_IMAGES {
            if name.starts_with(start)
                && !acit_lift::contains(&acit_lift::read(&file)?, b"aph_record_begin")
            {
                patch_record(&file, &name, entry, id, true)?;
            }
        }
    }
    Ok(())
}

/// The same kernels in the second lift of such a program, which goes wherever it is loaded (the one
/// of ELF_OVERLAYS whose EBOOT address `ea` is; no other module has any). Once the program branches
/// indirectly, the runtime may go on in this lift, and its calls then stay there. The kernels know
/// the program's addresses, so they run only where it usually is.
fn hook_second_lift(file: &Path, name: &str, ea: u64, raw: &[u8]) -> Result<()> {
    for &(_, image, sha, entry, kernel) in NATIVE_IMAGES {
        let (_, at, size, _) = ELF_OVERLAYS[image];
        if at != ea {
            continue;
        }
        let code = raw.get(..size as usize);
        if code.is_none_or(|code| acit_lift::sha256_hex(code) != sha) {
            return Err(format!(
                "{name}: not the image that {kernel} was written for ({sha}); check the kernel \
                 against it first"
            ));
        }
        patch_native_batch(file, name, entry, kernel)?;
        let call = format!("const int aph = {kernel}_batch(");
        let text = acit_lift::read(file)?;
        let moved = "((ctx->ls_delta + (uint32_t)ctx->reloc_delta) & 0x3FFFFu)";
        let there = format!("const int aph = {moved} ? 0 : {kernel}_batch(");
        acit_lift::write(
            file,
            &acit_lift::replace_first(&text, call.as_bytes(), there.as_bytes()),
        )?;
    }
    Ok(())
}

fn main_extra(
    c: &Ctx,
    d: &[u8],
    sg: &[(u64, u64, u64)],
    version: Option<&UpdateInputs>,
) -> Result<()> {
    let mut blocks = Vec::new();
    let mut eas = Vec::new();
    for &(name, ea, size, base, _) in EXTRA_BLOCKS {
        let mut ea = ea;
        if let Some(v) = version {
            let (mapped_ea, mapped_size) = v.payload(name)?;
            if mapped_size != size {
                return Err(format!("Extra payload size differs for {name}"));
            }
            ea = mapped_ea;
        }
        let raw = spu::read(d, sg, ea, size)
            .ok_or_else(|| format!("{name}: not in a loaded segment"))?
            .to_vec();
        eas.push(ea);
        blocks.push(Block {
            name: name.into(),
            raw,
            base,
            entry: base,
            args: extra_hints(name),
        });
    }
    hook_images(c, d, sg, version)?;
    let ok = lift_all(c, &blocks)?;
    let (mut decls, mut regs) = (Vec::new(), Vec::new());
    for (((&(name, _, size, base, img), b), ok), ea) in
        EXTRA_BLOCKS.iter().zip(&blocks).zip(ok).zip(eas)
    {
        lifted(name, ok)?;
        if b.name == "igpm_rt" {
            let path = c.spu_dir.join(name).join("spu_recomp.c");
            patch_igpm_clear(&path)?;
            patch_igpm_loop(&path)?;
        }
        decls.push(format!("extern void {name}_spu_recomp_register(void);"));
        regs.push(format!(
            "    spu_begin_image({img}); {name}_spu_recomp_register(); spu_begin_image(0);"
        ));
        println!("{name}: 0x{ea:X} size 0x{size:X} at LS 0x{base:X} -> image {img}");
    }
    let mut overlays = String::new();
    for &(_, original_ea, size, base, img) in EXTRA_BLOCKS {
        let ea = spu::mapped(version, original_ea)?;
        overlays.push_str(&format!(
            "    spu_register_overlay_image({img}, 0x{base:X}, vm_base + 0x{ea:X}u, 0x{size:X});\n"
        ));
    }
    let text = format!(
        "/* Generated by scripts/lift_spu_jobs.py --extra -- LS-relocated policy-module code. */\n\
         extern void spu_begin_image(int image_id);\n\
         extern void spu_register_overlay_image(int image_id, unsigned base, const unsigned char* bytes, unsigned size);\n\
         extern unsigned char* vm_base;\n\n{}\n\n\
         __attribute__((constructor(201))) static void acit_extra_register_ctor(void)\n{{\n{}\n}}\n\n\
         /* Content signatures come from the EBOOT in guest memory (main() calls this). */\n\
         void acit_register_extra_overlays(void)\n{{\n{overlays}}}\n",
        decls.join("\n"),
        regs.join("\n")
    );
    write_if_changed(&c.spu_dir.join("spu_extra.c"), text.as_bytes())
}

/// Job modules loaded above a parent job (scripts/spu_submodules.txt), each lifted at the LS
/// base it was seen at -> game/spu/spu_sub.c.
fn main_sub(
    c: &Ctx,
    d: &[u8],
    sg: &[(u64, u64, u64)],
    version: Option<&UpdateInputs>,
) -> Result<()> {
    let heads = all_headers(d, sg);
    let starts = read_starts(&c.root);
    // (ea, base) -> {parent guid}, in the file's order
    let mut mods: Vec<((u64, u64), BTreeSet<String>)> = Vec::new();
    if let Ok(text) = fs::read_to_string(c.root.join("scripts/spu_submodules.txt")) {
        for line in text.lines() {
            let p: Vec<&str> = line
                .split('#')
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect();
            if p.len() >= 3 {
                let key = (
                    u64::from_str_radix(p[0], 16).map_err(|e| e.to_string())?,
                    u64::from_str_radix(p[1], 16).map_err(|e| e.to_string())?,
                );
                match mods.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, s)) => {
                        s.insert(p[2].to_string());
                    }
                    None => mods.push((key, BTreeSet::from([p[2].to_string()]))),
                }
            }
        }
    }
    let offsets = read_offsets(&c.root)?;
    // One relocatable lift per module: a parent may load it at any base, and the lifted code
    // runs wherever the runtime finds it (ls_delta). Lift at the first base recorded from a
    // snapshot (else the lowest seen), and translate every base's interpreter starts into
    // that frame.
    let mut by_ea: BTreeMap<u64, Vec<(u64, &BTreeSet<String>)>> = BTreeMap::new();
    for ((ea, base), parents) in &mods {
        if SUB_SKIP.contains(&(*ea, *base)) || *base == JOB_BASE {
            continue;
        }
        by_ea.entry(*ea).or_default().push((*base, parents));
    }

    enum Step {
        Skip(u64),
        Lift {
            ea: u64,
            size: u64,
            seen: usize,
            hints: usize,
            block: usize,
        },
    }
    let mut steps = Vec::new();
    let mut blocks = Vec::new();
    for (&ea, seen) in &by_ea {
        let mut snap: Vec<u64> = seen
            .iter()
            .filter(|(_, ps)| ps.iter().any(|p| p != "reloc"))
            .map(|(b, _)| *b)
            .collect();
        snap.sort();
        let mut base = snap
            .first()
            .copied()
            .unwrap_or_else(|| seen.iter().map(|(b, _)| *b).min().unwrap());
        let nxt = heads
            .iter()
            .copied()
            .find(|&h| h > ea)
            .unwrap_or(ea + MAX_SIZE);
        let mut size = (nxt - ea).min(MAX_SIZE).min(0x40000 - base);
        let mut name = format!("sub_{ea:06X}_{base:05X}");
        let mut source_ea = ea;
        if let Some(v) = version {
            (source_ea, size) = v.payload(&name)?;
        }
        let Some(raw) = spu::read(d, sg, source_ea, size) else {
            steps.push(Step::Skip(ea));
            continue;
        };
        let raw = raw.to_vec();
        let mut hints: BTreeSet<u64> = BTreeSet::new();
        for (b, parents) in seen {
            for g in parents.iter() {
                if let Some(s) = starts.get(g) {
                    hints.extend(
                        s.iter()
                            .filter(|&&a| b + SUB_ANCHOR <= a && a < b + size)
                            .map(|a| a - b + base),
                    );
                }
            }
        }
        // Recorded entries from 0x20 on: a GUID-headed module is entered at (header word 6 &
        // 0xFFFF) << 2, often 0x20. Never 0..0x1F: that "function" runs the header words to a stop.
        if let Some(o) = offsets.get(&ea) {
            hints.extend(
                o.iter()
                    .filter(|&&o| 0x20 <= o && o < size)
                    .map(|o| o + base),
            );
        }
        // The entry the header itself names, recorded or not: without it the module's start runs
        // in the SPU interpreter.
        hints.extend(spu::module_entry(&raw).map(|o| u64::from(o) + base));
        // The same goes for what its jump tables lead to. In a job, whose lift isn't of one function a
        // block (--regions), that would cut the regions the kernels replace: there spu_starts.txt has
        // the ones its regions don't.
        hints.extend((spu::jump_targets(&raw).iter()).map(|&o| u64::from(o) + base));
        let mut args = vec!["--reloc".to_string()];
        if !hints.is_empty() {
            args.push("--extra-funcs".into());
            args.push(hints.iter().map(|&x| hex(x)).collect::<Vec<_>>().join(","));
        }
        let mut entry = base;
        if version.is_some() && ea == 0xDB4180 {
            // The image order is checked when the registry is written (below).
            if source_ea != 0xDB4000
                || spu::read(d, sg, 0xCA45B8, 4) != Some(&(source_ea as u32).to_be_bytes()[..])
            {
                return Err("Changed update module loader pointer differs".into());
            }
            let next_header = spu::read(d, sg, source_ea + size, 16);
            if !next_header.is_some_and(|h| {
                spu::be_words(h)
                    .iter()
                    .all(|w| w & 0xFE00007F == 0x42000002)
            }) {
                return Err("Changed update module following header differs".into());
            }
            base = 0x100;
            name = "update_sub_DB4000_00100".into();
            let (e, code_end) = spu::changed_module(&raw)?;
            entry = e;
            args = [
                "--reloc",
                "--code-end",
                &hex(code_end),
                "--extra-funcs",
                &hex(e),
            ]
            .map(String::from)
            .to_vec();
        }
        steps.push(Step::Lift {
            ea,
            size,
            seen: seen.len(),
            hints: hints.len(),
            block: blocks.len(),
        });
        blocks.push(Block {
            name,
            raw,
            base,
            entry,
            args,
        });
    }
    let ok = lift_all(c, &blocks)?;
    let modules: Vec<&[u8]> = blocks.iter().map(|b| b.raw.as_slice()).collect();
    let (mut decls, mut regs, mut blobs) = (Vec::new(), Vec::new(), Vec::new());
    let mut img = SUB_IMAGE_ID_BASE;
    for step in steps {
        match step {
            Step::Skip(ea) => println!("sub {ea:06X}: not in a loaded segment, skipped"),
            Step::Lift {
                ea,
                size,
                seen,
                hints,
                block,
            } => {
                let b = &blocks[block];
                let name = &b.name;
                if version.is_some() && ea == 0xDB4180 && img != 506 {
                    return Err("Changed update module image order differs".into());
                }
                lifted(name, ok[block])?;
                for f in NATIVE_SUB_FUNCS.iter().filter(|f| f.0 == name.as_str()) {
                    patch_sub_func(&c.spu_dir.join(name).join("spu_recomp.c"), f)?;
                }
                hook_second_lift(&c.spu_dir.join(name).join("spu_recomp.c"), name, ea, &b.raw)?;
                direct::patch_direct_exits(&c.spu_dir.join(name).join("spu_recomp.c"), name)?;
                let base = b.base;
                let anchor = anchor(&modules, block)?;
                decls.push(format!("extern void {name}_spu_recomp_register(void);"));
                blobs.push(blob(name, &b.raw));
                regs.push(format!(
                    "    spu_begin_image({img}); {name}_spu_recomp_register();\n    spu_register_overlay_image_at({img}, 0x{base:X}, {name}_bytes, {size}, 0x{anchor:X});\n    spu_mark_overlay_relocatable({img});"
                ));
                println!(
                    "{name}: size 0x{size:X}, {seen} base(s) seen, {hints} entry hint(s) -> image {img}"
                );
                img += 1;
            }
        }
    }
    let text = format!(
        "/* Generated by scripts/lift_spu_jobs.py --sub -- job modules a parent job loads above itself,\n \
         * lifted relocatable (--reloc): served at whatever base the parent picks. */\n\
         extern void spu_begin_image(int image_id);\n\
         extern void spu_register_overlay_image_at(int image_id, unsigned base, const unsigned char* bytes, unsigned size, unsigned anchor);\n\
         extern void spu_mark_overlay_relocatable(int image_id);\n\n{}\n\n{}\n\n\
         __attribute__((constructor(202))) static void acit_sub_register_ctor(void)\n{{\n{}\n    spu_begin_image(0);\n}}\n",
        decls.join("\n"),
        blobs.join("\n"),
        regs.join("\n")
    );
    write_if_changed(&c.spu_dir.join("spu_sub.c"), text.as_bytes())?;
    println!(
        "{} module(s) -> game/spu/spu_sub.c",
        img - SUB_IMAGE_ID_BASE
    );
    Ok(())
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| -> Result<Option<String>> {
        match args.iter().position(|a| a == flag) {
            Some(i) => {
                let v = args
                    .get(i + 1)
                    .cloned()
                    .ok_or(format!("{flag} needs a value"))?;
                args.drain(i..i + 2);
                Ok(Some(v))
            }
            None => Ok(None),
        }
    };
    let game = take("--game")?.map(PathBuf::from);
    let root = take("--root")?
        .map(PathBuf::from)
        .or_else(|| game.clone())
        .unwrap_or_else(acit_lift::default_root);
    let jobs: usize = take("--jobs")?
        .map(|j| j.parse().map_err(|_| format!("--jobs {j}")))
        .transpose()?
        .unwrap_or(0);
    if let Some(file) = take("--merge-starts")? {
        return merge_starts(&root, Path::new(&file));
    }
    let to = take("--replay")?;
    let only: Option<BTreeSet<u64>> = take("--only")?
        .map(|o| {
            o.split(',')
                .map(|x| {
                    u64::from_str_radix(x.trim_start_matches("0x"), 16).map_err(|e| e.to_string())
                })
                .collect()
        })
        .transpose()?;
    let has = |f: &str| args.iter().any(|a| a == f);
    let (sub, extra, policy) = (has("--sub"), has("--extra"), has("--policy"));
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
    if let Some(to) = to {
        let lift = positional
            .first()
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("out/BCUS98124-1.20"));
        return replay::main_replay(&root, jobs, &lift, Path::new(&to));
    }
    let elf = positional
        .first()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("input/EBOOT.ELF"));

    let out_root = std::env::var_os("APH_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("out"));
    let spu_dir = std::env::var_os("APH_SPU_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("game/spu"));
    let c = Ctx {
        out_raw: out_root.join(if policy { "policy_modules" } else { "spu_jobs" }),
        spu_dir,
        jobs,
        root,
    };
    fs::create_dir_all(&c.out_raw).map_err(|e| format!("{}: {e}", c.out_raw.display()))?;

    if let Some(dir) = &game {
        let game = acit_lift::game::Game::load(dir)?;
        let mode = args.iter().find(|a| a.starts_with("--"));
        return game::run(&c, &elf, &game, mode.map_or("", String::as_str));
    }
    let version = spu::update_inputs(&c.root, &elf)?;
    let d = acit_lift::read(&elf)?;
    let sg = spu::segments(&d);
    if policy {
        return main_policy(&c, &d, &sg, version.as_ref());
    }
    if sub {
        return main_sub(&c, &d, &sg, version.as_ref());
    }
    if extra {
        return main_extra(&c, &d, &sg, version.as_ref());
    }
    main_jobs(&c, &d, &sg, version.as_ref(), only.as_ref())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::lifted;

    /// Only the lift of a program with kernels is looked at, and only when it is the one they
    /// were written for.
    #[test]
    fn a_second_lift_is_checked_before_it_is_hooked() {
        let none = std::path::Path::new("no such file");
        super::hook_second_lift(none, "sub_BF2200_10680", 0xBF2200, &[]).unwrap();
        for raw in [vec![], vec![0; 0xDC30]] {
            let e = super::hook_second_lift(none, "sub_BFD480_04000", 0xBFD480, &raw).unwrap_err();
            assert!(e.contains("aph_voices"), "{e}");
        }
    }

    /// The broad-phase pipelining patch on a game build's lift (`APH_BP_PIPE_LIFT`, the path of
    /// job_B9B580's spu_recomp.c; skipped without it): it applies to a copy, and refuses a region
    /// it hasn't been checked against.
    #[test]
    fn the_broad_phase_hand_over_patch_applies_to_the_lift() {
        let Ok(src) = std::env::var("APH_BP_PIPE_LIFT") else {
            return;
        };
        let path = std::env::temp_dir().join(format!("aph-bp-pipe-{}.c", std::process::id()));
        std::fs::copy(&src, &path).unwrap();
        super::patch_bp_pipe(&path, "job_B9B580").unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        for (s, n) in [
            ("goto loc_000013B8; }", 1),
            ("spu_ila(aph_bp_items(ctx, SPU_LS_BASE(ctx)))", 1),
            ("aph_bp_flush(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32);", 1),
            ("aph_bp_flush(ctx, SPU_LS_BASE(ctx), 0);", 3),
        ] {
            assert_eq!(out.matches(s).count(), n, "{s}");
        }
        if let Ok(keep) = std::env::var("APH_BP_PIPE_OUT") {
            std::fs::copy(&path, keep).unwrap();
        }
        // Patched once, its regions no longer match: a second patch is refused.
        assert!(super::patch_bp_pipe(&path, "job_B9B580").is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_native_loop_is_called_from_its_preheader_only() {
        let loop_body =
            "loc_00000EE0:\n        x = 1;\n        if (r._u32[0] == 0) { goto loc_00000EE0; }\n";
        let text = format!(
            "static void job_X_spu_region_00000818(spu_context* SPU_RESTRICT ctx, uint32_t entry) {{\n    switch (entry) {{\n    case 0xEE0u: goto loc_00000EE0;\n    }}\n        y = 2;\n{loop_body}        z = 3;\n}}\n"
        );
        let dir = std::env::temp_dir().join(format!("aph-loop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spu_recomp.c");
        std::fs::write(&path, &text).unwrap();
        let sha = acit_lift::sha256_hex(loop_body.as_bytes());
        assert!(super::patch_native_loop(&path, "job_X", 0xEE0, "aph_k", None, None, "0").is_err());
        super::patch_native_loop(&path, "job_X", 0xEE0, "aph_k", None, None, &sha).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        let call = out.find("if (aph_k(SPU_LS_BASE(ctx)").unwrap();
        assert!(out.find("        y = 2;").unwrap() < call);
        assert!(call < out.find("\nloc_00000EE0:").unwrap());
        assert!(out.contains("goto loc_00000EE0; }\naph_after_00000EE0:;\n        z = 3;"));
        assert!(out.contains("goto aph_after_00000EE0; }"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_native_function_is_entered_at_its_wrapper() {
        let region = "static void job_X_spu_region_00000270(spu_context* SPU_RESTRICT ctx, uint32_t entry) {\n        x = 1;\n        SPU_RET(ctx);\n}\n";
        let wrapper = "void job_X_spu_func_00000270(spu_context* SPU_RESTRICT ctx) {\n    job_X_spu_region_00000270(ctx, 0x270u);\n}\n";
        let dir = std::env::temp_dir().join(format!("aph-func-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spu_recomp.c");
        std::fs::write(&path, format!("{region}\n{wrapper}")).unwrap();
        let sha = acit_lift::sha256_hex(region.replace("job_X", "JOB").as_bytes());
        assert!(super::patch_native_func(&path, "job_X", 0x270, "aph_f", "0").is_err());
        super::patch_native_func(&path, "job_X", 0x270, "aph_f", &sha).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains("void job_X_spu_func_00000270(spu_context* SPU_RESTRICT ctx) {\n    /* Aphelion: this function runs in Rust (crates/engine, aph_f). */\n    { extern int aph_f(uint8_t*, uint32_t*, uint32_t); if (aph_f(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) SPU_RET(ctx); }\n    job_X_spu_region_00000270(ctx, 0x270u);\n}\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_crlf_checkout_hashes_as_lf() {
        let funcs = "void sub_X_spu_func_00010F70(spu_context* SPU_RESTRICT ctx) {\n        x = 1;\n}\n\nvoid sub_X_spu_func_00011000(spu_context* SPU_RESTRICT ctx) {\n        y = 2;\n}\n";
        let region = "static void job_X_spu_region_00000270(spu_context* SPU_RESTRICT ctx, uint32_t entry) {\n        x = 1;\n}\n";
        let crlf = |s: &str| s.replace('\n', "\r\n");
        let sub = |t: &str| super::sub_func_sha(t.as_bytes(), "sub_X", 0x10F70, 0x11000);
        let reg = |t: &str| super::region_sha(t.as_bytes(), "job_X", 0x270);
        assert!(sub(funcs).is_some());
        assert_eq!(sub(&crlf(funcs)), sub(funcs));
        assert!(reg(region).is_some());
        assert_eq!(reg(&crlf(region)), reg(region));
    }

    #[test]
    fn modules_that_start_alike_are_told_apart_where_they_differ() {
        // The first function ends at 0x60, as BD5500's and BD6300's do.
        let shared = vec![7u8; 0x580];
        let with = |at: usize, x: u8| {
            let mut m = shared.clone();
            m[at] = x;
            m
        };
        let (one, two, three) = (with(0x60, 1), with(0x60, 2), with(0x373, 3));
        let all = [&one[..], &two, &three];
        let at = |i| super::anchor(&all, i).unwrap();
        assert_eq!([at(0), at(1), at(2)], [0x60, 0x60, 0x60]);
        let all = [&one[..], &three, &shared[..0x100]];
        let at = |i| super::anchor(&all, i).unwrap();
        assert_eq!([at(0), at(1)], [0x60, 0x370]);
        assert!(super::anchor(&[&one, &one], 0).is_err());
    }

    #[test]
    fn a_module_function_is_entered_with_its_frame() {
        let funcs = "void sub_X_spu_func_00010F70(spu_context* SPU_RESTRICT ctx) {\n        x = 1;\n        { SPU_TRAMP_OF(ctx) = sub_X_spu_func_00011000; return; }\n}\n\nvoid sub_X_spu_func_00011000(spu_context* SPU_RESTRICT ctx) {\n        y = 2;\n        SPU_RET(ctx);\n}\n";
        let dir = std::env::temp_dir().join(format!("aph-sub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spu_recomp.c");
        let next = "\nvoid sub_X_spu_func_00011100(spu_context* SPU_RESTRICT ctx) {\n}\n";
        std::fs::write(&path, funcs.to_owned() + next).unwrap();
        let sha = acit_lift::sha256_hex(funcs.replace("sub_X", "JOB").as_bytes());
        let patch = |s| super::patch_sub_func(&path, &("sub_X", 0x10F70, 0x11000, "aph_f", s));
        assert!(patch("0").is_err());
        patch(&sha).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.starts_with("void sub_X_spu_func_00010F70(spu_context* SPU_RESTRICT ctx) {\n    /* Aphelion: this function runs in Rust (crates/engine, aph_f). */\n    { extern int aph_f(uint8_t*, uint32_t*, uint32_t); if (aph_f(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->ls_delta + (uint32_t)ctx->reloc_delta)) { SPU_RET(ctx); } }\n        x = 1;\n"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_head_kernel_is_called_on_every_trip_and_can_leave_as_the_loop_does() {
        let leave = "ctx->pc = 0x2288; SPU_TRAMP_OF(ctx) = job_X_spu_func_00002288; return;";
        let loop_body = format!(
            "loc_000010B4:\n        if (ctx->int_enable && (ctx->event_status & ctx->event_mask)) {{ return; }}\n        x = 1;\n        if (s._u32[0] == 0) {{ {leave} }}\n        if (r._u32[0] == 0) {{ goto loc_000010B4; }}\n"
        );
        let text = format!("        y = 2;\n{loop_body}loc_00001230:\n        z = 3;\n");
        let dir = std::env::temp_dir().join(format!("aph-head-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spu_recomp.c");
        std::fs::write(&path, &text).unwrap();
        let sha = acit_lift::sha256_hex(loop_body.replace("job_X", "JOB").as_bytes());
        let patch = |to| {
            super::patch_native_loop(
                &path,
                "job_X",
                0x10B4,
                "aph_k",
                Some(0x1230),
                Some(to),
                &sha,
            )
        };
        assert!(patch(0x2000).is_err());
        patch(0x2288).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains(&format!(
            "{{ return; }}\n        /* Aphelion: this loop runs in Rust (crates/engine, aph_k). */\n        {{ extern int aph_k(uint8_t*, uint32_t*, uint32_t); int _aph = aph_k(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable); if (_aph == 1) goto loc_00001230; if (_aph == 2) {{ {leave} }} }}\n        x = 1;\n"
        )));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `APH_LOOP_PATCH_FILE=<a lifted tie render spu_recomp.c>` patches that file's loops in
    /// place, as the lift would (for a replay of a lift made before the loops had kernels).
    #[test]
    fn patch_a_lift_named_by_the_environment() {
        let Some(path) = std::env::var_os("APH_LOOP_PATCH_FILE") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        for l in super::NATIVE_LOOPS {
            super::patch_native_loop(
                &path,
                "job_B5A280",
                l.label,
                l.kernel,
                l.exit,
                l.head,
                l.sha,
            )
            .unwrap();
        }
    }

    /// `APH_FUNC_PATCH_FILE=<a lifted spu_recomp.c>` and `APH_FUNC_PATCH_JOB=<its job name>`
    /// route that file's functions with kernels in [`super::NATIVE_FUNCS`] through them in
    /// place, as the lift would (for a replay of a lift made before they had kernels).
    #[test]
    fn patch_functions_of_a_lift_named_by_the_environment() {
        let (Some(path), Some(job)) = (
            std::env::var_os("APH_FUNC_PATCH_FILE"),
            std::env::var("APH_FUNC_PATCH_JOB").ok(),
        ) else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let text = std::fs::read_to_string(&path).unwrap();
        for &(_, entry, kernel, sha) in super::NATIVE_FUNCS {
            if text.contains(&format!("static void {job}_spu_region_{entry:08X}(")) {
                super::patch_native_func(&path, &job, entry, kernel, sha).unwrap();
            }
        }
        for f in super::NATIVE_SUB_FUNCS.iter().filter(|f| f.0 == job) {
            super::patch_sub_func(&path, f).unwrap();
        }
    }

    #[test]
    fn the_narrow_mesh_path_is_entered_at_0x9948() {
        let region = |e: u32, body: &str| {
            format!(
                "static void job_X_spu_region_{e:08X}(spu_context* SPU_RESTRICT ctx, uint32_t entry) {{\n{body}}}\n"
            )
        };
        let check = "loc_00009948:\n        if (ctx->int_enable && (ctx->event_status & ctx->event_mask)) { ctx->pc = 0x9948; SPU_TRAMP_OF(ctx) = job_X_spu_func_00009948; return; }\n";
        let ret = "        ctx->gpr[0] = spu_link(0x9BC0); { int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; job_X_spu_func_0000CCE8(ctx); spu_drain_call(ctx, 0x9BC0); ctx->host_depth--; spu_img_restore(ctx, _si); }\n";
        let text = region(
            0x9708,
            &format!("{check}        x = 1;\n{ret}        y = 2;\n"),
        );
        let sha = acit_lift::sha256_hex(text.replace("job_X", "JOB").as_bytes());
        let dir = std::env::temp_dir().join(format!("aph-mesh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("spu_recomp.c");
        std::fs::write(&path, &text).unwrap();
        let sha: &'static str = sha.leak();
        let at = |regions| super::MeshPath {
            regions,
            ..super::NARROW_MESH_PATHS[0]
        };
        assert!(super::patch_narrow_mesh(&path, "job_X", &at(&[(0x9708, "0")])).is_err());
        super::patch_narrow_mesh(&path, "job_X", &at(vec![(0x9708, sha)].leak())).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains(&format!("{check}        /* Aphelion: up to 0x9BC0 this runs in Rust (crates/engine, aph_narrow_mesh). */\n        {{ extern int aph_narrow_mesh(uint8_t*, uint32_t*, uint32_t); if (aph_narrow_mesh(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) goto aph_after_00009BC0; }}\n        x = 1;\n{ret}aph_after_00009BC0:;\n        {{ extern int aph_narrow_mesh_check(uint8_t*, uint32_t*, uint32_t); aph_narrow_mesh_check(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, 0); }}\n        y = 2;\n")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_lift_stops_the_run() {
        assert!(lifted("job_B9B580", true).is_ok());
        let error = lifted("job_B9B580", false).unwrap_err().to_string();
        assert!(
            error.contains("job_B9B580: lifter FAILED; registry unchanged"),
            "{error}"
        );
    }

    #[test]
    fn the_bounds_batch_goes_through_its_kernel() {
        let dir = std::env::temp_dir().join(format!("lift-spu-jobs-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spu_recomp.c");
        let lifted_fn = "void job_B89800_spu_func_00000168(spu_context* SPU_RESTRICT ctx) {\n    job_B89800_spu_region_00000168(ctx, 0x168u);\n}\n";
        std::fs::write(
            &p,
            format!("static int x;\n{lifted_fn}\nvoid other(void) {{}}\n"),
        )
        .unwrap();
        super::patch_native_batch(&p, "job_B89800", 0x168, "aph_moby_bounds").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("const int aph = aph_moby_bounds_batch(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable);"));
        assert!(text.contains("    if (aph == 1) SPU_RET(ctx);\n    if (aph == 3) { ctx->stop_code = 0x3FFFu; ctx->status = SPU_STATUS_STOPPED_BY_STOP; spu_stop(ctx); return; }\n    const uint32_t aph_ret = ctx->gpr[0]._u32[0];\n    job_B89800_spu_region_00000168(ctx, 0x168u);\n    if (aph == 2) {\n        if (SPU_TRAMP_OF(ctx)) spu_drain_call(ctx, aph_ret);\n        aph_moby_bounds_check("));
        assert!(text.ends_with("void other(void) {}\n"));
        // Patched once, the old body is gone, so a second patch is an error, not a double hook.
        assert!(super::patch_native_batch(&p, "job_B89800", 0x168, "aph_moby_bounds").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_batch_lifted_in_one_piece_keeps_its_body_beside_the_kernel() {
        let dir = std::env::temp_dir().join(format!("lift-spu-whole-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spu_recomp.c");
        let lifted_fn = "void job_B5E400_spu_func_00000E50(spu_context* SPU_RESTRICT ctx) {\n        if (x) {\n        y();\n        }\nloc_00000E60:\n        SPU_RET(ctx);\n}\n";
        std::fs::write(
            &p,
            format!("static int x;\n{lifted_fn}\nvoid other(void) {{}}\n"),
        )
        .unwrap();
        super::patch_native_batch(&p, "job_B5E400", 0xE50, "aph_dust").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("static int x;\nstatic void job_B5E400_spu_lifted_00000E50(spu_context* SPU_RESTRICT ctx) {\n        if (x) {\n        y();\n        }\nloc_00000E60:\n        SPU_RET(ctx);\n}\nextern int aph_dust_batch("));
        assert!(text.contains("aph_ret = ctx->gpr[0]._u32[0];\n    job_B5E400_spu_lifted_00000E50(ctx);\n    if (aph == 2) {"));
        assert!(text.ends_with("    }\n}\n\nvoid other(void) {}\n"));
        assert!(super::patch_native_batch(&p, "job_B5E400", 0xE50, "aph_dust").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_contact_command_can_hand_over_to_the_lifted_code() {
        let dir = std::env::temp_dir().join(format!("lift-spu-call-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spu_recomp.c");
        std::fs::write(&p, "void job_B8A980_spu_func_0000F830(spu_context* SPU_RESTRICT ctx) {\n    job_B8A980_spu_region_0000F830(ctx, 0xF830u);\n}\n").unwrap();
        super::patch_native_batch(&p, "job_B8A980", 0xF830, "aph_contact_command").unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("spu_stop(ctx); return; }\n    if (aph > 3) { ctx->pc = (uint32_t)aph; SPU_TRAMP_OF(ctx) = spu_indirect_branch; return; }\n    const uint32_t aph_ret = ctx->gpr[0]._u32[0];\n    job_B8A980_spu_region_0000F830(ctx, 0xF830u);"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_recorded_function_wraps_whatever_body_it_has() {
        let dir = std::env::temp_dir().join(format!("lift-spu-rec-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spu_recomp.c");
        let lifted_fn = "void job_B89800_spu_func_00000168(spu_context* SPU_RESTRICT ctx) {\n    job_B89800_spu_region_00000168(ctx, 0x168u);\n}\n";
        std::fs::write(&p, format!("static int x;\n{lifted_fn}")).unwrap();
        // Kernel first, then the recorder around it, as main_jobs does.
        super::patch_native_batch(&p, "job_B89800", 0x168, "aph_moby_bounds").unwrap();
        super::patch_record(&p, "job_B89800", 0x168, 0, false).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("aph_record_begin(0, ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) {\n        job_B89800_spu_func_00000168_body(ctx);\n        aph_record_end(0,"));
        assert!(text.contains("static void job_B89800_spu_func_00000168_body(spu_context* SPU_RESTRICT ctx) {\n    /* Aphelion: this function runs in Rust"));
        assert_eq!(text.matches("aph_moby_bounds_batch(ctx").count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_tail_recorded_function_drains_its_jump_before_the_run_ends() {
        let dir = std::env::temp_dir().join(format!("lift-spu-tail-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("spu_recomp.c");
        let lifted_fn = "void job_B9B580_spu_func_000006E0(spu_context* SPU_RESTRICT ctx) {\n    job_B9B580_spu_region_000006E0(ctx, 0x6E0u);\n}\n";
        std::fs::write(&p, lifted_fn).unwrap();
        super::patch_record(&p, "job_B9B580", 0x6E0, 3, true).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("const uint32_t aph_ret = ctx->gpr[0]._u32[0];\n        job_B9B580_spu_func_000006E0_body(ctx);\n        if (SPU_TRAMP_OF(ctx)) spu_drain_call(ctx, aph_ret);\n        aph_record_end(3,"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
