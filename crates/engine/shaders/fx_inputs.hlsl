// Frame inputs and helpers for the effect replacements (particles, reflections, water).
// Perihelion's Vulkan backend binds these to a replacement that names them
// (rsx_draw_engine.h, "frame inputs"): the pass's depth as an R32F copy, the first colour
// target as it was before the draw, both at the target's pixels, read with Load (no sampler
// comes with them: the game's 16 take all a stage has on Metal and MoltenVK).
// shaders.rs puts this file first, the defines before it, and drops each `@if` block whose
// effects are all off: naming a frame input makes the backend copy it.
// @if SOFT_PARTICLES WATER
Texture2D    rsx_scene_depth : register(t60);
// @endif
// @if HEAT_HAZE WATER_REFRACT
Texture2D    rsx_scene_color : register(t61);
// @endif

// @if SOFT_PARTICLES
// Soft particles: how far the scene behind this fragment is, as a fraction of the fragment's own
// distance, faded over `range` (0 where the particle cuts into geometry, 1 clear of it). Needs no
// projection: the game's depth is z = a - b / w with a near 1 (the far plane far away), so
// w_scene / w_frag = (1 - z_frag) / (1 - z_scene). 1 where there is no depth (the backend's
// placeholder reads 1, as the sky does).
float fx_soft(float4 pos, float range) {
    float zs = rsx_scene_depth.Load(int3(pos.xy, 0)).r;
    if (zs >= 1.0) return 1.0;
    float r = (1.0 - pos.z) / max(1.0 - zs, 1e-7) - 1.0;
    return saturate(r / range);
}
// @endif

// Blast glow: the hot core of fire, sparks and muzzle flashes (bright and opaque) runs hotter
// and whiter, so the bloom catches it. Alpha stays the game's (its blends weigh the
// target by it). `c` is linear colour before encoding.
float4 fx_glow(float4 c, float strength) {
    float peak = max(c.r, max(c.g, c.b));
    // Warm cores only (fire, explosions, muzzle flashes run red to yellow); white added to
    // cool magic flames (the cyan lanterns) only washed them out.
    float warm = smoothstep(0.05, 0.35, c.r - c.b);
    float core = smoothstep(0.5, 0.95, peak) * saturate(c.a * 1.5) * warm;
    c.rgb = c.rgb * (1.0 + strength * core) + strength * 0.2 * core * core * float3(1.0, 0.85, 0.6);
    return c;
}

// @if HEAT_HAZE WATER_REFRACT
// The colour copy at pixel position `p`, filtered bilinearly by hand.
float3 fx_color_at(float2 p, float2 size) {
    p = clamp(p - 0.5, 0.0, size - 1.001);
    int2 i = int2(p);
    float2 f = p - i;
    float3 a = rsx_scene_color.Load(int3(i, 0)).rgb, b = rsx_scene_color.Load(int3(i + int2(1, 0), 0)).rgb;
    float3 c = rsx_scene_color.Load(int3(i + int2(0, 1), 0)).rgb, d = rsx_scene_color.Load(int3(i + 1, 0)).rgb;
    return lerp(lerp(a, b, f.x), lerp(c, d, f.x), f.y);
}

// Heat haze: the scene behind a hot particle, refracted by the particle texture's own gradient
// (so the shimmer follows the flame's shape). `enc` is the particle's output as the target
// stores it; returns the colour and alpha to blend over the target with the game's alpha blend
// so that the background is replaced by its refracted copy where the haze is.
// `n` is the texture alpha's slope on screen (ddx, ddy), taken before any discard.
float4 fx_haze(float4 pos, float4 enc, float2 n, float heat) {
    float2 size; rsx_scene_color.GetDimensions(size.x, size.y);
    float2 off = n * heat * 24.0 * (size.y / 704.0);
    float3 bg = fx_color_at(pos.xy + off, size);
    float hz = saturate(heat * 0.85);
    float a = max(enc.a, hz);
    float3 rgb = (enc.a * enc.rgb + (a - enc.a) * bg) / max(a, 1e-4);
    return float4(rgb, a);
}
// @endif

// @if BLAST_LIGHT FIRE_LIGHT
// Blast light: bright warm particle cores (fire, explosions, muzzle flashes) light the scene
// around them for a moment. The particles add themselves to the backend's flash-light buffer
// (rsx_draw_engine.h, "flash lights"): the screen is 4 x 2 tiles, each summing its cores'
// weight, position in the tile and colour as fixed-point integers; the fog pass of the next
// frames turns each tile into a point light that fades over about 200 ms. Layout in bytes:
// 0 frame count, 4 time in ms, 16 the open frame's tiles (8 words each: weight, x, y, r, g, b;
// tile 0's last word is the mask of tiles with any light), then 8 earlier frames of 288 bytes
// (time in ms, 7 spare words, 8 tiles). 8 and 12 hold the screen's size in host pixels
// (floats), which the fog pass writes each frame for the next frame's particles. After the ring:
// 2576 to 2643 the shockwave slots (first set) (shockwave.hlsl), 2832 to 3343 the emissive lights (zeroed
// at each turn), 3344 to 3551 the fog pass's merged blast lights (scene_fog.hlsl, blast_merge),
// 3552 to 3631 the sun pass's shadow transform for volumetric fog (sun_shadow.hlsl,
// vol_handoff), 3632 to 3695 the shockwave's second slot set, 3696 to 4083 the explosions'
// world records (blast_fx.hlsl), 4084 to 4095 unassigned; in the kept half, 5216 to 5311 the hero's
// muzzle flash (two sets; blast_fx.hlsl, WEAPON_FIRE).
// @endif
// @if BLAST_LIGHT FIRE_LIGHT WETNESS PUDDLES LIT_SMOKE SHOCKWAVE WATER VOL_FOG BILLOW BLAST_VOL DEBRIS IMPACTS EMISSIVE_LIGHTS BLAST_HEAT BLAST_SHADOW WEAPON_FIRE
[[vk::binding(79, 0)]] RWByteAddressBuffer rsx_fx_lights;
// @endif
// @if BLAST_LIGHT FIRE_LIGHT LIT_SMOKE SHOCKWAVE

// A particle fragment of linear colour `c` (alpha its coverage) at pixel `pos`. One pixel in
// 16 adds (a 4 x 4 grid at 1x), so a blast costs a few thousand atomic adds. The grid's step
// grows with the render scale (the screen's height, from the fog pass's GetDimensions, over
// 720), so a tile's weight means the same at every scale: on a fixed 4-pixel grid a 2x frame
// added four times the weight, ordinary fires and shots passed the blast thresholds (blast
// lights, shockwaves, the world effects' blasts and impacts) and their scorch marks and
// volumes darkened the ground.
// `su` the pixel's place on screen (particle_head.hlsl, fx_screen_uv).
void fx_light(float4 pos, float4 c, float2 su) {
    float2 sz = asfloat(rsx_fx_lights.Load2(8));
    if (sz.x < 1.0) return;
    uint step = (uint)clamp(4.0 * sz.y / 720.0 + 0.5, 4.0, 32.0);
    uint2 ip = uint2(pos.xy);
    if (any(ip % step != 0u)) return;
    float peak = max(c.r, max(c.g, c.b));
    float warm = smoothstep(0.05, 0.35, c.r - c.b);
#if FIRE_LIGHT
    // Fire: dimmer, deeper orange particles count too (flames sit well below a blast's core).
    float core = max(smoothstep(0.55, 0.95, peak) * warm, smoothstep(0.3, 0.7, peak) * smoothstep(0.2, 0.5, c.r - c.b) * 0.5);
    core *= saturate(c.a * 1.5);
#else
    float core = smoothstep(0.55, 0.95, peak) * saturate(c.a * 1.5) * warm;
#endif
    uint wq = (uint)(core * 16.0 + 0.5);
    if (wq == 0u) return;
    float2 uv = su * float2(4.0, 2.0);
    uint2 tq = min(uint2(uv), uint2(3u, 1u));
    float2 f = uv - float2(tq);
    uint at = 16u + (tq.x + tq.y * 4u) * 32u;
    // A full tile stops adding: its light is long saturated (strength tops out at a weight of
    // 3000), and the sums of x, y and colour stay far below 2^32 however deep the overdraw.
    if (rsx_fx_lights.Load(at) > 200000u) return;
    float3 col = min(c.rgb, 4.0) * 64.0;
    rsx_fx_lights.InterlockedOr(44u, 1u << (tq.x + tq.y * 4u));
    rsx_fx_lights.InterlockedAdd(at, wq);
    rsx_fx_lights.InterlockedAdd(at + 4u, wq * (uint)(f.x * 1023.0));
    rsx_fx_lights.InterlockedAdd(at + 8u, wq * (uint)(f.y * 1023.0));
    rsx_fx_lights.InterlockedAdd(at + 12u, wq * (uint)col.r);
    rsx_fx_lights.InterlockedAdd(at + 16u, wq * (uint)col.g);
    rsx_fx_lights.InterlockedAdd(at + 20u, wq * (uint)col.b);
}
// @endif
