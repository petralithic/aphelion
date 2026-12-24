//! patch-lift's update 1.20 source hooks leave a chunk's other bytes as they are.
//!
//! v1.0.0's update 1.20 build broke on Windows when Python wrote chunks in the locale's encoding
//! (cp1252) and read them back as UTF-8. patch-lift works on bytes: a chunk holding UTF-8 and a
//! byte that isn't UTF-8 (nor cp1252) must come back unchanged around the hook. Ported from
//! games/acit/tests/test_lift_encoding.py.

mod common;

use common::{Scratch, text};
use sha2::{Digest, Sha256};
use std::fs;
use std::process::Command;

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn chunk_bytes_survive() {
    let function = "void func_004C76D0(ppu_context* ctx) {\n    ctx->gpr[3] = 0;\n}\n";
    let after = "void func_004C76D0(ppu_context* ctx) {\n        acit_publish_menu_keyboard(ctx);\n    ctx->gpr[3] = 0;\n}\n";
    // UTF-8 "é", and 0x81 (not UTF-8, not cp1252)
    let head: &[u8] = b"#include \"ppu_recomp.h\"\n// caf\xc3\xa9 \x81\n";
    let d = Scratch::new("u120-bytes");
    fs::create_dir_all(d.join("versions")).unwrap();
    let elf = d.join("EBOOT.ELF");
    fs::write(&elf, b"\x7fELF stub").unwrap();
    let recipe = serde_json::json!({
        "schema": 1, "profile": "BCUS98124-1.20", "elf_sha256": sha(b"\x7fELF stub"),
        "sdk_base": 0, "preamble": "// acit update hooks\n",
        "hooks": [{"function": "004C76D0", "before_sha256": sha(function.as_bytes()),
                   "after_sha256": sha(after.as_bytes()), "includes": [],
                   "edits": [[1, 0, "        acit_publish_menu_keyboard(ctx);\n"]]}],
    });
    fs::write(
        d.join("versions/BCUS98124-1.20-hooks.json"),
        recipe.to_string(),
    )
    .unwrap();
    let recomp = d.join("recomp");
    fs::create_dir_all(&recomp).unwrap();
    let chunk = recomp.join("ppu_recomp_000.cpp");
    fs::write(&chunk, [head, function.as_bytes()].concat()).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_patch-lift"))
        .arg("--root")
        .arg(&*d)
        .arg("--apply-update-hooks")
        .arg(&recomp)
        .arg(&elf)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let out = fs::read(&chunk).unwrap();
    assert!(out.starts_with(b"#include \"ppu_recomp.h\"\n"));
    let has = |needle: &[u8]| out.windows(needle.len()).any(|w| w == needle);
    assert!(has(b"// caf\xc3\xa9 \x81\n"));
    assert!(has(after.as_bytes()));
}
