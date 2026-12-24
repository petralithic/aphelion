//! Windows: the launcher's icon and version details as a resource in the .exe, compiled with
//! `zig rc` (zig is the Windows cross toolchain here) and handed to the linker. Without zig the
//! program still builds, with the window's own icon only.

use std::path::{Path, PathBuf};
use std::process::Command;

const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

/// An .ico of PNG images (Windows Vista and later read them).
fn ico(assets: &Path) -> Vec<u8> {
    let pngs: Vec<Vec<u8>> = SIZES
        .iter()
        .map(|z| std::fs::read(assets.join(format!("emblem_{z}.png"))).expect("emblem png"))
        .collect();
    let n = u16::try_from(pngs.len()).unwrap_or(0);
    let mut o = vec![0, 0, 1, 0];
    o.extend(n.to_le_bytes());
    let mut at = 6 + 16 * u32::from(n);
    for (z, p) in SIZES.iter().zip(&pngs) {
        let side = u8::try_from(*z).unwrap_or(0); // 256 is written as 0
        o.extend([side, side, 0, 0, 1, 0, 32, 0]);
        let len = u32::try_from(p.len()).unwrap_or(0);
        o.extend(len.to_le_bytes());
        o.extend(at.to_le_bytes());
        at += len;
    }
    for p in &pngs {
        o.extend(p);
    }
    o
}

fn main() {
    let assets = PathBuf::from("../../games/acit/launcher/assets");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", assets.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out.join("icon.ico"), ico(&assets)).expect("icon.ico");
    let v = env!("CARGO_PKG_VERSION");
    let nums = v
        .split('.')
        .chain(["0", "0", "0"])
        .take(4)
        .collect::<Vec<_>>()
        .join(",");
    let rc = format!(
        "1 ICON \"icon.ico\"\n\
         1 VERSIONINFO\nFILEVERSION {nums}\nPRODUCTVERSION {nums}\nFILEOS 0x40004\nFILETYPE 0x1\nBEGIN\n\
         BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904B0\"\nBEGIN\n\
         VALUE \"FileDescription\", \"Aphelion Launcher\"\n\
         VALUE \"ProductName\", \"Aphelion\"\n\
         VALUE \"FileVersion\", \"{v}\"\nVALUE \"ProductVersion\", \"{v}\"\nEND\nEND\n\
         BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x409, 1200\nEND\nEND\n"
    );
    std::fs::write(out.join("launcher.rc"), rc).expect("launcher.rc");
    let res = out.join("launcher.res");
    let ok = Command::new("zig")
        .args(["rc", "/:target", "x86_64", "/fo"])
        .arg(&res)
        .arg(out.join("launcher.rc"))
        .current_dir(&out)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=zig rc failed or is missing: the .exe has no icon resource");
    }
}
