//! `--game DIR`: the SPU code of another game than A Crack in Time, from the tables of its
//! game.toml (acit_lift::game). The lift and the files are the same; A Crack in Time's kernels
//! and patches know its modules by their GUID and content, so none of them is applied here;
//! Into the Nexus has its own (nexus.rs).

use super::*;
use acit_lift::game::{Game, Jobs};
use perihelion_compiler::tools::{spu_jobmods, spu_lifter::cli};

/// Where job modules that run at any address are lifted (their first image too): clear of the
/// parent's own code at 0x100.
pub(super) const RELOC_BASE: u64 = 0x10000;
const RELOC_IMAGE_ID_BASE: usize = 500;
/// The overlays the runtime has room for (spu_channels.c, SPU_OVL_MAX).
const MAX_OVERLAYS: usize = 512;

type Segs = [(u64, u64, u64)];

/// A job module found in one of the game's ranges.
struct Module {
    ea: u64,
    raw: Vec<u8>,
    relocatable: bool,
}

/// The job modules in `ranges`, in their order: each from its header to the next one's, or to
/// its range's end.
fn find_modules(d: &[u8], sg: &Segs, ranges: &[Jobs]) -> Result<Vec<Module>> {
    let mut out = Vec::new();
    for r in ranges {
        let heads: Vec<u64> = (r.from..r.to)
            .step_by(16)
            .filter(|&a| spu::read(d, sg, a, 16).is_some_and(|b| is_header(&spu::be_words(b))))
            .collect();
        println!("0x{:X}..0x{:X}: {} job modules", r.from, r.to, heads.len());
        for (i, &ea) in heads.iter().enumerate() {
            let end = heads.get(i + 1).copied().unwrap_or(r.to);
            let raw = spu::read(d, sg, ea, (end - ea).min(MAX_SIZE)).ok_or_else(|| {
                format!("the job module at 0x{ea:X} ends outside its segment: check spu.jobs")
            })?;
            out.push(Module {
                ea,
                raw: raw.to_vec(),
                relocatable: r.relocatable,
            });
        }
    }
    Ok(out)
}

/// `(image id, guest address, size, LS base)` of the code of each SPU ELF in the executable,
/// numbered as build-spu-workloads numbers them (from 1, in file order).
fn elf_overlays(d: &[u8], sg: &Segs) -> Vec<(usize, u64, u64, u64)> {
    let word = |o: usize| {
        d.get(o..o + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    };
    let half = |o: usize| d.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let mut out = Vec::new();
    for (i, (at, _)) in spu_image::find(d).into_iter().enumerate() {
        let (Some(phoff), Some(size), Some(n)) =
            (word(at + 0x1C), half(at + 0x2A), half(at + 0x2C))
        else {
            continue;
        };
        for p in (0..usize::from(n)).map(|p| at + phoff as usize + p * usize::from(size)) {
            let (Some(1), Some(off), Some(base), Some(size)) =
                (word(p), word(p + 4), word(p + 8), word(p + 16))
            else {
                continue;
            };
            let off = at as u64 + u64::from(off);
            let seg = sg.iter().find(|s| s.1 <= off && off < s.1 + s.2);
            if let Some(&(va, seg_off, _)) = seg.filter(|_| size > 0 && u64::from(base) >= JOB_BASE)
            {
                out.push((i + 1, va + off - seg_off, u64::from(size), u64::from(base)));
                break;
            }
        }
    }
    out
}

/// `--extra-funcs A,B`, or nothing for no address.
pub(super) fn extra_funcs(at: &BTreeSet<u64>) -> Vec<String> {
    if at.is_empty() {
        return Vec::new();
    }
    let list: Vec<String> = at.iter().map(|&a| hex(a)).collect();
    vec!["--extra-funcs".into(), list.join(",")]
}

/// The module as igPm runs it, at 0x100.
fn fixed_block(m: &Module, starts: &BTreeMap<String, BTreeSet<u64>>) -> Block {
    let inside = |a: u64| JOB_BASE + 0x20 <= a && a < JOB_BASE + m.raw.len() as u64;
    // The header's own entry, which --auto-functions cannot see, and those the SPU
    // interpreter was seen to enter (scripts/spu_starts.txt in the game's folder).
    let entry = spu::be_words(m.raw.get(0x18..0x1C).unwrap_or_default());
    let mut at: BTreeSet<u64> = entry.iter().map(|w| u64::from(w & 0xFFFF) << 2).collect();
    let guid: String = m.raw[..16].iter().map(|b| format!("{b:02x}")).collect();
    at.extend(starts.get(&guid).into_iter().flatten());
    at.retain(|&a| inside(a));
    let mut args = extra_funcs(&at);
    args.push("--regions".into());
    Block {
        name: format!("job_{:06X}", m.ea),
        raw: m.raw.clone(),
        base: JOB_BASE,
        entry: JOB_BASE,
        args,
    }
}

/// The module as a parent job loads it, wherever it likes. `offsets`: where the SPU interpreter
/// was seen to enter it (scripts/spu_submodule_entries.txt in the game's folder).
fn reloc_block(m: &Module, offsets: &HashMap<u64, BTreeSet<u64>>) -> Block {
    let inside = |o: &u64| (0x20..m.raw.len() as u64).contains(o) && o.is_multiple_of(4);
    let mut at = BTreeSet::from([u64::from(spu::module_entry(&m.raw).unwrap_or(0x20))]);
    at.extend(
        offsets
            .get(&m.ea)
            .into_iter()
            .flatten()
            .filter(|o| inside(o)),
    );
    let mut args = vec!["--reloc".to_string()];
    args.extend(extra_funcs(&at.iter().map(|o| RELOC_BASE + o).collect()));
    Block {
        name: format!("sub_{:06X}", m.ea),
        raw: m.raw.clone(),
        base: RELOC_BASE,
        entry: RELOC_BASE,
        args,
    }
}

/// One generated file's parts: declarations, module bytes and registrations.
#[derive(Default)]
struct Registry {
    decls: String,
    blobs: String,
    regs: String,
}

impl Registry {
    fn add(&mut self, img: usize, b: &Block, overlay: &str) {
        let name = &b.name;
        self.decls += &format!("extern void {name}_spu_recomp_register(void);\n");
        self.blobs += &(blob(name, &b.raw) + "\n");
        self.regs +=
            &format!("    spu_begin_image({img}); {name}_spu_recomp_register();\n{overlay}");
    }
}

const REGISTER: &str = "extern void spu_begin_image(int image_id);
extern void spu_register_overlay_image(int image_id, unsigned base, const unsigned char* bytes, unsigned size);
extern void spu_register_overlay_image_at(int image_id, unsigned base, const unsigned char* bytes, unsigned size, unsigned anchor);
extern void spu_mark_overlay_relocatable(int image_id);
extern unsigned char* vm_base;
";

/// A function that registers overlays from the executable in guest memory: `(image id, guest
/// address, size, LS base)`. The engine calls it once the executable is there.
fn guest_overlays(function: &str, list: &[(usize, u64, u64, u64)]) -> String {
    let calls: String = list
        .iter()
        .map(|(img, ea, size, base)| {
            format!("    spu_register_overlay_image({img}, 0x{base:X}, vm_base + 0x{ea:X}u, 0x{size:X});\n")
        })
        .collect();
    format!("void {function}(void)\n{{\n{calls}}}\n")
}

/// The job modules -> spu_jobs.c, and the relocatable ones again -> spu_sub.c, with those the
/// game's file lists.
fn jobs(c: &Ctx, d: &[u8], sg: &Segs, game: &Game) -> Result<()> {
    let modules = find_modules(d, sg, &game.spu.jobs)?;
    let overlays = elf_overlays(d, sg);
    let listed = listed::listed(d, sg, &game.spu.modules)?;
    let relocatable: Vec<&Module> = modules.iter().filter(|m| m.relocatable).collect();
    let wanted =
        modules.len() + relocatable.len() + listed.len() + overlays.len() + game.spu.blocks.len();
    if wanted > MAX_OVERLAYS || modules.len() > RELOC_IMAGE_ID_BASE - IMAGE_ID_BASE {
        return Err(format!(
            "{wanted} SPU modules: the runtime has room for {MAX_OVERLAYS}, {} of them jobs. \
             Narrow spu.jobs",
            RELOC_IMAGE_ID_BASE - IMAGE_ID_BASE
        ));
    }
    let starts = read_starts(&c.root);
    let offsets = read_offsets(&c.root)?;
    let mut blocks: Vec<Block> = modules.iter().map(|m| fixed_block(m, &starts)).collect();
    blocks.extend(relocatable.iter().map(|m| reloc_block(m, &offsets)));
    let ok = lift_all(c, &blocks)?;
    let raws: Vec<&[u8]> = relocatable.iter().map(|m| m.raw.as_slice()).collect();
    let (mut fixed, mut sub, mut failed) = (Registry::default(), Registry::default(), 0);
    for (n, (b, ok)) in blocks.iter().zip(ok).enumerate() {
        if !ok {
            // The header is only four words, so data can look like one. What is a module after
            // all runs in the SPU interpreter.
            println!("{}: NOT LIFTED, see its .lift.log", b.name);
            failed += 1;
            continue;
        }
        let (name, size, base) = (&b.name, b.raw.len(), b.base);
        let lifted = c.spu_dir.join(name).join("spu_recomp.c");
        nexus::patch(&lifted, &game.title_id, name, &b.raw)?;
        if let Some(n) = n.checked_sub(modules.len()) {
            let img = RELOC_IMAGE_ID_BASE + n;
            // Two copies of one module: either lift is the right one.
            let at = anchor(&raws, n).unwrap_or(SUB_ANCHOR as usize);
            sub.add(img, b, &format!("    spu_register_overlay_image_at({img}, 0x{base:X}, {name}_bytes, {size}, 0x{at:X});\n    spu_mark_overlay_relocatable({img});\n"));
        } else {
            let img = IMAGE_ID_BASE + n;
            fixed.add(
                img,
                b,
                &format!(
                    "    spu_register_overlay_image({img}, 0x{base:X}, {name}_bytes, {size});\n"
                ),
            );
        }
    }
    let (own, at): (Vec<Block>, Vec<(usize, bool)>) = (listed.into_iter())
        .map(|l| (l.block, (l.anchor, l.movable)))
        .unzip();
    for (n, ((b, ok), (at, movable))) in own.iter().zip(lift_all(c, &own)?).zip(at).enumerate() {
        lifted(&b.name, ok)?;
        let (img, name, size, base) = (listed::IMAGE_ID_BASE + n, &b.name, b.raw.len(), b.base);
        let mark = if movable {
            format!("    spu_mark_overlay_relocatable({img});\n")
        } else {
            String::new()
        };
        sub.add(img, b, &format!("    spu_register_overlay_image_at({img}, 0x{base:X}, {name}_bytes, {size}, 0x{at:X});\n{mark}"));
        println!("{name}: {size:#X} bytes, known by those at {at:#X} -> image {img}");
    }
    let file = |r: &Registry, ctor: &str, rest: &str| {
        format!(
            "/* Generated by lift-spu-jobs --game. */\n{REGISTER}\n{}\n{}\n__attribute__((constructor({ctor}))) static void game_register_ctor(void)\n{{\n{}    spu_begin_image(0);\n}}\n{rest}",
            r.decls, r.blobs, r.regs
        )
    };
    let elfs = guest_overlays("acit_register_elf_overlays", &overlays);
    write_if_changed(
        &c.spu_dir.join("spu_jobs.c"),
        file(&fixed, "200", &format!("\n{elfs}")).as_bytes(),
    )?;
    write_if_changed(
        &c.spu_dir.join("spu_sub.c"),
        file(&sub, "202", "").as_bytes(),
    )?;
    println!(
        "{} job modules, {} of them relocatable too, {} SPU ELFs' code; {failed} lifts failed",
        modules.len(),
        relocatable.len(),
        overlays.len()
    );
    Ok(())
}

/// The code blocks a policy module copies into local store -> spu_extra.c.
fn extra(c: &Ctx, d: &[u8], sg: &Segs, game: &Game) -> Result<()> {
    let mut blocks = Vec::new();
    for b in &game.spu.blocks {
        let raw = spu::read(d, sg, b.address, b.size)
            .ok_or_else(|| format!("{}: not in a loaded segment", b.name))?;
        let mut args = extra_funcs(&b.entries.iter().copied().collect());
        if let Some(end) = b.code_end {
            args.extend(["--code-end".into(), hex(end)]);
        }
        blocks.push(Block {
            name: b.name.clone(),
            raw: raw.to_vec(),
            base: b.base,
            entry: b.base,
            args,
        });
    }
    let ok = lift_all(c, &blocks)?;
    let (mut decls, mut regs, mut overlays) = (String::new(), String::new(), Vec::new());
    for (n, ((b, ok), t)) in blocks.iter().zip(ok).zip(&game.spu.blocks).enumerate() {
        let (name, img) = (&b.name, EXTRA_IMAGE_ID_BASE + n);
        lifted(name, ok)?;
        decls += &format!("extern void {name}_spu_recomp_register(void);\n");
        regs += &format!("    spu_begin_image({img}); {name}_spu_recomp_register();\n");
        overlays.push((img, t.address, t.size, t.base));
        println!(
            "{name}: 0x{:X} at LS 0x{:X} -> image {img}",
            t.address, t.base
        );
    }
    let text = format!(
        "/* Generated by lift-spu-jobs --game. */\n{REGISTER}\n{decls}\n__attribute__((constructor(201))) static void game_extra_register_ctor(void)\n{{\n{regs}    spu_begin_image(0);\n}}\n\n{}",
        guest_overlays("acit_register_extra_overlays", &overlays)
    );
    write_if_changed(&c.spu_dir.join("spu_extra.c"), text.as_bytes())
}

const EXTRA_IMAGE_ID_BASE: usize = 150;

/// The raw SPURS policy modules -> policy_modules.c.
fn policy(c: &Ctx, d: &[u8], sg: &Segs, game: &Game) -> Result<()> {
    let bytes = |name: &str, address: u64, size: u64| {
        spu::read(d, sg, address, size)
            .ok_or_else(|| format!("{name}: 0x{address:X}+0x{size:X} is not in a loaded segment"))
    };
    let mut blocks = Vec::new();
    for p in &game.spu.policy {
        blocks.push(Block {
            name: p.name.clone(),
            raw: bytes(&p.name, p.address, p.size)?.to_vec(),
            base: PM_BASE,
            entry: PM_BASE,
            args: extra_funcs(&p.entries.iter().copied().collect()),
        });
    }
    let ok = lift_all(c, &blocks)?;
    let (mut decls, mut regs) = (String::new(), String::new());
    for (n, (p, ok)) in game.spu.policy.iter().zip(ok).enumerate() {
        let (name, img) = (&p.name, p.image.unwrap_or(PM_IMAGE_ID_BASE + n));
        lifted(name, ok)?;
        let entry = format!("{name}_spu_func_{PM_BASE:08X}");
        decls += &format!(
            "extern void {entry}(spu_context*);\nextern void {name}_spu_recomp_register(void);\n"
        );
        regs += &format!("    spu_begin_image({img}); {name}_spu_recomp_register();\n");
        let [first, last] = p.sizes.unwrap_or([p.size; 2]);
        for size in (first..=last).step_by(16) {
            let fp = fnv1a64(bytes(name, p.address, size)?);
            regs += &format!(
                "    spu_workload_register_img(0x{fp:016X}ULL, {entry}, {img}, \"{name}\");\n"
            );
        }
        println!(
            "{name}: 0x{:X} size 0x{:X} -> image {img}, known at sizes 0x{first:X} to 0x{last:X}",
            p.address, p.size
        );
    }
    let text = format!(
        "/* Generated by lift-spu-jobs --game. */\n#include \"spu_workload.h\"\n\nextern void spu_begin_image(int image_id);\n\n{decls}\n__attribute__((constructor)) static void game_pm_register_ctor(void)\n{{\n{regs}    spu_begin_image(0);\n}}\n"
    );
    write_if_changed(&c.spu_dir.join("policy_modules.c"), text.as_bytes())
}

/// The WWS job modules -> jobmods_register.c. They are told apart by their first 16 bytes: the
/// job manager loads them in pieces, and image 2's dispatch looks at what stands in the buffer.
fn wws_jobs(c: &Ctx, elf: &Path, direct_exits: bool, entries: &[u32]) -> Result<()> {
    let n = spu_jobmods::run(&spu_jobmods::Args {
        input: elf.to_path_buf(),
        out: c.spu_dir.clone(),
        list: false,
        register_file: None,
        register: spu_jobmods::Register::Signature,
        symbol_prefix: "game".into(),
        extra_funcs: entries.to_vec(),
        lift: cli::Args::default(),
    })?;
    if n == 0 {
        return Err("no WWS job module in the executable: check spu.wws_jobs".into());
    }
    let mut direct = 0;
    for e in fs::read_dir(&c.spu_dir).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        if p.is_dir()
            && p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("jobmod_"))
        {
            if cfg!(windows) {
                acit_lift::lf_tree(&p)?;
            }
            if direct_exits {
                direct += direct::patch_game_module(&p.join("spu_recomp.c"))?;
            }
        }
    }
    if direct_exits {
        println!("{direct} exits of the job modules go straight to their target");
    }
    Ok(())
}

const RAW_IMAGE_ID_BASE: usize = 110;

/// The programs the PPU copies into raw SPUs -> spu_raw.c. Nothing names one at run time, so
/// the runtime knows it by a hash of its bytes, those that vary taken as 0.
fn raw(c: &Ctx, d: &[u8], sg: &Segs, game: &Game) -> Result<()> {
    if game.spu.raw.is_empty() {
        return Ok(());
    }
    let mut blocks = Vec::new();
    for r in &game.spu.raw {
        let code = spu::read(d, sg, r.address, r.size)
            .ok_or_else(|| format!("{}: not in a loaded segment", r.name))?;
        blocks.push(Block {
            name: r.name.clone(),
            raw: code.to_vec(),
            base: r.base,
            entry: r.entry,
            args: extra_funcs(&r.entries.iter().copied().chain([r.entry]).collect()),
        });
    }
    let ok = lift_all(c, &blocks)?;
    let (mut decls, mut regs) = (String::new(), String::new());
    for (n, ((b, ok), r)) in blocks.iter().zip(ok).zip(&game.spu.raw).enumerate() {
        let (name, img) = (&r.name, RAW_IMAGE_ID_BASE + n);
        lifted(name, ok)?;
        let [at, len] = r.varies.unwrap_or_default();
        let mut code = b.raw.clone();
        code[at as usize..(at + len) as usize].fill(0);
        let fp = fnv1a64(&code);
        let entry = format!("{name}_spu_func_{:08X}", r.entry);
        decls += &format!(
            "extern void {entry}(spu_context*);\nextern void {name}_spu_recomp_register(void);\n"
        );
        regs += &format!(
            "    spu_begin_image({img}); {name}_spu_recomp_register();\n    spu_raw_register_program(0x{fp:016X}ULL, {entry}, {img}, \"{name}\", 0x{:X}u, 0x{at:X}u, 0x{len:X}u);\n",
            r.size
        );
        println!(
            "{name}: 0x{:X} size 0x{:X} at LS 0x{:X} -> image {img}",
            r.address, r.size, r.base
        );
    }
    // Without spu_context.h: its weak globals clash with policy_modules.c's on Windows, where a
    // file is told apart by its first external symbol and neither has one.
    let text = format!(
        "/* Generated by lift-spu-jobs --game. */\n#include <stdint.h>\n\ntypedef struct spu_context spu_context;\nextern void spu_begin_image(int image_id);\nextern void spu_raw_register_program(uint64_t fingerprint, void (*entry)(spu_context*), int image_id, const char* name, uint32_t size, uint32_t varies_at, uint32_t varies_size);\n\n{decls}\n__attribute__((constructor(203))) static void game_raw_register_ctor(void)\n{{\n{regs}    spu_begin_image(0);\n}}\n"
    );
    write_if_changed(&c.spu_dir.join("spu_raw.c"), text.as_bytes())
}

/// The mode `lift-spu-jobs` was started in, for `game`. --sub has nothing left to do: the
/// relocatable modules are lifted with the jobs.
pub(super) fn run(c: &Ctx, elf: &Path, game: &Game, mode: &str) -> Result<()> {
    let d = acit_lift::read(elf)?;
    game.check_digest(&acit_lift::sha256_hex(&d))?;
    let sg = spu::segments(&d);
    match mode {
        "--policy" => policy(c, &d, &sg, game),
        "--extra" => {
            extra(c, &d, &sg, game)?;
            raw(c, &d, &sg, game)?;
            if game.spu.wws_jobs {
                wws_jobs(c, elf, game.spu.direct_exits, &game.spu.wws_entries)?;
            }
            Ok(())
        }
        "--sub" => Ok(()),
        _ => jobs(c, &d, &sg, game),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VA: u64 = 0x0100_0000;

    /// A job header (four `ila r2`), its entry word, then `len` bytes in all of `fill`.
    fn module(entry: u32, fill: u8, len: usize) -> Vec<u8> {
        let mut m = Vec::new();
        for w in [0x4200_0002u32, 0x4200_0082, 0x4200_0102, 0x4200_0182] {
            m.extend(w.to_be_bytes());
        }
        m.extend([0; 8]);
        m.extend(entry.to_be_bytes());
        m.resize(len, fill);
        m
    }

    /// Two ranges: [module 0x40, module 0x60], a gap, [module 0x30].
    fn image() -> Vec<u8> {
        let mut d = module(0x120 >> 2, 1, 0x40);
        d.extend(module(0x20 >> 2, 2, 0x60));
        d.resize(0x100, 0);
        d.extend(module(0x24 >> 2, 3, 0x30));
        d
    }

    fn ranges() -> Vec<Jobs> {
        let r = |from, to, relocatable| Jobs {
            from: VA + from,
            to: VA + to,
            relocatable,
        };
        vec![r(0, 0xA0, false), r(0x100, 0x130, true)]
    }

    #[test]
    fn every_range_is_searched_and_ends_its_own_last_module() {
        let d = image();
        let sg = [(VA, 0, d.len() as u64)];
        let m = find_modules(&d, &sg, &ranges()).unwrap();
        let seen: Vec<_> = m
            .iter()
            .map(|m| (m.ea - VA, m.raw.len(), m.relocatable))
            .collect();
        assert_eq!(
            seen,
            [(0, 0x40, false), (0x40, 0x60, false), (0x100, 0x30, true)]
        );
        // A range past the segment's end is an error, not a short module.
        let mut wide = ranges();
        wide[1].to += 0x100;
        assert!(find_modules(&d, &sg, &wide).is_err());
    }

    #[test]
    fn a_module_is_entered_where_its_header_and_the_interpreter_say() {
        let d = image();
        let m = find_modules(&d, &[(VA, 0, d.len() as u64)], &ranges()).unwrap();
        let guid = "42000002420000824200010242000182".to_string();
        let starts = BTreeMap::from([(guid, BTreeSet::from([0x130, 0x9000]))]);
        let none = BTreeMap::new();
        assert_eq!(
            fixed_block(&m[0], &none).args,
            ["--extra-funcs", "0x120", "--regions"]
        );
        assert_eq!(
            fixed_block(&m[0], &starts).args,
            ["--extra-funcs", "0x120,0x130", "--regions"]
        );
        assert_eq!(fixed_block(&m[1], &none).args, ["--regions"]);
        let r = reloc_block(&m[2], &HashMap::new());
        assert_eq!(r.args, ["--reloc", "--extra-funcs", "0x10024"]);
        // The header, an address between two instructions and one past the end are left out.
        let seen = HashMap::from([(m[2].ea, BTreeSet::from([0x10, 0x28, 0x2A, 0x30]))]);
        assert_eq!(
            reloc_block(&m[2], &seen).args,
            ["--reloc", "--extra-funcs", "0x10024,0x10028"]
        );
        assert_eq!((r.name.as_str(), r.base), ("sub_1000100", RELOC_BASE));
    }

    /// The whole of it on a made-up executable: a big-endian ELF64 with one segment.
    #[test]
    fn a_made_up_game_is_lifted() {
        let stop = [0u8; 4]; // SPU `stop`
        let mut code = image();
        for at in [0x20, 0x60, 0x124] {
            code[at..at + 4].copy_from_slice(&stop);
        }
        // Two modules without a header, alike for 16 bytes: `il r1, 0` and `bi r0`.
        for (at, il) in [(0xB0, 0x4080_0001u32), (0xD0, 0x4080_0081)] {
            for a in (at..at + 0x1C).step_by(4) {
                let w = if a < at + 16 { 0x4080_0001 } else { il };
                code[a..a + 4].copy_from_slice(&w.to_be_bytes());
            }
            code[at + 0x1C..at + 0x20].copy_from_slice(&0x3500_0000u32.to_be_bytes());
        }
        let mut elf = vec![0u8; 0x100];
        elf[..6].copy_from_slice(b"\x7fELF\x02\x02");
        elf[0x20..0x28].copy_from_slice(&0x40u64.to_be_bytes());
        elf[0x36..0x3A].copy_from_slice(&[0, 0x38, 0, 1]);
        elf[0x40..0x44].copy_from_slice(&1u32.to_be_bytes());
        for (at, v) in [(0x48, 0x100), (0x50, VA), (0x60, code.len() as u64)] {
            elf[at..at + 8].copy_from_slice(&v.to_be_bytes());
        }
        elf.extend(&code);
        let game = Game::parse(&format!(
            "title = \"T\"\ntitle_id = \"T\"\nversion = \"1\"\nelf_sha256 = \"{}\"\n\
             [[spu.policy]]\nname = \"pm\"\naddress = 0x1000040\nsize = 0x40\nsizes = [0x30, 0x50]\n\
             entries = [0xA20]\nimage = 2\n\
             [[spu.block]]\nname = \"rt\"\naddress = 0x1000000\nsize = 0x40\nbase = 0x3F580\n\
             [[spu.raw]]\nname = \"coll\"\naddress = 0x1000100\nsize = 0x30\nbase = 0x60\nentry = 0x84\nvaries = [0x28, 8]\n\
             [[spu.jobs]]\nfrom = 0x1000000\nto = 0x10000A0\n\
             [[spu.jobs]]\nfrom = 0x1000100\nto = 0x1000130\nrelocatable = true\n\
             [[spu.module]]\naddress = 0x10000B0\nsize = 0x20\n\
             [[spu.module]]\naddress = 0x10000D0\nsize = 0x20\nbase = 0x8000\n",
            acit_lift::sha256_hex(&elf)
        ))
        .unwrap();
        let dir = std::env::temp_dir().join(format!("aph-game-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let c = Ctx {
            root: dir.clone(),
            out_raw: dir.join("raw"),
            spu_dir: dir.join("spu"),
            jobs: 1,
        };
        fs::create_dir_all(&c.out_raw).unwrap();
        fs::create_dir_all(&c.spu_dir).unwrap();
        let path = dir.join("EBOOT.ELF");
        fs::write(&path, &elf).unwrap();
        for mode in ["--policy", "", "--extra", "--sub"] {
            run(&c, &path, &game, mode).unwrap();
        }
        let read = |f: &str| fs::read_to_string(c.spu_dir.join(f)).unwrap();
        let (jobs, sub, extra) = (read("spu_jobs.c"), read("spu_sub.c"), read("spu_extra.c"));
        for (img, name, size) in [
            (200, "job_1000000", 0x40),
            (201, "job_1000040", 0x60),
            (202, "job_1000100", 0x30),
        ] {
            assert!(jobs.contains(&format!(
                "spu_register_overlay_image({img}, 0x100, {name}_bytes, {size});"
            )));
            assert!(c.spu_dir.join(name).join("spu_recomp.c").is_file());
        }
        assert!(jobs.contains("void acit_register_elf_overlays(void)\n{\n}\n"));
        assert!(sub.contains("spu_mark_overlay_relocatable(500);"));
        assert!(sub.contains(
            "spu_register_overlay_image_at(700, 0x10000, mod_10000B0_bytes, 32, 0x10);\n    spu_mark_overlay_relocatable(700);"
        ));
        assert!(
            sub.contains(
                "spu_register_overlay_image_at(701, 0x8000, mod_10000D0_bytes, 32, 0x10);"
            )
        );
        assert!(!sub.contains("relocatable(701)"));
        assert_eq!(sub.matches("spu_begin_image(").count(), 5);
        assert!(
            extra.contains("spu_register_overlay_image(150, 0x3F580, vm_base + 0x1000000u, 0x40);")
        );
        // One hash for each size the game may give the module.
        assert_eq!(read("policy_modules.c").matches("ULL, pm_").count(), 3);
        assert!(read("policy_modules.c").contains("spu_begin_image(2); pm_spu_recomp_register();"));
        // A raw SPU's program is known whatever stands in the bytes that vary.
        let mut known = elf[0x200..0x230].to_vec();
        known[0x28..].fill(0);
        assert!(read("spu_raw.c").contains(&format!(
            "spu_raw_register_program(0x{:016X}ULL, coll_spu_func_00000084, 110, \"coll\", 0x30u, 0x28u, 0x8u);",
            fnv1a64(&known)
        )));
        // Another executable is refused.
        fs::write(&path, &elf[..elf.len() - 1]).unwrap();
        assert!(run(&c, &path, &game, "").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
