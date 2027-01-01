// Atmosphere and camera effects in the scene fog pass (scene_fog.hlsl calls these): it is the
// one full-screen pass that has the lit scene (texture 0), the linear depth (texture 1) and the
// view ray, before particles and the HUD. The sun's direction and the camera's turn come from
// the engine (crates/engine/src/fx_params.rs) as its fx parameters: [0] the sun in view space, w 1
// once seen; [1] x hit, y cutscene (eased 0..1), z seconds; [2], [3] last frame's sun and up
// in view space. This pass's own c2 is the up direction in view space.

// @if SUN_SHAFTS FOG_SCATTER LENS_FLARE MOTION_BLUR DOF
// The pass's geometry: guest pixel = a * xy / z + b, the guest screen size, and texture 0's
// coordinates as tsc * guest pixel + tof.
struct PostView {
    float2 a, b, gsz, tsc, tof;
    float rz;
};

float post_depth(float2 g) {
    float3 pk = rsx_texmode(rsx_tex[1].SampleLevel(rsx_samp[1], g * fp_texp[1].xy, 0.0), 1u).xyz;
    return dot(pk, fp_constants[0].xyz);
}

bool post_sky(float2 g) {
    return post_depth(g) > fp_constants[1].x;
}

float3 post_scene(PostView v, float2 g) {
    g = clamp(g, 0.5, v.gsz - 0.5);
    return rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], (g * v.tsc + v.tof) * fp_texp[0].xy, 0.0), 0u).rgb;
}

// The view-space position at guest pixel g (as scene_fog's fog_view).
float3 post_pos(PostView v, float2 g) {
    return float3((g - v.b) / v.a * v.rz, v.rz) / (post_depth(g) * fp_constants[3].z + fp_constants[3].w);
}

// The pass's geometry from the guest pixel `g`, the view ray and texture 0's coordinates (by
// derivatives: call it in uniform control flow).
PostView post_view(float2 g, float3 ray, float2 tc0) {
    PostView pv;
    float2 uv = ray.xy / ray.z;
    pv.a = float2(ddx(g.x) / ddx(uv.x), ddy(g.y) / ddy(uv.y));
    pv.b = g - pv.a * uv;
    pv.gsz = 1.0 / fp_texp[1].xy;
    pv.tsc = float2(ddx(tc0.x) / ddx(g.x), ddy(tc0.y) / ddy(g.y));
    pv.tof = tc0 - pv.tsc * g;
    pv.rz = ray.z;
    return pv;
}

bool post_view_ok(PostView pv) {
    return all(isfinite(pv.a)) && all(isfinite(pv.tsc));
}

// Per-pixel jitter for the effects' sample offsets (interleaved gradient noise).
float post_jitter(float2 hp) {
    return frac(52.9829189 * frac(dot(hp, float2(0.06711056, 0.00583715))));
}

// Whether the sun is known and faces the camera by more than `margin` (a uniform test).
bool post_sun_faces(float rz, float margin) {
    return rsx_fx_params[0].w > 0.0 && rsx_fx_params[0].z * sign(rz) > margin;
}

// The sun on the guest screen (xy), and how much it faces the camera (z, 0 behind).
float3 post_sun_screen(PostView v) {
    float3 s = rsx_fx_params[0].xyz;
    float facing = s.z * sign(v.rz);
    float2 g = v.a * (s.xy / max(abs(s.z), 1e-3) * sign(s.z)) + v.b;
    return float3(g, saturate(facing * 4.0) * rsx_fx_params[0].w);
}
// @endif

// @if SUN_SHAFTS
// Sun shafts: light through the gaps between the scene's silhouettes towards the sun, by
// marching the depth from the pixel towards the sun on screen and counting the sky seen (a
// radial blur of the sky mask, Mitchell's GPU Gems 3 method on depth), 8 steps over at most
// 0.6 screen heights towards the sun. Computed at half resolution in effect: each pixel of a
// 2x2 quad reads 2 of the 8 steps and the quad sums them through the fine derivatives (`hp`
// is the host pixel; every pixel must run this, so the caller masks the result instead).
float3 sun_shafts(PostView v, float2 g, float3 sun, float3 fog_col, float jitter, float2 hp) {
    if (sun.z <= 0.0) return 0;   // uniform: the sun is behind the camera
    float2 d = sun.xy - g;
    float r = length(d / v.gsz.y);
    float fall = exp(-r * 1.6) * sun.z;
    d *= min(1.0, 0.6 / max(r, 1e-4));
    uint2 qp = uint2(hp) & 1u;
    float lane = (float)(qp.x + 2u * qp.y);
    float n = 0.0;
    [unroll] for (int k2 = 0; k2 < 2; k2++) {
        float i = lane * 2.0 + k2;
        float2 q = g + d * ((i + jitter) / 8.0);
        float w = exp2(i * -0.152);   // 0.9^i
        if (all(q > 0.0) && all(q < v.gsz)) n += w * (post_sky(q) ? 1.0 : 0.0);
    }
    n = 2.0 * n + (qp.x != 0u ? -1.0 : 1.0) * ddx_fine(n);
    n = 2.0 * n + (qp.y != 0u ? -1.0 : 1.0) * ddy_fine(n);
    float k = n / 5.6953 * fall;
    float3 tint = lerp(float3(1.0, 0.86, 0.62), fog_col, 0.3);
    return tint * k * 0.32;
}
// @endif

// @if FOG_SCATTER
// Fog that glows towards the sun: the fog colour gains a forward-scattering lobe (a
// Henyey-Greenstein phase, g 0.75, plus a broad one) in the sun's direction, tinted warm, so
// haze and distance brighten around the sun and stay as they were away from it. Free.
float3 fog_scatter(float3 fog_col, float3 view_dir) {
    float mu = dot(view_dir, rsx_fx_params[0].xyz);
    const float gg = 0.75;
    float hb = max(1.0 + gg * gg - 2.0 * gg * mu, 1e-3);
    float hg = (1.0 - gg * gg) / (hb * sqrt(hb));   // b^1.5 without pow
    float lobe = (hg * 0.02 + 0.25 * saturate(mu) * saturate(mu)) * rsx_fx_params[0].w;
    float luma = dot(fog_col, float3(0.2126, 0.7152, 0.0722));
    return fog_col + float3(1.0, 0.85, 0.6) * (0.35 + luma) * lobe * 0.6;
}
// @endif

// @if DEEP_AIR
// Haze over distance: `c` seen through `r` units of air along `view_dir`, thinning with height.
// It takes the level's own fog colour, cooler away from the sun and warm towards it. A level
// whose fog is black (night, indoors) gets none.
float3 deep_air(float3 c, float3 fog_col, float3 view_dir, float3 up, float r) {
    const float THIN = 0.018;    // how fast it thins with height, a unit
    const float DENSE = 0.0027;  // at the camera's height, a unit
    float rise = THIN * r * dot(view_dir, up);
    float mean = abs(rise) < 1e-3 ? 1.0 : (1.0 - exp(-clamp(rise, -4.0, 40.0))) / clamp(rise, -4.0, 40.0);
    float through = max(exp(-DENSE * mean * max(r - 30.0, 0.0)), 0.5);
    float luma = dot(fog_col, float3(0.2126, 0.7152, 0.0722));
    float mu = saturate(dot(view_dir, rsx_fx_params[0].xyz)) * rsx_fx_params[0].w;
    float3 cool = lerp(fog_col, luma * float3(0.86, 0.99, 1.24), 0.4);
    float3 warm = float3(1.0, 0.84, 0.58) * (0.2 + luma);
    float3 air = cool + warm * (0.12 * mu * mu * mu + 0.35 * pow(mu, 16.0));
    return lerp(c, air, (1.0 - through) * smoothstep(0.01, 0.06, luma));
}
// @endif

// @if LENS_FLARE
// Lens flare and glare, drawn as a camera lens makes them: a soft glow and a horizontal streak
// at the sun, and coloured ghosts along the line from the sun through the screen's centre, all
// as strong as the sun is visible (5 depth reads around it) and facing the camera.
float3 lens_flare(PostView v, float2 g, float3 sun, float2 hp) {
    if (sun.z <= 0.0) return 0;
    float2 sz = v.gsz;
    if (any(sun.xy < -0.25 * sz) || any(sun.xy > 1.25 * sz)) return 0;
    // The sun's visibility: the sky at it and at four points 6 guest pixels around, one of
    // those four a pixel of each 2x2 quad, summed over the quad through the fine derivatives.
    uint2 qp = uint2(hp) & 1u;
    uint lane = qp.x + 2u * qp.y;
    float2 o = float2(lane == 0u ? 6.0 : lane == 1u ? -6.0 : 0.0, lane == 2u ? 6.0 : lane == 3u ? -6.0 : 0.0);
    float2 q = sun.xy + o;
    float vq = (all(q > 0.0) && all(q < sz) && post_sky(q)) ? 0.2 : 0.0;
    vq = 2.0 * vq + (qp.x != 0u ? -1.0 : 1.0) * ddx_fine(vq);
    vq = 2.0 * vq + (qp.y != 0u ? -1.0 : 1.0) * ddy_fine(vq);
    float vis = vq + ((all(sun.xy > 0.0) && all(sun.xy < sz) && post_sky(sun.xy)) ? 0.2 : 0.0);
    vis *= sun.z;
    if (vis <= 0.0) return 0;
    float asp = sz.x / sz.y;
    float2 p = (g / sz - 0.5) * float2(asp, 1.0);
    float2 s = (sun.xy / sz - 0.5) * float2(asp, 1.0);
    // Rational falloffs and squared distances: no exp or square root (ALU is what this pass
    // pays for).
    float2 ds = p - s;
    float2 st = ds * float2(2.5, 90.0);
    float3 c = float3(1.0, 0.9, 0.75) * (0.5 / (1.0 + 81.0 * dot(ds, ds)) + 0.18 / ((1.0 + st.x * st.x) * (1.0 + st.y * st.y)));
    const float pos[5] = { -0.35, -0.7, 0.3, -1.1, 0.55 };
    const float isize2[5] = { 400.0, 123.5, 1111.1, 51.0, 277.8 };   // 1 / size^2
    const float3 col[5] = { float3(0.5, 0.8, 1.0), float3(1.0, 0.6, 0.3), float3(0.7, 1.0, 0.6), float3(0.6, 0.5, 1.0), float3(1.0, 0.85, 0.5) };
    [unroll] for (int k = 0; k < 5; k++) {
        float2 dg = p - s * pos[k];
        float f = saturate(1.0 - dot(dg, dg) * isize2[k]);
        c += col[k] * (f * f * (0.05 + 0.1 * f * (1.0 - f)));   // soft disc, brighter rim
    }
    return c * vis;
}
// @endif

// @if MOTION_BLUR DOF
// The camera's turn since last frame, as a rotation of view-space vectors: the up and sun
// directions fix the camera's orientation in each frame, so last frame's basis against this
// one's maps a direction seen now to where it was seen then. Identity until both are known.
float3x3 post_basis(float3 up, float3 sun) {
    float3 e1 = normalize(up);
    float3 e2 = sun - e1 * dot(sun, e1);
    e2 = dot(e2, e2) > 1e-4 ? normalize(e2) : float3(0, 0, 0);
    return float3x3(e1, e2, cross(e1, e2));
}

// The camera's move since last frame in this frame's view space: the view to world rows
// (fx_params 4..6, the camera position in w) against last frame's position (7). Zero until
// both are known, and for a cut (more than 3 units in a frame).
float3 camera_moved() {
    if (rsx_fx_params[7].w <= 0.0 || dot(rsx_fx_params[4].xyz, rsx_fx_params[4].xyz) < 0.5) return 0;
    float3 d = float3(rsx_fx_params[4].w, rsx_fx_params[5].w, rsx_fx_params[6].w) - rsx_fx_params[7].xyz;
    if (dot(d, d) > 9.0) return 0;
    return d.x * rsx_fx_params[4].xyz + d.y * rsx_fx_params[5].xyz + d.z * rsx_fx_params[6].xyz;
}

// Whether the camera turned or moved since last frame (both frames' directions known and
// differing, or its position).
bool camera_turned() {
    float3 m = camera_moved();
    if (dot(m, m) > 1e-8) return true;
    if (rsx_fx_params[2].w * rsx_fx_params[3].w * rsx_fx_params[0].w <= 0.0) return false;
    float3 up = normalize(fp_constants[2].xyz);
    return min(dot(up, rsx_fx_params[3].xyz), dot(rsx_fx_params[0].xyz, rsx_fx_params[2].xyz)) < 0.999999;
}

// How far past the pivot nothing blurs (as a multiple of it), and the blur is full at twice that.
#ifndef MB_KEEP
#define MB_KEEP 1.4
#endif
float2 camera_velocity(PostView v, float2 g, float3 p, float pivot) {
    float3 up = normalize(fp_constants[2].xyz), sun = rsx_fx_params[0].xyz;
    float3 up0 = rsx_fx_params[3].xyz, sun0 = rsx_fx_params[2].xyz;
    // p as last frame's camera saw it, still in this frame's orientation.
    float3 mv = camera_moved();
    bool moved = dot(mv, mv) > 1e-8;
    float3 q = p + mv;
    bool turn = rsx_fx_params[2].w * rsx_fx_params[3].w * rsx_fx_params[0].w > 0.0 &&
                abs(dot(up, sun)) <= 0.98 && abs(dot(up0, sun0)) <= 0.98;
    if (turn) {
        float3x3 cur = post_basis(up, sun), prev = post_basis(up0, sun0);
        // World orientation (cur * q), then last frame's view (transpose(prev) * world).
        q = mul(transpose(prev), mul(cur, q));
    } else if (!moved) {
        return 0;
    }
    if (q.z * sign(v.rz) <= 0.0) return 0;
    float2 g0 = v.a * (q.xy / q.z) + v.b;
    // The camera follows the hero, who moves with it and stays put on screen: nothing up to a
    // little past the pivot's distance blurs (the hero, often standing behind the nearest
    // ground the pivot finds), and the blur grows to full by about twice it (the reprojection
    // takes every point as still, so without this the hero would smear while the camera turns).
    float k = saturate((length(p) / max(pivot, 1e-3) - MB_KEEP) / MB_KEEP);
    return (g - g0) * k;
}
// @endif

// @if MOTION_BLUR
// Camera motion blur: 6 scene samples along the pixel's motion from the camera's turn over a
// quarter of a frame (a 90-degree shutter: a remaster's blur, felt on fast turns rather than
// smearing every turn), from 1.5 guest pixels of motion, capped at 12. A sample that lands
// nearer than `keep` (the sharp range around the hero, MB_KEEP times the pivot) takes the
// pixel's own colour instead, so the background's blur doesn't drag the hero's silhouette
// out into a ghost around him (6 more depth reads a pixel, only while the camera turns).
#ifndef MB_SHUTTER
#define MB_SHUTTER 0.25
#endif
#ifndef MB_MAX
#define MB_MAX 12.0
#endif
float3 motion_blur(PostView v, float2 g, float3 c, float2 vel, float jitter, float keep) {
    vel *= MB_SHUTTER;
    float l = length(vel);
    if (l < 1.5) return c;
    vel *= min(l, MB_MAX) / l;
    float3 sum = c;
    [unroll] for (int i = 0; i < 6; i++) {
        float t = (i + jitter) / 6.0 - 0.5;
        float2 gs = g + vel * t;
        bool near = !post_sky(gs) && length(post_pos(v, gs)) < keep;
        sum += near ? c : post_scene(v, gs);
    }
    return sum / 7.0;
}
// @endif

// @if OBJECT_MBLUR
// Per-object motion blur: Perihelion's velocity twins (rsx::velocity) record, for each pixel a
// moving draw covered this frame, how far it moved since the last one (the camera's motion
// included), in pixels of the scene target. Where nothing moving drew, the camera's
// reprojection stands. It adds to the camera blur, so builds only with it (the engine turns
// it off without it).
#if MOTION_BLUR
[[vk::binding(73, 0)]] ByteAddressBuffer rsx_velocity;

// Whether the twins wrote this frame (a uniform test).
bool objects_moved() {
    return rsx_velocity.Load(12u) != 0u;
}

// A recorded pixel's motion, in pixels of the scene target (rsx::velocity): in half pixels where the
// buffer's word 3 is 1, else on a curve, finer than that up to 16 pixels and coarser from there on.
float2 recorded_motion(uint m) {
    float2 q = float2((m >> 8) & 255u, m & 255u) - 128.0;
    return rsx_velocity.Load(12u) == 1u ? q * 0.5 : q * abs(q) / 256.0;
}

// The motion recorded at guest pixel g, in guest pixels; false where none was.
bool object_velocity(PostView v, float2 g, out float2 vel) {
    vel = 0;
    uint vw = rsx_velocity.Load(0u), vh = rsx_velocity.Load(4u);
    if (rsx_velocity.Load(12u) == 0u || vw == 0u || vh == 0u) return false;
    float2 sz = float2(vw, vh);
    uint2 p = min(uint2(max(g, 0.0) / v.gsz * sz), uint2(vw - 1u, vh - 1u));
    uint m = rsx_velocity.Load(16u + (p.y * vw + p.x) * 4u);
    if (m == 0xFFFFFFFFu) return false;
    vel = recorded_motion(m) * v.gsz / sz;
    return true;
}

// The blur along a moving thing's own motion: as motion_blur, but a sample keeps the pixel's
// colour only where it lands on something nearer that holds still (a still foreground isn't
// smeared over the mover), so a mover blurs across itself and its background alike.
float3 object_motion_blur(PostView v, float2 g, float3 c, float2 vel, float jitter) {
    vel *= MB_SHUTTER;
    float l = length(vel);
    if (l < 1.5) return c;
    vel *= min(l, MB_MAX) / l;
    float z = length(post_pos(v, g));
    float3 sum = c;
    [unroll] for (int i = 0; i < 6; i++) {
        float t = (i + jitter) / 6.0 - 0.5;
        float2 gs = g + vel * t;
        float2 vs;
        bool moves = object_velocity(v, gs, vs) && length(vs) * MB_SHUTTER >= 1.5;
        bool front = !post_sky(gs) && length(post_pos(v, gs)) < z * 0.95;
        sum += front && !moves ? c : post_scene(v, gs);
    }
    return sum / 7.0;
}
#endif
// @endif

// @if DOF
// Depth of field in cutscenes, at half resolution: Perihelion's rsx_fx_half passes
// (dof_half.hlsl) downsample the scene with each pixel's blur (its circle of confusion), then
// gather a disc around each half-resolution pixel; this pass blends the result in where its
// own pixel is out of focus. The focus is the hero or speaker. Eases in and out with the
// cutscene; the passes don't run in play.
Texture2D rsx_fx_half : register(t61);

float dof_amount() {
    return rsx_fx_params[1].y;
}

// View depth at texture 1's coordinate uv, up to the view ray's length (the same at every
// pixel, so it cancels in the blur's ratio); the sky is far.
float dof_z(float2 uv) {
    float3 pk = rsx_texmode(rsx_tex[1].SampleLevel(rsx_samp[1], uv, 0.0), 1u).xyz;
    float d = dot(pk, fp_constants[0].xyz);
    return d > fp_constants[1].x ? 1e4 : min(abs(1.0 / (d * fp_constants[3].z + fp_constants[3].w)), 1e4);
}

// The focus: the nearest of five points down the screen's middle, where the hero stands in
// play and the speaker in cutscenes (the centre alone is usually the far background).
float dof_focus() {
    float f = dof_z(float2(0.5, 0.5));
    [unroll] for (int i = 0; i < 4; i++) {
        float2 p = float2(i == 2 ? 0.42 : (i == 3 ? 0.58 : 0.5), i < 2 ? 0.62 + 0.12 * i : 0.68);
        f = min(f, dof_z(p));
    }
    return max(f, 1e-3);
}

// The blur, -1 (nearest) to 1 (furthest), of depth z with focus f: none at the focus.
float dof_coc(float z, float f) {
    return clamp((z - f) / (0.8 * f), -1.0, 1.0);
}

// The widest blur, in guest pixels.
static const float DOF_MAX = 7.0;

// This pass's colour c at texture 1's coordinate uv, with the half-resolution blur blended in
// by its own pixel's blur (sharp edges stay sharp: the blend is per full-resolution pixel).
float3 depth_of_field(float2 uv, float3 c) {
    float coc = abs(dof_coc(dof_z(uv), dof_focus())) * DOF_MAX * dof_amount();
#if DOF_DEBUG
    return float3(coc / DOF_MAX, 0.0, rsx_fx_half.SampleLevel(rsx_samp[0], uv, 0.0).a * 0.5 + 0.5);
#endif
    float3 b = rsx_fx_half.SampleLevel(rsx_samp[0], uv, 0.0).rgb;
    return lerp(c, b, saturate(coc - 0.5));
}
// @endif
