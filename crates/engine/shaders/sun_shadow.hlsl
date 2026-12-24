// Remastered sun shadow mask (replaces fragment program 5a3c7cc756b67295, the light
// pre-pass's full-screen sun shadow pass). Same inputs, bindings and outputs; main() is written
// for the remaster. The struct, texture and compare helpers above main() are Perihelion's
// decompiler runtime (rsx_fp_decompiler.c), so the replacement binds exactly as the original.
struct PSInput {
    float4 position : SV_POSITION; float4 col0 : COLOR0; float4 col1 : COLOR1;
    float4 fog : FOG;
    float4 tc0:TEXCOORD0; float4 tc1:TEXCOORD1; float4 tc2:TEXCOORD2; float4 tc3:TEXCOORD3;
    float4 tc4:TEXCOORD4; float4 tc5:TEXCOORD5; float4 tc6:TEXCOORD6; float4 tc7:TEXCOORD7;
};
Texture2D    rsx_tex[16] : register(t0);
SamplerState rsx_samp[16] : register(s0);
float4 _rsx_srgb_dec_hi(float4 c) {
    if (any(c > 1.0)) return pow(max((c + 0.055) / 1.055, 0.0), 2.4);
    float4 x = max(c, 0.0);
    return (((((((((9.360208e-2 * x + -5.076122e-1) * x + 1.2081971e0) * x + -1.6793754e0) * x + 1.5557278e0) * x + -1.1022282e0) * x + 9.1655874e-1) * x + 4.785709e-1) * x + 3.571375e-2) * x + 8.4554526e-4);
}
float4 _rsx_srgb_enc_hi(float4 v) {
    float4 q = sqrt(sqrt(max(v, 0.0)));
    return (((((((-7.1965836e-2 * q + 3.7633482e-1) * q + -8.6538976e-1) * q + 1.1773361e0) * q + -1.138208e0) * q + 1.4558688e0) * q + 1.24537036e-1) * q + -5.8513414e-2);
}
float rsx_zcmp(float r, float d, int f) {
    return f == 1 ? (float)(d <  r) : f == 2 ? (float)(d == r) : f == 3 ? (float)(d <= r) :
           f == 4 ? (float)(d >  r) : f == 5 ? (float)(d != r) : f == 6 ? (float)(d >= r) :
           f == 7 ? 1.0 : 0.0;
}
float4 rsx_zcmp4(float r, float4 d, int f) {
    return float4(rsx_zcmp(r, d.x, f), rsx_zcmp(r, d.y, f), rsx_zcmp(r, d.z, f), rsx_zcmp(r, d.w, f));
}
#define RSX_SH_FN rsx_shadow_5
#define RSX_SH_T rsx_tex[5]
#define RSX_SH_S rsx_samp[5]
float4 RSX_SH_FN(float3 c, int f) {
    float2 sz; RSX_SH_T.GetDimensions(sz.x, sz.y);
    float2 p = c.xy * sz - 0.5; float2 fr = frac(p); float2 b = floor(p);
    float r = saturate(c.z);
    float4 q00 = rsx_zcmp4(r, RSX_SH_T.GatherRed(RSX_SH_S, b / sz), f);
    float4 q10 = rsx_zcmp4(r, RSX_SH_T.GatherRed(RSX_SH_S, (b + float2(2.0, 0.0)) / sz), f);
    float4 q01 = rsx_zcmp4(r, RSX_SH_T.GatherRed(RSX_SH_S, (b + float2(0.0, 2.0)) / sz), f);
    float4 q11 = rsx_zcmp4(r, RSX_SH_T.GatherRed(RSX_SH_S, (b + 2.0) / sz), f);
    float4 wx = float4(1.0 - fr.x, 1.0, 1.0, fr.x), wy = float4(1.0 - fr.y, 1.0, 1.0, fr.y);
    float4 rows = float4(dot(wx, float4(q00.w, q00.z, q10.w, q10.z)),
                         dot(wx, float4(q00.x, q00.y, q10.x, q10.y)),
                         dot(wx, float4(q01.w, q01.z, q11.w, q11.z)),
                         dot(wx, float4(q01.x, q01.y, q11.x, q11.y)));
    return (float4)(dot(wy, rows) / 9.0);
}
#undef RSX_SH_FN
#undef RSX_SH_T
#undef RSX_SH_S
cbuffer PSConstants : register(b1) {
    float4 fp_constants[16];
    float4 fp_alpha;
    float4 fp_texp[16];
};
float _rsx_k(uint i, float ka, float kb) { return i == 0u ? ka : i == 1u ? kb : (i == 3u || i == 5u) ? 1.0 : 0.0; }
float4 rsx_texmode(float4 c, uint u) {
    float4 tp = fp_texp[u];
    if (tp.z == 0.0 && tp.w == 0.0) return c;
    float4 c0 = c;
    if (tp.z >= 16.0) {
        uint q = (uint)tp.z;
        float4 b = round(saturate(c) * 255.0);
        float ka = (b.a * 256.0 + b.r) / 65535.0, kb = (b.g * 256.0 + b.b) / 65535.0;
        return float4(_rsx_k((q >> 8) & 7u, ka, kb), _rsx_k((q >> 11) & 7u, ka, kb), _rsx_k((q >> 14) & 7u, ka, kb), _rsx_k((q >> 5) & 7u, ka, kb));
    }
    if (tp.z != 0.0) {
        uint g = (uint)tp.z;
        float4 m = float4(g & 1u, (g >> 1) & 1u, (g >> 2) & 1u, (g >> 3) & 1u);
        float4 hi = _rsx_srgb_dec_hi(c);
        c = lerp(c, lerp(hi, c / 12.92, step(c, 0.04045)), m);
    }
    uint w = (uint)tp.w;
    if ((w & 1u) != 0u) c = c * 2.0 - 1.0;
    if ((w & 62u) != 0u) {
        uint s = (w >> 1) & 15u;
        float4 m = float4(s & 1u, (s >> 1) & 1u, (s >> 2) & 1u, (s >> 3) & 1u);
        float4 sv;
        if ((w & 32u) != 0u) sv = (c0 * 255.0 - 128.0) / 127.0;
        else sv = (float4)(((int4)((uint4)floor(saturate(c0) * 255.0 + 0.5) << 24)) >> 24) / 127.0;
        c = lerp(c, sv, m);
    }
    return c;
}
// ---- Remastered main ----
// RSX_KEEP_UNIT_1: texture 1 here is the G-buffer (view normal, gloss in w); the backend keeps
// it for the scene fog pass's reflections (scene_fog.hlsl), which have no G-buffer of their own.
// The original takes four 3x3 PCF taps at the offsets the game passes in c9..c12. This takes
// twelve bilinear PCF taps on a Poisson disk as wide as the game's own taps, turned per pixel
// (interleaved gradient noise) so the steps become fine grain: softer, rounder sun shadow
// edges for twelve gathers a pixel instead of sixteen. The depth decode, the cascade
// transform, the baked shadow term and the distance fade keep the game's inputs.

// @if VOL_FOG BLAST_SHADOW
// Volumetric fog (scene_fog.hlsl, vol_fog) and the blast clouds (blast_fx.hlsl) march this pass's shadow map. RSX_KEEP_UNIT_5:
// the backend keeps texture 5 (the sun's shadow map, from this pass's last draw of the frame:
// the game draws it once per cascade) as rsx_kept_tex2. The pass hands the same draw's cascade
// transform to the fog pass in the fx buffer (fx_inputs.hlsl), 3552 to 3631: the frame count
// it was drawn in, 12 spare bytes, then c5, c6, c7 (shadow z, y, x rows over view space with w
// 1) and c13 (the direction to the sun in view space). A pixel in 4096 writes (all the same
// values), so whichever pixels the draw covers, its constants land; the last draw's win.
[[vk::binding(79, 0)]] RWByteAddressBuffer rsx_fx_lights;
#define VOL_HANDOFF 3552u
void vol_handoff(float2 hp) {
    if (((uint(hp.x) | uint(hp.y)) & 63u) != 0u) return;
    rsx_fx_lights.Store(VOL_HANDOFF, rsx_fx_lights.Load(0));
    rsx_fx_lights.Store4(VOL_HANDOFF + 16u, asuint(fp_constants[5]));
    rsx_fx_lights.Store4(VOL_HANDOFF + 32u, asuint(fp_constants[6]));
    rsx_fx_lights.Store4(VOL_HANDOFF + 48u, asuint(fp_constants[7]));
    rsx_fx_lights.Store4(VOL_HANDOFF + 64u, asuint(float4(normalize(fp_constants[13].xyz), fp_constants[2].z)));
}
// @endif

static const float2 POISSON[12] = {
    float2(-0.326, -0.406), float2(-0.840, -0.074), float2(-0.696,  0.457),
    float2(-0.203,  0.621), float2( 0.962, -0.195), float2( 0.473, -0.480),
    float2( 0.519,  0.767), float2( 0.185, -0.893), float2( 0.507,  0.064),
    float2( 0.896,  0.412), float2(-0.322, -0.933), float2(-0.792, -0.598)
};

// Fraction of the 2x2 texels around `uv` that pass the game's compare (stored >= ref),
// weighted bilinearly.
float sun_tap(float2 uv, float ref, float2 size) {
    float2 p = uv * size - 0.5;
    float2 f = frac(p);
    float4 d = rsx_tex[5].GatherRed(rsx_samp[5], (floor(p) + 1.0) / size);
    float4 lit = float4(d >= ref);
    // Gather order: (0,1) (1,1) (1,0) (0,0).
    return lerp(lerp(lit.w, lit.z, f.x), lerp(lit.x, lit.y, f.x), f.y);
}

// The sun's shadow-map term at shadow coordinates `sc`, with per-pixel rotation `a`.
float sun_map(float3 sc, float a) {
    float shadow = 0.0;
#if SOFT_SHADOWS
    // Soft edges around each of the game's own four taps (whatever their offsets encode,
    // the shadow keeps the game's shape): three rotated jitters a tap, within 1.5 texels.
    float2 size; rsx_tex[5].GetDimensions(size.x, size.y);
    float radius = 1.5 / size.x;
    float2x2 rot = float2x2(cos(a), -sin(a), sin(a), cos(a));
    // One jitter a tap first; only where they disagree (a penumbra) the other eight.
    float first = 0.0, mixed = 0.0;
    [unroll] for (int t = 0; t < 4; t++) {
        float3 c = sc + fp_constants[9 + t].xyz;
        float s = sun_tap(c.xy + mul(rot, POISSON[t * 3]) * radius, saturate(c.z), size);
        first += s;
        mixed += s * (1.0 - s);
    }
    if (mixed == 0.0 && (first == 0.0 || first == 4.0)) {
        shadow = first * 0.25;
    } else {
        shadow = first;
        [unroll] for (int t2 = 0; t2 < 4; t2++) {
            float3 c = sc + fp_constants[9 + t2].xyz;
            float ref = saturate(c.z);
            [unroll] for (int j = 1; j < 3; j++)
                shadow += sun_tap(c.xy + mul(rot, POISSON[t2 * 3 + j]) * radius, ref, size);
        }
        shadow /= 12.0;
    }
#else
    // The game's four taps.
    shadow = 0.25 * (rsx_shadow_5(sc + fp_constants[9].xyz, 6).x + rsx_shadow_5(sc + fp_constants[10].xyz, 6).x
                   + rsx_shadow_5(sc + fp_constants[11].xyz, 6).x + rsx_shadow_5(sc + fp_constants[12].xyz, 6).x);
#endif
    return shadow;
}

// View-space depth (the game's z) at texture coordinate `uv` of the packed depth buffer.
float depth_z(float2 uv) {
    float3 packed = floor(rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uv * fp_texp[0].xy, 0.0), 0u).xyz
                          * fp_constants[1].x + fp_constants[1].y);
    return fp_constants[0].x / (dot(packed, fp_constants[3].xyz) * fp_constants[4].x + fp_constants[4].y);
}

// Screen-space contact shadow: marches from `p` towards the light along `dir` (view space)
// for `len` units in `steps` steps, and returns 0 where the depth buffer holds something
// between (closer than the ray by more than `bias`, less than `thick`), 1 where clear. The
// view ray `tc.xy` is `p.xy * w` with `w = znum / p.z`, and texture coordinates follow it
// linearly (`uv = a * tc.xy + b`, from the pass's own derivatives).
// Screen-space ambient occlusion around view position `p` with normal `n`: `count` samples on
// a rotated disc of `radius` view units, each read back from the depth buffer; a sample that
// rises above the surface's tangent plane occludes, fading with distance. 1 open, 0 closed.
// The pixel's lane in its 2x2 quad (0 to 3) and the sum or maximum over the quad, through the
// fine derivatives: the quad shares the 8 samples, 2 a pixel (a 2x2 blur of the result).
// Every lane must reach them.
float sq_lane(float2 pos) { return fmod(floor(pos.x), 2.0) + 2.0 * fmod(floor(pos.y), 2.0); }
float sq_sum(float v, float2 pos) {
    float sx = fmod(floor(pos.x), 2.0) < 0.5 ? 1.0 : -1.0, sy = fmod(floor(pos.y), 2.0) < 0.5 ? 1.0 : -1.0;
    v += v + sx * ddx_fine(v);           // with the lane across in x
    return v + (v + sy * ddy_fine(v));   // with the pair across in y
}
float sq_max(float v, float2 pos) {
    float sx = fmod(floor(pos.x), 2.0) < 0.5 ? 1.0 : -1.0, sy = fmod(floor(pos.y), 2.0) < 0.5 ? 1.0 : -1.0;
    v = max(v, v + sx * ddx_fine(v));
    return max(v, v + sy * ddy_fine(v));
}

float ambient_occlusion(float3 p, float3 n, float radius, float rot_a, float2 a, float2 b, float lane) {
    float znum = fp_constants[0].x;
    float occ = 0.0;
    float2x2 r = float2x2(cos(rot_a), -sin(rot_a), sin(rot_a), cos(rot_a));
    [unroll] for (int j = 0; j < 2; j++) {
        int i = (int)lane * 2 + j;
        float2 d = mul(r, POISSON[i]) * radius * (0.35 + 0.65 * (i + 1) / 8.0);
        float3 q = p + float3(d, 0.0);
        float2 uv = a * (q.xy * (znum / q.z)) + b;
        if (any(uv < 0.0) || any(uv > 1.0)) continue;
        float z = depth_z(uv);
        float3 s = float3((uv - b) / a * (z / znum), z);
        float3 v = s - p;
        float len2 = dot(v, v);
        float h = dot(n, v) * rsqrt(max(len2, 1e-6));
        occ += saturate(h - 0.1) * saturate(1.0 - len2 / (4.0 * radius * radius));
    }
    return occ;   // this lane's two samples; sq_sum over the quad, then 1 - sum / 8
}

float contact(float3 p, float3 dir, float len, int steps, float jitter, float2 a, float2 b,
              float bias, float thick, int lane_) {
    float znum = fp_constants[0].x;
    float occ = 0.0;
    // This lane's share of the steps (every fourth, from its lane): sq_max over the quad.
    [loop] for (int i = lane_; i < steps; i += 4) {
        float3 q = p + dir * (len * (i + jitter) / steps);
        float2 uv = a * (q.xy * (znum / q.z)) + b;
        if (any(uv < 0.0) || any(uv > 1.0)) break;
        float gap = abs(q.z) - abs(depth_z(uv));
        if (gap > bias && gap < thick) { occ = 1.0; break; }
    }
    return occ;   // 1 where this lane's steps hit; sq_max over the quad, then 1 - that
}

#if RT_SHADOWS
// Ray-traced shadows (Perihelion's rsx/rt, through the Vulkan backend and Metal). Each frame
// the backend captures the scene pass's triangles in ray space, (x * w, y * w, w) for the depth
// target pixel (x, y) and the clip w. Ray space is a linear image of view space, so the segment
// between two view-space points is the segment between their images. Each light draw runs
// twice: first with ph_rt.mode 1, which writes nothing to the targets and files one ray per
// call below (marking the pixel lit), then, once the backend has traced the rays (clearing the
// mark where something is in the way), with mode 2, which reads the mark. Mode 3 (the backend's
// PH_RT_LATE) draws once: it files its rays into the frame's half of the buffer (ph_rt.base, in
// words; ph_rt.pad words a half, three a pixel) for one trace after the frame, and reads the
// frame before's results for its bit from the other half. Mode 0: no ray tracing for this draw,
// so the game's raster shadows stand.
struct PhRtPush { float4 vp; int base; uint on; float scale; uint pad; uint mode; uint bit; uint width; uint cap; uint height; };
[[vk::push_constant]] ConstantBuffer<PhRtPush> ph_rt;
[[vk::binding(1, 1)]] RWByteAddressBuffer ph_rt_req;
[[vk::binding(2, 1)]] RWByteAddressBuffer ph_rt_vis;

bool rt_on() { return ph_rt.mode != 0u; }

// View space to ray space: `a` and `b` map the view ray (tc.xy = p.xy * znum / p.z) to depth
// texture coordinates, `px` those to pixels, and `s` makes a visible point's clip w positive
// (w = s * p.z). Linear in `p`.
float3 rt_space(float3 p, float znum, float2 a, float2 b, float2 px, float s) {
    return s * float3((a * znum * p.xy + b * p.z) * px, p.z);
}

// The word pair of pixel `p` in the visibility buffer: the result bits, then the view depth the
// pixel filed its ray from (low 8 bits: the draw's tag, ph_rt.base).
uint rt_word(uint2 p) { return (p.y * ph_rt.width + p.x) * 2u; }

// Mode 3's result at pixel `p` from the frame before: the four filing pixels around it that
// filed for this draw's bit, weighted as in mode 2.
float rt_late(uint2 p, float oz) {
    uint prev = ph_rt.pad - uint(ph_rt.base);
    uint n = max(ph_rt.on, 1u);
    uint2 a0 = p - p % n;
    float2 f = float2(p - a0) / float(n);
    float sum = 0.0, wsum = 0.0;
    [unroll] for (uint k = 0u; k < 4u; k++) {
        uint2 q = a0 + n * uint2(k & 1u, k >> 1);
        uint pi = q.y * ph_rt.width + q.x;
        if (q.x >= ph_rt.width || pi * 3u >= ph_rt.pad) continue;
        uint3 v = ph_rt_vis.Load3((prev + pi * 3u) * 4u);
        if (((v.y >> ph_rt.bit) & 1u) == 0u) continue;
        float z = asfloat(v.z);
        float wb = ((k & 1u) != 0u ? f.x : 1.0 - f.x) * ((k >> 1) != 0u ? f.y : 1.0 - f.y);
        float wz = abs(z - oz) <= 0.02 * abs(oz) + 0.05 ? 1.0 : 0.001;
        sum += wb * wz * float((v.x >> ph_rt.bit) & 1u);
        wsum += wb * wz;
    }
    return wsum > 0.0 ? sum / wsum : 1.0;
}

// 1 when nothing captured lies between view-space points `o` and `e`, for the pixel at `frag`
// (SV_Position), else 0. With ph_rt.on = n > 1 only every nth pixel in each direction files a
// ray (n = 2: half resolution), and the others blend the four around them whose depth is near
// theirs.
float rt_visible(float3 o, float3 e, float znum, float2 a, float2 b, float s, float2 frag) {
    uint2 p = uint2(frag);
    uint tag = uint(ph_rt.base) & 0xFFu;
    bool late = ph_rt.mode == 3u;
    if (ph_rt.mode == 1u || (late && !(ph_rt.on > 1u && any(p % ph_rt.on != 0u)))) {
        if (ph_rt.on > 1u && any(p % ph_rt.on != 0u)) return 1.0;
        float2 sz; rsx_tex[0].GetDimensions(sz.x, sz.y);
        float2 px = fp_texp[0].xy * sz;
        float3 ro = rt_space(o, znum, a, b, px, s);
        float3 re = rt_space(e, znum, a, b, px, s);
        uint w = late ? uint(ph_rt.base) + (p.y * ph_rt.width + p.x) * 3u : rt_word(p);
        // The ray's slot first: a pixel past the cap files nothing and leaves its words
        // unmarked (no answer, which the neighbours' blend covers), where marking it before the
        // slot was known left it lit with no ray behind the mark.
        uint i;
        ph_rt_req.InterlockedAdd(0, 1u, i);
        if (i < ph_rt.cap) {
            ph_rt_vis.InterlockedOr(w * 4u, 1u << ph_rt.bit);
            if (late) {
                ph_rt_vis.InterlockedOr(w * 4u + 4u, 1u << ph_rt.bit);
                ph_rt_vis.Store(w * 4u + 8u, asuint(o.z));
            } else {
                ph_rt_vis.Store(w * 4u + 4u, (asuint(o.z) & ~0xFFu) | tag);
            }
            uint at = 16u + i * 32u;
            ph_rt_req.Store4(at, uint4(asuint(ro), w));
            ph_rt_req.Store4(at + 16u, uint4(asuint(re), ph_rt.bit));
        }
        if (!late) return 1.0;
    }
    if (late) return rt_late(p, o.z);
    if (ph_rt.mode != 2u) return 1.0;
    if (ph_rt.on <= 1u) return float((ph_rt_vis.Load(rt_word(p) * 4u) >> ph_rt.bit) & 1u);
    uint2 a0 = p - p % ph_rt.on;
    float2 f = float2(p - a0) / float(ph_rt.on);
    float sum = 0.0, wsum = 0.0;
    // Bounded by the visibility buffer's own size, in words (ph_rt.pad in this mode): ph_rt.cap
    // counts rays, not pixels, and bounding pixels by it left the lower screen with no shadows.
    // Not GetDimensions: on a storage buffer it reads wrong through MoltenVK.
    [unroll] for (uint k = 0u; k < 4u; k++) {
        uint2 q = a0 + ph_rt.on * uint2(k & 1u, k >> 1);
        if (q.x >= ph_rt.width || rt_word(q) + 2u > ph_rt.pad) continue;
        uint2 v = ph_rt_vis.Load2(rt_word(q) * 4u);
        if ((v.y & 0xFFu) != tag) continue; // filed nothing in this draw
        float z = asfloat(v.y & ~0xFFu);
        float wb = ((k & 1u) != 0u ? f.x : 1.0 - f.x) * ((k >> 1) != 0u ? f.y : 1.0 - f.y);
        float wz = abs(z - o.z) <= 0.02 * abs(o.z) + 0.05 ? 1.0 : 0.001;
        sum += wb * wz * float((v.x >> ph_rt.bit) & 1u);
        wsum += wb * wz;
    }
    return wsum > 0.0 ? sum / wsum : 1.0;
}

// How far a ray starts off its surface: the depth buffer's step grows with distance.
float rt_bias(float3 p) {
    return 0.02 + 0.004 * abs(p.z);
}

// Ray-traced GI (the backend's PH_RT_GI=1, Perihelion rsx/rt/gi.rs) exchanges through this
// buffer: a header (q quarter-resolution pixels and their grid at byte 0, the sun's direction
// in ray space at 16, which this pass stores for GI's bounces), then from byte 32 the view
// depth w at every fourth pixel each way, stored as 1 / w (0: none), then the frame before's
// filtered GI, four halves a pixel, which the scene fog pass composites (this pass only
// covers the shadow casters' rectangles). With GI off the binding is a zeroed 16-byte buffer;
// the exchange carries "GIEX" at byte 8 (GetDimensions on it reads wrong through MoltenVK, so
// its size can't tell them apart).
[[vk::binding(3, 1)]] RWByteAddressBuffer ph_rt_gi;
uint rt_gi_pixels() {
    if (ph_rt_gi.Load(8) != 0x58454947u) return 0u;
    return ph_rt_gi.Load(0);
}
// A grid pixel's index in the exchange, by the grid the header gives (the largest tracing
// target's, the scene; scene_fog reads it the same way). Only that target stores: a smaller
// offscreen one would write its depths over the scene's grid cells.
// The GI rays' visibility is there for scene_fog to darken the ambient by (Perihelion's
// visibility section, header bit 1): ray-traced occlusion in place of the screen-space one.
bool rt_vis_live() {
    return ph_rt.mode != 0u && rt_gi_pixels() != 0u && (ph_rt_gi.Load(28) & 2u) != 0u;
}
void rt_gi_store(float2 frag, float z, float3 sun_ray) {
    uint2 p = uint2(frag);
    if (ph_rt.mode == 0u || ph_rt.mode == 2u || any((p & 3u) != 0u)) return;
    uint q = rt_gi_pixels(), wh = ph_rt_gi.Load(4);
    uint2 g = p >> 2, qs = uint2(wh & 0xffffu, wh >> 16);
    if ((ph_rt.width >> 2) != qs.x || (ph_rt.height >> 2) != qs.y || any(g >= qs)) return;
    uint i = g.y * qs.x + g.x;
    if (i >= q) return;
    float w = abs(z);
    ph_rt_gi.Store(32u + i * 4u, asuint(isfinite(w) && w > 0.0 && w < 1e4 ? 1.0 / w : 0.0));
    if (all(isfinite(sun_ray))) ph_rt_gi.Store3(16u, asuint(sun_ray));
}
#endif


float4 main(PSInput input) : SV_TARGET {
    // Linear depth from the packed depth texture.
    float3 packed = floor(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], input.tc0.zw * fp_texp[0].xy), 0u).xyz
                          * fp_constants[1].x + fp_constants[1].y);
    float w = dot(packed, fp_constants[3].xyz) * fp_constants[4].x + fp_constants[4].y;
    float4 view = float4(input.tc0.xy / w, fp_constants[0].x / w, fp_constants[2].z);
    float3 sc = float3(dot(view, fp_constants[7]), dot(view, fp_constants[6]), dot(view, fp_constants[5]));
    // Past the game's distance fade the result is 1 whatever the shadow (x + fade * (1 - x)),
    // so far pixels (much of an open vista) skip the taps, contact shadows and occlusion.
    // Derivatives first, while every lane of the quad still runs.
    float2 ta = float2(ddx(input.tc0.z) / ddx(input.tc0.x), ddy(input.tc0.w) / ddy(input.tc0.y));
    float2 tb = input.tc0.zw - ta * input.tc0.xy;
    float tpx = abs(ddx(input.tc0.z));                // texture coordinates per pixel
    float3 dvx = ddx(view.xyz), dvy = ddy(view.xyz);
    // The game's baked term (texture 1), sampled here for the same reason.
    float4 g = rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], input.tc0.zw * fp_constants[8].zw * fp_texp[1].xy), 1u);
    float fade = saturate(view.z * fp_constants[15].x + fp_constants[15].y);
#if VOL_FOG || BLAST_SHADOW
    vol_handoff(input.position.xy);
#endif
#if RT_SHADOWS
    // GI's depth and sun direction, faded or not (GI lights far pixels too): only grid pixels
    // (every fourth each way) store, so only they work out the sun's ray-space direction; every
    // pixel doing it was about 0.3 ms of the sun pass at 2x (grcap2).
    if (all((uint2(input.position.xy) & 3u) == 0u)) {
        float2 sz; rsx_tex[0].GetDimensions(sz.x, sz.y);
        float3 sun_ray = rt_space(normalize(fp_constants[13].xyz), fp_constants[0].x, ta, tb, fp_texp[0].xy * sz,
                                  view.z < 0.0 ? -1.0 : 1.0);
        rt_gi_store(input.position.xy, view.z, all(isfinite(ta)) ? sun_ray : asfloat(0x7fc00000u).xxx);
    }
#endif
    // Whole quads only: contact shadows and occlusion share their samples across the quad's
    // four lanes through derivatives, which a lane that returned would leave undefined.
    if (-sq_max(-fade, input.position.xy) >= 1.0) {
#if RT_SHADOWS
        if (ph_rt.mode == 1u) discard; // the request pass writes nothing
#endif
        return (float4)1.0;
    }

    // A per-pixel rotation for the soft shadow, contact and occlusion samples.
    float a = 6.2831853 * frac(52.9829189 * frac(dot(input.position.xy, float2(0.06711056, 0.00583715))));
#if !RT_SHADOWS
    float shadow = sun_map(sc, a);
#endif

    float baked = saturate(dot(g.xyz, fp_constants[13].xyz)) * 2.0;
#if RT_SHADOWS
    float shadow = 1.0;
    // Ray-traced in place of the shadow map: towards the sun (c13, view space) against the
    // frame's scene triangles, out to 250 units. Not where the game's distance fade has
    // already lifted the shadow away, nor where the combine below ignores the shadow (a surface
    // turned from the sun, or one its baked term already lights fully).
    bool rt_need = g.w > 0.0 ? baked > 0.0 : fp_constants[14].x - baked < 1.0;
    bool traced = rt_on() && rt_need && all(isfinite(ta)) && fade < 1.0;
#if RT_KEEP_MAP
    // PH_RT_WORLD_STATIC=1 traces only kept (rigid) scenery, so characters and other moving
    // casters are in no ray's scene: the shadow map keeps their shadows (PH_RT_KEEP_MAP=0: off),
    // as min(traced, map). Where the map is fully dark that is 0 whatever the ray finds, so the
    // map goes first and those pixels file no ray.
    float kept = traced ? sun_map(sc, a) : 1.0;
    bool dark = kept <= 0.0;
    traced = traced && !dark;
#endif
#if RT_NORMAL_BIAS
    // PH_RT_NORMAL_BIAS: the ray also starts off the surface along its normal (from the quad's
    // depth, so taken here, outside the branch). A start moved only towards the sun stays inside
    // the ground where the sun is low and the depth buffer's step is large, and those rays hit
    // the ground they start in.
    float3 nv = cross(ddx(view.xyz), ddy(view.xyz));
#endif
    if (traced) {
        float3 l = normalize(fp_constants[13].xyz);
        float3 o = view.xyz + l * rt_bias(view.xyz);
#if RT_NORMAL_BIAS
        if (all(isfinite(nv)) && dot(nv, nv) > 0.0) {
            nv = normalize(nv);
            if (dot(nv, view.xyz) > 0.0) nv = -nv; // towards the camera
            o += nv * (RT_NORMAL_BIAS_K * rt_bias(view.xyz));
        }
#endif
        shadow = rt_visible(o, o + l * 250.0, fp_constants[0].x, ta, tb, view.z < 0.0 ? -1.0 : 1.0, input.position.xy);
    }
    if (ph_rt.mode == 1u) discard; // the request pass only files rays
    // The shadow map only where no ray answers.
#if RT_KEEP_MAP
    if (traced) shadow = min(shadow, kept);
    else shadow = dark ? 0.0 : sun_map(sc, a);
#else
    if (!traced) shadow = sun_map(sc, a);
#endif
#endif
#if CONTACT_SHADOWS
    // Contact shadows towards the sun (c13: the sun's direction in view space), for the small
    // contacts the shadow map is too coarse to hold. Only where the sun still reaches.
    {
        float lane = sq_lane(input.position.xy);
        float hit = (shadow > 0.0 && all(isfinite(ta)))
            ? contact(view.xyz, normalize(fp_constants[13].xyz), 0.6, 12, frac(a * 0.1591549 + 0.5),
                      ta, tb, 0.02, 0.4, (int)lane)
            : 0.0;
        hit = sq_max(hit, input.position.xy);
        shadow *= 1.0 - hit;
    }
#endif

    // The game's combine with its baked term and its distance fade.
    float x = g.w > 0.0 ? min(baked, shadow) : max(fp_constants[14].x - baked, shadow);
#if AMBIENT_OCCLUSION
    // Creases, corners and contacts darken (folded into the sun term, the one value the
    // materials read from this pass); the normal comes from the view position's derivatives.
    // Skipped where its disc (0.5 view units) covers under two pixels on screen (texture
    // coordinates per view unit at this depth, over texture coordinates per pixel), for the
    // whole quad at once since its lanes share the samples.
    float disc = abs(ta.x) * (0.5 * fp_constants[0].x / max(abs(view.z), 1e-4)) / max(tpx, 1e-9);
#if RT_AO && RT_SHADOWS
    // With the traced visibility there, it is the occlusion (scene_fog darkens the ambient by
    // it): no screen-space samples. Uniform (the push constants and the exchange's header).
    bool ssao = !rt_vis_live();
#else
    const bool ssao = true;
#endif
    if (ssao && sq_max(isfinite(disc) ? disc : 0.0, input.position.xy) >= 2.0) {
        float3 n = normalize(cross(dvy, dvx));
        n *= -sign(dot(n, view.xyz)); // facing the camera
        bool ok = all(isfinite(ta)) && all(isfinite(n));
        float occ = ok ? ambient_occlusion(view.xyz, n, 0.5, a, ta, tb, sq_lane(input.position.xy)) : 0.0;
        occ = sq_sum(occ, input.position.xy);
        if (ok) x *= lerp(1.0, saturate(1.0 - occ / 8.0), 0.7);
    }
#endif
    float lift = fade * (1.0 - x);
    // The game writes the result to all four channels (its last op is h0.xyzw = h0.xxxx + h1.xxxx).
    float4 o = (float4)(x + lift);
    return (o == o) ? o : (float4)0;
}
