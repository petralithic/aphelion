// Remastered G-buffer write (replaces fragment program ac7957cc8c095016, the light pre-pass's
// alpha-tested surfaces with a constant gloss): the game's normal and gloss, bent and varied
// by the texture pack's material maps. Same inputs, test and outputs as the game's.
float4 main(PSInput input) : SV_TARGET {
    float2 uv = input.tc1.xy * fp_texp[0].xy;
    Mat mat = mat_read(uv);
    float a = rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], uv), 0u).w * input.tc0.w;
    if (a < fp_constants[1].x) discard;
    float3 n = normalize(input.tc0.xyz);
#ifdef MATERIALS_NORMAL
    n = mat_normal(n, mat);
#endif
    float g = fp_constants[0].w;
#ifdef MATERIALS_ROUGH
    g = mat_gloss(g, mat);
#endif
    float4 _o = rsx_srgb_enc(float4(n / 2.0 + fp_constants[0].xyz, g));
    return (_o == _o) ? _o : (float4)0;
}
