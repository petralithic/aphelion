// ---- Remastered main: soft dissolving particles (replaces 6c01820b26b4c6bc) ----
// The game's soft version of e5ba6618f60980f8 (depth fade from texture 15, as in
// 0b877d3b262af485). Kept; this adds the glow and the haze.
float4 main(PSInput input) : SV_TARGET {
    float4 d = rsx_texmode(rsx_tex[15].Sample(rsx_samp[15], (input.position.xy * fp_alpha.yw) * fp_texp[15].xy), 15u);
    float fade = saturate(1.0 / dot(d, input.tc3) - input.tc1.z);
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
    float ta = t.a * fade;
    float cut = (ta - input.tc4.x) * input.tc4.y;
    if (cut < 0.0) discard;
    float edge = saturate(cut * input.tc4.z);
    float4 p = float4(t.rgb, ta) * lerp(saturate(input.col1), 1.0, edge) * saturate(input.col0);
#if BLAST_GLOW
    p = fx_glow(p, 0.8);
#endif
#if BILLOW
    p = fx_billow(p, churn, input.tc1.xy);
#endif
#if LIT_SMOKE
    p.rgb = fx_smoke(p.rgb, p.a, slope, input.position);
    p.a = fx_smoke_alpha(p.rgb, p.a);
#endif
    float3 rgb = lerp(p.rgb, input.tc0.rgb, saturate(input.tc0.w));
    float4 o = rsx_srgb_enc(float4(rgb, p.a));
#if HEAT_HAZE
    o = fx_haze(input.position, o, slope, smoothstep(0.5, 1.0, max(p.r, max(p.g, p.b))) * p.a);
#endif
    o = (o == o) ? o : (float4)0;
    if (!(o.a >= fp_alpha.x)) discard;
#if BLAST_LIGHT || FIRE_LIGHT || LIT_SMOKE || SHOCKWAVE
    fx_light(input.position, p, fx_screen_uv(input.position.xy));
#endif
    return o;
}
