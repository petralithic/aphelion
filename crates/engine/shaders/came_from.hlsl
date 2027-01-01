// @if TAA
// Where a pixel's picture was last frame: for the temporal pass (post_final.hlsl), and for the
// motion image an upscaler takes (motion.hlsl).
Texture2D rsx_scene_depth : register(t60);
[[vk::binding(73, 0)]] ByteAddressBuffer rsx_velocity;

// A recorded pixel's motion, in pixels of the scene target (rsx::velocity): in half pixels where the
// buffer's word 3 is 1, else on a curve, finer than that up to 16 pixels and coarser from there on.
float2 recorded_motion(uint m) {
    float2 q = float2((m >> 8) & 255u, m & 255u) - 128.0;
    return rsx_velocity.Load(12u) == 1u ? q * 0.5 : q * abs(q) / 256.0;
}

// The motion recorded at uv (0..1 of the screen) this frame, in pixels of a screen hd large, current
// minus last frame; false where none was, or where the recorded mover isn't the surface the depth
// buffer shows there (a still thing in front of it, whose pixel it doesn't own).
bool taa_velocity(float2 uv, float z, float2 hd, out float2 v) {
    v = 0;
    uint vw = rsx_velocity.Load(0u), vh = rsx_velocity.Load(4u);
    if (rsx_velocity.Load(12u) == 0u || vw == 0u || vh == 0u) return false;
    uint2 p = min(uint2(uv * float2(vw, vh)), uint2(vw - 1u, vh - 1u));
    uint m = rsx_velocity.Load(16u + (p.y * vw + p.x) * 4u);
    if (m == 0xFFFFFFFFu || abs((float)(m >> 16) / 65535.0 - z) > 0.001) return false;
    v = recorded_motion(m) * hd / float2(vw, vh);
    return true;
}

// Where the picture at pos of a screen hd large was last frame: by its own recorded motion, else by
// the camera's. False where last frame's camera had it behind it.
bool came_from(float2 pos, float2 hd, out float2 prev) {
    prev = pos;
    float2 uv = pos / hd;
    float2 dd; rsx_scene_depth.GetDimensions(dd.x, dd.y);
    float z = rsx_scene_depth.Load(int3(min(uv * dd, dd - 1.0), 0)).r;   // the scene's drawn part; 1 (far) without one
    float2 mv;
    bool own = taa_velocity(uv, z, hd, mv);
    // The camera's reprojection of the depth buffer: exact for anything that moved only with it.
    bool cam = false;
    float2 cprev = pos;
    if (rsx_fx_params[11].x > 0.5) {
        float4 n = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, z, 1.0);
        float3 q = float3(dot(rsx_fx_params[8], n), dot(rsx_fx_params[9], n), dot(rsx_fx_params[10], n));
        if (q.z > 1e-6) {
            float2 l = q.xy / q.z;
            cprev = float2(l.x * 0.5 + 0.5, 0.5 - l.y * 0.5) * hd;
            cam = true;
        }
    }
    if (own) {
        prev = pos - mv;
        // Recorded motion is rounded, to half pixels of the velocity buffer (0.67 history pixels across
        // at 2x, where the scene is 1920 wide and the history 2560) or to a step that grows with its
        // root (recorded_motion): within that rounding of the camera's motion, the pixel moved with
        // the camera, and the camera's exact position stops the rounding's bands (dashes on the
        // ground, streaks on walls) showing.
        float2 vd = float2(rsx_velocity.Load(0u), rsx_velocity.Load(4u));
        float2 near = rsx_velocity.Load(12u) == 1u ? 0.3 : 0.02 + 0.07 * sqrt(abs(mv) * vd / hd);
        if (cam && all(vd > 0.0) && all(abs(cprev - prev) <= near * hd / vd)) prev = cprev;   // no size, no snap
        return true;
    }
    prev = cprev;
    return cam || rsx_fx_params[11].x <= 0.5;
}
// @endif
