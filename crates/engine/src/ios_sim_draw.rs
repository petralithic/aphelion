//! Indexed draws with a base vertex in the iPhone and iPad Simulator.
//!
//! The Simulator's GPU can't draw indexed geometry with a non-zero base vertex, and one such draw
//! fails the whole command buffer. Every iPhone and iPad that runs the game can, so this is in
//! Simulator builds only (`target_abi = "sim"`), behind [`crate::ios_gpu_gate`], which already
//! stands between the renderer and the Vulkan loader.
//!
//! It remembers each pipeline's vertex strides and each command buffer's bound pipeline and
//! vertex buffers. A `vkCmdDrawIndexed` with a base vertex becomes a rebind of the per-vertex
//! buffers `base vertex * stride` bytes further on, the draw with base vertex 0, and a rebind of
//! the buffers as they were. A negative base vertex can reach back past the start of the buffer,
//! which no binding can: then the base vertex is added to the draw's indices instead, in the
//! mapped memory the renderer copied them to for this one draw. The vertex index a shader sees then lacks the base vertex; the
//! game's translated shaders never read it (they take their vertices from attributes).
//!
//! The renderer has no indirect draws, no dynamic strides and no `vkCmdBindVertexBuffers2`, so
//! those aren't followed. A draw that can't be rewritten is left out, with a line in the log.

use std::collections::HashMap;
use std::ffi::c_void;

/// `VkPipelineVertexInputStateCreateInfo`.
#[repr(C)]
struct VertexInputState {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    binding_count: u32,
    bindings: *const BindingDescription,
    attribute_count: u32,
    attributes: *const c_void,
}

/// `VkVertexInputBindingDescription`.
#[repr(C)]
#[derive(Clone, Copy)]
struct BindingDescription {
    binding: u32,
    stride: u32,
    /// `VkVertexInputRate`: 0 per vertex, 1 per instance.
    input_rate: u32,
}

/// `VkPipelineInputAssemblyStateCreateInfo`.
#[repr(C)]
struct InputAssemblyState {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    topology: u32,
    restart: u32,
}

/// `VkGraphicsPipelineCreateInfo`.
#[repr(C)]
struct PipelineInfo {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    stage_count: u32,
    stages: *const c_void,
    vertex_input: *const VertexInputState,
    input_assembly: *const InputAssemblyState,
    /// Tessellation, viewport, rasterization, multisample, depth and stencil, colour blend and
    /// dynamic state.
    states: [*const c_void; 7],
    layout: u64,
    render_pass: u64,
    subpass: u32,
    base_pipeline: u64,
    base_pipeline_index: i32,
}

/// How a pipeline reads its vertices.
#[derive(Debug, Default, PartialEq, Eq)]
struct VertexInput {
    /// Its per-vertex bindings: (binding, stride).
    strides: Vec<(u32, u32)>,
    /// The highest index starts a new strip.
    restart: bool,
}

impl VertexInput {
    /// # Safety
    /// `info` is a valid `VkGraphicsPipelineCreateInfo`.
    unsafe fn of(info: &PipelineInfo) -> Self {
        // SAFETY: each null or a valid state, by the caller's contract.
        let (input, assembly) =
            unsafe { (info.vertex_input.as_ref(), info.input_assembly.as_ref()) };
        let bindings = match input {
            Some(i) if i.binding_count > 0 && !i.bindings.is_null() => {
                // SAFETY: `binding_count` descriptions, by the caller's contract.
                unsafe { std::slice::from_raw_parts(i.bindings, i.binding_count as usize) }
            }
            _ => &[],
        };
        Self {
            strides: bindings
                .iter()
                .filter(|b| b.input_rate == 0)
                .map(|b| (b.binding, b.stride))
                .collect(),
            restart: assembly.is_some_and(|a| a.restart != 0),
        }
    }
}

/// `VkIndexType`'s 16 and 32 bits.
const INDEX_U16: i32 = 0;
const INDEX_U32: i32 = 1;

/// An index a base vertex can be added to.
trait Index: Copy + PartialEq {
    const RESTART: Self;
    fn plus(self, base_vertex: i32) -> Self;
}

impl Index for u16 {
    const RESTART: Self = Self::MAX;
    fn plus(self, base_vertex: i32) -> Self {
        // Only a negative base vertex comes here, so an index of the draw stays in 16 bits.
        i32::from(self).wrapping_add(base_vertex) as Self
    }
}

impl Index for u32 {
    const RESTART: Self = Self::MAX;
    fn plus(self, base_vertex: i32) -> Self {
        self.wrapping_add_signed(base_vertex)
    }
}

/// Adds `base_vertex` to every index but the strip restarts.
fn add_base<T: Index>(indices: &mut [T], base_vertex: i32, restart: bool) {
    for i in indices {
        if !(restart && *i == T::RESTART) {
            *i = i.plus(base_vertex);
        }
    }
}

/// A vertex buffer to bind for one draw, and where it was bound before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shift {
    binding: u32,
    buffer: u64,
    from: u64,
    to: u64,
}

/// Where a command buffer's bound indices are in the process's memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MappedIndices {
    at: usize,
    index_type: i32,
    restart: bool,
}

impl MappedIndices {
    /// Adds `base_vertex` to `count` indices from `first` on; false for an index type it
    /// doesn't know.
    ///
    /// # Safety
    /// The memory holds those indices, and nothing else uses them meanwhile.
    unsafe fn add(self, first: u32, count: u32, base_vertex: i32) -> bool {
        let (first, count) = (first as usize, count as usize);
        // SAFETY: by the caller's contract; Vulkan aligns an index buffer's offset to its type.
        unsafe {
            match self.index_type {
                INDEX_U16 => {
                    let at = (self.at as *mut u16).add(first);
                    let indices = std::slice::from_raw_parts_mut(at, count);
                    add_base(indices, base_vertex, self.restart);
                }
                INDEX_U32 => {
                    let at = (self.at as *mut u32).add(first);
                    let indices = std::slice::from_raw_parts_mut(at, count);
                    add_base(indices, base_vertex, self.restart);
                }
                _ => return false,
            }
        }
        true
    }
}

/// What stands in for a draw's base vertex.
#[derive(Debug, PartialEq, Eq)]
enum Rewrite {
    Buffers(Vec<Shift>),
    Indices(MappedIndices),
}

/// What a command buffer has bound.
#[derive(Default)]
struct Bound {
    pipeline: u64,
    /// Buffer and offset by binding.
    vertex: Vec<Option<(u64, u64)>>,
    /// Buffer, offset and `VkIndexType`.
    index: Option<(u64, u64, i32)>,
}

/// The pipelines' vertex input, the buffers' memory and the command buffers' bindings.
#[derive(Default)]
struct Tracker {
    pipelines: HashMap<u64, VertexInput>,
    /// Each mapped memory's address in the process, for its offset 0.
    mapped: HashMap<u64, usize>,
    /// Each buffer's memory and offset in it.
    buffers: HashMap<u64, (u64, u64)>,
    commands: HashMap<usize, Bound>,
}

impl Tracker {
    fn pipeline_made(&mut self, pipeline: u64, input: VertexInput) {
        self.pipelines.insert(pipeline, input);
    }

    fn pipeline_gone(&mut self, pipeline: u64) {
        self.pipelines.remove(&pipeline);
    }

    /// `memory` from `offset` on is mapped at `at`.
    fn memory_mapped(&mut self, memory: u64, offset: u64, at: usize) {
        self.mapped.insert(memory, at.wrapping_sub(offset as usize));
    }

    /// Unmapped or freed.
    fn memory_gone(&mut self, memory: u64) {
        self.mapped.remove(&memory);
    }

    fn buffer_placed(&mut self, buffer: u64, memory: u64, offset: u64) {
        self.buffers.insert(buffer, (memory, offset));
    }

    fn buffer_gone(&mut self, buffer: u64) {
        self.buffers.remove(&buffer);
    }

    /// A command buffer starts recording: nothing is bound.
    fn begin(&mut self, cmd: usize) {
        let bound = self.commands.entry(cmd).or_default();
        bound.pipeline = 0;
        bound.vertex.clear();
        bound.index = None;
    }

    fn freed(&mut self, cmd: usize) {
        self.commands.remove(&cmd);
    }

    fn bind_pipeline(&mut self, cmd: usize, pipeline: u64) {
        self.commands.entry(cmd).or_default().pipeline = pipeline;
    }

    fn bind_vertex(&mut self, cmd: usize, first: u32, buffers: &[u64], offsets: &[u64]) {
        let vertex = &mut self.commands.entry(cmd).or_default().vertex;
        let first = first as usize;
        if vertex.len() < first + buffers.len() {
            vertex.resize(first + buffers.len(), None);
        }
        for (slot, bound) in vertex[first..]
            .iter_mut()
            .zip(buffers.iter().copied().zip(offsets.iter().copied()))
        {
            *slot = Some(bound);
        }
    }

    fn bind_index(&mut self, cmd: usize, buffer: u64, offset: u64, index_type: i32) {
        self.commands.entry(cmd).or_default().index = Some((buffer, offset, index_type));
    }

    /// What stands in for a draw's base vertex.
    fn rewrite(&self, cmd: usize, base_vertex: i32) -> Result<Rewrite, &'static str> {
        let bound = self.commands.get(&cmd).ok_or("an unknown command buffer")?;
        let input = self
            .pipelines
            .get(&bound.pipeline)
            .ok_or("an unknown pipeline")?;
        let shifts: Option<Vec<Shift>> = input
            .strides
            .iter()
            .map(|&(binding, stride)| {
                let (buffer, from) = bound
                    .vertex
                    .get(binding as usize)
                    .copied()
                    .flatten()
                    .ok_or("a vertex buffer that isn't bound")?;
                let to = from.checked_add_signed(i64::from(base_vertex) * i64::from(stride));
                Ok(to.map(|to| Shift {
                    binding,
                    buffer,
                    from,
                    to,
                }))
            })
            .collect::<Result<_, &'static str>>()?;
        if let Some(shifts) = shifts {
            return Ok(Rewrite::Buffers(shifts));
        }
        // Before the start of a buffer, so the base vertex is negative.
        let (buffer, offset, index_type) = bound.index.ok_or("no index buffer")?;
        let at = self
            .buffers
            .get(&buffer)
            .and_then(|&(memory, start)| {
                Some(self.mapped.get(&memory)? + start as usize + offset as usize)
            })
            .ok_or("indices that aren't mapped")?;
        Ok(Rewrite::Indices(MappedIndices {
            at,
            index_type,
            restart: input.restart,
        }))
    }
}

#[cfg(target_os = "ios")]
pub use calls::gated_fn;

/// The Vulkan calls the renderer gets in place of the loader's.
#[cfg(target_os = "ios")]
mod calls {
    use super::{PipelineInfo, Rewrite, Tracker, VertexInput};
    use crate::ios_gpu_gate::{Handle, VK_ERROR_INITIALIZATION_FAILED, VoidFn, real};
    use std::ffi::{CStr, c_void};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

    type CreatePipelines =
        unsafe extern "C" fn(Handle, u64, u32, *const PipelineInfo, *const c_void, *mut u64) -> i32;
    type DestroyPipeline = unsafe extern "C" fn(Handle, u64, *const c_void);
    type BeginCommands = unsafe extern "C" fn(Handle, *const c_void) -> i32;
    type FreeCommands = unsafe extern "C" fn(Handle, u64, u32, *const Handle);
    type BindPipeline = unsafe extern "C" fn(Handle, i32, u64);
    type BindVertex = unsafe extern "C" fn(Handle, u32, u32, *const u64, *const u64);
    type BindIndex = unsafe extern "C" fn(Handle, u64, u64, i32);
    type MapMemory = unsafe extern "C" fn(Handle, u64, u64, u64, u32, *mut *mut c_void) -> i32;
    type UnmapMemory = unsafe extern "C" fn(Handle, u64);
    type BindBufferMemory = unsafe extern "C" fn(Handle, u64, u64, u64) -> i32;
    /// `vkFreeMemory` and `vkDestroyBuffer`.
    type Destroy = unsafe extern "C" fn(Handle, u64, *const c_void);
    type DrawIndexed = unsafe extern "C" fn(Handle, u32, u32, u32, i32, u32);

    /// `VK_PIPELINE_BIND_POINT_GRAPHICS`.
    const GRAPHICS: i32 = 0;

    static TRACKER: LazyLock<Mutex<Tracker>> = LazyLock::new(Mutex::default);

    fn tracker() -> MutexGuard<'static, Tracker> {
        TRACKER.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The loader's function of this name as `$ty`, or a return (of `$missing`) without one.
    macro_rules! loader {
        ($name:literal, $ty:ty $(, $missing:expr)?) => {{
            static F: AtomicUsize = AtomicUsize::new(0);
            let f = real(&F, $name);
            if f == 0 {
                return $($missing)?;
            }
            // SAFETY: the loader's function of this name, with its Vulkan signature.
            unsafe { std::mem::transmute::<usize, $ty>(f) }
        }};
    }

    unsafe extern "C" fn create_pipelines(
        device: Handle,
        cache: u64,
        count: u32,
        infos: *const PipelineInfo,
        allocator: *const c_void,
        pipelines: *mut u64,
    ) -> i32 {
        let f = loader!(
            c"vkCreateGraphicsPipelines",
            CreatePipelines,
            VK_ERROR_INITIALIZATION_FAILED
        );
        // SAFETY: the caller's arguments, passed through.
        let result = unsafe { f(device, cache, count, infos, allocator, pipelines) };
        let mut tracker = tracker();
        for i in 0..count as usize {
            // SAFETY: `count` infos and handles, by Vulkan's contract; a pipeline that failed
            // has a null handle.
            let (info, pipeline) = unsafe { (&*infos.add(i), *pipelines.add(i)) };
            if pipeline != 0 {
                // SAFETY: a valid create info, by Vulkan's contract.
                tracker.pipeline_made(pipeline, unsafe { VertexInput::of(info) });
            }
        }
        result
    }

    unsafe extern "C" fn destroy_pipeline(device: Handle, pipeline: u64, allocator: *const c_void) {
        let f = loader!(c"vkDestroyPipeline", DestroyPipeline);
        // Forgotten first: once destroyed, the handle can come back for another pipeline.
        tracker().pipeline_gone(pipeline);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(device, pipeline, allocator) };
    }

    unsafe extern "C" fn begin_commands(cmd: Handle, info: *const c_void) -> i32 {
        let f = loader!(
            c"vkBeginCommandBuffer",
            BeginCommands,
            VK_ERROR_INITIALIZATION_FAILED
        );
        tracker().begin(cmd as usize);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(cmd, info) }
    }

    unsafe extern "C" fn free_commands(device: Handle, pool: u64, count: u32, cmds: *const Handle) {
        let f = loader!(c"vkFreeCommandBuffers", FreeCommands);
        let mut tracker = tracker();
        for i in 0..count as usize {
            // SAFETY: `count` handles, by Vulkan's contract.
            tracker.freed(unsafe { *cmds.add(i) } as usize);
        }
        drop(tracker);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(device, pool, count, cmds) };
    }

    unsafe extern "C" fn bind_pipeline(cmd: Handle, point: i32, pipeline: u64) {
        let f = loader!(c"vkCmdBindPipeline", BindPipeline);
        if point == GRAPHICS {
            tracker().bind_pipeline(cmd as usize, pipeline);
        }
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(cmd, point, pipeline) };
    }

    unsafe extern "C" fn bind_vertex(
        cmd: Handle,
        first: u32,
        count: u32,
        buffers: *const u64,
        offsets: *const u64,
    ) {
        let f = loader!(c"vkCmdBindVertexBuffers", BindVertex);
        if count > 0 {
            // SAFETY: `count` buffers and offsets, by Vulkan's contract.
            let (b, o) = unsafe {
                (
                    std::slice::from_raw_parts(buffers, count as usize),
                    std::slice::from_raw_parts(offsets, count as usize),
                )
            };
            tracker().bind_vertex(cmd as usize, first, b, o);
        }
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(cmd, first, count, buffers, offsets) };
    }

    unsafe extern "C" fn bind_index(cmd: Handle, buffer: u64, offset: u64, index_type: i32) {
        let f = loader!(c"vkCmdBindIndexBuffer", BindIndex);
        tracker().bind_index(cmd as usize, buffer, offset, index_type);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(cmd, buffer, offset, index_type) };
    }

    unsafe extern "C" fn map_memory(
        device: Handle,
        memory: u64,
        offset: u64,
        size: u64,
        flags: u32,
        at: *mut *mut c_void,
    ) -> i32 {
        let f = loader!(c"vkMapMemory", MapMemory, VK_ERROR_INITIALIZATION_FAILED);
        // SAFETY: the caller's arguments, passed through.
        let result = unsafe { f(device, memory, offset, size, flags, at) };
        if result == 0 {
            // SAFETY: a mapping that worked wrote its address.
            tracker().memory_mapped(memory, offset, unsafe { *at } as usize);
        }
        result
    }

    unsafe extern "C" fn unmap_memory(device: Handle, memory: u64) {
        let f = loader!(c"vkUnmapMemory", UnmapMemory);
        tracker().memory_gone(memory);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(device, memory) };
    }

    unsafe extern "C" fn free_memory(device: Handle, memory: u64, allocator: *const c_void) {
        let f = loader!(c"vkFreeMemory", Destroy);
        tracker().memory_gone(memory);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(device, memory, allocator) };
    }

    unsafe extern "C" fn bind_buffer_memory(
        device: Handle,
        buffer: u64,
        memory: u64,
        offset: u64,
    ) -> i32 {
        let f = loader!(
            c"vkBindBufferMemory",
            BindBufferMemory,
            VK_ERROR_INITIALIZATION_FAILED
        );
        tracker().buffer_placed(buffer, memory, offset);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(device, buffer, memory, offset) }
    }

    unsafe extern "C" fn destroy_buffer(device: Handle, buffer: u64, allocator: *const c_void) {
        let f = loader!(c"vkDestroyBuffer", Destroy);
        tracker().buffer_gone(buffer);
        // SAFETY: the caller's arguments, passed through.
        unsafe { f(device, buffer, allocator) };
    }

    /// Says once why a draw was left out.
    fn left_out(why: &str) {
        static TOLD: AtomicBool = AtomicBool::new(false);
        if !TOLD.swap(true, Ordering::Relaxed) {
            eprintln!("[ios] Simulator: left out a draw with {why}");
        }
    }

    unsafe extern "C" fn draw_indexed(
        cmd: Handle,
        indices: u32,
        instances: u32,
        first_index: u32,
        base_vertex: i32,
        first_instance: u32,
    ) {
        let draw = loader!(c"vkCmdDrawIndexed", DrawIndexed);
        let bind = loader!(c"vkCmdBindVertexBuffers", BindVertex);
        let mut shifts = Vec::new();
        if base_vertex != 0 {
            let rewrite = tracker().rewrite(cmd as usize, base_vertex);
            match rewrite {
                Ok(Rewrite::Buffers(s)) => shifts = s,
                // SAFETY: the indices of this draw, which the renderer copies to its arena for
                // each draw that has a base vertex.
                Ok(Rewrite::Indices(i)) => {
                    if !unsafe { i.add(first_index, indices, base_vertex) } {
                        return left_out("an unknown index type");
                    }
                }
                Err(why) => return left_out(why),
            }
        }
        // SAFETY: the caller's command buffer and draw, and buffers it bound itself.
        unsafe {
            for s in &shifts {
                bind(cmd, s.binding, 1, &raw const s.buffer, &raw const s.to);
            }
            draw(cmd, indices, instances, first_index, 0, first_instance);
            for s in &shifts {
                bind(cmd, s.binding, 1, &raw const s.buffer, &raw const s.from);
            }
        }
    }

    /// The call for `name` that stands in for the loader's, if there is one.
    pub fn gated_fn(name: &CStr) -> Option<VoidFn> {
        let f: usize = match name.to_bytes() {
            b"vkCreateGraphicsPipelines" => create_pipelines as *const () as usize,
            b"vkDestroyPipeline" => destroy_pipeline as *const () as usize,
            b"vkBeginCommandBuffer" => begin_commands as *const () as usize,
            b"vkFreeCommandBuffers" => free_commands as *const () as usize,
            b"vkCmdBindPipeline" => bind_pipeline as *const () as usize,
            b"vkCmdBindVertexBuffers" => bind_vertex as *const () as usize,
            b"vkCmdBindIndexBuffer" => bind_index as *const () as usize,
            b"vkMapMemory" => map_memory as *const () as usize,
            b"vkUnmapMemory" => unmap_memory as *const () as usize,
            b"vkFreeMemory" => free_memory as *const () as usize,
            b"vkBindBufferMemory" => bind_buffer_memory as *const () as usize,
            b"vkDestroyBuffer" => destroy_buffer as *const () as usize,
            b"vkCmdDrawIndexed" => draw_indexed as *const () as usize,
            _ => return None,
        };
        // SAFETY: each is an `extern "C"` function with the Vulkan signature of `name`.
        Some(unsafe { std::mem::transmute::<usize, VoidFn>(f) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};
    use std::ptr::null;

    const CMD: usize = 0x10;
    const PIPE: u64 = 7;

    fn reads(strides: &[(u32, u32)]) -> VertexInput {
        VertexInput {
            strides: strides.to_vec(),
            restart: false,
        }
    }

    fn one_binding() -> Tracker {
        let mut t = Tracker::default();
        t.pipeline_made(PIPE, reads(&[(0, 48)]));
        t.begin(CMD);
        t.bind_pipeline(CMD, PIPE);
        t.bind_vertex(CMD, 0, &[100], &[4096]);
        t
    }

    fn shifts(t: &Tracker, base_vertex: i32) -> Vec<(u32, u64, u64, u64)> {
        match t.rewrite(CMD, base_vertex) {
            Ok(Rewrite::Buffers(s)) => s
                .iter()
                .map(|s| (s.binding, s.buffer, s.from, s.to))
                .collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn base_vertex_moves_the_buffer_by_whole_vertices() {
        let t = one_binding();
        assert_eq!(shifts(&t, 10), [(0, 100, 4096, 4096 + 480)]);
        assert_eq!(shifts(&t, -85), [(0, 100, 4096, 16)]);
        // Past 32 bits of bytes.
        let far = 4096 + u64::from(i32::MAX.unsigned_abs()) * 48;
        assert_eq!(shifts(&t, i32::MAX), [(0, 100, 4096, far)]);
    }

    #[test]
    fn a_base_vertex_before_the_buffer_goes_into_the_mapped_indices() {
        let mut t = one_binding();
        assert_eq!(t.rewrite(CMD, -86), Err("no index buffer"));
        t.bind_index(CMD, 200, 64, INDEX_U16);
        assert_eq!(t.rewrite(CMD, -86), Err("indices that aren't mapped"));
        t.buffer_placed(200, 300, 0x1000);
        t.memory_mapped(300, 0x100, 0x90_0100);
        let found = Rewrite::Indices(MappedIndices {
            at: 0x90_1040,
            index_type: INDEX_U16,
            restart: false,
        });
        assert_eq!(t.rewrite(CMD, -86), Ok(found));
        t.memory_gone(300);
        assert!(t.rewrite(CMD, -86).is_err());
        t.memory_mapped(300, 0, 0x90_0000);
        t.buffer_gone(200);
        assert!(t.rewrite(CMD, -86).is_err());
    }

    #[test]
    fn a_base_vertex_is_added_to_every_index_but_restarts() {
        let mut narrow = [500_u16, 40_000, u16::MAX];
        add_base(&mut narrow, -500, true);
        assert_eq!(narrow, [0, 39_500, u16::MAX]);
        add_base(&mut narrow, -1, false);
        assert_eq!(narrow[1..], [39_499, u16::MAX - 1]);
        let mut wide = [90_000_u32, u32::MAX];
        add_base(&mut wide, -80_000, true);
        assert_eq!(wide, [10_000, u32::MAX]);
    }

    #[test]
    fn only_the_draws_own_indices_change() {
        let mapped = |at, index_type| MappedIndices {
            at,
            index_type,
            restart: false,
        };
        let mut narrow = [7_u16; 4];
        let mut wide = [7_u32; 4];
        // SAFETY: indices of the arrays above.
        unsafe {
            assert!(mapped(narrow.as_mut_ptr() as usize, INDEX_U16).add(1, 2, -3));
            assert!(mapped(wide.as_mut_ptr() as usize, INDEX_U32).add(1, 2, -3));
            assert!(!mapped(0, 1_000_265_000).add(1, 2, -3));
        }
        assert_eq!(narrow, [7, 4, 4, 7]);
        assert_eq!(wide, [7, 4, 4, 7]);
    }

    #[test]
    fn every_binding_the_pipeline_reads_moves_by_its_own_stride() {
        let mut t = Tracker::default();
        t.pipeline_made(PIPE, reads(&[(0, 16), (2, 8)]));
        t.begin(CMD);
        t.bind_pipeline(CMD, PIPE);
        t.bind_vertex(CMD, 0, &[1, 2, 3], &[0, 64, 128]);
        t.bind_vertex(CMD, 2, &[9], &[256]);
        assert_eq!(shifts(&t, 4), [(0, 1, 0, 64), (2, 9, 256, 288)]);
    }

    #[test]
    fn command_buffers_and_recordings_are_apart() {
        let mut t = one_binding();
        t.begin(CMD + 1);
        assert!(t.rewrite(CMD + 1, 1).is_err());
        assert!(t.rewrite(CMD, 1).is_ok());
        // Recorded again: the old bindings are gone.
        t.begin(CMD);
        t.bind_pipeline(CMD, PIPE);
        assert!(t.rewrite(CMD, 1).is_err());
        t.freed(CMD);
        assert!(t.rewrite(CMD, 1).is_err());
    }

    #[test]
    fn a_new_pipeline_on_an_old_handle_has_its_own_strides() {
        let mut t = one_binding();
        t.pipeline_gone(PIPE);
        assert!(t.rewrite(CMD, 1).is_err());
        t.pipeline_made(PIPE, reads(&[(0, 20)]));
        assert_eq!(shifts(&t, 1), [(0, 100, 4096, 4116)]);
    }

    #[test]
    fn vertex_input_comes_from_the_create_info() {
        let bindings = [(0, 48, 0), (1, 64, 1), (3, 12, 0)].map(|(binding, stride, input_rate)| {
            BindingDescription {
                binding,
                stride,
                input_rate,
            }
        });
        let input = VertexInputState {
            s_type: 19,
            next: null(),
            flags: 0,
            binding_count: 3,
            bindings: bindings.as_ptr(),
            attribute_count: 0,
            attributes: null(),
        };
        let assembly = InputAssemblyState {
            s_type: 20,
            next: null(),
            flags: 0,
            topology: 4,
            restart: 1,
        };
        let mut info = PipelineInfo {
            s_type: 28,
            next: null(),
            flags: 0,
            stage_count: 0,
            stages: null(),
            vertex_input: &raw const input,
            input_assembly: &raw const assembly,
            states: [null(); 7],
            layout: 0,
            render_pass: 0,
            subpass: 0,
            base_pipeline: 0,
            base_pipeline_index: -1,
        };
        // SAFETY: a create info built above.
        let read = unsafe { VertexInput::of(&info) };
        assert_eq!(read.strides, [(0, 48), (3, 12)]);
        assert!(read.restart);
        info.vertex_input = null();
        info.input_assembly = null();
        // SAFETY: as above, without those states.
        assert_eq!(unsafe { VertexInput::of(&info) }, VertexInput::default());
    }

    /// The layouts Vulkan's 64-bit headers give.
    #[test]
    fn structs_match_vulkan() {
        assert_eq!(size_of::<PipelineInfo>(), 144);
        assert_eq!(offset_of!(PipelineInfo, vertex_input), 32);
        assert_eq!(offset_of!(PipelineInfo, input_assembly), 40);
        assert_eq!(offset_of!(PipelineInfo, layout), 104);
        assert_eq!(size_of::<VertexInputState>(), 48);
        assert_eq!(offset_of!(VertexInputState, bindings), 24);
        assert_eq!(size_of::<BindingDescription>(), 12);
        assert_eq!(size_of::<InputAssemblyState>(), 32);
        assert_eq!(offset_of!(InputAssemblyState, restart), 24);
    }
}
