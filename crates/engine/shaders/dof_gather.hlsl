// Depth of field, half-resolution pass 2 of 2 (Perihelion's rsx_fx_half; scene_post.hlsl's
// DOF helpers): a disc of 16 samples of pass 1 around each pixel, turned per pixel, each
// kept where its own blur or this pixel's reaches it, and a sample well behind this pixel
// only within this pixel's blur (a sharp near edge doesn't take the background's smear).
struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };

float4 main(VSOut input) : SV_Target {
    int2 p = int2(input.pos.xy);
    int2 hi;
    rsx_fx_half.GetDimensions(hi.x, hi.y);
    hi -= 1;
    float4 m = rsx_fx_half.Load(int3(p, 0));
    float maxr = 0.5 * DOF_MAX * dof_amount();   // half-resolution pixels
    float r0 = abs(m.a) * maxr;
    float3 sum = m.rgb;
    float wsum = 1.0;
    float2 rot;
    sincos(frac(52.9829189 * frac(dot(input.pos.xy, float2(0.06711056, 0.00583715)))) * 6.2831853, rot.y, rot.x);
    float2x2 t = float2x2(rot.x, -rot.y, rot.y, rot.x) * maxr;
    // Unit-disc Vogel spiral, 16 points.
    const float2 disc[16] = {
        float2(0.1768, 0.0000), float2(-0.2258, 0.2068), float2(0.0346, -0.3938),
        float2(0.2846, 0.3712), float2(-0.5222, -0.0924), float2(0.4947, -0.3147),
        float2(-0.1655, 0.6155), float2(-0.3156, -0.6076), float2(0.6846, 0.2500),
        float2(-0.7123, 0.2940), float2(0.3434, -0.7337), float2(0.2537, 0.8089),
        float2(-0.7647, -0.4432), float2(0.8971, -0.1972), float2(-0.5475, 0.7788),
        float2(-0.1265, -0.9761) };
    [unroll] for (int i = 0; i < 16; i++) {
        float2 o = mul(t, disc[i]);
        float4 s = rsx_fx_half.Load(int3(clamp(p + int2(round(o)), 0, hi), 0));
        float r = length(o);
        float wgt = saturate(max(abs(s.a) * maxr, r0) - r + 1.0);
        if (s.a > m.a + 0.625) wgt *= saturate(r0 - r + 1.0);
        sum += s.rgb * wgt;
        wsum += wgt;
    }
    return float4(sum / wsum, m.a);
}
