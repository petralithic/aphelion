// The frame's motion image (Perihelion's rsx::motion): how far each pixel of the scene came since last
// frame, this frame's place minus the last one's, in the scene's own pixels. An upscaler takes the scene,
// its depth and this. It binds as the final pass, which reads the image, and is as large as the scene.
struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };

float2 main(VSOut i) : SV_Target {
    float2 size; rsx_tex[0].GetDimensions(size.x, size.y);
    float2 prev;
    // A cut: nothing of last frame belongs here, and the upscaler is told to forget it.
    if (rsx_fx_params[11].x < -0.5 || !came_from(i.pos.xy, size, prev)) return 0.0;
    return i.pos.xy - prev;
}
