//! Guest registers in C locals: Perihelion's `ppu::locals`, run on the finished lift.
//!
//! The last step of a lift, after every hook, since the hook recipes match the lifter's own
//! text. `versions/PROFILE-mod-hookable.txt` names the functions a mod may hook; their callers leave every
//! register in the context, and the mod loader (crates/engine `acit/mods.rs`) refuses others.

use crate::{Result, read};
use perihelion_compiler::ppu::locals::{Observed, Options, run};
use std::path::Path;

/// The switch. On for a lift made on arm64 (the Mac's and Android's builds), off for x86-64:
/// with 16 registers against 31 the locals spill about as much as they save, and nobody has
/// timed it on that hardware (docs/experiments.md). `APH_REG_LOCALS=0` or `1` overrides it:
/// the launcher sets it by target; set 0 to lift on a Mac for a PC build.
const ON: bool = cfg!(target_arch = "aarch64");

fn enabled() -> bool {
    match std::env::var("APH_REG_LOCALS").as_deref() {
        Ok("0") => false,
        Ok("1") => true,
        _ => ON,
    }
}

/// The functions listed as `XXXXXXXX what it is` at the start of a line.
fn hookable(list: &str) -> Observed {
    list.lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(a, _)| a.len() == 8)
        .filter_map(|(a, _)| u32::from_str_radix(a, 16).ok())
        .collect()
}

/// PROFILE's list of the functions mods hook.
fn watched(root: &Path, profile: &str) -> Result<Observed> {
    let path = root.join(format!("versions/{profile}-mod-hookable.txt"));
    let list = String::from_utf8(read(&path)?).map_err(|e| format!("{}: {e}", path.display()))?;
    let watched = hookable(&list);
    if watched.is_empty() {
        return Err(format!(
            "{} lists no function: has its format changed?",
            path.display()
        ));
    }
    Ok(watched)
}

/// Puts the registers of PROFILE's lift in RECOMP in locals, if this build wants it.
pub fn apply(recomp: &Path, root: &Path, profile: &str) -> Result<()> {
    if !enabled() {
        println!("register locals: off");
        return Ok(());
    }
    let watched = watched(root, profile)?;
    let s = run(
        recomp,
        Options {
            frames: true,
            direct: true,
        },
        &watched,
    )?;
    println!(
        "register locals: {} of {} functions, {} hookable",
        s.functions - s.unparsed - s.unpaid,
        s.functions,
        watched.len()
    );
    Ok(())
}

/// Whether the lift in RECOMP has its registers in locals.
pub fn present(recomp: &Path) -> Result<bool> {
    let header = recomp.join("ppu_recomp.h");
    Ok(header.is_file() && has_locals(&read(&header)?))
}

/// The pass leaves its macros at the end of the lift's header.
fn has_locals(header: &[u8]) -> bool {
    memchr::memmem::find(header, b"define PPU_SO_OF(").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mark is Perihelion's: run the pass on a lift of one function and look for it.
    #[test]
    fn knows_a_lift_with_locals() {
        let d = std::env::temp_dir().join(format!("reg-locals-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("ppu_recomp.h"), "/* header */\n").unwrap();
        std::fs::write(
            d.join("ppu_recomp_000.cpp"),
            "void func_00010000(ppu_context* ctx) {\n        ctx->gpr[3] = 1;\n        return;\n}\n",
        )
        .unwrap();
        let header = || std::fs::read(d.join("ppu_recomp.h")).unwrap();
        assert!(!has_locals(&header()));
        let o = Options {
            frames: true,
            direct: true,
        };
        run(&d, o, &Observed::new()).unwrap();
        assert!(has_locals(&header()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn takes_the_listed_functions_and_not_the_comment_s_example() {
        let h = "# 00000001 an example\nFunctions 1\n0050A83C luaD_throw: a Lua error\n";
        assert_eq!(hookable(h), Observed::from([0x0050_A83C]));
    }

    /// Each list has its own version's addresses: 1.20's are where its functions table says.
    #[test]
    fn every_version_has_its_own_list() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let of = |profile: &str| watched(&root, profile).unwrap();
        let (disc, update) = (of("BCUS98124-1.00"), of("BCUS98124-1.20"));
        assert!(disc.contains(&0x0029_A4F4) && update.contains(&0x0029_A57C));
        assert_eq!(disc.len(), update.len());
        assert_eq!(disc.len(), of("BCES00511-1.00").len());
        let moved = crate::read(&root.join("versions/BCUS98124-1.20-host-functions.tsv")).unwrap();
        let moved = String::from_utf8(moved).unwrap();
        for l in moved.lines() {
            let mut f = l.split('\t').map(|a| u32::from_str_radix(a, 16));
            if let (Some(Ok(a)), Some(Ok(b))) = (f.next(), f.next())
                && disc.contains(&a)
            {
                assert!(update.contains(&b), "{a:08X} is {b:08X} on 1.20");
                assert!(a == b || !update.contains(&a), "{a:08X} is the disc's");
            }
        }
        assert!(watched(&root, "BCUS98124-9.99").is_err());
    }
}
