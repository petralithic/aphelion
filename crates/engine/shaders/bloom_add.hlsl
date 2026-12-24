// ---- Remastered main ----
// The bloom added to the scene (replaces fragment program fdf9ab22ae233c23): the combined,
// blurred bloom (texture 0, a quarter of the scene's size) blended in with weight c0.w (the
// pass blends source alpha onto the target). The game's math is written out.

// @if WIDE_BLOOM
// The last upsample of the dual filter: a 3x3 tent over the bloom's texels instead of one
// bilinear tap, so the glow comes up to the scene's resolution without blocks. Four bilinear
// reads half a texel off each diagonal weigh the 3x3 as 1-2-1 in each direction exactly.
float4 bloom_up(float2 uv) {
    float2 sz; rsx_tex[0].GetDimensions(sz.x, sz.y);
    float2 uvn = uv * fp_texp[0].xy, t = 0.5 / sz;
    float4 s = rsx_tex[0].Sample(rsx_samp[0], uvn + t) + rsx_tex[0].Sample(rsx_samp[0], uvn - t) +
               rsx_tex[0].Sample(rsx_samp[0], uvn + float2(t.x, -t.y)) + rsx_tex[0].Sample(rsx_samp[0], uvn + float2(-t.x, t.y));
    return rsx_texmode(s * 0.25, 0u);
}
// @endif

float4 main(PSInput input) : SV_TARGET {
    float4 h0;
    h0.w = fp_constants[0].w;
#if WIDE_BLOOM
    h0.xyz = bloom_up(input.tc0.xy).xyz;
#else
    h0.xyz = rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], input.tc0.xy * fp_texp[0].xy), 0u).xyz;
#endif
    float4 o = rsx_srgb_enc(h0);
    return (o == o) ? o : (float4)0;
}
