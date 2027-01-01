//! The C entry points the lifted game code calls (the runtime side is in
//! bridge.rs).
//!
//! Each kernel has an environment switch that picks how its function runs: `1` in Rust, `0`
//! as the lifted SPU code, `check` both on the same state with the results
//! compared (local store, the registers the caller keeps, and the PUTs: same addresses, sizes,
//! bytes and order, the lifted ones caught through the runtime's PUT hook), reporting to
//! stderr. `APH_NATIVE_BOUNDS` is the moby bounds batch, `APH_NATIVE_XFORM` the transform
//! constant job, `APH_NATIVE_COLLIDE` the broad-phase collision job's static query,
//! `APH_NATIVE_MATS` the render-matrix job. Unset, a kernel runs in Rust. `APH_NATIVE_TIE=0` runs tie render's list and filter loops as the lifted SPU code (Rust unless set to 0).

#[cfg(feature = "game-acit")]
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
#[cfg(feature = "game-acit")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(feature = "game-acit")]
use perihelion_runtime::spu::float::Fpu;
#[cfg(feature = "game-acit")]
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, View, cmd};

#[cfg(feature = "game-acit")]
use perihelion_runtime::spu::private::ch::{RD_ATOMIC_STAT, RD_EVENT_STAT, WR_EVENT_ACK};

#[cfg(feature = "game-acit")]
use crate::jobs::fields::{GETLLAR, LockMfc, PUTLLC};
#[cfg(feature = "game-acit")]
use crate::jobs::sound::{reverb, synth};
#[cfg(feature = "game-acit")]
use crate::jobs::{
    self, Dead, GUARD, broad_cmd, broad_static, caustics, cloth, dust, effects, groups, joints,
    moby_bounds, moby_prerender, narrow_cmd, record_sort, render_mats, sea, shapes, skeleton,
    tie_render, vtx_job, walkers, wavy_mesh, xform_consts,
};

#[cfg(feature = "game-acit")]
use crate::bridge::{
    aph_ppu_put, aph_spu_dma, aph_spu_rdch, aph_spu_view, aph_spu_wait_all, aph_spu_wrch,
    aph_vm_read, aph_vm_read32, aph_xfer_hook_chain, aph_xfer_hook_prev,
};

#[cfg(feature = "game-acit")]
mod igpm;
#[cfg(feature = "game-acit")]
mod inline;
#[cfg(feature = "game-acit")]
mod kernels;
mod nexus;
mod ppu;
pub(crate) use ppu::aph_ppu_straight;
#[cfg(all(test, feature = "game-acit"))]
mod tests;
pub(crate) mod ui;
#[cfg(feature = "game-acit")]
pub(crate) use ui::aph_fps_cap_game;

#[cfg(feature = "game-acit")]
use inline::*;
#[cfg(feature = "game-acit")]
pub use kernels::*;
