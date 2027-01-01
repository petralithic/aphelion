//! SPU job kernels in Rust.
//!
//! Each kernel stands in for one lifted SPU function: it gets the SPU's local store and
//! registers, issues the same DMA through the runtime's MFC, and leaves the local store,
//! the callee-saved registers and main memory as the SPU code would, bit for bit.

use perihelion_runtime::spu::ls::Ls;

pub mod bp_pipe;
pub mod bp_ring;
pub mod broad_cmd;
pub mod broad_dyn;
pub mod broad_query;
pub mod broad_static;
pub mod broad_touch;
pub mod caustics;
pub mod cloth;
pub mod contact_here;
pub mod direct;
pub mod dust;
pub mod effects;
pub mod fields;
pub mod groups;
pub mod igpm;
pub mod joints;
pub mod lanes;
pub mod moby_bounds;
pub mod moby_prerender;
pub mod narrow_ball;
pub mod narrow_box;
pub mod narrow_cmd;
pub mod narrow_item;
pub mod narrow_mesh;
pub mod narrow_near;
pub mod narrow_obb;
pub mod narrow_obj;
pub mod narrow_path;
pub mod narrow_ray;
pub mod narrow_seg;
pub mod narrow_shape;
pub mod particles;
pub mod physics;
pub mod record_sort;
pub mod render_mats;
pub mod sea;
pub mod shapes;
pub mod simd;
pub mod skeleton;
pub mod sound;
pub mod spu_ops;
#[cfg(test)]
mod test_mem;
pub mod tie_box;
pub mod tie_cull;
pub mod tie_loops;
pub mod tie_render;
pub mod tiny;
pub mod vtx;
pub mod vtx_host;
pub mod vtx_job;
pub mod walkers;
pub mod wavy_mesh;
pub mod xform_consts;

/// The parts of local store a Rust kernel leaves as they were, where the lifted code keeps what
/// nothing reads after it.
#[derive(Clone, Debug, Default)]
pub struct Dead(pub [std::ops::Range<u32>; 5]);

impl Dead {
    pub fn contains(&self, a: usize) -> bool {
        self.0.iter().any(|r| r.contains(&(a as u32)))
    }
}

impl From<std::ops::Range<u32>> for Dead {
    fn from(r: std::ops::Range<u32>) -> Self {
        Self([r, 0..0, 0..0, 0..0, 0..0])
    }
}

/// Where the jobs keep their DMA guard windows: words 0 and 1 for GETs, 2 and 3 for PUTs.
pub const GUARD: u32 = 0x3FEA0;

/// The jobs' guard test (job_B89800 0x1080, job_B63680 0xAE0, job_B5D900 0xA28): a transfer
/// is clear of the window at `window` when it lies wholly before or after it, compared signed.
pub fn window_clear(ls: &Ls, window: u32, ea: u32, size: u32) -> bool {
    let (lo, hi) = (ls.w(window) as i32, ls.w(window + 4) as i32);
    lo > ea.wrapping_add(size) as i32 || ea as i32 > hi
}

/// The SPU stopped where the job's own code stops it (`stop 0x3FFF`: a tripped DMA guard or
/// a failed bounds check). [`stop`] unwinds to the FFI layer with it.
pub struct Stop;

/// Stops the SPU: unwinds out of the kernel (through `resume_unwind`, so no panic message)
/// to the FFI layer, which stops the SPU as the job would at that point.
pub fn stop() -> ! {
    std::panic::resume_unwind(Box::new(Stop))
}
