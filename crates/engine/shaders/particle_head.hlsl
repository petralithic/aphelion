// The decompiler runtime (Perihelion's rsx_fp_decompiler.c) for the particle programs with one
// constant: the same inputs, bindings and constant block as the game's, so a replacement binds
// exactly as the original. Shared by particle_*.hlsl (shaders.rs puts it before each main).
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
    float4 fp_constants[1];
    float4 fp_alpha;
    float4 fp_texp[16];
// @if LIT_SMOKE BLAST_LIGHT FIRE_LIGHT SHOCKWAVE
    float4 rsx_fx_params[8];   // crates/engine/src/fx_params.rs: 0 the sun in view space, 1.w this draw's target size
// @endif
};
// @if LIT_SMOKE BLAST_LIGHT FIRE_LIGHT SHOCKWAVE
// The particle pixel at `pos` as a fraction of the screen: its guest pixel over its own
// target's guest size (rsx_fx_params[1].w, width * 4096 + height, fx_params.rs pack_target).
// The effects pass is smaller than the screen, so its pixels over the screen's size (rsx_fx_lights at 8, the
// fog pass's, at 8 in rsx_fx_lights) put every blast in the top-left corner. Until the engine has a size, that guess.
float2 fx_screen_uv(float2 pos) {
    float pk = rsx_fx_params[1].w;
    float2 t = float2(floor(pk / 4096.0), fmod(pk, 4096.0));
    if (t.x >= 1.0 && t.y >= 1.0) return saturate(pos * fp_alpha.yw / t);
    return saturate(pos / max(asfloat(rsx_fx_lights.Load2(8)), 1.0));
}
// @endif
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
// @if LIT_SMOKE

// Lit smoke: the game's smoke and dust sprites are flat colour; shade them as volumes. A puff's
// alpha rises towards its thick middle, so the alpha's slope on screen stands in for the
// surface's normal: the side towards the sun gets lighter and the far side darker, and thick
// cores darken a little (self-shadowing) while thin edges stay light. Hot, bright particles
// (fire, sparks, blast cores) keep their own light. Then the flash lights of the last frames
// (fx_inputs.hlsl) light smoke near a blast or fire from inside, with the light's own colour.
// `c` is linear colour, `a` its coverage, `gr` the texture alpha's slope on screen (taken before any discard), `pos` the pixel.
#ifndef SMOKE_BUMP
#define SMOKE_BUMP 24.0
#endif
float3 fx_smoke(float3 c, float a, float2 gr, float4 pos) {
    float peak = max(c.r, max(c.g, c.b));
    float warm = smoothstep(0.05, 0.35, c.r - c.b);
    float smoke = (1.0 - smoothstep(0.4, 0.8, peak) * warm) * saturate(a * 3.0);
    // The sun in view space (x right, y up; the screen's y runs down); light from above
    // until the sun pass has been seen (night levels).
    float4 s = rsx_fx_params[0];
    float2 ls = s.w > 0.0 ? float2(s.x, -s.y) : float2(0.0, -1.0);
    float across = saturate(length(ls) * 2.0);    // a sun straight ahead or behind lights both sides
    ls = ls / max(length(ls), 1e-4);
    float2 nrm = -gr * SMOKE_BUMP;
    float side = dot(nrm, ls) / (1.0 + length(nrm));
    float lit = saturate(0.5 + 0.5 * side * across);
    float shade = lerp(0.62, 1.22, lit) * lerp(1.08, 0.8, saturate(a * 1.5));
    float3 o = c * lerp(1.0, shade, smoke);
    // Fireball: a blast's hot core burns brighter and yellower towards white in its middle.
    float hot = smoothstep(0.5, 0.9, peak) * warm * saturate(a * 2.0);
    o = lerp(o, o * float3(1.9, 1.7, 1.35) + float3(0.08, 0.05, 0.02), hot);
    float2 sz = asfloat(rsx_fx_lights.Load2(8));
    if (sz.x < 1.0) return o;
    uint now = rsx_fx_lights.Load(4);
    float2 su = fx_screen_uv(pos.xy);
    float aspect = sz.x / sz.y;
    float3 add = 0.0;
    [loop] for (uint e = 0; e < 8u; e++) {
        uint base = 272u + e * 288u;
        float age = (float)(now - rsx_fx_lights.Load(base));
        if (age > 150.0) continue;
        float fade = 1.0 - age / 150.0;
        uint mask = rsx_fx_lights.Load(base + 60u);
        [loop] while (mask != 0u) {
            uint t = firstbitlow(mask);
            mask &= mask - 1u;
            uint4 s0 = rsx_fx_lights.Load4(base + 32u + t * 32u);
            if (s0.x == 0u) continue;
            uint2 s1 = rsx_fx_lights.Load2(base + 48u + t * 32u);
            float wt = (float)s0.x;
            float2 cl = (float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / float2(4.0, 2.0);
            float3 lc = float3(s0.w, s1.x, s1.y) / (wt * 64.0);
            float k = saturate(sqrt(wt / 3000.0));
            float2 d = (su - cl) * float2(aspect, 1.0);
            float r = 0.05 + 0.2 * k;
            add += lc * (k * fade * fade * exp(-dot(d, d) / (r * r)));
        }
    }
    add = (add == add) ? min(add * 0.6, 2.5) : (float3)0;
    return o * (1.0 + add * smoke);
}

// Denser smoke: a smoke puff's coverage rises where the game draws it, hot particles keep theirs.
float fx_smoke_alpha(float3 c, float a) {
    // Texels the game's alpha test drops stay dropped (else whole sprite quads show).
    if (a < max(fp_alpha.x, 0.02)) return a;
    float peak = max(c.r, max(c.g, c.b));
    float warm = smoothstep(0.05, 0.35, c.r - c.b);
    float smoke = 1.0 - smoothstep(0.4, 0.8, peak) * warm;
    return lerp(a, 1.0 - (1.0 - a) * (1.0 - a), smoke * 0.7);
}
// @endif
// @if BILLOW

// Billowing smoke and fire: the game's puffs are flat sprites that slide and fade. A moving
// noise in each sprite's own texture space gives them churn: smoke's thin edges break into
// wisps and its inside rolls (the noise's slope joins the texture's for lit smoke's shading),
// hot particles take their colour from a flame ramp (white core, yellow, orange, dark red tips),
// and a few embers glint in a flame's thin edges. The clock is the flash-light buffer's ms
// (fx_inputs.hlsl), so replays follow the recorded game. Sprites that share a texture frame
// get different noise by their size on screen (a sprite's texels per pixel hold for the
// sprite, and differ between puffs at different depths and ages).
#ifndef BILLOW_SCALE
#define BILLOW_SCALE 3.0        // noise cells across a sprite's texture frame
#endif
#ifndef BILLOW_SPEED
#define BILLOW_SPEED 0.45       // how fast the churn moves (noise cells a second)
#endif
#ifndef BILLOW_ERODE
#define BILLOW_ERODE 0.7        // how much of a thin smoke edge the noise eats
#endif
#ifndef BILLOW_BUMP
#define BILLOW_BUMP 0.6         // the noise's share of lit smoke's slope
#endif
#ifndef BILLOW_FIRE
#define BILLOW_FIRE 0.65        // how far hot particles move to the flame ramp
#endif
#ifndef BILLOW_EMBERS
#define BILLOW_EMBERS 1.0       // ember brightness (0: none)
#endif
float bl_hash(float3 p) {
    p = frac(p * 0.1031);
    p += dot(p, p.zyx + 31.32);
    return frac((p.x + p.y) * p.z);
}
float bl_noise(float3 p) {
    float3 i = floor(p), f = frac(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = lerp(bl_hash(i), bl_hash(i + float3(1, 0, 0)), f.x);
    float b = lerp(bl_hash(i + float3(0, 1, 0)), bl_hash(i + float3(1, 1, 0)), f.x);
    float c = lerp(bl_hash(i + float3(0, 0, 1)), bl_hash(i + float3(1, 0, 1)), f.x);
    float d = lerp(bl_hash(i + float3(0, 1, 1)), bl_hash(i + float3(1, 1, 1)), f.x);
    return lerp(lerp(a, b, f.y), lerp(c, d, f.y), f.z);
}
// Seconds on the buffer's clock, wrapped every 10 minutes (float precision).
float bl_time() { return (float)(rsx_fx_lights.Load(4) % 600000u) / 1000.0; }

// The churn at texture coordinates `uv`: x the noise (0 to 1, about 0.5 on average), yz its
// slope on screen. Called before any discard (the slope needs every lane).
float3 fx_billow_noise(float2 uv) {
    float2 tpp = float2(length(ddx(uv)), length(ddy(uv)));
    float seed = bl_hash(float3(floor(log2(max(tpp.x + tpp.y, 1e-6)) * 3.0), 7.0, 3.0)) * 37.0;
    float t = bl_time() * BILLOW_SPEED;
    float3 q = float3(uv * BILLOW_SCALE + seed, t * 0.5);
    // Domain warp: the cells drift and curl into each other rather than sliding as one.
    float2 w = float2(bl_noise(q + float3(0.0, 0.0, t)), bl_noise(q + float3(5.2, 1.3, t))) - 0.5;
    q.xy += w * 1.2;
    float n = 0.57 * bl_noise(q) + 0.29 * bl_noise(q * 2.03 + 11.0) + 0.14 * bl_noise(q * 4.1 + 23.0);
    return float3(n, ddx(n), ddy(n));
}

// The flame ramp: temperature `k` (0 to 1) to colour, dark red through orange and yellow to white.
float3 bl_flame(float k) {
    return float3(saturate(k * 2.4), saturate(k * 2.2 - 0.55), saturate(k * 3.0 - 2.0)) * (0.35 + 0.65 * k);
}

// Particle colour `p` (linear, alpha its coverage) at texture coordinates `uv`, with `nb` from
// fx_billow_noise. Texels the game's alpha test drops stay dropped.
float4 fx_billow(float4 p, float3 nb, float2 uv) {
    if (p.a < max(fp_alpha.x, 0.02)) return p;
    float n = nb.x;
    float peak = max(p.r, max(p.g, p.b));
    float warm = smoothstep(0.05, 0.35, p.r - p.b);
    float hot = smoothstep(0.35, 0.85, peak) * warm;
    float thin = 1.0 - saturate(p.a * 2.0);
    // Smoke: the thin edge breaks up where the noise is low; the inside rolls lighter and darker.
    float smoke = 1.0 - hot;
    float keep = saturate(1.0 - BILLOW_ERODE * thin * smoothstep(0.65, 0.25, n));
    p.a *= lerp(1.0, keep, smoke);
    p.rgb *= lerp(1.0, 0.82 + 0.36 * n, smoke);
    // Fire: temperature from the particle's brightness, stirred by the noise; the thin tips cool.
    float k = saturate(peak * (0.7 + 0.6 * n) - 0.35 * thin * (1.0 - n));
    float3 fl = bl_flame(k) * max(peak, 0.4) * 1.6;
    p.rgb = lerp(p.rgb, fl, hot * BILLOW_FIRE);
    // Embers: a few cells of a fine grid glint in a flame's thin edge, rising and blinking out.
    float t = bl_time();
    float2 g = uv * 22.0 + float2(0.0, t * 1.3);
    float3 cell = float3(floor(g), floor(t * 6.0));
    float lit = step(0.94, bl_hash(cell + 0.5));
    float2 off = float2(bl_hash(cell + 3.7), bl_hash(cell + 9.1)) * 0.6 + 0.2;
    float e = saturate(1.0 - length(frac(g) - off) * 6.0) * lit * hot * thin * BILLOW_EMBERS;
    p.rgb += e * float3(3.0, 1.5, 0.45);
    p.a = max(p.a, e * 0.85);
    return p;
}
// @endif
