//! The Metal side: scene generation, acceleration structure build/refit and
//! the primary and shadow ray kernels.
//!
//! All Objective-C calls go through `objc2-metal`. The `unsafe` blocks are
//! the binding's unchecked setters (buffer offsets, argument binding); each
//! one passes a buffer that outlives the command buffer it is used in, since
//! every command buffer is waited on before its resources drop.

use std::ptr::NonNull;
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSArray, NSString};
use objc2_metal::{
    MTLAccelerationStructure, MTLAccelerationStructureCommandEncoder,
    MTLAccelerationStructureDescriptor, MTLAccelerationStructureGeometryDescriptor,
    MTLAccelerationStructureInstanceDescriptorType,
    MTLAccelerationStructureTriangleGeometryDescriptor, MTLAccelerationStructureUsage, MTLBuffer,
    MTLCommandBuffer, MTLCommandEncoder, MTLCommandQueue, MTLComputeCommandEncoder,
    MTLComputePipelineState, MTLCreateSystemDefaultDevice, MTLDevice,
    MTLInstanceAccelerationStructureDescriptor, MTLLibrary,
    MTLPrimitiveAccelerationStructureDescriptor, MTLResourceOptions, MTLResourceUsage, MTLSize,
};

use crate::Options;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {}

type Device = Retained<ProtocolObject<dyn MTLDevice>>;
type Queue = Retained<ProtocolObject<dyn MTLCommandQueue>>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Accel = Retained<ProtocolObject<dyn MTLAccelerationStructure>>;
type Pipeline = Retained<ProtocolObject<dyn MTLComputePipelineState>>;
type CmdBuf = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

/// Zolar Forest's sun, pointing toward the light.
const SUN: [f32; 3] = [-0.7638, 0.5610, 0.3192];
const GROUND_Y: f32 = -6.0;
const TAN_HALF_FOV: f32 = 0.577_350_3; // 60 degree vertical field of view
const ASPECT: f32 = 16.0 / 9.0;

const MSL_HEAD: &str = r"
#include <metal_stdlib>
using namespace metal;
using namespace raytracing;

struct Params { uint width; uint height; float tan_half; float aspect; float4 sun; float ground_y; };
";

/// Kernel template, filled in once for a one-level (primitive) structure and
/// once for a two-level (instance) one: `SFX`, `AS_T` and `TAGS` below.
const MSL_KERNELS: &str = r"
kernel void primarySFX(AS_T accel [[buffer(0)]],
                    device float4 *hits [[buffer(1)]],
                    constant Params &p [[buffer(2)]],
                    uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= p.width || gid.y >= p.height) return;
    float2 uv = (float2(gid) + 0.5) / float2(p.width, p.height) * 2.0 - 1.0;
    ray r;
    r.origin = float3(0.0);
    r.direction = normalize(float3(uv.x * p.tan_half * p.aspect, -uv.y * p.tan_half, -1.0));
    r.min_distance = 0.001;
    r.max_distance = 1000.0;
    intersector<TAGStriangle_data> isect;
    isect.assume_geometry_type(geometry_type::triangle);
    isect.force_opacity(forced_opacity::opaque);
    auto res = isect.intersect(r, accel);
    float4 out = float4(0.0);
    if (res.type == intersection_type::triangle) {
        out = float4(r.direction * res.distance, 1.0);
    } else if (r.direction.y < 0.0) {
        out = float4(r.direction * (p.ground_y / r.direction.y), 1.0);
    }
    hits[gid.y * p.width + gid.x] = out;
}

kernel void shadowSFX(AS_T accel [[buffer(0)]],
                   device const float4 *hits [[buffer(1)]],
                   constant Params &p [[buffer(2)]],
                   device float *vis [[buffer(3)]],
                   uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= p.width || gid.y >= p.height) return;
    uint i = gid.y * p.width + gid.x;
    float4 h = hits[i];
    if (h.w == 0.0) { vis[i] = 1.0; return; }
    ray r;
    r.direction = p.sun.xyz;
    r.origin = h.xyz + r.direction * 0.01;
    r.min_distance = 0.001;
    r.max_distance = 1000.0;
    intersector<TAGS_ONLY> isect;
    isect.assume_geometry_type(geometry_type::triangle);
    isect.force_opacity(forced_opacity::opaque);
    isect.accept_any_intersection(true);
    auto res = isect.intersect(r, accel);
    vis[i] = res.type == intersection_type::none ? 1.0 : 0.0;
}
";

#[repr(C)]
#[derive(Clone, Copy)]
struct Params {
    width: u32,
    height: u32,
    tan_half: f32,
    aspect: f32,
    sun: [f32; 4],
    ground_y: f32,
    _pad: [f32; 3],
}

/// `SplitMix64`: small, fixed-seed, repeatable.
struct Rng(u64);

impl Rng {
    const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Per-draw triangle counts: a power curve `max * ((i+1)/n)^p` with `p`
/// chosen so the counts sum to `total`, then nudged to hit it exactly.
fn draw_counts(n: u32, total: u32, max: u32) -> Vec<u32> {
    let n = n.max(1);
    let max = max.min(total).max(1);
    let gen_counts = |p: f64| -> Vec<u32> {
        (0..n)
            .map(|i| {
                let f = f64::from(i + 1) / f64::from(n);
                ((f64::from(max) * f.powf(p)).round() as u32).clamp(1, max)
            })
            .collect()
    };
    let (mut lo, mut hi) = (0.0_f64, 200.0_f64);
    for _ in 0..80 {
        let mid = f64::midpoint(lo, hi);
        let s: u64 = gen_counts(mid).iter().map(|&c| u64::from(c)).sum();
        if s > u64::from(total) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mut c = gen_counts(f64::midpoint(lo, hi));
    let mut diff = i64::from(total) - c.iter().map(|&x| i64::from(x)).sum::<i64>();
    // Spread the remainder over every draw but the largest.
    while diff != 0 {
        let before = diff;
        for x in c.iter_mut().rev().skip(1) {
            if diff > 0 && *x < max {
                *x += 1;
                diff -= 1;
            } else if diff < 0 && *x > 1 {
                *x -= 1;
                diff += 1;
            }
            if diff == 0 {
                break;
            }
        }
        if diff == before {
            break;
        }
    }
    c
}

/// A scene: packed float3 positions, non-indexed triangle list, and where
/// each draw starts.
struct Scene {
    positions: Vec<f32>,
    draws: Vec<(u32, u32)>, // (first triangle, triangle count)
}

impl Scene {
    const fn triangles(&self) -> u32 {
        (self.positions.len() / 9) as u32
    }
}

fn gen_scene(n: u32, total: u32, max: u32, seed: u64) -> Scene {
    let mut rng = Rng(seed);
    let counts = draw_counts(n, total, max);
    let mut positions = Vec::with_capacity(total as usize * 9);
    let mut draws = Vec::with_capacity(counts.len());
    for &c in &counts {
        let z = -5.0f32.mul_add(1.0, 195.0 * rng.unit());
        let hh = -z * TAN_HALF_FOV * 0.9;
        let cx = (2.0f32).mul_add(rng.unit(), -1.0) * hh * ASPECT;
        let cy = (2.0f32).mul_add(rng.unit(), -1.0) * hh;
        let r = 0.002f32.mul_add((c as f32).sqrt(), 2.5f32.mul_add(rng.unit(), 0.3));
        let first = (positions.len() / 9) as u32;
        let made = sphere(c, r, [cx, cy, z], &mut positions);
        draws.push((first, made));
    }
    Scene { positions, draws }
}

/// Appends a sphere patch of `c` triangles, radius `r`, centred at `o`;
/// returns the triangles written.
fn sphere(c: u32, r: f32, o: [f32; 3], positions: &mut Vec<f32>) -> u32 {
    let segs = ((f64::from(c) / 2.0).sqrt().ceil() as u32).max(3);
    let rings = c.div_ceil(2 * segs).max(1);
    let vert = |ring: u32, seg: u32| -> [f32; 3] {
        let th = std::f32::consts::PI * ring as f32 / rings as f32;
        let ph = std::f32::consts::TAU * seg as f32 / segs as f32;
        [
            r.mul_add(th.sin() * ph.cos(), o[0]),
            r.mul_add(th.cos(), o[1]),
            r.mul_add(th.sin() * ph.sin(), o[2]),
        ]
    };
    let mut left = c;
    'mesh: for ring in 0..rings {
        for seg in 0..segs {
            let (a, b) = (vert(ring, seg), vert(ring + 1, seg));
            let (cc, d) = (vert(ring + 1, seg + 1), vert(ring, seg + 1));
            for tri in [[a, b, cc], [a, cc, d]] {
                if left == 0 {
                    break 'mesh;
                }
                positions.extend(tri.iter().flatten());
                left -= 1;
            }
        }
    }
    c - left
}

/// The instanced scene: `meshes` distinct sphere patches at the origin, each
/// a primitive structure of its own, and one instance per draw placing it.
/// Draw counts follow the same curve as [`gen_scene`]; neighbouring draws
/// (similar sizes) share a mesh, which takes its first draw's count.
struct InstScene {
    positions: Vec<f32>,
    meshes: Vec<(u32, u32)>,         // (first triangle, triangle count)
    instances: Vec<(u32, [f32; 3])>, // (mesh, translation)
}

fn gen_inst_scene(n: u32, total: u32, max: u32, meshes: u32, seed: u64) -> InstScene {
    let mut rng = Rng(seed);
    let counts = draw_counts(n, total, max);
    let m = meshes.clamp(1, counts.len() as u32) as usize;
    let mesh_of = |d: usize| d * m / counts.len();
    let mut positions = Vec::new();
    let mut mesh_list = Vec::with_capacity(m);
    for (d, &c) in counts.iter().enumerate() {
        if mesh_of(d) == mesh_list.len() {
            let r = 0.002f32.mul_add((c as f32).sqrt(), 2.5f32.mul_add(rng.unit(), 0.3));
            let first = (positions.len() / 9) as u32;
            let made = sphere(c, r, [0.0; 3], &mut positions);
            mesh_list.push((first, made));
        }
    }
    let instances = (0..counts.len())
        .map(|d| {
            let z = -5.0f32.mul_add(1.0, 195.0 * rng.unit());
            let hh = -z * TAN_HALF_FOV * 0.9;
            let cx = (2.0f32).mul_add(rng.unit(), -1.0) * hh * ASPECT;
            let cy = (2.0f32).mul_add(rng.unit(), -1.0) * hh;
            (mesh_of(d) as u32, [cx, cy, z])
        })
        .collect();
    InstScene {
        positions,
        meshes: mesh_list,
        instances,
    }
}

fn msl() -> String {
    let fill = |sfx: &str, as_t: &str, tags: &str, only: &str| {
        MSL_KERNELS
            .replace("SFX", sfx)
            .replace("AS_T", as_t)
            .replace("TAGS_ONLY", only)
            .replace("TAGS", tags)
    };
    format!(
        "{MSL_HEAD}{}{}",
        fill("", "primitive_acceleration_structure", "", ""),
        fill(
            "_inst",
            "instance_acceleration_structure",
            "instancing, ",
            "instancing"
        )
    )
}

fn stats(mut v: Vec<f64>) -> (f64, f64) {
    v.sort_by(f64::total_cmp);
    let pick = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    (pick(0.5), pick(0.95))
}

struct Ctx {
    device: Device,
    queue: Queue,
}

impl Ctx {
    fn buffer(&self, len: usize, opts: MTLResourceOptions) -> Result<Buffer, String> {
        self.device
            .newBufferWithLength_options(len.max(16), opts)
            .ok_or_else(|| format!("buffer of {len} bytes failed"))
    }
    fn cmd(&self) -> Result<CmdBuf, String> {
        self.queue
            .commandBuffer()
            .ok_or_else(|| "no command buffer".to_string())
    }
}

/// Commits, waits, and returns GPU time in ms.
fn finish(cb: &CmdBuf) -> Result<f64, String> {
    cb.commit();
    cb.waitUntilCompleted();
    if let Some(e) = cb.error() {
        return Err(format!("command buffer failed: {e}"));
    }
    Ok((cb.GPUEndTime() - cb.GPUStartTime()) * 1000.0)
}

fn descriptor(
    scene: &Scene,
    vb: &Buffer,
    per_draw: bool,
    usage: MTLAccelerationStructureUsage,
) -> Retained<MTLPrimitiveAccelerationStructureDescriptor> {
    let geo = |first: u32, count: u32| {
        let g = MTLAccelerationStructureTriangleGeometryDescriptor::descriptor();
        g.setVertexBuffer(Some(vb));
        // SAFETY: the offset lies inside `vb`, which holds every triangle.
        unsafe { g.setVertexBufferOffset(first as usize * 36) };
        g.setVertexStride(12);
        g.setTriangleCount(count as usize);
        g.setOpaque(true);
        Retained::into_super(g)
    };
    let geos: Vec<Retained<MTLAccelerationStructureGeometryDescriptor>> = if per_draw {
        scene.draws.iter().map(|&(f, c)| geo(f, c)).collect()
    } else {
        vec![geo(0, scene.triangles())]
    };
    let desc = MTLPrimitiveAccelerationStructureDescriptor::descriptor();
    desc.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&geos)));
    desc.setUsage(usage);
    desc
}

struct Built {
    accel: Accel,
    scratch: Buffer,
    refit_scratch: Buffer,
}

fn alloc(ctx: &Ctx, desc: &MTLAccelerationStructureDescriptor) -> Result<Built, String> {
    let sizes = ctx.device.accelerationStructureSizesWithDescriptor(desc);
    let accel = ctx
        .device
        .newAccelerationStructureWithSize(sizes.accelerationStructureSize)
        .ok_or("acceleration structure allocation failed")?;
    Ok(Built {
        accel,
        scratch: ctx.buffer(
            sizes.buildScratchBufferSize,
            MTLResourceOptions::StorageModePrivate,
        )?,
        refit_scratch: ctx.buffer(
            sizes.refitScratchBufferSize,
            MTLResourceOptions::StorageModePrivate,
        )?,
    })
}

fn build(ctx: &Ctx, b: &Built, desc: &MTLAccelerationStructureDescriptor) -> Result<f64, String> {
    let cb = ctx.cmd()?;
    let enc = cb
        .accelerationStructureCommandEncoder()
        .ok_or("no AS encoder")?;
    enc.buildAccelerationStructure_descriptor_scratchBuffer_scratchBufferOffset(
        &b.accel, desc, &b.scratch, 0,
    );
    enc.endEncoding();
    finish(&cb)
}

fn refit(ctx: &Ctx, b: &Built, desc: &MTLAccelerationStructureDescriptor) -> Result<f64, String> {
    let cb = ctx.cmd()?;
    let enc = cb
        .accelerationStructureCommandEncoder()
        .ok_or("no AS encoder")?;
    // SAFETY: refits in place with a scratch buffer of the reported refit size.
    unsafe {
        enc.refitAccelerationStructure_descriptor_destination_scratchBuffer_scratchBufferOffset(
            &b.accel,
            desc,
            None,
            Some(&b.refit_scratch),
            0,
        );
    }
    enc.endEncoding();
    finish(&cb)
}

/// The per-frame CPU write Phase A would do: every position into the shared
/// vertex buffer, offset by `shift` on x.
fn upload(vb: &Buffer, src: &[f32], shift: f32) -> f64 {
    let t = Instant::now();
    // SAFETY: `vb` is a shared buffer of `src.len()` floats and no GPU work
    // using it is in flight (every command buffer is waited on).
    let dst =
        unsafe { std::slice::from_raw_parts_mut(vb.contents().as_ptr().cast::<f32>(), src.len()) };
    for (d, s) in dst
        .as_chunks_mut::<3>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<3>().0)
    {
        d[0] = s[0] + shift;
        d[1] = s[1];
        d[2] = s[2];
    }
    t.elapsed().as_secs_f64() * 1000.0
}

fn dispatch(
    ctx: &Ctx,
    pipe: &Pipeline,
    accel: &Accel,
    bufs: &[&Buffer],
    uses: &[Accel],
    params: &Params,
) -> Result<f64, String> {
    let cb = ctx.cmd()?;
    let enc = cb.computeCommandEncoder().ok_or("no compute encoder")?;
    enc.setComputePipelineState(pipe);
    // The instance structure reaches the per-mesh structures indirectly, so
    // they must be made resident.
    for a in uses {
        enc.useResource_usage(ProtocolObject::from_ref(&**a), MTLResourceUsage::Read);
    }
    // SAFETY: bindings match the kernel signatures in `MSL`; every resource
    // outlives the command buffer, which is waited on before returning.
    unsafe {
        enc.setAccelerationStructure_atBufferIndex(Some(accel), 0);
        enc.setBuffer_offset_atIndex(Some(bufs[0]), 0, 1);
        enc.setBytes_length_atIndex(
            NonNull::from(params).cast(),
            std::mem::size_of::<Params>(),
            2,
        );
        if let Some(v) = bufs.get(1) {
            enc.setBuffer_offset_atIndex(Some(*v), 0, 3);
        }
    }
    enc.dispatchThreads_threadsPerThreadgroup(
        MTLSize {
            width: params.width as usize,
            height: params.height as usize,
            depth: 1,
        },
        MTLSize {
            width: 8,
            height: 8,
            depth: 1,
        },
    );
    enc.endEncoding();
    finish(&cb)
}

fn timed(
    warmup: usize,
    iters: usize,
    mut f: impl FnMut() -> Result<f64, String>,
) -> Result<(f64, f64), String> {
    for _ in 0..warmup {
        f()?;
    }
    let v = (0..iters).map(|_| f()).collect::<Result<Vec<_>, _>>()?;
    Ok(stats(v))
}

fn row(case: &str, (median, p95): (f64, f64)) {
    println!("| {case:<52} | {median:>9.3} | {p95:>9.3} |");
}

pub fn run(o: &Options) -> Result<(), String> {
    let device = MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
    if !device.supportsRaytracing() {
        return Err("this Metal device has no ray tracing support".into());
    }
    let queue = device.newCommandQueue().ok_or("no command queue")?;
    let lib = device
        .newLibraryWithSource_options_error(&NSString::from_str(&msl()), None)
        .map_err(|e| format!("MSL compile failed: {e}"))?;
    let pipe = |name: &str| -> Result<Pipeline, String> {
        let f = lib
            .newFunctionWithName(&NSString::from_str(name))
            .ok_or("missing kernel")?;
        device
            .newComputePipelineStateWithFunction_error(&f)
            .map_err(|e| format!("{name}: {e}"))
    };
    let (primary, shadow) = (pipe("primary")?, pipe("shadow")?);
    let (primary_inst, shadow_inst) = (pipe("primary_inst")?, pipe("shadow_inst")?);
    let ctx = Ctx { device, queue };

    let scenes: Vec<(u32, u32)> = o.tris.map_or_else(
        || vec![(332_000, 2174), (396_000, 2292), (100_000, 655)],
        |t| {
            vec![(
                t,
                o.draws
                    .unwrap_or_else(|| ((u64::from(t) * 2174 / 332_000) as u32).max(1)),
            )]
        },
    );
    let mut res = Vec::new();
    if o.res_1x {
        res.push(("1x", 1280u32, 720u32));
    }
    if o.res_2x {
        res.push(("2x", 2560, 1440));
    }
    let usages = [
        ("default", MTLAccelerationStructureUsage::None),
        ("fast-build", MTLAccelerationStructureUsage::PreferFastBuild),
    ];

    println!("device: {}", ctx.device.name());
    println!("| {:<52} | {:>9} | {:>9} |", "case", "median ms", "p95 ms");
    println!("|{:-<54}|{:->11}|{:->11}|", "", "", "");
    for &(tris, draws) in scenes.iter().filter(|_| o.full) {
        let scene = gen_scene(draws, tris, o.max_draw, o.seed);
        let tag = format!("{}k/{}", scene.triangles() / 1000, scene.draws.len());
        let largest = scene.draws.iter().map(|d| d.1).max().unwrap_or(0);
        eprintln!(
            "scene {tag}: {} triangles, {} draws, largest {largest}",
            scene.triangles(),
            scene.draws.len()
        );
        let vb = ctx.buffer(
            scene.positions.len() * 4,
            MTLResourceOptions::StorageModeShared,
        )?;
        upload(&vb, &scene.positions, 0.0);

        let mut layouts = Vec::new();
        if o.per_draw {
            layouts.push(("per-draw", true));
        }
        if o.merged {
            layouts.push(("merged", false));
        }
        let mut for_trace = Vec::new();
        for &(lname, per_draw) in &layouts {
            for &(uname, usage) in &usages {
                let desc = descriptor(&scene, &vb, per_draw, usage);
                let b = alloc(&ctx, &desc)?;
                row(
                    &format!("{tag} build {lname} {uname}"),
                    timed(o.warmup, o.iters, || build(&ctx, &b, &desc))?,
                );
                if for_trace.len() < usages.len() {
                    for_trace.push((format!("{lname} {uname}"), b));
                }
            }
        }

        // Refit: positions move a little each frame; also the CPU upload.
        let lname = layouts[0].0;
        let desc = descriptor(
            &scene,
            &vb,
            layouts[0].1,
            MTLAccelerationStructureUsage::Refit,
        );
        let b = alloc(&ctx, &desc)?;
        build(&ctx, &b, &desc)?;
        let mut cpu = Vec::new();
        let mut frame = 0u32;
        let refit_t = timed(o.warmup, o.iters, || {
            frame += 1;
            cpu.push(upload(&vb, &scene.positions, (frame % 8) as f32 * 0.01));
            refit(&ctx, &b, &desc)
        })?;
        row(&format!("{tag} refit {lname}"), refit_t);
        row(
            &format!(
                "{tag} cpu vertex upload ({} MB)",
                (scene.positions.len() * 4) >> 20
            ),
            stats(cpu),
        );
        upload(&vb, &scene.positions, 0.0);
        drop(b);

        for (aname, b) in &for_trace {
            // The structure must match the restored positions.
            let desc = descriptor(
                &scene,
                &vb,
                aname.starts_with("per-draw"),
                if aname.ends_with("fast-build") {
                    MTLAccelerationStructureUsage::PreferFastBuild
                } else {
                    MTLAccelerationStructureUsage::None
                },
            );
            build(&ctx, b, &desc)?;
            for &(rname, w, h) in &res {
                let px = w as usize * h as usize;
                let hits = ctx.buffer(px * 16, MTLResourceOptions::StorageModePrivate)?;
                let vis = ctx.buffer(px * 4, MTLResourceOptions::StorageModeShared)?;
                let params = Params {
                    width: w,
                    height: h,
                    tan_half: TAN_HALF_FOV,
                    aspect: ASPECT,
                    sun: [SUN[0], SUN[1], SUN[2], 0.0],
                    ground_y: GROUND_Y,
                    _pad: [0.0; 3],
                };
                row(
                    &format!("{tag} primary rays {rname} ({aname} AS)"),
                    timed(o.warmup, o.iters, || {
                        dispatch(&ctx, &primary, &b.accel, &[&hits], &[], &params)
                    })?,
                );
                row(
                    &format!("{tag} shadow rays {rname} ({aname} AS)"),
                    timed(o.warmup, o.iters, || {
                        dispatch(&ctx, &shadow, &b.accel, &[&hits, &vis], &[], &params)
                    })?,
                );
                // SAFETY: shared buffer of `px` floats, GPU work finished.
                let v = unsafe {
                    std::slice::from_raw_parts(vis.contents().as_ptr().cast::<f32>(), px)
                };
                let shadowed = v.iter().filter(|&&x| x == 0.0).count() as f64 / px as f64;
                eprintln!(
                    "  {tag} {rname} {aname}: {:.1}% of pixels in shadow",
                    shadowed * 100.0
                );
            }
        }
    }
    if o.instances {
        run_instances(o, &ctx, (&primary_inst, &shadow_inst), &scenes, &res)?;
    }
    Ok(())
}

/// `MTLAccelerationStructureInstanceDescriptor`: a column-major 4x3
/// transform, options, mask, intersection table offset, structure index.
#[repr(C)]
#[derive(Clone, Copy)]
struct InstDesc {
    transform: [f32; 12],
    options: u32,
    mask: u32,
    table_offset: u32,
    index: u32,
}

const INSTANCE_OPAQUE: u32 = 1 << 2;

/// The per-frame CPU write of every instance descriptor, translations
/// offset by `shift` on x as a moving camera would; returns ms.
fn write_instances(ib: &Buffer, scene: &InstScene, shift: f32) -> f64 {
    let t = Instant::now();
    // SAFETY: `ib` is a shared buffer of one `InstDesc` per instance and no
    // GPU work using it is in flight (every command buffer is waited on).
    let dst = unsafe {
        std::slice::from_raw_parts_mut(
            ib.contents().as_ptr().cast::<InstDesc>(),
            scene.instances.len(),
        )
    };
    for (d, &(mesh, [x, y, z])) in dst.iter_mut().zip(&scene.instances) {
        *d = InstDesc {
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, x + shift, y, z],
            options: INSTANCE_OPAQUE,
            mask: 0xFF,
            table_offset: 0,
            index: mesh,
        };
    }
    t.elapsed().as_secs_f64() * 1000.0
}

/// Builds one primitive structure per mesh in a single command buffer;
/// returns them, the GPU time and the total structure size.
fn build_meshes(
    ctx: &Ctx,
    scene: &InstScene,
    vb: &Buffer,
) -> Result<(Vec<Accel>, f64, usize), String> {
    let mut accels = Vec::with_capacity(scene.meshes.len());
    let mut scratch = Vec::with_capacity(scene.meshes.len());
    let mut descs = Vec::with_capacity(scene.meshes.len());
    let mut bytes = 0;
    for &(first, count) in &scene.meshes {
        let g = MTLAccelerationStructureTriangleGeometryDescriptor::descriptor();
        g.setVertexBuffer(Some(vb));
        // SAFETY: the offset lies inside `vb`, which holds every mesh.
        unsafe { g.setVertexBufferOffset(first as usize * 36) };
        g.setVertexStride(12);
        g.setTriangleCount(count as usize);
        g.setOpaque(true);
        let desc = MTLPrimitiveAccelerationStructureDescriptor::descriptor();
        desc.setGeometryDescriptors(Some(&NSArray::from_retained_slice(&[
            Retained::into_super(g),
        ])));
        let b = alloc(ctx, &desc)?;
        bytes += b.accel.size();
        accels.push(b.accel);
        scratch.push(b.scratch);
        descs.push(desc);
    }
    let cb = ctx.cmd()?;
    let enc = cb
        .accelerationStructureCommandEncoder()
        .ok_or("no AS encoder")?;
    for ((a, s), d) in accels.iter().zip(&scratch).zip(&descs) {
        enc.buildAccelerationStructure_descriptor_scratchBuffer_scratchBufferOffset(a, d, s, 0);
    }
    enc.endEncoding();
    let t = finish(&cb)?;
    Ok((accels, t, bytes))
}

fn inst_descriptor(
    blas: &[Accel],
    ib: &Buffer,
    count: usize,
    usage: MTLAccelerationStructureUsage,
) -> Retained<MTLInstanceAccelerationStructureDescriptor> {
    let d = MTLInstanceAccelerationStructureDescriptor::descriptor();
    d.setInstancedAccelerationStructures(Some(&NSArray::from_retained_slice(blas)));
    // `ib` holds `count` descriptors of the default type and outlives every
    // build using this descriptor.
    d.setInstanceDescriptorBuffer(Some(ib));
    d.setInstanceCount(count);
    d.setInstanceDescriptorType(MTLAccelerationStructureInstanceDescriptorType::Default);
    d.setUsage(usage);
    d
}

/// `--mode instances`: the revised Phase A, a primitive structure per mesh
/// built once and an instance structure rebuilt (or refit) every frame.
fn run_instances(
    o: &Options,
    ctx: &Ctx,
    pipes: (&Pipeline, &Pipeline),
    scenes: &[(u32, u32)],
    res: &[(&str, u32, u32)],
) -> Result<(), String> {
    let (tris, draws) = scenes[0];
    let mesh_counts = o.meshes.map_or_else(|| vec![200, draws], |m| vec![m]);
    for meshes in mesh_counts {
        let scene = gen_inst_scene(draws, tris, o.max_draw, meshes, o.seed);
        let inst_tris: u64 = scene
            .instances
            .iter()
            .map(|&(m, _)| u64::from(scene.meshes[m as usize].1))
            .sum();
        let n = scene.instances.len();
        let tag = format!("{}k/{n} inst/{}m", inst_tris / 1000, scene.meshes.len());
        eprintln!(
            "instanced scene {tag}: {inst_tris} instanced triangles, {} unique, {n} instances, {} meshes",
            scene.positions.len() / 9,
            scene.meshes.len()
        );
        let vb = ctx.buffer(
            scene.positions.len() * 4,
            MTLResourceOptions::StorageModeShared,
        )?;
        upload(&vb, &scene.positions, 0.0);
        let (blas, t, bytes) = build_meshes(ctx, &scene, &vb)?;
        row(
            &format!("{tag} mesh builds once ({} MB)", bytes >> 20),
            (t, t),
        );
        let ib = ctx.buffer(
            n * std::mem::size_of::<InstDesc>(),
            MTLResourceOptions::StorageModeShared,
        )?;
        write_instances(&ib, &scene, 0.0);

        let mut for_trace = Vec::new();
        for (uname, usage) in [
            ("default", MTLAccelerationStructureUsage::None),
            ("fast-build", MTLAccelerationStructureUsage::PreferFastBuild),
        ] {
            let desc = inst_descriptor(&blas, &ib, n, usage);
            let b = alloc(ctx, &desc)?;
            let mut cpu = Vec::new();
            let mut frame = 0u32;
            let t = timed(o.warmup, o.iters, || {
                frame += 1;
                cpu.push(write_instances(&ib, &scene, (frame % 8) as f32 * 0.01));
                build(ctx, &b, &desc)
            })?;
            row(&format!("{tag} instance build {uname}"), t);
            if uname == "default" {
                row(
                    &format!("{tag} cpu instance write ({} KB)", (n * 64) >> 10),
                    stats(cpu),
                );
            }
            for_trace.push((uname, b, desc));
        }

        let desc = inst_descriptor(&blas, &ib, n, MTLAccelerationStructureUsage::Refit);
        let b = alloc(ctx, &desc)?;
        build(ctx, &b, &desc)?;
        let mut frame = 0u32;
        let t = timed(o.warmup, o.iters, || {
            frame += 1;
            write_instances(&ib, &scene, (frame % 8) as f32 * 0.01);
            refit(ctx, &b, &desc)
        })?;
        row(&format!("{tag} instance refit"), t);
        write_instances(&ib, &scene, 0.0);
        drop(b);

        for (uname, b, desc) in &for_trace {
            build(ctx, b, desc)?;
            for &(rname, w, h) in res {
                let px = w as usize * h as usize;
                let hits = ctx.buffer(px * 16, MTLResourceOptions::StorageModePrivate)?;
                let vis = ctx.buffer(px * 4, MTLResourceOptions::StorageModeShared)?;
                let params = Params {
                    width: w,
                    height: h,
                    tan_half: TAN_HALF_FOV,
                    aspect: ASPECT,
                    sun: [SUN[0], SUN[1], SUN[2], 0.0],
                    ground_y: GROUND_Y,
                    _pad: [0.0; 3],
                };
                row(
                    &format!("{tag} primary rays {rname} ({uname} TLAS)"),
                    timed(o.warmup, o.iters, || {
                        dispatch(ctx, pipes.0, &b.accel, &[&hits], &blas, &params)
                    })?,
                );
                row(
                    &format!("{tag} shadow rays {rname} ({uname} TLAS)"),
                    timed(o.warmup, o.iters, || {
                        dispatch(ctx, pipes.1, &b.accel, &[&hits, &vis], &blas, &params)
                    })?,
                );
                // SAFETY: shared buffer of `px` floats, GPU work finished.
                let v = unsafe {
                    std::slice::from_raw_parts(vis.contents().as_ptr().cast::<f32>(), px)
                };
                let shadowed = v.iter().filter(|&&x| x == 0.0).count() as f64 / px as f64;
                eprintln!(
                    "  {tag} {rname} {uname}: {:.1}% of pixels in shadow",
                    shadowed * 100.0
                );
            }
        }
    }
    Ok(())
}
