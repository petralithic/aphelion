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

use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, cmd};

use crate::jobs::{self, GUARD, broad_static, moby_bounds, render_mats, xform_consts};

use crate::bridge::{
    aph_ppu_put, aph_put_hook_chain, aph_put_hook_prev, aph_spu_dma, aph_spu_wait_all, aph_vm_read,
    aph_vm_read32,
};

mod inline;
mod kernels;
mod ppu;
pub(crate) use ppu::aph_ppu_straight;
#[cfg(test)]
mod tests;
pub(crate) mod ui;
pub(crate) use ui::aph_fps_cap_game;
pub use ui::start_cap;

use inline::*;
pub use kernels::*;
