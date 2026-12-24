// ---- Remastered main ----
// The bloom's combine (replaces fragment program f8975290be028158), at a quarter of the scene's
// size: the bright pass (texture 0 here) plus the blurred smaller levels (textures 1 to 3, read
// at tc * c0.x, c3.x, c5.x), weighted c2.x, c1.y, c4.z and c6.w, then a blend towards last
// frame's bloom (texture 4, by c7.x: the glow's lag) and an offset c8.x. The game's math is
// written out; with every effect off it matches the game's frames.

float4 bloom_tap(uint u, float2 uv) {
    return rsx_texmode(rsx_tex[u].Sample(rsx_samp[u], uv * fp_texp[u].xy), u);
}

// @if WIDE_BLOOM
// A 3x3 tent over a level's own texels (the dual-filter upsample, Jimenez, SIGGRAPH 2014): the
// smaller levels come up smooth instead of as bilinear blocks. Four bilinear taps cover it.
float4 bloom_tent(uint u, float2 uv) {
    float2 sz; rsx_tex[u].GetDimensions(sz.x, sz.y);
    float2 t = 0.5 / (sz * fp_texp[u].xy);   // half a texel, in the coordinates uv is in
    return 0.25 * (bloom_tap(u, uv + float2(-t.x, -t.y)) + bloom_tap(u, uv + float2(t.x, -t.y)) +
                   bloom_tap(u, uv + float2(-t.x, t.y)) + bloom_tap(u, uv + float2(t.x, t.y)));
}
// @endif

float4 main(PSInput input) : SV_TARGET {
    float2 tc = input.tc0.xy;
    float4 l0 = bloom_tap(0u, tc);
#if WIDE_BLOOM
    float4 l1 = bloom_tent(1u, tc * fp_constants[0].x);
    float4 l2 = bloom_tent(2u, tc * fp_constants[3].x);
    float4 l3 = bloom_tent(3u, tc * fp_constants[5].x);
    // The same total weight, moved towards the wide levels: a broader, softer halo for the
    // same brightness (the energy-conserving weighting of a physically based bloom).
    float4 w = float4(fp_constants[2].x, fp_constants[1].y, fp_constants[4].z, fp_constants[6].w);
    float total = dot(w, 1.0);
    float4 wide = w * float4(0.6, 1.0, 1.4, 1.8);
    w = wide * (total / max(dot(wide, 1.0), 1e-6));
    float4 h2 = l0 * w.x + l1 * w.y + l2 * w.z + l3 * w.w;
#else
    float4 l1 = bloom_tap(1u, tc * fp_constants[0].x);
    float4 l2 = bloom_tap(2u, tc * fp_constants[3].x);
    float4 l3 = bloom_tap(3u, tc * fp_constants[5].x);
    float4 h2 = l0 * fp_constants[2].x + l1 * fp_constants[1].y;
    h2 = l2 * fp_constants[4].z + h2;
    h2 = l3 * fp_constants[6].w + h2;
#endif
    float4 prev = bloom_tap(4u, tc * fp_constants[0].x);
    float4 h0 = (prev - h2) * fp_constants[7].x + h2;
    h0 = h0 + fp_constants[8].x;
    float4 o = rsx_srgb_enc(h0);
    return (o == o) ? o : (float4)0;
}
