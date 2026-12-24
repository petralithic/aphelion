// Remastered G-buffer write (replaces fragment program 692a7c10b4544abd, the light pre-pass's
// alpha-tested surfaces with a gloss map at unit 5): the game's normal and gloss, bent and
// varied by the texture pack's material maps. Same inputs, test and outputs as the game's.
float4 main(PSInput input) : SV_TARGET {
    float2 uv = input.tc1.xy * fp_texp[0].xy;
    Mat mat = mat_read(uv);
    float a = rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], uv), 0u).w * input.tc0.w;
    float g = rsx_texmode(rsx_tex[5].Sample(rsx_samp[5], input.tc1.xy * fp_texp[5].xy), 5u).x
              * fp_constants[1].y + fp_constants[1].x;
    if (a < fp_constants[0].x) discard;
    float3 n = normalize(input.tc0.xyz);
#ifdef MATERIALS_NORMAL
    n = mat_normal(n, mat);
#endif
    // The written alpha is the gloss plus a bias the game can set to cancel it (a zero alpha
    // keeps the draw out of the colour target: Zolar's hanging moss strands): the maps vary
    // the sum, so a zero stays zero.
    g += fp_constants[3].w;
#ifdef MATERIALS_ROUGH
    g = mat_gloss(g, mat);
#endif
    float4 _o = rsx_srgb_enc(float4(n / 2.0 + fp_constants[2].xyz, g));
    return (_o == _o) ? _o : (float4)0;
}
