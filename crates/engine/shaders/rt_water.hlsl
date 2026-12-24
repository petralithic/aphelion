// ---- Ray-traced water reflections: shared by the water replacements (sea, masked sea, Krell) ----
// @if RT_WATER_REFLECT
// Ray-traced reflections on the water (Perihelion's PH_RT_REFLECT section, header bit 4). Naming
// the exchange buffer alone (never the request one) makes this a GI-exchange draw: set 1 and mode 3, no late bit. The
// grid pixel this pixel owns (its 4x4 block's top left) gets the water's linear depth, negated,
// in place of a gloss, so the rays start on the water; the traced light comes back here, over the
// game's planar reflection where the rays hit (it stays where they don't).
struct PhRtPush { float4 vp; int base; uint on; float scale; uint pad; uint mode; uint bit; uint width; uint cap; uint height; };
[[vk::push_constant]] ConstantBuffer<PhRtPush> ph_rt;
[[vk::binding(3, 1)]] RWByteAddressBuffer ph_rt_gi;
bool rtw_cell(float2 uv, out uint i, out bool own) {
    i = 0u;
    own = false;
    if (ph_rt.mode != 3u || ph_rt_gi.Load(8) != 0x58454947u || (ph_rt_gi.Load(28) & 16u) == 0u) return false;
    uint q = ph_rt_gi.Load(0), wh = ph_rt_gi.Load(4);
    uint2 qs = uint2(wh & 0xffffu, wh >> 16);
    if (any(qs == 0u) || (ph_rt.width >> 2) != qs.x || (ph_rt.height >> 2) != qs.y || any(uv < 0.0) || any(uv >= 1.0)) return false;
    float2 f = uv * float2(qs * 4u);
    uint2 gp = uint2(f) >> 2;
    i = gp.y * qs.x + gp.x;
    own = all((uint2(f) & 3u) == 0u);
    return i < q;
}
// The water's own reflection: stores its depth for the rays, returns what they brought (rgb and
// the share that hit; 0 where none did, or without the section).
float4 rtw_reflect(float2 pos, float depth) {
    float2 uv = pos / float2(max(ph_rt.width, 1u), max(ph_rt.height, 1u));
    uint i;
    bool own;
    if (!rtw_cell(uv, i, own)) return (float4)0;
    uint at = 32u + ph_rt_gi.Load(0) * 36u + i * 16u;
    if (own && isfinite(depth) && depth > 0.0) ph_rt_gi.Store(at, asuint(-depth));
    uint2 h = ph_rt_gi.Load2(at + 8u);
    float4 r = float4(f16tof32(h.x), f16tof32(h.x >> 16), f16tof32(h.y), f16tof32(h.y >> 16));
    if (!all(isfinite(r))) return (float4)0;
    float hit = saturate((r.w - floor(r.w)) / 0.875);
    return float4(max(r.rgb, 0.0), r.w >= 1.0 ? hit : 0.0);
}
// @endif
