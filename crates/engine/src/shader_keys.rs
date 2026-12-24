//! A Crack in Time's shader key list (`games/acit/shaders/keys.skeys`), registered with
//! Perihelion's renderer so a first play compiles its pipelines before they are drawn
//! (perihelion-runtime's `rsx::shader_keys`).
//!
//! The list holds no shader programs: hashes, fingerprints and lengths of the game's vertex
//! and fragment programs, each program pair's draw-engine inputs, and the Vulkan state of the
//! pipeline variants built from them. At run time the renderer finds the programs themselves
//! in the player's own game, in the memory the RSX reads, and only uses bytes that hash to a
//! listed key. Made with Perihelion's `shader-keys build` from a warm benchmark route's
//! `program-list.bin` and `pipeline-list.bin` (docs/replay-benchmarks.md, "Shader keys").

static LIST: &[u8] = include_bytes!("../../../games/acit/shaders/keys.skeys");

/// `void aph_shader_keys_register(void)`: before `rsx_backend_init`. `RSX_SHADER_KEYS=0`
/// turns the list off, `RSX_SHADER_KEYS=<file>` uses another.
#[unsafe(no_mangle)]
pub extern "C" fn aph_shader_keys_register() {
    if let Err(e) = perihelion_runtime::rsx::shader_keys::register(LIST) {
        eprintln!("[shader keys] the built-in list: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_list_reads() {
        let l = perihelion_runtime::rsx::shader_keys::List::parse(super::LIST).expect("list");
        assert!(!l.pairs.is_empty() && l.vdesc_count() > 0);
    }
}
