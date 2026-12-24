// The sun's glint for every water replacement (water.hlsl, water_sea.hlsl): from the engine's
// fx params (the sun in view space, w 1 once seen; rows 4..6 view to world).
// @if WATER
#ifndef WATER_GLINT
#define WATER_GLINT 10.0    // the sun's mirror image at its brightest, over the lit water
#endif
// The sun's mirror image for a reflected view direction `rw` in world space (the cube map's):
// a tight core and a wide sheen. None until the sun pass has been seen.
float3 water_sun(float3 rw) {
    float4 s = rsx_fx_params[0];
    if (s.w <= 0.0 || dot(rsx_fx_params[4].xyz, rsx_fx_params[4].xyz) < 0.5) return 0;
    float3 sw = float3(dot(rsx_fx_params[4].xyz, s.xyz), dot(rsx_fx_params[5].xyz, s.xyz), dot(rsx_fx_params[6].xyz, s.xyz));
    float c = saturate(dot(normalize(rw), normalize(sw)));
    return float3(1.0, 0.93, 0.78) * (WATER_GLINT * pow(c, 1200.0) + 0.35 * pow(c, 48.0));
}
// @endif
