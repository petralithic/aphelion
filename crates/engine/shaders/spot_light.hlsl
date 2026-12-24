// Remastered shadowed spot light (replaces fragment program 8b0c1990575995bb, the light pre-pass's
// spot light with a shadow map). Same inputs, bindings and outputs; main() is written for the
// remaster. The struct and helpers above main() are Perihelion's decompiler runtime.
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
    float4 fp_constants[31];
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
// The game's spot light: two depth samples per fragment (tc0, tc1), two Phong lobes, linear
// distance and cone falloff, and four 3x3 PCF taps of the spot's shadow map. This keeps the
// inputs and output scale, smooths both falloffs (no hard rim on the cone or the pool), and
// takes twelve rotated bilinear PCF taps as wide as the game's four (softer shadow edges).

static const float2 POISSON[12] = {
    float2(-0.326, -0.406), float2(-0.840, -0.074), float2(-0.696,  0.457),
    float2(-0.203,  0.621), float2( 0.962, -0.195), float2( 0.473, -0.480),
    float2( 0.519,  0.767), float2( 0.185, -0.893), float2( 0.507,  0.064),
    float2( 0.896,  0.412), float2(-0.322, -0.933), float2(-0.792, -0.598)
};

float3 view_pos(float4 tc, float2 k, float3 dot3, float2 lin, float znum) {
    float3 packed = floor(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], tc.zw * fp_texp[0].xy), 0u).xyz * k.x + k.y);
    float w = dot(packed, dot3) * lin.x + lin.y;
    return float3(tc.xy, znum) / w;
}

float4 gbuf(float2 uv) {
    return rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], uv * fp_texp[1].xy), 1u);
}

float smooth_falloff(float lin) {
    float a = saturate(lin);
    return a * a * (3.0 - 2.0 * a);
}

// Bilinear 2x2 PCF at `uv` (stored >= ref passes, as the game compares).
float spot_tap(float2 uv, float ref, float2 size) {
    float2 p = uv * size - 0.5;
    float2 f = frac(p);
    float4 lit = float4(rsx_tex[5].GatherRed(rsx_samp[5], (floor(p) + 1.0) / size) >= ref);
    return lerp(lerp(lit.w, lit.z, f.x), lerp(lit.x, lit.y, f.x), f.y);
}

// View-space depth of sample B's decode (c1.xy, c2, c4, c0.x) at texture coordinate `uv`.
float depth_z(float2 uv) {
    float3 packed = floor(rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uv * fp_texp[0].xy, 0.0), 0u).xyz
                          * fp_constants[1].x + fp_constants[1].y);
    return fp_constants[0].x / (dot(packed, fp_constants[2].xyz) * fp_constants[4].x + fp_constants[4].y);
}

// Screen-space shadow towards the light (1 clear, 0 blocked), for contacts the spot's shadow
// map is too coarse to hold.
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
    float znum = fp_constants[0].x;
    [loop] for (int i = lane; i < steps; i += 4) {
        float3 q = p + dir * (len * (i + jitter) / steps);
        float2 uv = a * (q.xy * (znum / q.z)) + b;
        if (any(uv < 0.0) || any(uv > 1.0)) break;
        float gap = abs(q.z) - abs(depth_z(uv));
        if (gap > bias && gap < thick) return 1.0;
    }
    return 0.0;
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
#endif

PSOutput main(PSInput input) {
    // Sample B (tc0) carries the shadow; its view position keeps the game's w (c3.z).
    float3 pb = view_pos(input.tc0, fp_constants[1].xy, fp_constants[2].xyz, fp_constants[4].xy, fp_constants[0].x);
    float4 pb4 = float4(pb, fp_constants[3].z);
    float3 pa = view_pos(input.tc1, fp_constants[16].xy, fp_constants[17].xyz, fp_constants[18].xy, fp_constants[19].z);

    // Projective shadow coordinates and the game's four tap offsets (before the divide).
    float sz = dot(pb4, fp_constants[5]);
    float sw = dot(pb4, fp_constants[6]);
    float2 sxy = float2(dot(pb4, fp_constants[8]), dot(pb4, fp_constants[7])) * fp_constants[9].x;
    float2 size; rsx_tex[5].GetDimensions(size.x, size.y);
    float ref = saturate(sz);
    float a = 6.2831853 * frac(52.9829189 * frac(dot(input.position.xy, float2(0.06711056, 0.00583715))));
    float2x2 rot = float2x2(cos(a), -sin(a), sin(a), cos(a));
#if SOFT_SHADOWS
    // Soft edges around each of the game's own four taps, so the shadow keeps the game's
    // shape: three rotated jitters a tap, within 1.5 texels.
    float4 offs[4] = { fp_constants[10], fp_constants[11], fp_constants[13], fp_constants[15] };
    float lit = 0.0;
    [unroll] for (int t = 0; t < 4; t++) {
        float2 c = (sxy + offs[t].xy) / sw;
        [unroll] for (int j = 0; j < 3; j++)
            lit += spot_tap(c + mul(rot, POISSON[t * 3 + j]) * (1.5 / size.x), ref, size);
    }
    float shadow_sum = lit / 3.0; // the game sums four taps; keep its 0..4 scale
#else
    // The game's four taps (offsets before the divide).
    float shadow_sum = rsx_shadow_5(float3((sxy + fp_constants[10].xy) / sw, sz), 6).x
                     + rsx_shadow_5(float3((sxy + fp_constants[11].xy) / sw, sz), 6).x
                     + rsx_shadow_5(float3((sxy + fp_constants[13].xy) / sw, sz), 6).x
                     + rsx_shadow_5(float3((sxy + fp_constants[15].xy) / sw, sz), 6).x;
#endif

    float4 gb = gbuf(input.tc0.zw * fp_constants[12].zw);
    float4 ga = gbuf(input.tc1.zw * fp_constants[20].zw);
    float3 nb = normalize(gb.xyz), na = normalize(ga.xyz);
    float gloss_b = gb.w * fp_constants[14].z, gloss_a = ga.w * fp_constants[23].x;

    float3 tolight = fp_constants[21].xyz - pb;
    float dist = length(tolight);
    float3 l = tolight / dist;
    float3 vb = normalize(pb), va = normalize(pa);
    float nbvb2 = 2.0 * dot(nb, vb);
    float3 rb = vb - nb * nbvb2, ra = reflect(va, na);

#if LIGHT_FALLOFF
    float cone = smooth_falloff((dot(l, fp_constants[24].xyz) - fp_constants[25].z) * fp_constants[27].w);
    float reach = smooth_falloff(fp_constants[28].x - (dist - fp_constants[26].x) * fp_constants[22].y);
#else
    float cone = saturate((dot(l, fp_constants[24].xyz) - fp_constants[25].z) * fp_constants[27].w);
    float reach = saturate(fp_constants[28].x - (dist - fp_constants[26].x) * fp_constants[22].y);
#endif
#if RT_SHADOWS
    // Ray-traced in place of the shadow map (on the game's 0..4 scale), where the light reaches.
    float2 rta = float2(ddx(input.tc0.z) / ddx(input.tc0.x), ddy(input.tc0.w) / ddy(input.tc0.y));
    float2 rtb = input.tc0.zw - rta * input.tc0.xy;
    if (rt_on() && reach * cone > 0.0 && all(isfinite(rta))) {
        float bias = rt_bias(pb);
        float3 o = pb + (nb + l) * bias;
        float3 e = fp_constants[21].xyz - l * min(0.75, 0.5 * dist);
        shadow_sum = dot(e - o, l) > 0.0
            ? 4.0 * rt_visible(o, e, fp_constants[0].x, rta, rtb, pb.z < 0.0 ? -1.0 : 1.0, input.position.xy)
            : 4.0;
    }
    if (ph_rt.mode == 1u) discard; // the request pass only files rays
#endif
    float lit_att = shadow_sum * reach * cone;
#if CONTACT_SHADOWS
    float2 ta = float2(ddx(input.tc0.z) / ddx(input.tc0.x), ddy(input.tc0.w) / ddy(input.tc0.y));
    float2 tb = input.tc0.zw - ta * input.tc0.xy;
    // Lit anywhere in the quad: every lane marches its share (a lane outside the cone still
    // takes its steps for the others).
    bool run = sq_max(lit_att > 0.0 ? 1.0 : 0.0, input.position.xy) > 0.5;
    float hit = (run && all(isfinite(ta)))
        ? contact(pb, l, min(dist * 0.95, 0.8), 8, frac(a * 0.1591549 + 0.5), ta, tb, 0.03, 0.4, (int)sq_lane(input.position.xy))
        : 0.0;
    lit_att *= 1.0 - sq_max(hit, input.position.xy);
#endif

    float diffuse = saturate(dot(l, nb)) + saturate(dot(l, na));
    float spec = exp2(log2(saturate(dot(l, rb))) * abs(gloss_b)) + exp2(log2(saturate(dot(l, ra))) * abs(gloss_a));
    float3 colour = lit_att * fp_constants[29].xyz / 4.0;

    PSOutput o;
    float4 t0 = float4(colour * diffuse / 4.0, spec * dot(colour, fp_constants[30].xyz) / 4.0);
    float4 t1 = float4(lit_att, rb.yz, fp_constants[22].y);
    float4 t2 = float4(pa, nbvb2);
    o.t0 = (t0 == t0) ? t0 : (float4)0;
    o.t1 = (t1 == t1) ? t1 : (float4)0;
    o.t2 = (t2 == t2) ? t2 : (float4)0;
    return o;
}
