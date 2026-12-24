//! name-pass: names for the lifted functions' comments, from the firmware imports (NIDs), the
//! tolua++ Lua bindings and a hand-made list, merged over Ghidra's string-derived names into
//! out/names.json, the format the lifter's `--names` reads:
//! `{ "0x000CAA08": {"label": ..., "cident": ..., "src": ...}, ... }`.
//! Priority: import > tolua_api > tolua > string (manual names always win).
//!
//! `name-pass [--root DIR]`. Reads analysis/ghidra/functions.json, APH_OUT (default out/) for
//! `<stem>.imports.json`, `.image.json`, `.loader.json` and ghidra_names.json, APH_ELF_STEM
//! (default EBOOT) and APH_ELF (default input/EBOOT.ELF). The pipeline runs it on the USA disc
//! when Ghidra output exists. A NID is named when a known function name hashes to it: the names
//! in firmware_names.txt, Perihelion's nid_from_protos.json, and a few more recovered here.
//!
//! Replaces scripts/name_pass.py and scripts/ppc_scan.py. retarget (crates/guest-addr) moves its addresses for another disc.

use acit_lift::{Result, default_root};
use serde_json::{Map, Value, json};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Firmware function names, one a line: ps3recomp's former nid_database.py list and every
/// firmware function its C and Rust runtime defined up to 2026-12-21.
const FIRMWARE_NAMES: &str = include_str!("../firmware_names.txt");

/// Names [`FIRMWARE_NAMES`] lacks, recovered by hashing candidate SDK names.
const EXTRA_NIDS: &[&str] = &[
    "cellHttpClientSetUserAgent",
    "cellHttpClientSetAutoRedirect",
    "cellHttpClientSetRecvTimeout",
    "cellHttpClientSetSendTimeout",
    "cellHttpClientSetKeepAlive",
    "cellHttpClientSetResponseBufferMax",
    "cellHttpClientSetSslCallback",
    "cellHttpClientSetHeader",
    "cellHttpRequestSetContentLength",
    "cellHttpResponseGetStatusCode",
    "cellHttpResponseGetContentLength",
    "cellHttpClientSetCookieStatus",
    "cellHttpClientSetProxy",
    "cellHttpClientSetVersion",
    "cellHttpClientSetPipeline",
    "cellHttpClientSetAutoAuthentication",
    "cellHttpClientPollConnections",
    "cellSslCertGetRsaPublicKeyModulus",
    "cellSslCertGetRsaPublicKeyExponent",
    "cellSslCertGetSubjectName",
    "cellSslCertGetIssuerName",
    "cellSslCertGetNameEntryCount",
    "cellSslCertGetNameEntryInfo",
    "cellSaveDataUserListAutoLoad",
    "cellSaveDataUserListAutoSave",
    "sceNpManagerGetAvatarUrl",
    "sceNpManagerRequestTicket",
];

/// The tolua++ runtime's entry points (code addresses), identified from their call shapes in
/// the generated tolua_*_open functions.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tolua {
    Module,
    BeginModule,
    EndModule,
    CClass,
    Function,
    Variable,
    Array,
    Constant,
    UserType,
}

const TOLUA_API: &[(u32, &str, Tolua)] = &[
    (0x53E670, "tolua_module", Tolua::Module),
    (0x53DAFC, "tolua_beginmodule", Tolua::BeginModule),
    (0x53DAD4, "tolua_endmodule", Tolua::EndModule),
    (0x53E454, "tolua_cclass", Tolua::CClass),
    (0x53DF74, "tolua_function", Tolua::Function),
    (0x53DD78, "tolua_variable", Tolua::Variable),
    (0x53DBC4, "tolua_array", Tolua::Array),
    (0x53E00C, "tolua_constant", Tolua::Constant),
    (0x53E87C, "tolua_usertype", Tolua::UserType),
];

/// Hand-identified from Ghidra decompiles.
const MANUAL: &[(u32, &str)] = &[
    (0x695F60, "job_submit"), // generic SPU job submit, returns a handle (33 callers)
    (0x696614, "job_wait"),   // wait on one job handle: 1 ms spin, then usleep(30)
    (0x660818, "batch_last_submitted"), // obj+0x318 - 1 under an lv2 mutex
    (0x660924, "batch_wait"), // poll obj+0x31C >= id, usleep(100) per spin
    (0x5C52A8, "batch_drain_all"), // wait for every submitted batch, then func_005C50AC(0x41)
    (0x4DFDF0, "render_build_views"), // per-view frame build: ~9 submit/wait round trips
    (0x677AD0, "r2o_init"),   // igR2O job descriptor (SPU code 0xB04E80, prio 0x4040FFFF)
    (0x677C0C, "r2o_kick"),   // submit the R2O job when [base]+0x29A is set
    (0x677B44, "r2o_complete"), // job_wait on the R2O handle, post-process results
    (0x677AA4, "r2o_reset"),
    (0x677950, "r2o_post"),
    (0x94F178, "r2o_frame_kick"), // func_00671CB8 then r2o_kick
    // The other submit/wait pairs in render_build_views, named by the "igXxx" job string
    // their module references (pairs share module TOC data).
    (0x5F9C48, "tie_submit"),
    (0x5F9900, "tie_wait"),
    (0x649D7C, "moby_prerender_submit"),
    (0x645994, "moby_prerender_wait"),
    (0x660090, "particle_submit"),
    (0x65EF80, "particle_wait"),
    (0x5D113C, "index_trim_submit"),
    (0x5D0D38, "index_trim_wait"),
    (0x64F31C, "moby_particle_submit"),
    (0x67D7E4, "guppy_prerender_submit"),
    (0x61E1BC, "loose_att_wait"),
    (0x662CE8, "render_mats_wait"),
    (0x54FB18, "anim_vert_wait"),
    // Moby jobs (descriptor table at 0xCA38CC: code EA + name; SPU image job_<EA>).
    (0x644FC0, "moby_consts_submit"), // job_B63680, handle +0x388
    (0x644F74, "moby_consts_wait"),
    (0x647F60, "moby_bsphere_submit"), // job_B89800, handle +0x900
    (0x645C18, "moby_bsphere_wait"),
    (0x623580, "moby_bsphere_visible"), // PPU pre-pass sphere test on moby+0x70 before MobyPreRender
];

/// Generated package open functions (they reference "tolua: embedded Lua code").
const TOLUA_OPEN: &[u32] = &[0x51CE4, 0x25BA20, 0x2957C4, 0x51AFBC];

/// The suffix Sony appends to a name before hashing it to a NID.
const NID_SUFFIX: [u8; 16] = [
    0x67, 0x59, 0x65, 0x99, 0x04, 0x25, 0x04, 0x90, 0x56, 0x64, 0x27, 0x49, 0x94, 0x89, 0x74, 0x1A,
];

/// A function name's NID: the first 4 bytes of SHA-1(name + suffix), little-endian.
fn compute_nid(name: &str) -> u32 {
    let d = Sha1::new()
        .chain_update(name.as_bytes())
        .chain_update(NID_SUFFIX)
        .finalize();
    u32::from_le_bytes([d[0], d[1], d[2], d[3]])
}

fn key(a: u32) -> String {
    format!("0x{a:08X}")
}

/// A C identifier for a label.
fn cident(s: &str) -> String {
    let s: String = s
        .replace("::", "__")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{s}")
    } else {
        s
    }
}

fn read_json(path: &Path) -> Result<Value> {
    let text = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn hex(v: &Value) -> Option<u32> {
    let s = v.as_str()?;
    u32::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16).ok()
}

/// NID to function name: [`FIRMWARE_NAMES`], nid_from_protos.json of the runtime at `ps3r` and
/// [`EXTRA_NIDS`].
fn nid_names(ps3r: &Path) -> HashMap<u32, String> {
    let mut by_nid = HashMap::new();
    let mut add = |name: &str, nid: Option<u32>| {
        by_nid.insert(nid.unwrap_or_else(|| compute_nid(name)), name.to_owned());
    };
    for name in FIRMWARE_NAMES.lines() {
        add(name, None);
    }
    // Names recovered from debug builds' symbol tables, each with its NID.
    if let Ok(Value::Object(modules)) = read_json(&ps3r.join("tools/nid_from_protos.json")) {
        for funcs in modules.values() {
            if let Value::Object(funcs) = funcs {
                for (name, nid) in funcs {
                    let nid = nid.as_str().and_then(|s| {
                        s.strip_prefix("0x")
                            .map_or_else(|| s.parse().ok(), |h| u32::from_str_radix(h, 16).ok())
                    });
                    add(name, nid);
                }
            }
        }
    }
    for n in EXTRA_NIDS {
        by_nid
            .entry(compute_nid(n))
            .or_insert_with(|| (*n).to_owned());
    }
    by_nid
}

/// The executable's loaded segments and TOC.
struct Image {
    data: Vec<u8>,
    segs: Vec<(u32, u32, u32)>,
    toc: u32,
}

impl Image {
    fn load(elf: &Path, out: &Path, stem: &str) -> Result<Self> {
        let data = acit_lift::read(elf)?;
        let segs = read_json(&out.join(format!("{stem}.image.json")))?
            .as_array()
            .ok_or("image.json is not a list")?
            .iter()
            .map(|s| {
                Some((
                    hex(&s["vaddr"])?,
                    hex(&s["filesz"])?,
                    hex(&s["file_offset"])?,
                ))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or("image.json: a segment without vaddr, filesz or file_offset")?;
        let toc = hex(&read_json(&out.join(format!("{stem}.loader.json")))?["module_toc"])
            .ok_or("loader.json has no module_toc")?;
        Ok(Self { data, segs, toc })
    }

    fn read(&self, va: u32, n: u32) -> Option<&[u8]> {
        let (va, n) = (u64::from(va), u64::from(n));
        self.segs.iter().find_map(|&(base, size, off)| {
            let (base, size, off) = (u64::from(base), u64::from(size), u64::from(off));
            (base <= va && va + n <= base + size).then(|| {
                let at = usize::try_from(off + va - base).ok()?;
                self.data.get(at..at + usize::try_from(n).ok()?)
            })?
        })
    }

    fn u32(&self, va: u32) -> Option<u32> {
        self.read(va, 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A printable ASCII string of up to 256 bytes at `va`.
    fn cstr(&self, va: u32) -> Option<String> {
        self.read(va, 1)?;
        let mut out = Vec::new();
        while out.len() < 256 {
            match u32::try_from(out.len())
                .ok()
                .and_then(|n| self.read(va.wrapping_add(n), 1))
            {
                Some(&[c]) if c != 0 => out.push(c),
                _ => break,
            }
        }
        (!out.is_empty() && out.iter().all(|c| (0x20..0x7f).contains(c)))
            .then(|| String::from_utf8(out).ok())?
    }
}

fn sext16(v: u32) -> i64 {
    i64::from(v as u16 as i16)
}

/// Opcode 31's shifts, logicals, sign extensions and counts, by extended opcode: rS is where
/// the others have rD, and rA is written.
const fn x_form_writes_ra(xo: u32) -> bool {
    matches!(
        xo,
        24 | 26
            ..=28
                | 58
                | 60
                | 124
                | 284
                | 316
                | 412
                | 476
                | 536
                | 539
                | 792
                | 794
                | 824
                | 826
                | 827
                | 922
                | 954
                | 986
    )
}

/// The loads and stores with update, which leave the address in rA.
const fn updates_ra(op: u32, w: u32) -> bool {
    match op {
        33 | 35 | 37 | 39 | 41 | 43 | 45 | 49 | 51 | 53 | 55 => true,
        58 | 62 => w & 3 == 1,
        31 => matches!(
            (w >> 1) & 0x3FF,
            53 | 55 | 119 | 181 | 183 | 247 | 311 | 373 | 375 | 439 | 567 | 631 | 695 | 759
        ),
        _ => false,
    }
}

/// Every `bl` in [start, start + size): its address, its target and the values of r3 to r8
/// known there. Tracks constants built by lis/addi/ori/addis and TOC loads (lwz/ld rD,d(r2)),
/// walking the function in a line.
fn scan(img: &Image, start: u32, size: u32) -> Vec<(u32, u32, [Option<u32>; 6])> {
    // A register missing from the map is unknown; one mapped to None is known unknown (as in
    // the Python dict it replaces, where the TOC default only applies to a missing r2).
    let mut regs: HashMap<u32, Option<u32>> = HashMap::new();
    let mut calls = Vec::new();
    let at = |regs: &HashMap<u32, Option<u32>>, r: u32, default: Option<u32>| {
        regs.get(&r).copied().unwrap_or(default)
    };
    for pc in (start..start.saturating_add(size)).step_by(4) {
        let Some(w) = img.u32(pc) else { break };
        let (op, rd, ra, imm) = (w >> 26, (w >> 21) & 31, (w >> 16) & 31, w & 0xFFFF);
        let base_of = |regs: &HashMap<u32, Option<u32>>| {
            if ra == 0 {
                Some(0)
            } else {
                at(regs, ra, (ra == 2).then_some(img.toc))
            }
        };
        let wrap = |v: i64| (v & 0xFFFF_FFFF) as u32;
        match op {
            15 => {
                let v = base_of(&regs).map(|b| wrap(i64::from(b) + (sext16(imm) << 16)));
                regs.insert(rd, v);
            }
            14 => {
                let v = base_of(&regs).map(|b| wrap(i64::from(b) + sext16(imm)));
                regs.insert(rd, v);
            }
            24 => {
                let v = at(&regs, rd, None).map(|v| v | imm);
                regs.insert(ra, v);
            }
            32 | 58 if op == 32 || w & 3 == 0 => {
                let base = if ra == 2 {
                    Some(img.toc)
                } else {
                    at(&regs, ra, None)
                };
                let v = base.and_then(|b| {
                    let d = if op == 58 {
                        sext16(imm & !3) + 4
                    } else {
                        sext16(imm)
                    };
                    img.u32(wrap(i64::from(b) + d))
                });
                regs.insert(rd, v);
            }
            31 if (w >> 1) & 0x3FF == 444 => {
                let rb = (w >> 11) & 31;
                let v = if rd == rb { at(&regs, rd, None) } else { None };
                regs.insert(ra, v);
            }
            18 => {
                let mut li = i64::from(w & 0x03FF_FFFC);
                if li & 0x0200_0000 != 0 {
                    li -= 0x0400_0000;
                }
                let tgt = wrap(if w & 2 != 0 { li } else { i64::from(pc) + li });
                if w & 1 != 0 {
                    let args = std::array::from_fn(|i| at(&regs, 3 + i as u32, None));
                    calls.push((pc, tgt, args));
                    for r in [0, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] {
                        regs.remove(&r);
                    }
                }
            }
            16 | 19 => {}
            // rldicl rA,rS,0,32 (clrldi): a pointer's low word, which is all that is tracked.
            30 if w & 0xFFFE == 0x0020 => {
                let v = at(&regs, rd, None);
                regs.insert(ra, v);
            }
            // The rotates and logicals write rA, from rS where others have rD.
            20 | 21 | 23 | 25..=30 => {
                regs.remove(&ra);
            }
            31 if x_form_writes_ra((w >> 1) & 0x3FF) => {
                regs.remove(&ra);
            }
            // Any other write to rd: forget it (conservative); stores keep registers.
            _ => {
                // The update forms move their base on too.
                if updates_ra(op, w) {
                    regs.remove(&ra);
                }
                // 36 to 55 are the stores and, from 48, the floating-point loads.
                if ![36, 37, 38, 39, 44, 45, 47, 62].contains(&op) && !(48..=55).contains(&op) {
                    regs.remove(&rd);
                }
            }
        }
    }
    calls
}

fn entry(label: &str, cident: &str, src: &str) -> Value {
    json!({"label": label, "cident": cident, "src": src})
}

fn src_of(v: &Value) -> &str {
    v["src"].as_str().unwrap_or_default()
}

fn import_names(
    out: &mut BTreeMap<String, Value>,
    imports: &Value,
    nids: &HashMap<u32, String>,
) -> usize {
    let mut n = 0;
    for imp in imports.as_array().into_iter().flatten() {
        let (Some(nid), Some(stub)) = (hex(&imp["nid"]), hex(&imp["stub"])) else {
            continue;
        };
        let library = imp["library"].as_str().unwrap_or_default();
        let name = nids
            .get(&nid)
            .cloned()
            .unwrap_or_else(|| format!("{library}_nid_{nid:08x}"));
        out.insert(
            key(stub),
            entry(
                &format!("{library}::{name} (import)"),
                &format!("imp_{name}"),
                "import",
            ),
        );
        n += 1;
    }
    n
}

fn tolua_names(
    img: &Image,
    sizes: &HashMap<u32, u32>,
    out: &mut BTreeMap<String, Value>,
) -> Result<usize> {
    let mut n = 0;
    let mut put = |out: &mut BTreeMap<String, Value>, opd: Option<u32>, label: &str, kind: &str| {
        let Some(code) = opd.filter(|&o| o != 0).and_then(|o| img.u32(o)) else {
            return;
        };
        if code == 0 || !sizes.contains_key(&code) {
            return;
        }
        let k = key(code);
        if out
            .get(&k)
            .is_some_and(|v| matches!(src_of(v), "import" | "tolua_api"))
        {
            return;
        }
        out.insert(
            k,
            entry(
                &format!("lua {kind} {label}"),
                &format!("lua_{}", cident(label)),
                "tolua",
            ),
        );
        n += 1;
    };
    for &open in TOLUA_OPEN {
        let size = *sizes
            .get(&open)
            .ok_or_else(|| format!("functions.json has no {}", key(open)))?;
        let mut stack: Vec<String> = Vec::new();
        for (_, tgt, r) in scan(img, open, size) {
            let api = TOLUA_API.iter().find(|a| a.0 == tgt).map(|a| a.2);
            let name = r[1].filter(|&p| p != 0).and_then(|p| img.cstr(p));
            let scope = stack
                .iter()
                .filter(|s| !s.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join("::");
            let q = |s: &str| {
                if scope.is_empty() {
                    s.to_owned()
                } else {
                    format!("{scope}::{s}")
                }
            };
            match (api, &name) {
                (Some(Tolua::BeginModule), _) => stack.push(name.clone().unwrap_or_default()),
                (Some(Tolua::EndModule), _) => {
                    stack.pop();
                }
                (Some(Tolua::CClass), Some(name)) => {
                    put(out, r[4], &format!("{}::__gc", q(name)), "collector");
                }
                (Some(Tolua::Function), Some(name)) => put(out, r[2], &q(name), "function"),
                (Some(Tolua::Variable | Tolua::Array), Some(name)) => {
                    put(out, r[2], &format!("{}.get", q(name)), "getter");
                    put(out, r[3], &format!("{}.set", q(name)), "setter");
                }
                _ => {}
            }
        }
    }
    Ok(n)
}

fn name_pass(root: &Path) -> Result<()> {
    let out_root = env::var_os("APH_OUT").map_or_else(|| root.join("out"), PathBuf::from);
    let stem = env::var("APH_ELF_STEM").unwrap_or_else(|_| "EBOOT".into());
    let elf = env::var_os("APH_ELF").map_or_else(|| root.join("input/EBOOT.ELF"), PathBuf::from);
    let img = Image::load(&elf, &out_root, &stem)?;
    let funcs = read_json(&root.join("analysis/ghidra/functions.json"))?;
    let sizes: HashMap<u32, u32> = funcs
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((hex(&f["addr"])?, u32::try_from(f["size"].as_u64()?).ok()?)))
        .collect();

    let base = out_root.join("ghidra_names.json");
    let mut out: BTreeMap<String, Value> = if base.is_file() {
        match read_json(&base)? {
            Value::Object(m) => m.into_iter().collect(),
            _ => return Err(format!("{}: not an object", base.display())),
        }
    } else {
        BTreeMap::new()
    };
    for v in out.values_mut() {
        if let Value::Object(m) = v {
            m.entry("src").or_insert_with(|| "string".into());
        }
    }

    let nids = nid_names(&root.join("tools/perihelion/ps3recomp"));
    let imports = read_json(&out_root.join(format!("{stem}.imports.json")))?;
    let ni = import_names(&mut out, &imports, &nids);
    for (a, name, _) in TOLUA_API {
        out.insert(key(*a), entry(name, name, "tolua_api"));
    }
    let nt = tolua_names(&img, &sizes, &mut out)?;
    for (a, name) in MANUAL {
        out.insert(key(*a), entry(name, name, "manual"));
    }

    // cidents must be unique for optional renaming
    let mut seen: HashMap<String, String> = HashMap::new();
    for (k, v) in &mut out {
        let c = v["cident"].as_str().unwrap_or_default().to_owned();
        if seen.contains_key(&c) {
            v["cident"] = format!("{c}_{}", &k[2..]).into();
        }
        seen.insert(c, k.clone());
    }

    let dst = out_root.join("names.json");
    let map: Map<String, Value> = out.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let text = serde_json::to_vec_pretty(&Value::Object(map)).map_err(|e| e.to_string())?;
    acit_lift::write(&dst, &text)?;
    let mut by_src: BTreeMap<&str, usize> = BTreeMap::new();
    for v in out.values() {
        *by_src.entry(src_of(v)).or_default() += 1;
    }
    println!(
        "imports {ni}, tolua {nt}, total {} of {} functions -> {}",
        out.len(),
        sizes.len(),
        dst.display()
    );
    println!("{by_src:?}");
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let root = match args.as_slice() {
        [] => default_root(),
        [flag, r] if flag == "--root" => PathBuf::from(r),
        _ => {
            eprintln!("usage: name-pass [--root DIR]");
            return ExitCode::from(2);
        }
    };
    match name_pass(&root) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("name-pass: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nids_hash_as_the_firmware_does() {
        // Known NIDs from real import tables.
        assert_eq!(compute_nid("cellSysutilRegisterCallback"), 0x9D98_AFA0);
        assert_eq!(compute_nid("sys_process_exit"), 0xE6F2_C1E7);
    }

    #[test]
    fn cidents() {
        assert_eq!(cident("Foo::bar.get"), "Foo__bar_get");
        assert_eq!(cident("3d"), "_3d");
    }

    #[test]
    fn firmware_names_are_one_identifier_a_line() {
        for n in FIRMWARE_NAMES.lines() {
            assert!(
                !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "{n}"
            );
        }
    }

    /// A tiny image: addis/addi build a string pointer in r4, then `bl` the tolua_function
    /// entry; the scan reports r4 at the call and forgets volatile registers after it.
    #[test]
    fn scan_tracks_constants_to_calls() {
        let base = 0x10000u32;
        let words: Vec<u32> = vec![
            (15 << 26) | (4 << 21) | 1,                // lis r4, 1       -> 0x10000
            (14 << 26) | (4 << 21) | (4 << 16) | 0x20, // addi r4, r4, 0x20 -> 0x10020
            (24 << 26) | (4 << 21) | (5 << 16) | 3,    // ori r5, r4, 3  -> 0x10023
            (18 << 26) | 0x10 | 1,                     // bl +0x10
            (18 << 26) | 0x10 | 1,                     // bl +0x10 (r4 forgotten)
        ];
        let mut data: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        data.resize(0x40, 0);
        let img = Image {
            data,
            segs: vec![(base, 0x40, 0)],
            toc: 0,
        };
        let calls = scan(&img, base, 20);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].1, base + 12 + 0x10);
        assert_eq!(calls[0].2[1], Some(0x10020));
        assert_eq!(calls[0].2[2], Some(0x10023));
        assert_eq!(calls[1].2[1], None);
    }

    /// r3 to r8 at a `bl` after `words`, with r31 = 0x10020 and r4 = 0x10000 before them.
    fn args_after(words: &[u32]) -> [Option<u32>; 6] {
        let base = 0x10000u32;
        let all = [
            (15 << 26) | (31 << 21) | 1,
            (14 << 26) | (31 << 21) | (31 << 16) | 0x20,
            (15 << 26) | (4 << 21) | 1,
        ];
        let all = all.iter().chain(words).chain(&[(18 << 26) | 0x40 | 1]);
        let mut data: Vec<u8> = all.flat_map(|w| w.to_be_bytes()).collect();
        let size = data.len() as u32;
        data.resize(0x80, 0);
        let img = Image {
            data,
            segs: vec![(base, 0x80, 0)],
            toc: 0,
        };
        scan(&img, base, size)[0].2
    }

    #[test]
    fn scan_knows_which_register_is_written() {
        let r4 = |words: &[u32]| args_after(words)[1];
        // clrldi r4,r31,32: r4 has r31's word, and r31 keeps it (clrldi r5,r31,32).
        let clrldi = |a: u32| (30 << 26) | (31 << 21) | (a << 16) | 0x20;
        assert_eq!(clrldi(4), 0x7BE4_0020);
        let args = args_after(&[clrldi(4), clrldi(5)]);
        assert_eq!((args[1], args[2]), (Some(0x10020), Some(0x10020)));
        // rlwinm r4,r31,...; extsw r4,r31; lwzu r6,4(r4); stdu r31,8(r4).
        assert_eq!(r4(&[(21 << 26) | (31 << 21) | (4 << 16) | 0x3E]), None);
        assert_eq!(
            r4(&[(31 << 26) | (31 << 21) | (4 << 16) | (986 << 1)]),
            None
        );
        assert_eq!(r4(&[(33 << 26) | (6 << 21) | (4 << 16) | 4]), None);
        assert_eq!(r4(&[(62 << 26) | (31 << 21) | (4 << 16) | 9]), None);
        // stw r4,0(r31) writes neither.
        assert_eq!(r4(&[(36 << 26) | (4 << 21) | (31 << 16)]), Some(0x10000));
    }
}
