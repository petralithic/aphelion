// Reading traced shadows for a list of lights (rt_point_shadows), for the fog pass and for lit
// programs (shaders.rs wraps this file in RT_POINT where it includes it; the push constants,
// PhRtPush with `list`, come before it). Each half of the late visibility buffer has a
// light-list page after the light draws' one (Perihelion rsx/rt/list.rs): per filing pixel
// (every ph_rt.on pixels each way) three words, the lit bits, the filed bits and the view
// distance it filed from, with one bit per light slot. A light keeps its slot from frame to
// frame, so each pixel reads its lights' answers from the frame before (the four filing pixels
// round it, as the light draws' late blend does). A light no pixel near filed for reads as
// unshadowed (the fallback). The fog pass files the rays (rt_lights.hlsl).
//
// Slots: 0 to 7 the blast and fire lights (their screen tile), 8 to 23 the emissive lights
// (their tile, which the merge keeps in the low bits of the colour), 24 to 31 the placed lights
// (their slot in the effects parameters, which placed_lights.rs keeps while a light stays
// chosen).
[[vk::binding(2, 1)]] RWByteAddressBuffer ph_rt_vis;
#define RTL_BLAST 0u
#define RTL_EMIT 8u
#define RTL_PLACED 24u

// The page is there: a Perihelion with rsx/rt/list.rs, in late mode.
bool rtl_page() {
    return ph_rt.mode == 3u && ph_rt.list != 0u && ph_rt.list < ph_rt.pad && ph_rt.width != 0u && ph_rt.height != 0u;
}
uint rtl_step() { return max(ph_rt.on, 1u); }
// Entries in a half's page, and filing pixel q's (rsx/rt/list.rs `entry`).
uint rtl_entries() { return (ph_rt.pad - ph_rt.list) / 3u; }
uint rtl_entry(uint2 q) {
    uint n = rtl_step();
    return (q.y / n) * (ph_rt.width / n + 1u) + q.x / n;
}

// The frame before's answers round pixel `p` (view distance `dist`): the four filing pixels'
// lit and filed bits, weighted bilinearly and by how near their distance is to this one's.
// Callers check rtl_page first.
struct RtlNb { uint4 lit; uint4 filed; float4 w; };
// No answers: every light unshadowed.
RtlNb rtl_none() {
    RtlNb r;
    r.lit = (uint4)0;
    r.filed = (uint4)0;
    r.w = (float4)0;
    return r;
}
RtlNb rtl_gather_page(uint2 p, float dist) {
    RtlNb r = rtl_none();
    uint n = rtl_step();
    uint prev = ph_rt.pad - uint(ph_rt.base) + ph_rt.list;
    uint2 a0 = p - p % n;
    float2 f = float2(p - a0) / float(n);
    [unroll] for (uint k = 0u; k < 4u; k++) {
        uint2 q = a0 + n * uint2(k & 1u, k >> 1);
        uint e = rtl_entry(q);
        if (q.x >= ph_rt.width || e >= rtl_entries()) continue;
        uint3 v = ph_rt_vis.Load3((prev + e * 3u) * 4u);
        float z = asfloat(v.z);
        float wb = ((k & 1u) != 0u ? f.x : 1.0 - f.x) * ((k >> 1) != 0u ? f.y : 1.0 - f.y);
        float wz = abs(z - dist) <= 0.02 * dist + 0.05 ? 1.0 : 0.001;
        r.lit[k] = v.x;
        r.filed[k] = v.y;
        r.w[k] = wb * wz;
    }
    return r;
}

// Light `slot`'s visibility from the gathered answers: 1 where none filed for it.
float rtl_vis(RtlNb nb, uint slot) {
    float s = 0.0, ws = 0.0;
    [unroll] for (uint k = 0u; k < 4u; k++) {
        if (((nb.filed[k] >> slot) & 1u) == 0u) continue;
        ws += nb.w[k];
        s += nb.w[k] * float((nb.lit[k] >> slot) & 1u);
    }
    return ws > 0.0 ? s / ws : 1.0;
}
