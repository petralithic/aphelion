// Material maps for the light pre-pass's G-buffer programs (crates/engine/src/shaders.rs,
// MATERIALS_NORMAL and MATERIALS_ROUGH). Each replacement defines FP_N, its constant count.
// The texture pack's maps for the texture at unit 0 are bound at t20 (normal: X, Y in R, G)
// and t21 (roughness in R, metal in G) by the draw engine, a transparent black stand-in where
// that texture has none (alpha 0: no map). They are sampled with unit 0's sampler.
// The struct and helpers before the material functions are Perihelion's decompiler runtime.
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
float4 rsx_srgb_enc(float4 c) {
    float3 v = saturate(c.rgb);
    float3 e = lerp(_rsx_srgb_enc_hi(float4(v, 0.0)).rgb, v * 12.92, step(v, 0.0031308));
    return float4(e, c.a);
}
cbuffer PSConstants : register(b1) {
    float4 fp_constants[FP_N];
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
Texture2D rsx_mat_normal : register(t20);
Texture2D rsx_mat_rough : register(t21);

// What a G-buffer program reads of the maps at `uv`. Sampled before the program's alpha test
// (implicit derivatives are undefined after a discard).
struct Mat { float4 nrm, rough; float avg; float2 duv1, duv2, uv; };
// A texture without maps (the backend's transparent black stand-in: alpha 0 in the roughness
// map, which every material texture has beside its normal map) skips the other two reads: a
// branch the whole draw takes the same way.
Mat mat_read(float2 uv) {
    Mat m;
    m.uv = uv;
    m.duv1 = ddx(uv);
    m.duv2 = ddy(uv);
    m.rough = rsx_mat_rough.Sample(rsx_samp[0], uv);
    m.nrm = (float4)0;
    m.avg = 0.0;
    [branch] if (m.rough.a >= 0.5) {
        m.nrm = rsx_mat_normal.SampleGrad(rsx_samp[0], uv, m.duv1, m.duv2);
        m.avg = rsx_mat_rough.SampleLevel(rsx_samp[0], uv, 15.0).r;
    }
    return m;
}

// The surface normal `n` (view space, unit length) bent by the pack's normal map.
// The tangent frame comes from the screen derivatives of `uv` (a cotangent frame), with the
// screen's axes taken onto the surface for the position's derivatives: these programs get no
// position, and only the directions matter once the frame is normalised. The map's +Y is up
// in the image, against increasing v.
// With `slope` added to the map's slope (the character detail below).
float3 mat_normal_s(float3 n, Mat mat, float2 slope) {
    if (mat.nrm.a < 0.5) return n;
    float2 xy = mat.nrm.xy * 2.0 - 1.0 + slope;
    float3 t = float3(xy, sqrt(saturate(1.0 - dot(xy, xy))));
    float3 dp1 = float3(1.0, 0.0, 0.0), dp2 = float3(0.0, -1.0, 0.0);
    float2 duv1 = mat.duv1, duv2 = mat.duv2;
    float3 dp2perp = cross(dp2, n), dp1perp = cross(n, dp1);
    float3 T = dp2perp * duv1.x + dp1perp * duv2.x;
    float3 B = dp2perp * duv1.y + dp1perp * duv2.y;
    float s = max(dot(T, T), dot(B, B));
    if (!(s > 1e-20)) return n;
    s = rsqrt(s);
    return normalize(t.x * (T * s) - t.y * (B * s) + t.z * n);
}
float3 mat_normal(float3 n, Mat mat) { return mat_normal_s(n, mat, (float2)0); }

// Character detail (#589, CHARACTER_DETAIL): fine relief by the part a texture pack marks in a
// character texture's roughness map (blue): pores on skin (two thirds), a weave on cloth and a
// grain on leather (a third; leather is the glossier, roughness under 0.6). A slope added to the
// normal map's, at a few of the map's texels, faded out as a pixel covers more than a texel
// (no shimmer at a distance). An integer hash, so Metal and Vulkan draw the same pattern.
float2 mat_char_slope(Mat mat) {
    if (mat.rough.a < 0.5) return (float2)0;
    float skin = saturate(1.0 - abs(mat.rough.b - 0.667) * 6.0);
    float sheen = saturate(1.0 - abs(mat.rough.b - 0.333) * 6.0);
    if (skin + sheen < 0.01) return (float2)0;
    uint w, h;
    rsx_mat_rough.GetDimensions(w, h);
    float2 size = float2(w, h);
    float foot = max(length(mat.duv1 * size), length(mat.duv2 * size));
    float fade = saturate(2.0 - foot);
    if (!(fade > 0.0)) return (float2)0;
    float2 p = frac(mat.uv) * size;
    // Pores and grain: a dimple in each cell of three texels, at a hashed spot.
    float2 c = p / 3.0;
    uint2 ci = uint2(int2(floor(c)));
    uint k = ci.x * 1597334677u ^ ci.y * 3812015801u;
    k = (k ^ (k >> 16)) * 2246822519u;
    k ^= k >> 13;
    float2 jit = float2(k & 0xFFFFu, k >> 16) / 65535.0;
    float2 d = (c - floor(c)) - (0.25 + 0.5 * jit);
    float2 pore = d * exp(-dot(d, d) * 40.0) * 2.0;
    // Weave: threads over and under each other, two texels apart.
    float2 q = p * 1.5708;
    float2 weave = float2(cos(q.x) * (0.5 + 0.5 * sin(q.y)), cos(q.y) * (0.5 - 0.5 * sin(q.x))) * 0.25;
    float leather = saturate((0.6 - mat.rough.r) * 10.0);
    float2 s = skin * pore * 0.35 + sheen * lerp(weave, pore * 0.5, leather);
    return s * fade;
}
float3 mat_normal_char(float3 n, Mat mat) { return mat_normal_s(n, mat, mat_char_slope(mat)); }

// The game's gloss `g` scaled by the pack's roughness against the texture's average
// roughness (its smallest mip): the material keeps its gloss on average and gains its detail.
// The scale stays within half to one and a half times: a texture mostly see-through (strands,
// leaves on a card) averages its clear texels in, and an unbounded ratio turned its opaque
// texels mirror-glossy (bright sun-coloured highlights on Zolar's hanging moss).
float mat_gloss(float g, Mat mat) {
    if (mat.rough.a < 0.5) return g;
    float k = (1.0 - 0.85 * saturate(mat.rough.r)) / max(1.0 - 0.85 * saturate(mat.avg), 0.05);
    // Never glossier than 0.85 (a perceptual roughness floor of about 0.08) unless the game
    // made it so: a near-mirror texel gives a pin-point highlight that sparkles as single
    // pixels (dotted lines along Zolar's walls in the rain), and a NaN in the map gives none.
    // A bit test, not k == k: fast math may fold that to true.
    k = (asuint(k) & 0x7fffffffu) < 0x7f800000u ? clamp(k, 0.5, 1.5) : 1.0;
    return min(saturate(g * k), max(g, 0.85));
}
