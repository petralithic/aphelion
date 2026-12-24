// Depth of field, half-resolution pass 1 of 2 (Perihelion's rsx_fx_half, before the scene fog
// pass; scene_post.hlsl's DOF helpers): the scene at half resolution, each pixel's blur in
// alpha (-1 nearest to 1 furthest, by dof_coc) from the nearest of the four full-resolution
// depths under it, so a near edge keeps its blur.
struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };

float4 main(VSOut input) : SV_Target {
    float2 uv = input.uv;
    float2 o = 0.5 * fp_texp[1].xy;
    float z = min(min(dof_z(uv - o), dof_z(uv + float2(o.x, -o.y))),
                  min(dof_z(uv + float2(-o.x, o.y)), dof_z(uv + o)));
    float3 c = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uv, 0.0), 0u).rgb;
    return float4(c, dof_coc(z, dof_focus()));
}
