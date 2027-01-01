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
//!
//! The `game-acit` feature (on by default) is A Crack in Time's own part: every module that knows
//! its addresses. Another game's build leaves them out, since on any other executable they would
//! read and patch the wrong memory; [`boot::game`] is where the shared boot calls into them.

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
#[cfg(feature = "game-acit")]
pub mod acit;
#[cfg(feature = "game-acit")]
pub mod aim;
#[cfg(target_os = "android")]
pub mod android_restart;
#[cfg(feature = "game-acit")]
pub mod aspect;
pub mod benchmark;
pub mod boot;
#[cfg(feature = "game-acit")]
pub mod boots_help;
pub mod boots_steer;
pub mod bridge;
#[cfg(feature = "game-acit")]
pub mod cheats;
#[cfg(feature = "game-acit")]
pub mod coll_trace;
pub mod collrec;
/// Compiled again by itself for the game (`build.rs`); here for its tests.
#[cfg(all(test, target_arch = "x86_64", target_os = "linux"))]
#[allow(dead_code, reason = "the entries are the game's")]
mod cpu_check;
#[cfg(feature = "game-acit")]
pub mod discord;
pub mod display;
#[cfg(feature = "game-acit")]
pub mod ds_weapons;
pub mod ffi;
pub mod fps_cap;
pub mod frame_times;
pub mod frame_trace;
#[cfg(feature = "game-acit")]
pub mod fur;
#[cfg(feature = "game-acit")]
pub mod fx_params;
#[cfg(unix)]
pub mod guest_probe;
pub mod helmet;
#[cfg(feature = "game-acit")]
pub mod hero_health;
#[cfg(feature = "game-acit")]
pub mod igpm;
#[cfg(target_os = "ios")]
pub mod ios_gpu_gate;
#[cfg(any(test, all(target_os = "ios", target_abi = "sim")))]
pub mod ios_sim_draw;
#[cfg(feature = "game-acit")]
pub mod jobs;
#[cfg(feature = "game-acit")]
pub mod lights;
pub mod limit;
pub mod logs;
#[cfg(not(feature = "game-acit"))]
pub mod long_job;
#[cfg(feature = "game-acit")]
pub mod matpack;
#[cfg(feature = "game-acit")]
pub mod menu;
#[cfg(feature = "game-acit")]
pub mod menu_archive;
#[cfg(feature = "game-acit")]
mod menu_cache;
#[cfg(feature = "game-acit")]
pub mod menu_keycaps;
#[cfg(feature = "game-acit")]
pub mod menu_prepare;
pub mod menu_rows;
#[cfg(feature = "game-acit")]
pub mod menu_text;
#[cfg(feature = "game-acit")]
pub mod mesh_regs;
#[cfg(feature = "game-acit")]
pub mod meshpack;
pub mod modal_present;
pub mod mouse;
#[cfg(feature = "game-acit")]
pub mod option_pages;
#[cfg(feature = "game-acit")]
pub mod pad_names;
#[cfg(feature = "game-acit")]
pub mod placed_lights;
#[cfg(feature = "game-acit")]
pub mod poll;
pub mod ppu;
pub mod ppu_native;
#[cfg(feature = "game-acit")]
pub mod ppu_record;
#[cfg(feature = "game-acit")]
pub mod prompt_map;
#[cfg(feature = "game-acit")]
pub mod prompts;
pub mod prx;
pub mod ramdump;
#[cfg(feature = "game-acit")]
pub mod record;
#[cfg(feature = "game-acit")]
pub mod remaster;
#[cfg(feature = "game-acit")]
pub mod replay;
pub mod save_log;
#[cfg(feature = "game-acit")]
pub mod savesync_menu;
pub mod setjmp;
#[cfg(feature = "game-acit")]
pub mod shader_keys;
#[cfg(feature = "game-acit")]
pub mod shaders;
#[cfg(feature = "game-acit")]
pub mod smooth_edges;
pub mod spike_sampler;
#[cfg(feature = "game-acit")]
pub mod sprint;
#[cfg(feature = "game-acit")]
pub mod sunprobe;
#[cfg(feature = "game-acit")]
pub mod tether_prompt;
#[cfg(feature = "game-acit")]
pub mod texdecode;
#[cfg(feature = "game-acit")]
pub mod texload;
#[cfg(feature = "game-acit")]
pub mod texpack;
pub mod thermal;
#[cfg(all(feature = "game-acit", any(windows, test)))]
mod upscaler_rows;
#[cfg(target_arch = "x86_64")]
pub mod vertex_x86;
#[cfg(not(windows))]
pub mod walker_idle;
#[cfg(feature = "game-acit")]
pub mod water_wakes;
#[cfg(feature = "game-acit")]
pub mod weapon_range;
#[cfg(any(target_os = "emscripten", test))]
pub mod web_fs;
#[cfg(feature = "game-acit")]
pub mod wind;
#[cfg(feature = "game-acit")]
pub mod zurkon;

/// The desktop mouse (crates/mouse), re-exported so its C functions are in the game's static library.
pub use aphelion_mouse as desktop_mouse;
