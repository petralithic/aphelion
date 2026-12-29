// Remastered scene fog pass (replaces fragment program 3af450890a8022da: the full-screen pass
// after the lit materials that fogs the scene into the next target), with screen-space
// reflections. Same inputs, bindings and outputs. The struct and helpers above main() are
// Perihelion's decompiler runtime (rsx_fp_decompiler.c), so the replacement binds as the original.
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
    float4 fp_constants[16];
    float4 fp_alpha;
    float4 fp_texp[16];
// @if WETNESS PUDDLES SUN_SHAFTS FOG_SCATTER LENS_FLARE MOTION_BLUR DOF BLAST_VOL DEBRIS IMPACTS BLAST_LIGHT FIRE_LIGHT SHOCKWAVE PLACED_LIGHTS DEEP_AIR BLAST_HEAT WEAPON_FIRE
#if PLACED_LIGHTS
    float4 rsx_fx_params[34];   // 17..33 the placed lights (crates/engine/src/placed_lights.rs), 12 the weapon
#elif WEAPON_FIRE
    float4 rsx_fx_params[13];  // crates/engine/src/fx_params.rs: 4..6 view to world, 12 the weapon
#else
    float4 rsx_fx_params[8];   // crates/engine/src/fx_params.rs: 4..6 view to world
#endif
// @endif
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
// @if PLACED_LIGHTS
// The placed lights' whole light at a surface (world position `w`, normal `n`), with none of
// the baked share taken back: for ray-traced GI's composite, which has already replaced the
// baked ambient the lit materials' version (shaders.rs PLACED_HLSL) takes its share from. Times
// the surface's albedo there. Slots 17 to 32 the lights (position and radius, colour), count in
// 33's x (crates/engine/src/fx_params.rs).
float3 placed_direct(float3 w, float3 n) {
    uint cnt = min((uint)(rsx_fx_params[33].x + 0.5), 8u);
    float3 sum = (float3)0;
    [loop] for (uint i = 0u; i < cnt; i++) {
        float4 a = rsx_fx_params[17u + 2u * i], b = rsx_fx_params[18u + 2u * i];
        float3 l = a.xyz - w;
        float d2 = dot(l, l);
        float q = saturate(1.0 - d2 / (a.w * a.w));
        float att = q * q / (1.0 + 4.0 * d2 / (a.w * a.w));
        sum += b.rgb * (att * saturate(dot(n, l * rsqrt(max(d2, 1e-8)))));
    }
    return all(isfinite(sum)) ? sum : (float3)0;
}
// A view position and normal in the world (the normal turned to face the camera), through the
// view to world rows (slots 4 to 6); false before the sun pass has set them.
bool placed_world(float3 vp, float3 nn, out float3 pw, out float3 pn) {
    pw = float3(dot(rsx_fx_params[4].xyz, vp) + rsx_fx_params[4].w, dot(rsx_fx_params[5].xyz, vp) + rsx_fx_params[5].w, dot(rsx_fx_params[6].xyz, vp) + rsx_fx_params[6].w);
    pn = normalize(float3(dot(rsx_fx_params[4].xyz, nn), dot(rsx_fx_params[5].xyz, nn), dot(rsx_fx_params[6].xyz, nn)));
    float3 cam = float3(rsx_fx_params[4].w, rsx_fx_params[5].w, rsx_fx_params[6].w);
    if (dot(pn, cam - pw) < 0.0) pn = -pn;
    return dot(rsx_fx_params[4].xyz, rsx_fx_params[4].xyz) > 0.5;
}
// @endif

// @if VOL_FOG BLAST_SHADOW
// The sun pass's shadow map, for volumetric fog (scene_fog.hlsl) and the blast clouds
// (blast_fx.hlsl): sun_shadow.hlsl keeps it as rsx_kept_tex2 and hands over its cascade transform
// at VOL_HANDOFF (vol_handoff).
Texture2D rsx_kept_tex2 : register(t59);
#define VOL_HANDOFF 3552u
// The sun pass drew this frame (a uniform test).
bool vol_ready() { return rsx_fx_lights.Load(VOL_HANDOFF) == rsx_fx_lights.Load(0); }
// The shadow coordinates of game view position v (w the sun pass's c2.z).
float3 vol_sc(float3 v, float vw) {
    float4 v4 = float4(v, vw);
    return float3(dot(v4, asfloat(rsx_fx_lights.Load4(VOL_HANDOFF + 48u))),
                  dot(v4, asfloat(rsx_fx_lights.Load4(VOL_HANDOFF + 32u))),
                  dot(v4, asfloat(rsx_fx_lights.Load4(VOL_HANDOFF + 16u))));
}
// 1 where the sun reaches shadow coordinates sc (or they are off the map), else 0.
float vol_lit(float3 sc, float2 sz) {
    if (any(sc.xy <= 0.0) || any(sc.xy >= 1.0)) return 1.0;
    return rsx_kept_tex2.Load(int3(sc.xy * sz, 0)).r >= saturate(sc.z) ? 1.0 : 0.0;
}
// @endif
