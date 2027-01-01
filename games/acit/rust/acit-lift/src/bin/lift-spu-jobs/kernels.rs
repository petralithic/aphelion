//! Rust kernels in the lifted jobs: whole job functions, recorded functions and hot loops.

use super::*;

/// Each job with a Rust kernel: the first word of its GUID header, the SHA-256 of its image,
/// the lifted function the kernel takes over and the kernel. The kernels hard-code the job's
/// local store layout and constants, so a job with the right GUID but any other image fails
/// the lift instead of running the wrong kernel. The images are byte-identical in 1.00 and
/// 1.20.
pub(super) const NATIVE_JOBS: &[([u8; 4], &str, u32, &str)] = &[
    // moby bounds, batch function
    (
        [0x42, 0x9D, 0xE0, 0x02],
        "fca3aec6c1c2507902a57e4c01ff72624bfee222ddacc94e49456c2d77f6297b",
        0x168,
        "aph_moby_bounds",
    ),
    // transform constants, main
    (
        [0x43, 0xF0, 0x06, 0x02],
        "af390574cf0b5cd8f3c048d4972611cd5ff32908abf93a252ab329d8c36fb0bc",
        0x168,
        "aph_xform_consts",
    ),
    // broad-phase collision, static hierarchy query
    (
        [0x42, 0x48, 0xD6, 0x02],
        "3a8d6ed554d2f7557c15b092ff3e3f4e6ff8e9a7838ce151c928d1d222236280",
        0x4B80,
        "aph_collide_static",
    ),
    // broad-phase collision, one command with both its queries
    (
        [0x42, 0x48, 0xD6, 0x02],
        "3a8d6ed554d2f7557c15b092ff3e3f4e6ff8e9a7838ce151c928d1d222236280",
        0x1128,
        "aph_collide_command",
    ),
    // narrow-phase collision, one command with its contact tests
    (
        NARROW_MESH_GUID,
        "ceb82f13db5e3ad95ea8180b02398c30e274f691373f733ee2c333594e49a66e",
        0xF830,
        "aph_contact_command",
    ),
    // render matrices, main
    (
        [0x42, 0x44, 0xAA, 0x02],
        "6557b0cf949b996b2944a46eff0e930645248636fafe86d85ee4d82e1c58d08f",
        0x168,
        "aph_render_mats",
    ),
    // tie render, main
    (
        [0x42, 0xF5, 0x82, 0x02],
        "90e9ad988ec3f02cc9488027d92928db1a206d4f02a762ab4f88b6c98ae87dc9",
        0x818,
        "aph_tie_render",
    ),
    // moby prerender, main
    (
        [0x43, 0x0F, 0x56, 0x02],
        "e10da1c0c32110503c7f0fde27dd888f12c74c7a32642033a3ec191794508925",
        0x14A0,
        "aph_moby_prerender",
    ),
    // vertex transform, main
    (
        [0x42, 0xCE, 0x3A, 0x02],
        "c54563089cecb2c91f2cf67fb2e5075544b41f653f6d361b78a8adfdef3b14e8",
        0x900,
        "aph_vtx_job",
    ),
    // record sort, main
    (
        [0x43, 0x19, 0x20, 0x02],
        "a1df1ef873c6e81fdca542fbd111b18dec69d1a532596ac3cb6dfc1d4de6e845",
        0x760,
        "aph_record_sort",
    ),
    // water caustics, main
    (
        [0x43, 0xFB, 0x64, 0x02],
        "0f9be891ab4ac641a69b5959112f5366a3e5cfa7439668b88c8448b191b0d406",
        0x818,
        "aph_caustics",
    ),
    // wavy meshes, main
    (
        [0x43, 0x15, 0x0E, 0x02],
        "014fdadfc557f235e44ee86f3042edf3c33199badbddca42585d4be99a3bd067",
        0x15A8,
        "aph_wavy_mesh",
    ),
    // particles, main
    (
        [0x43, 0x60, 0xB2, 0x02],
        "f221c1d15d2662686bdba9200971f2e205fbebab13e3b2fffc29e0f1d4f7fb8f",
        0xD9C0,
        "aph_particles",
    ),
    // physics, main
    (
        [0x43, 0x3D, 0x36, 0x02],
        "b9690bbadb35f173836d7283470b571c22338e48d7d6645e29e80e7d5f199f6d",
        0xB288,
        "aph_physics",
    ),
    // moving parts, main
    (
        [0x43, 0xBA, 0xE6, 0x02],
        "7c2a79292f59ba289ba5701b1db4b6f9875e577a8ed9130c9dc7762d89a26a77",
        0x1380,
        "aph_joints",
    ),
    // dust in the air, main
    (
        [0x43, 0x9E, 0x4A, 0x02],
        "e9a7a8c7d45ce3bef466ee101b68f1b238629da75af430b90fa1b3c243f01c73",
        0xE50,
        "aph_dust",
    ),
    // animation, main
    (
        [0x42, 0xA6, 0xE0, 0x02],
        "e2371e9679eee84497d218b399ac03e1c617f59ab756366f4291f9f78925b4f5",
        0x3078,
        "aph_skeleton",
    ),
    // cloth and other loose parts, main
    (
        [0x43, 0x7E, 0x50, 0x02],
        "72d07df5132f9d55fcdd631f8e51d4f56cf1d365a10d3ca0ced3f9a7253e7806",
        0x3778,
        "aph_cloth",
    ),
    // blended shapes and moving textures, main
    (
        [0x43, 0x46, 0xCE, 0x02],
        "1e07e53bb3de0ca15c59c1c41ef8f0bd22d96ee9d229003aa0329297654203ad",
        0x1DC8,
        "aph_shapes",
    ),
    // effects with programs of their own, main
    (
        [0x43, 0x1A, 0xFA, 0x02],
        "c07b53fae8a436a4d6ff067b3b46cdb3d2c7a2591e1415ccc57bdbfd57497a2f",
        0x1E8,
        "aph_effects",
    ),
    // which ragdolls and objects physics works out together, main
    (
        [0x43, 0xF5, 0xDC, 0x02],
        "4acd09326680c1b541d414ceab6a1941bfa390935b30b7da2e57f3b5ff3218fc",
        0x5610,
        "aph_groups",
    ),
    // which way the things that walk go, main
    (
        [0x43, 0x72, 0xFE, 0x02],
        "ffc6791ed4c6aa941921ee30860a61d66c729dc05d793546f3f16c9531ea4a42",
        0x4B58,
        "aph_walkers",
    ),
    // the sea, main
    (
        [0x42, 0x06, 0x14, 0x02],
        "b4cc93c68f98d909148fccb4e0a9affea91ba4ad5d87d0f48d6c300fbdcf4bcc",
        0x1_1E78,
        "aph_sea",
    ),
];

/// The same for the game's SPU programs that are ELF images: the start of their lift's folder, their
/// number among [`ELF_OVERLAYS`], the SHA-256 of their code, the function and the kernel.
pub(super) const NATIVE_IMAGES: &[(&str, usize, &str, u32, &str)] = &[
    // the sound's voices, up to eight (nextsynth)
    ("spu_0001_at_", 0, NEXTSYNTH, 0x83F8, "aph_voices"),
    // its last step
    ("spu_0001_at_", 0, NEXTSYNTH, 0x8960, "aph_output"),
    // the reverb, but for how it is started and saved (lr1)
    ("spu_0002_at_", 1, REVERB, 0xC3E0, "aph_reverb"),
];
const NEXTSYNTH: &str = "3777cc31da011b1e23080376466a7278ea576bd96d01c509988d45541cd78571";
const REVERB: &str = "d1b9e6c64da6744c633ee529371c6b503ab88d994df9aaeb259f35d81675eeba";

/// The kernels of [`NATIVE_JOBS`] that can leave the rest of a run to the lifted code: any other
/// answer from `<kernel>_batch` is the address where that goes on. It is a jump, not a call: the
/// runtime can drop every host frame of an SPU thread, so none may wait for lifted code.
const HANDS_OVER: &[&str] = &["aph_contact_command"];

/// A loop inside a lifted job function that runs in Rust (crates/engine,
/// aphelion_engine::jobs). The kernel reproduces the loop's lifted text exactly, so a lift whose
/// loop text differs (a lifter or image change) fails instead of calling a kernel that no
/// longer matches.
pub(super) struct NativeLoop {
    /// The first word of the job's GUID header.
    pub(super) guid: [u8; 4],
    /// The loop's label.
    pub(super) label: u32,
    pub(super) kernel: &'static str,
    /// Where the lifted code goes on after the loop: a label, or None for the line after its
    /// back edge.
    pub(super) exit: Option<u32>,
    /// The SHA-256 of the loop's lifted text, from its label through its back edge.
    pub(super) sha: &'static str,
    /// Some: called at the top of every trip (after the label's interrupt check) instead of
    /// from the preheader, for a kernel that runs the loop up to a trip that leaves it through
    /// a trampoline to this address (it returns 2, and the call leaves the same way) or hands
    /// the trip to the lifted code (0), which comes back to the label through it.
    pub(super) head: Option<u32>,
}

pub(super) const NATIVE_LOOPS: &[NativeLoop] = &[
    // Tie render: the batch's GETL list and record address array.
    NativeLoop {
        guid: [0x42, 0xF5, 0x82, 0x02],
        label: 0xEE0,
        kernel: "aph_tie_list",
        exit: None,
        head: None,
        sha: "668e99f1a3d7e5538dc2b034d82ed78ad6f25c6cc42e13427d1170144d1a70ae",
    },
    // Tie render: the visibility filter over the gathered records.
    NativeLoop {
        guid: [0x42, 0xF5, 0x82, 0x02],
        label: 0xFC8,
        kernel: "aph_tie_filter",
        exit: Some(0x1050),
        head: None,
        sha: "4e5c340705f6a29df1b4f0b20fb52f79cd77612f9015b21859f7b83f76fc8afe",
    },
    // Tie render: the per-instance frustum and distance cull, up to a straddling instance.
    NativeLoop {
        guid: [0x42, 0xF5, 0x82, 0x02],
        label: 0x10B4,
        kernel: "aph_tie_cull",
        exit: Some(0x1230),
        head: Some(0x2288),
        sha: "33cf36dcebcfc98f04177ded5ec7d07f604fc401e18c72c960505302b86766db",
    },
];

pub(super) fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// The loop at `label` in a lifted job: (start of its label line, end of its back edge line).
pub(super) fn loop_text(text: &[u8], label: u32) -> Option<(usize, usize)> {
    let start = find(text, format!("\nloc_{label:08X}:").as_bytes(), 0)? + 1;
    let back = find(text, format!("goto loc_{label:08X}; }}").as_bytes(), start)?;
    let end = find(text, b"\n", back)? + 1;
    Some((start, end))
}

/// The SHA-256 of a loop's text, line ends as `\n` and the job's name (`job_<address>`, which
/// differs between the disc and update 1.20) as `JOB`.
pub(super) fn loop_sha(text: &[u8], label: u32, job: &str) -> Option<String> {
    let (s, e) = loop_text(text, label)?;
    let body: Vec<u8> = text[s..e].iter().copied().filter(|&c| c != b'\r').collect();
    let body = String::from_utf8_lossy(&body).replace(job, "JOB");
    Some(acit_lift::sha256_hex(body.as_bytes()))
}

/// Route a loop of a lifted job function through its Rust kernel: `<kernel>(ls, gpr,
/// int_enable)` runs the whole loop and returns 1, and the lifted code goes on at `exit`; 0
/// runs the lifted loop. The call goes where the loop's preheader falls into its label, so a
/// back edge never calls it again.
pub(super) fn patch_native_loop(
    path: &Path,
    job: &str,
    label: u32,
    kernel: &str,
    exit: Option<u32>,
    head: Option<u32>,
    sha: &str,
) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let Some((start, end)) = loop_text(&text, label) else {
        return Err(format!(
            "{job}: no loop at 0x{label:X} for {kernel}: review patch_native_loop"
        ));
    };
    let got = loop_sha(&text, label, job).unwrap_or_default();
    if got != sha {
        return Err(format!(
            "{job}: the loop at 0x{label:X} is {got}, not {sha}: check {kernel} against it first"
        ));
    }
    let after = match exit {
        Some(l) => format!("loc_{l:08X}"),
        None => format!("aph_after_{label:08X}"),
    };
    let decl = format!("extern int {kernel}(uint8_t*, uint32_t*, uint32_t);");
    let args = "SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable";
    let note =
        format!("        /* Aphelion: this loop runs in Rust (crates/engine, {kernel}). */{eol}");
    let call = match head {
        None => format!("{note}        {{ {decl} if ({kernel}({args})) goto {after}; }}{eol}"),
        Some(t) => {
            let leave =
                format!("ctx->pc = 0x{t:X}; SPU_TRAMP_OF(ctx) = {job}_spu_func_{t:08X}; return;");
            if !acit_lift::contains(&text[start..end], leave.as_bytes()) {
                return Err(format!(
                    "{job}: the loop at 0x{label:X} never leaves for 0x{t:X}: review {kernel}"
                ));
            }
            format!(
                "{note}        {{ {decl} int _aph = {kernel}({args}); if (_aph == 1) goto {after}; if (_aph == 2) {{ {leave} }} }}{eol}"
            )
        }
    };
    let mut out = text[..start].to_vec();
    if head.is_some() {
        // After the label and its interrupt check.
        let Some(at) = find(&text, b"\n", start).and_then(|l| find(&text, b"\n", l + 1)) else {
            return Err(format!(
                "{job}: the loop at 0x{label:X} has no head for {kernel}"
            ));
        };
        out.extend_from_slice(&text[start..=at]);
        out.extend_from_slice(call.as_bytes());
        out.extend_from_slice(&text[at + 1..end]);
    } else {
        out.extend_from_slice(call.as_bytes());
        out.extend_from_slice(&text[start..end]);
    }
    if exit.is_none() {
        out.extend_from_slice(format!("{after}:;{eol}").as_bytes());
    }
    out.extend_from_slice(&text[end..]);
    acit_lift::write(path, &out)
}

/// The same for the game's SPU programs that are ELF images, by the start of their lift's folder.
pub(super) const RECORDED_IMAGES: &[(&str, u32, u32)] = &[
    ("spu_0001_at_", 0x4080, 26), // the sound's voices (nextsynth), the whole job
    ("spu_0002_at_", 0x4080, 27), // its reverb (lr1), the whole job
];

/// Job functions the replay recorder can capture (`APH_RECORD`, crates/engine/src/record.rs):
/// the first word of the job's GUID header, the function and the recorder's job number
/// (`aphelion_engine::replay::Job`), and whether the run goes on through the function's tail
/// jump (a pending trampoline at its return) before the recorder ends it.
pub(super) const RECORDED: &[([u8; 4], u32, u32, bool)] = &[
    ([0x42, 0x9D, 0xE0, 0x02], 0x168, 0, false), // moby bounds, batch function
    ([0x43, 0xF0, 0x06, 0x02], 0x168, 1, false), // transform constants, main
    ([0x42, 0x48, 0xD6, 0x02], 0x4B80, 2, false), // broad-phase collision, static query
    // Broad-phase collision, the job's start: 0x6E0 ends in a jump to 0x3460, the update
    // ring, so a run is the descriptor, the scene, the restore and the ring together.
    ([0x42, 0x48, 0xD6, 0x02], 0x6E0, 3, true),
    // Broad-phase collision, one update ring record (0x1D08, called from 0x3460 per slot).
    ([0x42, 0x48, 0xD6, 0x02], 0x1D08, 4, false),
    // Broad-phase collision, one command (0x1128, called from the job's loop at 0x18A0): its
    // control-line exchange is recorded through the lock-line commands and channel reads.
    ([0x42, 0x48, 0xD6, 0x02], 0x1128, 5, true),
    // Narrow-phase collision (job_B8A980), one command (0xF830, called from its loop at
    // 0x1040C): the work items from the broad lane, the callbacks, the result and done bit.
    ([0x43, 0x59, 0x34, 0x02], 0xF830, 6, true),
    // Tie render (job_B5A280), the whole job: crt0 calls the main function 0x818 once. Its
    // body spans several lifted regions joined by tail jumps, so `tail`.
    ([0x42, 0xF5, 0x82, 0x02], 0x818, 7, true),
    // Moby prerender (job_B5FC80), the whole job: crt0 calls the main function 0x14A0 once.
    ([0x43, 0x0F, 0x56, 0x02], 0x14A0, 8, true),
    // Vertex transform (job_AFA200), the whole job: the main function 0x900, whose body spans
    // several lifted regions joined by tail jumps, so `tail`.
    ([0x42, 0xCE, 0x3A, 0x02], 0x900, 9, true),
    // Vertex transform, its two hot leaves: the vertex loop 0x120 (called from 0xF30) and the
    // triangle cull 0x3D0 (called from 0x1098).
    ([0x42, 0xCE, 0x3A, 0x02], 0x120, 10, false),
    ([0x42, 0xCE, 0x3A, 0x02], 0x3D0, 11, false),
    // Record sort (job_BA8800), the whole job: crt0 calls the main function 0x760 once.
    ([0x43, 0x19, 0x20, 0x02], 0x760, 12, true),
    // Water caustics (job_BA7C00), the whole job: crt0 calls the main function 0x818 once.
    ([0x43, 0xFB, 0x64, 0x02], 0x818, 13, true),
    // Wavy meshes (job_B61B00), the whole job: crt0 calls the main function 0x15A8 once.
    ([0x43, 0x15, 0x0E, 0x02], 0x15A8, 14, true),
    // Particles (job_B68E80), the whole job: crt0 jumps to the main function 0xD9C0 once.
    ([0x43, 0x60, 0xB2, 0x02], 0xD9C0, 15, true),
    // Physics (job_B39700), the whole job: the main function 0xB288.
    ([0x43, 0x3D, 0x36, 0x02], 0xB288, 16, true),
    // Moving parts (job_B87D00), the whole job: crt0 jumps to the main function 0x1380 once.
    ([0x43, 0xBA, 0xE6, 0x02], 0x1380, 17, true),
    // Dust in the air (job_B5E400), the whole job: crt0 jumps to the main function 0xE50 once.
    ([0x43, 0x9E, 0x4A, 0x02], 0xE50, 18, true),
    // Animation (job_BB3980), the whole job: crt0 jumps to the main function 0x3078 once.
    ([0x42, 0xA6, 0xE0, 0x02], 0x3078, 19, true),
    // Cloth (job_B55980), the whole job: crt0 jumps to the main function 0x3778 once.
    ([0x43, 0x7E, 0x50, 0x02], 0x3778, 20, true),
    // Shapes (job_BAEB80), the whole job: crt0 jumps to the main function 0x1DC8 once.
    ([0x43, 0x46, 0xCE, 0x02], 0x1DC8, 21, true),
    // Effects with programs of their own (job_BA9700), the whole job: crt0 calls the main function
    // 0x1E8 once.
    ([0x43, 0x1A, 0xFA, 0x02], 0x1E8, 22, true),
    // Physics groups (job_B25480), the whole job: crt0 jumps to the main function 0x5610 once.
    ([0x43, 0xF5, 0xDC, 0x02], 0x5610, 23, true),
    // Which way things walk (job_B18180), the whole job: crt0 jumps to 0x4B58 once.
    ([0x43, 0x72, 0xFE, 0x02], 0x4B58, 24, true),
    // The sea (job_B04E80), the whole job: crt0 jumps to the main function 0x11E78 once.
    ([0x42, 0x06, 0x14, 0x02], 0x11E78, 25, true),
];

/// Wrap a lifted job function so the replay recorder sees each run: its entry state, every
/// GET and PUT (through the runtime's transfer hook) and its exit state. The function's body
/// moves to `<name>_body`, so this composes with [`patch_native_batch`] in either order. With
/// recording off (the default) a run costs one relaxed load and a predicted branch.
///
/// With `tail`, a recorded run that returns with a trampoline pending (a tail jump into
/// another function) drains it to the run's return address before the recorder ends it, as
/// the caller's own `spu_drain_call` would right after: the run then covers the jumped-to
/// function too, and the caller's drain finds nothing left to do.
pub(super) fn patch_record(path: &Path, job: &str, entry: u32, id: u32, tail: bool) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let name = format!("{job}_spu_func_{entry:08X}");
    let head = format!("void {name}(spu_context* SPU_RESTRICT ctx) {{");
    if !acit_lift::contains(&text, head.as_bytes()) {
        return Err(format!(
            "{job}: no function 0x{entry:X} to record: review patch_record"
        ));
    }
    let new = [
        "extern int g_aph_record;".to_string(),
        "extern int aph_record_begin(int, void*, const uint8_t*, const uint32_t*, uint32_t);"
            .to_string(),
        "extern void aph_record_end(int, const uint8_t*, const uint32_t*, int);".to_string(),
        format!("static void {name}_body(spu_context* SPU_RESTRICT ctx);"),
        head.clone(),
        "    /* Aphelion: APH_RECORD records runs for the replay benchmarks (docs/replay-benchmarks.md). */"
            .to_string(),
        format!(
            "    if (__builtin_expect(__atomic_load_n(&g_aph_record, __ATOMIC_RELAXED) != 0, 0) &&\n        aph_record_begin({id}, ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) {{"
        ),
        if tail {
            format!(
                "        const uint32_t aph_ret = ctx->gpr[0]._u32[0];\n        {name}_body(ctx);\n        if (SPU_TRAMP_OF(ctx)) spu_drain_call(ctx, aph_ret);"
            )
        } else {
            format!("        {name}_body(ctx);")
        },
        // A run that left through a pending cross-function transfer hasn't finished.
        format!(
            "        aph_record_end({id}, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, SPU_TRAMP_OF(ctx) != 0);"
        ),
        "        return;".to_string(),
        "    }".to_string(),
        format!("    {name}_body(ctx);"),
        "}".to_string(),
        format!("static void {name}_body(spu_context* SPU_RESTRICT ctx) {{"),
    ]
    .join(eol);
    acit_lift::write(
        path,
        &acit_lift::replace_first(&text, head.as_bytes(), new.as_bytes()),
    )
}

/// Route a lifted job function through its Rust kernel (crates/engine, aphelion_engine::jobs;
/// crates/engine/src/bridge.rs). `<kernel>_batch` returns 1 when it ran the function, 0 to
/// run the lifted code, 2 to run the lifted code and then have `<kernel>_check` compare, and
/// 3 when the SPU stops where the job's own checks stop it (a tripped DMA guard, a gather past
/// its buffer: `stop 0x3FFF` in every job with a kernel).
pub(super) fn patch_native_batch(path: &Path, job: &str, entry: u32, kernel: &str) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let head = format!("void {job}_spu_func_{entry:08X}(spu_context* SPU_RESTRICT ctx) {{");
    let old = [
        head.clone(),
        format!("    {job}_spu_region_{entry:08X}(ctx, 0x{entry:X}u);"),
        "}".to_string(),
    ]
    .join(eol)
        + eol;
    // A function with no other way in has its body right there: it moves to a function of its own.
    let whole = !acit_lift::contains(&text, old.as_bytes());
    let taken = acit_lift::contains(&text, format!("{kernel}_batch(").as_bytes());
    let end = format!("{eol}}}{eol}");
    let body = find(&text, head.as_bytes(), 0)
        .and_then(|s| Some((s, find(&text, end.as_bytes(), s)? + end.len())));
    let Some((start, stop)) = body.filter(|_| !taken) else {
        return Err(format!(
            "{job}: function 0x{entry:X} has changed: review patch_native_batch"
        ));
    };
    let lifted = format!("{job}_spu_lifted_{entry:08X}");
    let run = if whole {
        format!("    {lifted}(ctx);")
    } else {
        format!("    {job}_spu_region_{entry:08X}(ctx, 0x{entry:X}u);")
    };
    let new = [
        format!("extern int {kernel}_batch(void*, uint8_t*, uint32_t*, uint32_t);"),
        format!("extern void {kernel}_check(void*, const uint8_t*, const uint32_t*);"),
        head.clone(),
        "    /* Aphelion: this function runs in Rust (crates/engine/src/bridge.rs). */".to_string(),
        format!(
            "    const int aph = {kernel}_batch(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable);"
        ),
        "    if (aph == 1) SPU_RET(ctx);".to_string(),
        // The kernel stopped where the job's own checks stop the SPU (a DMA guard, a gather past
        // its buffer): stop the same way (stop 0x3FFF, as in job_B89800 0x1050/0x1080 and job_B63680).
        "    if (aph == 3) { ctx->stop_code = 0x3FFFu; ctx->status = SPU_STATUS_STOPPED_BY_STOP; spu_stop(ctx); return; }".to_string(),
        if HANDS_OVER.contains(&kernel) {
            "    if (aph > 3) { ctx->pc = (uint32_t)aph; SPU_TRAMP_OF(ctx) = spu_indirect_branch; return; }".to_string() + eol
        } else {
            String::new()
        } + "    const uint32_t aph_ret = ctx->gpr[0]._u32[0];",
        run,
        // A body that goes on in another region has only got as far as the jump: run the rest
        // before comparing.
        "    if (aph == 2) {".to_string(),
        "        if (SPU_TRAMP_OF(ctx)) spu_drain_call(ctx, aph_ret);".to_string(),
        format!("        {kernel}_check(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32);"),
        "    }".to_string(),
        "}".to_string(),
    ]
    .join(eol)
        + eol;
    if !whole {
        return acit_lift::write(
            path,
            &acit_lift::replace_first(&text, old.as_bytes(), new.as_bytes()),
        );
    }
    let head_end = start + head.len();
    let own = format!("static void {lifted}(spu_context* SPU_RESTRICT ctx) {{");
    let parts = [
        &text[..start],
        own.as_bytes(),
        &text[head_end..stop],
        new.as_bytes(),
        &text[stop..],
    ];
    acit_lift::write(path, &parts.concat())
}

/// A whole lifted leaf function in Rust, entered at its wrapper: the first word of the job's
/// GUID header, the function's entry, the kernel and the SHA-256 of its region's lifted text
/// (the job's name as `JOB`). `<kernel>(ls, gpr, int_enable)` returns 1 when it ran the
/// function (it returns, as `SPU_RET`), 0 to run the lifted one.
pub(super) const NATIVE_FUNCS: &[([u8; 4], u32, &str, &str)] = &[
    // Tie render: the box test a straddling instance calls (0x2288).
    (
        [0x42, 0xF5, 0x82, 0x02],
        0x270,
        "aph_tie_box",
        "9ff99a359b9df60abae60576c08b069258ddb22034eb311c0dcc44f51a9c717a",
    ),
    // Narrow-phase collision: the mesh's vertex transform (0x120) and triangle gather (0x380).
    (
        [0x43, 0x59, 0x34, 0x02],
        0x120,
        "aph_narrow_xform",
        "e2e53e93007af3476e7e49b88a9b43885521b3f18b2427439b061aa1f9ba1b50",
    ),
    (
        [0x43, 0x59, 0x34, 0x02],
        0x380,
        "aph_narrow_gather",
        "c9c03d98c4e8ce7507f269b439cde3038cb6398fd7a437005fc7a5964d05089f",
    ),
    // Vertex transform (job_AFA200): the vertex loop (0x120) and triangle cull (0x3D0).
    (
        [0x42, 0xCE, 0x3A, 0x02],
        0x120,
        "aph_vtx_xform",
        "1e395f0eb5683bf1662cb4242ec5d0d1364af0fb5ff6237a0ed595cc38929b25",
    ),
    (
        [0x42, 0xCE, 0x3A, 0x02],
        0x3D0,
        "aph_vtx_cull",
        "2b557b534b2af2e3beebff4f24c3a2538b26cd847a12b537e306980302bce2cf",
    ),
];

/// Functions of relocatable job modules (`--sub` lifts) that run in Rust: the module's lift
/// name, the function's entry, the entry of the last function it tail-calls into (the kernel
/// replaces the run from `entry` through it), the kernel, and the SHA-256 of that run of lifted
/// functions as [`sub_func_sha`] computes it. The lift calls the kernel at the function's head
/// with the module's frame (ls_delta plus reloc_delta); 1 means it ran and the function
/// returns.
pub(super) type SubFunc<'a> = (&'a str, u32, u32, &'a str, &'a str);
pub(super) const NATIVE_SUB_FUNCS: &[SubFunc<'static>] = &[
    // Narrow-phase collision: segment closest points (0x10F70, its tail 0x11000).
    (
        "sub_DBF400_10D00",
        0x10F70,
        0x11000,
        "aph_narrow_closest",
        "c2caedc9f6a9875ceb3fde008a21c9ce27eac4d9215fcf289db3e22311701b77",
    ),
    // Narrow-phase collision: the segment-against-triangles loop (0x10D30 through 0x11044).
    (
        "sub_DBDB00_10D00",
        0x10D30,
        0x11044,
        "aph_narrow_rays",
        "18bd00862ebc4295cb7fb2ab57fa7e0663d5c5afb3cdadaaee93e7a513adb5d2",
    ),
    // The capsule-against-triangles loop, whole (entry 0x10D30 through 0x10E80): its test is
    // the next entry's kernel, called directly.
    (
        "sub_DBF400_10D00",
        0x10D30,
        0x10E80,
        "aph_narrow_tris",
        "154b6216a0ac6493334027a7eb22f3d8fde66d88c91ecfe290d1ccf6f6299823",
    ),
    // The capsule-against-triangle test, whole (0x11190 through 0x114F8; its end 0x11450 is the
    // next entry's kernel, which this one calls). Listed before that entry, which changes 0x11450.
    (
        "sub_DBF400_10D00",
        0x11190,
        0x114F8,
        "aph_narrow_tri",
        "84867d92d15cf23a8b28ba64912f71f0206c2f1fe1d8cc5eeccbc733518e0db3",
    ),
    // The capsule test's end: three of those calls, the axis check and the return (0x11450,
    // its epilogue 0x11418).
    (
        "sub_DBF400_10D00",
        0x11450,
        0x11418,
        "aph_narrow_capsule",
        "c20eb2930947e0f3c715e325930a7e0d0d3edf0ed4768e89c3852d7c53425610",
    ),
    // A moving sphere's path against a sphere (0x12C70 through 0x12E10).
    (
        "sub_DBBB80_11F00",
        0x12C70,
        0x12E10,
        "aph_narrow_sphere",
        "3f7a15b4e997ac4d0422fa3ba2f82087663abe8476002da9f9acf07c49248de7",
    ),
    // The path against a box, whole (0x13410 through 0x13BC8): its corners run the entry above's
    // test and its edges 0x12E40's, in the kernel.
    (
        "sub_DBBB80_11F00",
        0x13410,
        0x13BC8,
        "aph_narrow_box",
        "e0cda532e88e24b277ee042eb5d801d2e6101b0197802b1b82a4ebe4f3f4baa4",
    ),
    // A capsule against a box, whole (0x12B00 through 0x12D78; the kernel also does its call of
    // 0x11E38, which nothing else calls).
    (
        "sub_DBFC80_11580",
        0x12B00,
        0x12D78,
        "aph_narrow_obb",
        "34ebd4302387ecd318bae071573c849007b01ffae1d3d586a5b89a0d9b94c0ef",
    ),
    // The moving sphere against triangles, whole (0x10D30 through 0x11DC4).
    (
        "sub_DBA980_10D00",
        0x10D30,
        0x11DC4,
        "aph_narrow_path",
        "e31f3a62cdaacf205a9545a00f54a1eec297ac06054748e284aa2a7a4a6253ae",
    ),
];

/// The SHA-256 of the lifted functions from the lower of `entry` and `last` through the
/// closing brace of the higher (in address order in the file), with the module's name replaced
/// by "JOB".
pub(super) fn sub_func_sha(text: &[u8], name: &str, entry: u32, last: u32) -> Option<String> {
    let (entry, last) = (entry.min(last), entry.max(last));
    let text = &lf_only(text);
    let head = |e: u32| format!("void {name}_spu_func_{e:08X}(");
    let s = find(text, head(entry).as_bytes(), 0)?;
    let l = find(text, head(last).as_bytes(), s)?;
    let e = find(text, b"\n}\n", l)? + 3;
    let body = String::from_utf8_lossy(&text[s..e]).replace(name, "JOB");
    Some(acit_lift::sha256_hex(body.as_bytes()))
}

/// Route a run of a module's lifted functions through its Rust kernel ([`NATIVE_SUB_FUNCS`]).
pub(super) fn patch_sub_func(
    path: &Path,
    &(name, entry, last, kernel, sha): &SubFunc,
) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let got = sub_func_sha(&text, name, entry, last).unwrap_or_default();
    if got != sha {
        return Err(format!(
            "{name}: functions 0x{entry:X}..0x{last:X} are {got}, not {sha}: check {kernel} against them first"
        ));
    }
    let head = format!("void {name}_spu_func_{entry:08X}(spu_context* SPU_RESTRICT ctx) {{{eol}");
    let new = format!(
        "{head}    /* Aphelion: this function runs in Rust (crates/engine, {kernel}). */{eol}    {{ extern int {kernel}(uint8_t*, uint32_t*, uint32_t); if ({kernel}(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->ls_delta + (uint32_t)ctx->reloc_delta)) {{ SPU_RET(ctx); }} }}{eol}"
    );
    acit_lift::write(
        path,
        &acit_lift::replace_first(&text, head.as_bytes(), new.as_bytes()),
    )
}

/// `text` without carriage returns, so the hashes (and the closing-brace search) are the same
/// for a CRLF checkout.
fn lf_only(text: &[u8]) -> Vec<u8> {
    text.iter().copied().filter(|&c| c != b'\r').collect()
}

/// The SHA-256 of the region function at `entry`, from its head through its closing brace.
pub(super) fn region_sha(text: &[u8], job: &str, entry: u32) -> Option<String> {
    let text = &lf_only(text);
    let head = format!("static void {job}_spu_region_{entry:08X}(");
    let s = find(text, head.as_bytes(), 0)?;
    let e = find(text, b"\n}\n", s)? + 3;
    let body = String::from_utf8_lossy(&text[s..e]).replace(job, "JOB");
    Some(acit_lift::sha256_hex(body.as_bytes()))
}

/// Route a lifted leaf function through its Rust kernel ([`NATIVE_FUNCS`]).
pub(super) fn patch_native_func(
    path: &Path,
    job: &str,
    entry: u32,
    kernel: &str,
    sha: &str,
) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let got = region_sha(&text, job, entry).unwrap_or_default();
    if got != sha {
        return Err(format!(
            "{job}: function 0x{entry:X} is {got}, not {sha}: check {kernel} against it first"
        ));
    }
    let head = format!("void {job}_spu_func_{entry:08X}(spu_context* SPU_RESTRICT ctx) {{");
    let call = format!("    {job}_spu_region_{entry:08X}(ctx, 0x{entry:X}u);");
    let old = [head.clone(), call.clone(), "}".to_string()].join(eol) + eol;
    if !acit_lift::contains(&text, old.as_bytes()) {
        return Err(format!(
            "{job}: function 0x{entry:X} has changed: review patch_native_func"
        ));
    }
    let new = [
        head,
        format!("    /* Aphelion: this function runs in Rust (crates/engine, {kernel}). */"),
        format!(
            "    {{ extern int {kernel}(uint8_t*, uint32_t*, uint32_t); if ({kernel}(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) SPU_RET(ctx); }}"
        ),
        call,
        "}".to_string(),
    ]
    .join(eol)
        + eol;
    acit_lift::write(
        path,
        &acit_lift::replace_first(&text, old.as_bytes(), new.as_bytes()),
    )
}

/// The broad-phase collision job's (4248D602) GUID word, and the SHA-256 of the regions
/// [`patch_bp_pipe`] edits (0x1128, the command; 0x1BF8, the static query's caller) and of the
/// two it relies on staying as read (0x1908, the dynamic query; 0x168, the pick), as
/// [`region_sha`] computes them after the leaf inlining.
pub(super) const BP_PIPE_GUID: [u8; 4] = [0x42, 0x48, 0xD6, 0x02];
const BP_PIPE_ENTRIES: [u32; 4] = [0x1128, 0x1BF8, 0x1908, 0x168];
const BP_PIPE_SHAS: [&str; 4] = [
    "de0f33d6976acb35bdd1ab265e4b4389ccecb478e8713c68e0a89b00a4836d62",
    "d443f34cd6535d9cce9e8033569d1cb8ef70ab769ba4a540fb91f5272a96b2aa",
    "cefdcfc6b820cf7396104d66b0373e83ed65370dbce77b074ef3d1427706b9ef",
    "e64ab5f363fca5096da55de7658c73f45fda2079e7ea0e86efda3f74e759e00b",
];

/// The broad-phase job hands a command to the narrow lane only when it first needs the control
/// line or the work items (crates/engine, `jobs::bp_pipe`): its hand-over loop at 0x12C8 can be
/// deferred (`aph_bp_defer`), the static query writes to a staging area while it is
/// (`aph_bp_items`), and the hand-over runs (`aph_bp_flush`) right after the query, at 0x13FC,
/// and at the heads of 0x1908 and 0x168.
pub(super) fn patch_bp_pipe(path: &Path, job: &str) -> Result<()> {
    use acit_lift::splice;
    let mut text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    for (entry, sha) in BP_PIPE_ENTRIES.into_iter().zip(BP_PIPE_SHAS) {
        let got = region_sha(&text, job, entry).unwrap_or_default();
        if got != sha {
            return Err(format!(
                "{job}: region 0x{entry:X} is {got}, not {sha}: check jobs::bp_pipe against it first"
            ));
        }
    }
    let missing = |what: String| format!("{job}: no {what}: review patch_bp_pipe");
    let decl = "extern int aph_bp_defer(void*, const uint8_t*, const uint32_t*, uint32_t); extern uint32_t aph_bp_items(void*, uint8_t*); extern void aph_bp_flush(void*, uint8_t*, const uint32_t*);";
    let flush = "aph_bp_flush(ctx, SPU_LS_BASE(ctx), 0);";
    let defer = format!(
        "/* Aphelion: the hand-over to the narrow lane, deferred (jobs::bp_pipe). */ {{ {decl} if (aph_bp_defer(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) goto loc_000013B8; }}"
    );
    // After a label's interrupt-check line.
    for (label, insert) in [(0x12C8u32, defer.as_str()), (0x13FC, flush)] {
        let at = find(&text, format!("\nloc_{label:08X}:").as_bytes(), 0)
            .and_then(|l| find(&text, b"\n", l + 1))
            .and_then(|l| find(&text, b"\n", l + 1))
            .ok_or_else(|| missing(format!("label 0x{label:X}")))?
            + 1;
        text = splice(&text, at, at, format!("        {insert}{eol}").as_bytes());
    }
    // The static query's item list, and the hand-over right after the query.
    let region = find(
        &text,
        format!("static void {job}_spu_region_00001BF8(").as_bytes(),
        0,
    )
    .ok_or_else(|| missing("region 0x1BF8".into()))?;
    let ila = b"ctx->gpr[4] = spu_ila(0x7700);";
    let at = find(&text, ila, region).ok_or_else(|| missing("item list in 0x1BF8".into()))?;
    let items = b"ctx->gpr[4] = spu_ila(aph_bp_items(ctx, SPU_LS_BASE(ctx)));";
    text = splice(&text, at, at + ila.len(), items);
    let at = find(&text, b"spu_ls_write128(ctx, 0xCB00, ctx->gpr[3]);", region)
        .ok_or_else(|| missing("query return in 0x1BF8".into()))?;
    let after = format!("aph_bp_flush(ctx, SPU_LS_BASE(ctx), ctx->gpr[0]._u32);{eol}        ");
    text = splice(&text, at, at, after.as_bytes());
    for entry in [0x1908u32, 0x168] {
        let head =
            format!("void {job}_spu_func_{entry:08X}(spu_context* SPU_RESTRICT ctx) {{{eol}");
        let at = find(&text, head.as_bytes(), 0)
            .ok_or_else(|| missing(format!("function 0x{entry:X}")))?
            + head.len();
        text = splice(&text, at, at, format!("    {flush}{eol}").as_bytes());
    }
    let at = find(
        &text,
        format!("static void {job}_spu_region_").as_bytes(),
        0,
    )
    .ok_or_else(|| missing("regions".into()))?;
    acit_lift::write(
        path,
        &splice(&text, at, at, format!("{decl}{eol}").as_bytes()),
    )
}

/// A mesh path of the narrow-phase collision job (43593402) that runs in Rust (crates/engine).
pub(super) struct MeshPath {
    /// The label the kernel is called at, after its interrupt check.
    pub at: u32,
    /// Where 0xCCE8's call returns, and the lifted code goes on when the kernel ran.
    pub back: u32,
    pub kernel: &'static str,
    /// The SHA-256 of the regions the kernel reproduces, each from its definition through its
    /// closing brace (the job's name as `JOB`).
    pub regions: &'static [(u32, &'static str)],
}

pub(super) const NARROW_MESH_GUID: [u8; 4] = [0x43, 0x59, 0x34, 0x02];
const SHA_9708: &str = "7b0132c44ca9e4b4583756527344b26be95119ce177f0ea5c2972c1e4032fb8c";
const SHA_6EA0: &str = "1e9ab27fbbf8802b1d1e9a4aa2b200a36b87a879d9bb23005050c4de47c3cf80";
const SHA_CEC0: &str = "9811de7d3d0372bb3962ba4df66b5ba7a60714300d1ad4cb304a1691db2bff52";
const SHA_CCE8: &str = "17f515481bed4afe689c7957bd3ecbb28ebd25a50042d51da1a7fb541bf4903f";
const SHA_C548: &str = "f5294c6d8f2038629eaf64c6039e40216686ca7507e788e5806c2d522434aaeb";

/// Both paths go through 0x6EA0 (the capsule's frame), 0xCEC0 (the transform's caller) and
/// 0xCCE8 (the gathers' caller). 0x9708 holds the per-object callback with the span from
/// 0x9948, 0xC548 the moving sphere's with the span from 0xC888.
pub(super) const NARROW_MESH_PATHS: [MeshPath; 2] = [
    MeshPath {
        at: 0x9948,
        back: 0x9BC0,
        kernel: "aph_narrow_mesh",
        regions: &[
            (0x9708, SHA_9708),
            (0x6EA0, SHA_6EA0),
            (0xCEC0, SHA_CEC0),
            (0xCCE8, SHA_CCE8),
        ],
    },
    MeshPath {
        at: 0xC888,
        back: 0xCB10,
        kernel: "aph_narrow_sweep",
        regions: &[
            (0xC548, SHA_C548),
            (0x6EA0, SHA_6EA0),
            (0xCEC0, SHA_CEC0),
            (0xCCE8, SHA_CCE8),
        ],
    },
];

/// The SHA-256 of the region function defined at `entry`, from its definition (not its
/// declaration) through its closing brace.
pub(super) fn region_def_sha(text: &[u8], job: &str, entry: u32) -> Option<String> {
    let text = &lf_only(text);
    let head = format!(
        "static void {job}_spu_region_{entry:08X}(spu_context* SPU_RESTRICT ctx, uint32_t entry) {{\n"
    );
    let s = find(text, head.as_bytes(), 0)?;
    let e = find(text, b"\n}\n", s)? + 3;
    let body = String::from_utf8_lossy(&text[s..e]).replace(job, "JOB");
    Some(acit_lift::sha256_hex(body.as_bytes()))
}

/// Route a mesh path of the narrow job through its kernel: called at `at` after its interrupt
/// check; 1 goes on right after 0xCCE8's call returns, 0 runs the lifted span.
/// `aph_narrow_mesh_check` runs there either way (check mode's comparison).
pub(super) fn patch_narrow_mesh(path: &Path, job: &str, p: &MeshPath) -> Result<()> {
    let text = acit_lift::read(path)?;
    let eol = if text.contains(&b'\r') { "\r\n" } else { "\n" };
    let (at, back, kernel) = (p.at, p.back, p.kernel);
    for &(entry, sha) in p.regions {
        let got = region_def_sha(&text, job, entry).unwrap_or_default();
        if got != sha {
            return Err(format!(
                "{job}: region 0x{entry:X} is {got}, not {sha}: check {kernel} against it first"
            ));
        }
    }
    let check = format!(
        "loc_{at:08X}:{eol}        if (ctx->int_enable && (ctx->event_status & ctx->event_mask)) {{ ctx->pc = 0x{at:X}; SPU_TRAMP_OF(ctx) = {job}_spu_func_{at:08X}; return; }}{eol}"
    );
    let ret = format!(
        "        ctx->gpr[0] = spu_link(0x{back:X}); {{ int32_t _si = (int32_t)ctx->image_id; ctx->host_depth++; {job}_spu_func_0000CCE8(ctx); spu_drain_call(ctx, 0x{back:X}); ctx->host_depth--; spu_img_restore(ctx, _si); }}{eol}"
    );
    if acit_lift::count(&text, check.as_bytes()) != 1
        || acit_lift::count(&text, ret.as_bytes()) != 1
    {
        return Err(format!(
            "{job}: the mesh path at 0x{at:X} has changed: review patch_narrow_mesh"
        ));
    }
    let call = format!(
        "{check}        /* Aphelion: up to 0x{back:X} this runs in Rust (crates/engine, {kernel}). */{eol}        {{ extern int {kernel}(uint8_t*, uint32_t*, uint32_t); if ({kernel}(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable)) goto aph_after_{back:08X}; }}{eol}"
    );
    let text = acit_lift::replace_first(&text, check.as_bytes(), call.as_bytes());
    let resume = format!(
        "{ret}aph_after_{back:08X}:;{eol}        {{ extern int aph_narrow_mesh_check(uint8_t*, uint32_t*, uint32_t); aph_narrow_mesh_check(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, 0); }}{eol}"
    );
    acit_lift::write(
        path,
        &acit_lift::replace_first(&text, ret.as_bytes(), resume.as_bytes()),
    )
}
