// Remastered point light (replaces fragment program 174ecce8fe49d0dc, the light pre-pass's
// unshadowed point light). Same inputs, bindings and outputs; main() is written for the remaster.
// The struct and helpers above main() are Perihelion's decompiler runtime.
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
    float4 fp_constants[18];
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
struct PSOutput {
    float4 t0 : SV_TARGET0;
    float4 t1 : SV_TARGET1;
    float4 t2 : SV_TARGET2;
};
// ---- Remastered main ----
// The game lights two depth samples per fragment (tc0 and tc1) with a linear falloff, which
// draws hard-edged pools. This keeps its inputs, its two Phong lobes and its output scale and
// gives the falloff a smooth curve over the same radius: no visible edge, the same total light.

// Depth sample `tc` to a view-space position: packed depth (texture 0), decode `k`, `dot3`,
// the linear-depth scale `lin`, and the position's z numerator.
float3 view_pos(float4 tc, float4 k, float4 dot3, float4 lin, float znum) {
    float3 packed = floor(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], tc.zw * fp_texp[0].xy), 0u).xyz * k.x + k.y);
    float w = dot(packed, dot3.xyz) * lin.x + lin.y;
    return float3(tc.xy, znum) / w;
}

float4 gbuf(float2 uv) {
    return rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], uv * fp_texp[1].xy), 1u);
}

// Smooth falloff from the game's linear one: same zero point, no crease.
float smooth_falloff(float lin) {
    float a = saturate(lin);
    return a * a * (3.0 - 2.0 * a);
}

// View-space depth of sample B's depth decode (c5.zw, c6, c7, c8.x) at texture coordinate `uv`.
float depth_z(float2 uv) {
    float3 packed = floor(rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uv * fp_texp[0].xy, 0.0), 0u).xyz
                          * fp_constants[5].z + fp_constants[5].w);
    return fp_constants[8].x / (dot(packed, fp_constants[6].xyz) * fp_constants[7].x + fp_constants[7].y);
}

// Screen-space shadow towards the light: 1 clear, 0 where the depth buffer holds something
// between `p` and the light (closer than the ray by more than `bias`, less than `thick`).
// The pixel's lane in its 2x2 quad (0 to 3), and the maximum over the quad through the fine
// derivatives: the quad shares the march's steps, every fourth a pixel. Every lane must reach
// sq_max.
float sq_lane(float2 pos) { return fmod(floor(pos.x), 2.0) + 2.0 * fmod(floor(pos.y), 2.0); }
float sq_max(float v, float2 pos) {
    float sx = fmod(floor(pos.x), 2.0) < 0.5 ? 1.0 : -1.0, sy = fmod(floor(pos.y), 2.0) < 0.5 ? 1.0 : -1.0;
    v = max(v, v + sx * ddx_fine(v));
    return max(v, v + sy * ddy_fine(v));
}

// Returns 1 where this lane's steps (every fourth, from its lane) hit, else 0: sq_max it.
float contact(float3 p, float3 dir, float len, int steps, float jitter, float2 a, float2 b,
              float bias, float thick, int lane) {
    float znum = fp_constants[8].x;
    [loop] for (int i = lane; i < steps; i += 4) {
        float3 q = p + dir * (len * (i + jitter) / steps);
        float2 uv = a * (q.xy * (znum / q.z)) + b;
        if (any(uv < 0.0) || any(uv > 1.0)) break;
        float gap = abs(q.z) - abs(depth_z(uv));
        if (gap > bias && gap < thick) return 1.0;
    }
    return 0.0;
}

// @if RT_POINT
#if RT_SHADOWS && RT_POINT
// Ray-traced shadows (Perihelion's rsx/rt, through the Vulkan backend and Metal), with their
// own switch (rt_point_shadows, RT_POINT, which needs RT_SHADOWS): without it this program
// names no set 1 and takes no visibility bit, and the contact shadows below are the fallback.
// Each frame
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
#endif
// @endif

PSOutput main(PSInput input) {
    // Sample A (tc1) and sample B (tc0): positions, normals, gloss.
    float3 pa = view_pos(input.tc1, fp_constants[0], fp_constants[2], fp_constants[4], fp_constants[3].x);
    float3 pb = view_pos(input.tc0, fp_constants[5].zwzw, fp_constants[6], fp_constants[7], fp_constants[8].x);
    float4 ga = gbuf(input.tc1.zw * fp_constants[1].zw);
    float4 gb = gbuf(input.tc0.zw * fp_constants[11].zw);
    float3 na = normalize(ga.xyz), nb = normalize(gb.xyz);
    float gloss_a = ga.w * fp_constants[10].x, gloss_b = gb.w * fp_constants[12].x;

    float3 tolight = fp_constants[9].xyz - pb;
    float dist = length(tolight);
    float3 l = tolight / dist;
    float3 va = normalize(pa), vb = normalize(pb);
    float3 ra = reflect(va, na), rb = reflect(vb, nb);

    float diffuse = saturate(dot(l, na)) + saturate(dot(l, nb));
    float rla = saturate(dot(l, ra)), rlb = saturate(dot(l, rb));
    float spec = exp2(log2(rla) * abs(gloss_a)) + exp2(log2(rlb) * abs(gloss_b));

    float lin = fp_constants[15].x - (dist - fp_constants[13].x) * fp_constants[14].y;
#if LIGHT_FALLOFF
    float3 colour = smooth_falloff(lin) * fp_constants[16].xyz;
#else
    float3 colour = saturate(lin) * fp_constants[16].xyz;
#endif

    // The game's point lights cast no shadows: march towards the light through the depth
    // buffer (up to 2 units, or the light, whichever is nearer) so they do near what they light.
    float2 ta = float2(ddx(input.tc0.z) / ddx(input.tc0.x), ddy(input.tc0.w) / ddy(input.tc0.y));
    float2 tb = input.tc0.zw - ta * input.tc0.xy;
// @if RT_POINT
#if RT_SHADOWS && RT_POINT
    // Ray-traced: the segment to the light (stopping 0.75 short, clear of its own fitting) against the
    // frame's scene triangles, on and off screen. Not where the light can't show: out of its
    // reach, or both samples turned from it (no diffuse, no highlight).
    if (rt_on() && any(colour > 0.0) && (diffuse > 0.0 || rla > 0.0 || rlb > 0.0) && all(isfinite(ta))) {
        float bias = rt_bias(pb);
        float3 o = pb + (nb + l) * bias;
        float3 e = fp_constants[9].xyz - l * min(0.75, 0.5 * dist);
        if (dot(e - o, l) > 0.0)
            colour *= rt_visible(o, e, fp_constants[8].x, ta, tb, pb.z < 0.0 ? -1.0 : 1.0, input.position.xy);
    }
    if (ph_rt.mode == 1u) discard; // the request pass only files rays
#endif
// @endif
#if CONTACT_SHADOWS
    {
        float jitter = frac(52.9829189 * frac(dot(input.position.xy, float2(0.06711056, 0.00583715))));
        // Lit anywhere in the quad: every lane marches its share (a lane past the light's range
        // still takes its steps for the others).
        bool run = sq_max(any(colour > 0.0) ? 1.0 : 0.0, input.position.xy) > 0.5;
        float hit = (run && all(isfinite(ta)))
            ? contact(pb, l, min(dist * 0.95, 2.0), 10, jitter, ta, tb, 0.03, 0.5, (int)sq_lane(input.position.xy))
            : 0.0;
        colour *= 1.0 - sq_max(hit, input.position.xy);
    }
#endif

    PSOutput o;
    float4 t0 = float4(colour * diffuse / 4.0, spec * dot(colour, fp_constants[17].xyz) / 4.0);
    // The other two targets get what the game writes to them.
    float4 t1 = float4(log2(rla), vb.yz, gloss_a);
    float4 t2 = float4(ra, 0.0);
    o.t0 = (t0 == t0) ? t0 : (float4)0;
    o.t1 = (t1 == t1) ? t1 : (float4)0;
    o.t2 = (t2 == t2) ? t2 : (float4)0;
    return o;
}
