//! The shared Insomniac engine layer the recompiled games run on.
//!
//! Parts of the games' code move here one at a time, each behind the same interface as the
//! code it replaces and checked against it before it counts. [`jobs`] holds SPU job kernels;
//! [`ppu_record`] records calls of hot lifted PPU functions for the replay benchmark; [`menu`]
//! handles the rows Aphelion adds to the game's menus; [`remaster`] the classic/remastered look; [`fps_cap`] the frame-rate cap; [`mouse`]
//! when the window takes the mouse back; [`aim`] aim assist for every input; [`weapon_range`]
//! long-range bullet settings; [`tether_prompt`] the Kinetic Tether HUD prompt latch state;
//! `ios_gpu_gate` (iOS only) keeps GPU work off while the app is in the background,
//! and `ios_sim_draw` (Simulator only) draws what the Simulator's GPU can't.

// Every thread_local! here already has a const initializer; on Android clippy's lint
// misreads the OS-backed thread-local expansion and asks for one anyway.
#![cfg_attr(
    target_os = "android",
    allow(
        clippy::missing_const_for_thread_local,
        reason = "false positive: the initializers are already const"
    )
)]

/// The Android second screen: its JNI and C entry points (crates/companion android.rs) go into
/// the game with the kernels.
pub use aphelion_companion as companion;
/// The iPhone and iPad shell's game data checks, linked in for their C ABI (aph_files_prepare,
/// crates/game-files/src/ios_api.rs).
#[cfg(target_os = "ios")]
pub use aphelion_files as game_files;
/// The Android sampling profiler, linked in for acit_profiler_start (crates/profiler).
pub use aphelion_profiler as profiler;
/// Update 1.20 for the same shell, linked in for its C ABI (aph_update_*,
/// crates/get-update/src/ios_api.rs).
#[cfg(target_os = "ios")]
pub use aphelion_update as get_update;
pub mod acit;
pub mod aim;
#[cfg(target_os = "android")]
pub mod android_restart;
pub mod aspect;
pub mod benchmark;
pub mod boot;
pub mod bridge;
pub mod cheats;
pub mod coll_trace;
pub mod collrec;
#[cfg(all(target_arch = "x86_64", any(target_os = "linux", windows)))]
pub mod cpu_check;
pub mod discord;
pub mod display;
pub mod ds_weapons;
pub mod ffi;
pub mod fps_cap;
pub mod frame_times;
pub mod frame_trace;
pub mod fur;
pub mod fx_params;
#[cfg(unix)]
pub mod guest_probe;
pub mod helmet;
pub mod hero_health;
pub mod igpm;
#[cfg(target_os = "ios")]
pub mod ios_gpu_gate;
#[cfg(any(test, all(target_os = "ios", target_abi = "sim")))]
pub mod ios_sim_draw;
pub mod jobs;
pub mod lights;
pub mod matpack;
pub mod menu;
pub mod menu_archive;
mod menu_cache;
pub mod menu_keycaps;
pub mod menu_prepare;
pub mod menu_rows;
pub mod menu_text;
pub mod mesh_regs;
pub mod meshpack;
pub mod modal_present;
pub mod mouse;
pub mod option_pages;
pub mod pad_names;
pub mod placed_lights;
pub mod poll;
pub mod ppu;
pub mod ppu_native;
pub mod ppu_record;
pub mod prompt_map;
pub mod prompts;
pub mod ramdump;
pub mod record;
pub mod remaster;
pub mod replay;
pub mod save_log;
pub mod savesync_menu;
pub mod shader_keys;
pub mod shaders;
pub mod smooth_edges;
pub mod spike_sampler;
pub mod sprint;
pub mod sunprobe;
#[cfg(test)]
mod test_runtime;
pub mod tether_prompt;
pub mod texdecode;
pub mod texload;
pub mod texpack;
pub mod thermal;
#[cfg(not(windows))]
pub mod walker_idle;
pub mod water_wakes;
pub mod weapon_range;
#[cfg(any(target_os = "emscripten", test))]
pub mod web_fs;
pub mod wind;
pub mod zurkon;

/// The desktop mouse (crates/mouse), re-exported so its C functions are in the game's static library.
pub use aphelion_mouse as desktop_mouse;
