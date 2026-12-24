// Bloom bright-pass downsample (fragment program c4faac5459010e6c): four taps averaged, then a
// brightness curve. STABLE_BLOOM weights each tap by 1/(1+luma) (Karis average), which keeps
// single bright pixels from flickering through the bloom.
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
    float4 fp_constants[4];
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
float4 tap(float2 uv) { return rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], uv * fp_texp[0].xy), 0u); }

float4 main(PSInput input) : SV_TARGET {
    float2 p = input.tc0.xy;
    float2 c0 = fp_constants[0].xy;
    float4 t0 = tap(p);
    float4 t1 = tap(p + fp_constants[1].xy);
    float4 t2 = tap(float2(p.x + c0.x, p.y + c0.y));
    float4 t3 = tap(float2(p.x + c0.x, p.y + c0.x));
#if STABLE_BLOOM
    float4 w = 1.0 / (1.0 + float4(dot(t0.xyz, float3(0.2126, 0.7152, 0.0722)),
                                   dot(t1.xyz, float3(0.2126, 0.7152, 0.0722)),
                                   dot(t2.xyz, float3(0.2126, 0.7152, 0.0722)),
                                   dot(t3.xyz, float3(0.2126, 0.7152, 0.0722))));
    float4 h0 = (t0 * w.x + t1 * w.y + t2 * w.z + t3 * w.w) / dot(w, 1.0);
#else
    float4 h0 = (t0 + t1 + t2 + t3) / 4.0;
#endif
    float k = exp2(log2(h0.w * fp_constants[2].x) * fp_constants[3].y);
    float4 o = rsx_srgb_enc(h0 * k);
    return (o == o) ? o : (float4)0;
}
