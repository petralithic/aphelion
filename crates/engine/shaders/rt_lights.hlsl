// Filing traced shadows for the lights the fog pass shades in a list (scene_fog.hlsl: blast and
// fire light, the emissive lights, the placed lights): each filing pixel files one ray to each
// of its RTL_K strongest lights for the next frame (rt_list_read.hlsl reads the answers).
// @if RT_POINT
#if RT_SHADOWS && RT_POINT
// Rays a filing pixel files at most (its strongest lights): 2, so a pixel costs at most two
// rays every fourth pixel (half resolution each way).
#define RTL_K 2

// The page is there and this is the scene's target: the packed depth (texture 1) has the
// target's size, as the capture's ray space does.
bool rtl_on() {
    if (!rtl_page()) return false;
    float2 sz; rsx_tex[1].GetDimensions(sz.x, sz.y);
    return uint(sz.x) == ph_rt.width && uint(sz.y) == ph_rt.height;
}
RtlNb rtl_gather(uint2 p, float dist) {
    if (rtl_on()) return rtl_gather_page(p, dist);
    return rtl_none();
}

// The pixel's strongest RTL_K lights so far (influence k, slot, view position).
struct RtlPick { float k0; float k1; uint s0; uint s1; float3 e0; float3 e1; };
RtlPick rtl_pick() {
    RtlPick r;
    r.k0 = 0.0; r.k1 = 0.0; r.s0 = 0u; r.s1 = 0u; r.e0 = (float3)0; r.e1 = (float3)0;
    return r;
}
void rtl_offer(inout RtlPick r, uint slot, float k, float3 pl) {
    if (!(k > r.k1) || !all(isfinite(pl))) return;
    if (k > r.k0) {
        r.k1 = r.k0; r.s1 = r.s0; r.e1 = r.e0;
        r.k0 = k; r.s0 = slot; r.e0 = pl;
    } else {
        r.k1 = k; r.s1 = slot; r.e1 = pl;
    }
}
// A light's share at this pixel: offered for this frame's rays, and its answer from the last.
float rtl_light(inout RtlPick r, RtlNb nb, uint slot, float k, float3 pl) {
    rtl_offer(r, slot, k, pl);
    return rtl_vis(nb, slot);
}

// View position `p` in ray space, (pixel * w, w), with the fog pass's projection (guest pixel
// = a * xy / z + b) and the packed depth's pixels; linear in `p`. `s` makes a visible point's w
// positive.
float3 rtl_space(float3 p, float2 a, float2 b, float s) {
    float2 sz; rsx_tex[1].GetDimensions(sz.x, sz.y);
    float2 px = fp_texp[1].xy * sz;
    return s * float3((a * p.xy + b * p.z) * px, p.z);
}

// One ray from `o` towards light `pl` (stopping short of it, clear of what it sits on) into
// page word `w` under `slot`.
void rtl_file1(uint w, uint slot, float3 o, float3 pl, float dist, float2 a, float2 b, float s) {
    float3 l = pl - o;
    float d = length(l);
    if (!(d > 1e-3)) return;
    float3 e = pl - l / d * min(0.5, 0.25 * d);
    if (dot(e - o, l) <= 0.0) return;
    float3 ro = rtl_space(o, a, b, s), re = rtl_space(e, a, b, s);
    if (!all(isfinite(ro)) || !all(isfinite(re))) return;
    uint i;
    ph_rt_req.InterlockedAdd(0, 1u, i);
    if (i >= ph_rt.cap) return;   // past the cap: unmarked, the neighbours' blend covers it
    ph_rt_vis.InterlockedOr(w * 4u, 1u << slot);
    ph_rt_vis.InterlockedOr(w * 4u + 4u, 1u << slot);
    ph_rt_vis.Store(w * 4u + 8u, asuint(dist));
    uint at = 16u + i * 32u;
    ph_rt_req.Store4(at, uint4(asuint(ro), w));
    ph_rt_req.Store4(at + 16u, uint4(asuint(re), slot));
}

// A filing pixel `p` (view position `pos`, normal `n` facing the camera) files its picked
// lights' rays for this frame's trace.
void rtl_file(RtlPick r, uint2 p, float3 pos, float3 n, float2 a, float2 b) {
    if (r.k0 <= 0.0 || !rtl_on()) return;
    uint st = rtl_step();
    if (any(p % st != 0u) || p.x >= ph_rt.width) return;
    uint e = rtl_entry(p);
    if (e >= rtl_entries()) return;
    uint w = uint(ph_rt.base) + ph_rt.list + e * 3u;
    float dist = length(pos);
    float s = pos.z < 0.0 ? -1.0 : 1.0;
    float bias = 0.02 + 0.004 * abs(pos.z);
    rtl_file1(w, r.s0, pos + (n + normalize(r.e0 - pos)) * bias, r.e0, dist, a, b, s);
    if (r.k1 > 0.0) rtl_file1(w, r.s1, pos + (n + normalize(r.e1 - pos)) * bias, r.e1, dist, a, b, s);
}
#endif
// @endif

// The light functions' extra arguments: the pick and the gathered answers with traced
// point-light shadows on, nothing without.
#if RT_SHADOWS && RT_POINT
#define RTL_PARAMS , inout RtlPick rtl, RtlNb rtl_nb
#define RTL_PASS , rtl, rtl_nb
#define RTL_LIGHT(slot, k, pl) rtl_light(rtl, rtl_nb, (slot), (k), (pl))
#else
#define RTL_PARAMS
#define RTL_PASS
#define RTL_LIGHT(slot, k, pl) 1.0
#endif

// @if PLACED_LIGHTS
#if RT_SHADOWS && RT_POINT && PLACED_LIGHTS
// The placed lights (fx/placed-lights) are shaded in the lit material programs, which read
// their answers (shaders.rs PLACED_HLSL); here each is offered for this frame's rays like the
// fog pass's own lights, at its slot (RTL_PLACED + its place in rsx_fx_params, which
// placed_lights.rs keeps while it stays chosen) and with the same light as the lit programs
// add. `p` and `n` are the view position and normal; the view to world rows (4 to 6) take the
// lights back into view space.
void rtl_placed(inout RtlPick r, float3 p, float3 n) {
    float3 pw, pn;
    if (!placed_world(p, n, pw, pn)) return;
    float3 t = float3(rsx_fx_params[4].w, rsx_fx_params[5].w, rsx_fx_params[6].w);
    float3x3 m = float3x3(rsx_fx_params[4].xyz, rsx_fx_params[5].xyz, rsx_fx_params[6].xyz);
    uint cnt = min((uint)(rsx_fx_params[33].x + 0.5), 8u);
    [loop] for (uint i = 0u; i < cnt; i++) {
        float4 a = rsx_fx_params[17u + 2u * i], b = rsx_fx_params[18u + 2u * i];
        float3 l = a.xyz - pw;
        float d2 = dot(l, l);
        float q = saturate(1.0 - d2 / (a.w * a.w));
        float att = q * q / (1.0 + 4.0 * d2 / (a.w * a.w));
        float ndl = saturate(dot(pn, l * rsqrt(max(d2, 1e-8))));
        float k = dot(b.rgb, float3(0.3, 0.6, 0.1)) * att * ndl;
        // World to view: the rows' 3x3 is a rotation, so its transpose (mul from the left)
        // takes a world offset back.
        if (k > 0.0) rtl_offer(r, RTL_PLACED + i, k, mul(a.xyz - t, m));
    }
}
#endif
// @endif
