//! Into the Nexus's functions that run in Rust (crates/engine, `ffi::nexus`), by their job's place
//! in the executable and the SHA-256 of its bytes.

use super::*;

/// The game these are for, by its game.toml's `title_id`.
const TITLE_ID: &str = "BCUS99245";

/// The vertex job (crates/engine, `vertex_x86`), its loop and its triangle cull.
const VERTICES: &str = "job_C7CA00";
const VERTICES_SHA: &str = "8e6d3234f47e52de48ca32fc3cfd41861f9b80ffdf47d9b8b34c4352972b05aa";
const FUNCTIONS: [(u32, &str); 2] = [
    (0x120, "aph_nexus_vtx_xform"),
    (0x3C0, "aph_nexus_vtx_cull"),
];

/// Has the job `name` (bytes `raw`) of the game `title_id` ask the Rust versions of its functions
/// first, if it has any.
pub(super) fn patch(path: &Path, title_id: &str, name: &str, raw: &[u8]) -> Result<()> {
    if title_id != TITLE_ID || name != VERTICES {
        return Ok(());
    }
    let got = acit_lift::sha256_hex(raw);
    if got != VERTICES_SHA {
        return Err(format!(
            "{name}: its bytes are {got}, not {VERTICES_SHA}: check its Rust versions against them first"
        ));
    }
    for (entry, kernel) in FUNCTIONS {
        // The bytes are the ones checked, so any lift of them will do.
        let lifted = region_sha(&acit_lift::read(path)?, name, entry).unwrap_or_default();
        patch_native_func(path, name, entry, kernel, &lifted)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a game build's lift (`APH_LIFTED_SPU_NEXUS`, its `spu` folder; skipped without it).
    #[test]
    fn the_vertex_job_asks_its_rust_versions() {
        let Ok(spu) = std::env::var("APH_LIFTED_SPU_NEXUS") else {
            return;
        };
        let spu = Path::new(&spu);
        let raw = spu
            .with_file_name("spu_jobs")
            .join(format!("{VERTICES}.bin"));
        let raw = std::fs::read(raw).unwrap();
        let path = std::env::temp_dir().join(format!("aph-nexus-lift-{}.c", std::process::id()));
        std::fs::copy(spu.join(VERTICES).join("spu_recomp.c"), &path).unwrap();
        patch(&path, TITLE_ID, VERTICES, &raw).unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        for (_, f) in FUNCTIONS {
            let call = format!("if ({f}(SPU_LS_BASE(ctx), ctx->gpr[0]._u32, ctx->int_enable))");
            assert_eq!(out.matches(&call).count(), 1, "{f}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn only_the_checked_job_of_this_game_is_patched() {
        let path = std::env::temp_dir().join(format!("aph-nexus-{}.c", std::process::id()));
        std::fs::write(&path, "x").unwrap();
        // Other bytes than the ones checked.
        assert!(patch(&path, TITLE_ID, VERTICES, &[0; 64]).is_err());
        // Another game, and a job that stays lifted.
        patch(&path, "BCUS98127", VERTICES, &[0; 64]).unwrap();
        patch(&path, TITLE_ID, "job_C15100", &[0; 64]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x");
        std::fs::remove_file(&path).unwrap();
    }
}
