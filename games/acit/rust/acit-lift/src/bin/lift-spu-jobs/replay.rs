//! `--replay DIR [LIFT]`: the folder crates/lifted-replay wants as `APH_LIFTED_SPU`'s parent.
//!
//! The game's own lift lacks two kinds of the physics job's modules, as the game runs the whole
//! job in Rust. The solver for places, the joints and the contacts are there only as jobs, at
//! 0x100 (they have the same header), and the tests want them where the job loads them. Of the
//! tests of two shapes the lift misses the function the job calls: only a pointer in the module
//! names it. This copies the lift and adds both.

use super::{Block, Ctx, lift_all, lifted};
use acit_lift::{Result, spu};
use std::fs;
use std::path::Path;

/// What the tests call a module, where the job loads it, and what the lift has it as.
const RENAMED: [(&str, u64, &str); 13] = [
    ("B28D00", 0x1_CD20, "sub_B39180_1CD20"),
    ("B36A80", 0x2_8D50, "job_B36A80"),
    ("B30A80", 0x2_C890, "job_B30F00"),
    ("B2F380", 0x2_C890, "job_B2F800"),
    ("B2E900", 0x2_C890, "job_B2ED80"),
    ("B2DC80", 0x2_C890, "job_B2E100"),
    ("B2D400", 0x2_C890, "job_B2D880"),
    ("B2C880", 0x2_C890, "job_B2CD00"),
    ("B31780", 0x2_C890, "job_B31C00"),
    ("B2FA80", 0x2_C890, "job_B2FF00"),
    ("B30980", 0x2_C890, "job_B30E00"),
    ("B32480", 0x2_C890, "job_B32900"),
    ("B31180", 0x2_C890, "job_B31600"),
];

/// The tests of two shapes.
const TOUCH: [(&str, u64); 9] = [
    ("DCD180", 0x2_9010),
    ("DCCA00", 0x2_9010),
    ("DCAE00", 0x2_9490),
    ("DCB600", 0x2_9990),
    ("DCD580", 0x2_A740),
    ("DC5700", 0x2_A410),
    ("DCE580", 0x2_B040),
    ("DCFF80", 0x2_BE40),
    ("DC6A00", 0x2_AE90),
];

/// Copies a folder's files, those `wanted` takes by name, and its folders one level down.
fn copy(from: &Path, to: &Path, wanted: fn(&str) -> bool) -> Result<()> {
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(to).map_err(|e| at(to, e))?;
    for f in fs::read_dir(from).map_err(|e| at(from, e))? {
        let (path, to) = f
            .map(|f| (f.path(), to.join(f.file_name())))
            .map_err(|e| at(from, e))?;
        if path.is_dir() {
            copy(&path, &to, wanted)?;
        } else if path
            .file_name()
            .is_some_and(|n| wanted(&n.to_string_lossy()))
        {
            fs::copy(&path, &to).map_err(|e| at(&path, e))?;
        }
    }
    Ok(())
}

/// The words of `raw` before its zeros at the end, which only fill the gap to the next job.
fn without_padding(raw: &[u8]) -> &[u8] {
    let used = raw.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    &raw[..used.next_multiple_of(16).min(raw.len())]
}

/// The function a module's first word after the GUID names, from the module's start.
fn named(raw: &[u8]) -> Option<u64> {
    let first = u32::from_be_bytes(raw.get(16..20)?.try_into().ok()?);
    let at = u64::from(first) + 0x20;
    (at < raw.len() as u64 && at % 4 == 0).then_some(at)
}

pub fn main_replay(root: &Path, jobs: usize, lift: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        return Err(format!("{}: is there already", to.display()));
    }
    copy(&lift.join("spu"), &to.join("spu"), |n| {
        Path::new(n)
            .extension()
            .is_some_and(|e| e == "c" || e == "h")
    })?;
    copy(&lift.join("spu_jobs"), &to.join("spu_jobs"), |n| {
        Path::new(n).extension().is_some_and(|e| e == "bin")
    })?;
    // The sound programs' job manager, whose services the tests of those call.
    let modules = lift.join("policy_modules");
    if modules.is_dir() {
        copy(&modules, &to.join("spu_jobs"), |n| n == "pm_wwsjob.bin")?;
    }
    let c = Ctx {
        root: root.to_path_buf(),
        out_raw: to.join("spu_jobs"),
        spu_dir: to.join("spu"),
        jobs,
    };
    let read = |name: &str| acit_lift::read(&c.out_raw.join(format!("{name}.bin")));
    let mut blocks = Vec::new();
    for (name, base, from) in RENAMED {
        let raw = read(from)?;
        let raw = without_padding(&raw).to_vec();
        let entry = base + spu::module_entry(&raw).map_or(0x20, u64::from);
        blocks.push(Block {
            name: format!("sub_{name}_{base:05X}"),
            raw,
            base,
            entry,
            args: vec!["--reloc".into()],
        });
    }
    for (name, base) in TOUCH {
        let name = format!("sub_{name}_{base:05X}");
        let raw = read(&name)?;
        let at = named(&raw).ok_or_else(|| format!("{name}: names no function"))?;
        let mut hints = vec![at];
        hints.extend(spu::module_entry(&raw).map(u64::from));
        let hints: Vec<String> = hints.iter().map(|x| format!("{:#x}", x + base)).collect();
        blocks.push(Block {
            name,
            raw,
            base,
            entry: base,
            args: vec!["--reloc".into(), "--extra-funcs".into(), hints.join(",")],
        });
    }
    for (b, ok) in blocks.iter().zip(lift_all(&c, &blocks)?) {
        lifted(&b.name, ok)?;
    }
    println!(
        "{} modules added; test with APH_LIFTED_SPU={}",
        blocks.len(),
        c.spu_dir.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_module_ends_with_its_last_words() {
        let mut raw = vec![0; 0x100];
        raw[0x81] = 1;
        assert_eq!(super::without_padding(&raw).len(), 0x90);
        raw[0xFF] = 1;
        assert_eq!(super::without_padding(&raw).len(), 0x100);
        assert!(super::without_padding(&[0; 32]).is_empty());
    }

    #[test]
    fn a_module_names_its_function() {
        let mut raw = vec![0; 0x100];
        raw[19] = 0x40;
        assert_eq!(super::named(&raw), Some(0x60));
        raw[17] = 1;
        assert_eq!(super::named(&raw), None);
        assert_eq!(super::named(&[0; 8]), None);
    }
}
