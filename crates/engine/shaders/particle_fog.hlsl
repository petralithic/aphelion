// ---- Remastered main: fogged particles (replaces 263b7eee05384f11) ----
// The game's smoke, dust and sparks with distance fog: texture 0 at tc1 times the vertex colour,
// fogged towards tc0.rgb by tc0.a, alpha-tested. Its particles cut hard lines where they meet
// geometry (the game's soft version, 0b877d3b262af485, is used for only some emitters).
float4 main(PSInput input) : SV_TARGET {
    float4 t = rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], input.tc1.xy * fp_texp[0].xy), 0u);
#if HEAT_HAZE || LIT_SMOKE
    float2 slope = float2(ddx(t.a), ddy(t.a));   // before the discard: every lane still runs
#endif
#if BILLOW
    float3 churn = fx_billow_noise(input.tc1.xy);   // before the discard, as the slope
#if LIT_SMOKE
    slope += churn.yz * BILLOW_BUMP;
#endif
#endif
    float4 p = t * saturate(input.col0);
#if BLAST_GLOW
    p = fx_glow(p, 0.6);
#endif
#if BILLOW
    p = fx_billow(p, churn, input.tc1.xy);
#endif
#if LIT_SMOKE
    p.rgb = fx_smoke(p.rgb, p.a, slope, input.position);
    p.a = fx_smoke_alpha(p.rgb, p.a);
#endif
#if SOFT_PARTICLES
    p.a *= fx_soft(input.position, 0.015);
#endif
    float3 rgb = lerp(p.rgb, input.tc0.rgb, saturate(input.tc0.w));
    float4 o = rsx_srgb_enc(float4(rgb, p.a));
#if HEAT_HAZE
    o = fx_haze(input.position, o, slope, smoothstep(0.55, 1.0, max(p.r, max(p.g, p.b))) * p.a);
#endif
    o = (o == o) ? o : (float4)0;
    if (!(o.a >= fp_alpha.x)) discard;
#if BLAST_LIGHT || FIRE_LIGHT || LIT_SMOKE || SHOCKWAVE
    fx_light(input.position, p, fx_screen_uv(input.position.xy));
#endif
    return o;
}
