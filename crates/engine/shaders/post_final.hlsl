// ---- Remastered main ----
// The final pass (replaces fragment program b0961d4acc0a003a): the scene, bloom already added,
// scaled from its 960x704 target to the 1280x720 display (texture 0 at tc0), then the game's
// grade: a saturation mix towards the luma of c0 (tc1.rgb the grey's tint, tc1.w the amount),
// a per-channel curve lookup (texture 1, rows c2.x for red, c3.x for green, c1.x for blue) and a
// power tc2.y on the result. The HUD draws after this pass, so nothing here touches it. The
// game's grade below is written out and matches its frames exactly with every effect off.

// The game's grade of linear scene colour `h0` (its curve output, as the display takes it).
float4 game_grade(float4 h0, float4 tc1, float4 tc2) {
    float luma = dot(h0.rgb, fp_constants[0].rgb);
    float3 grey = tc1.rgb * luma;
    float3 h2 = tc1.w * (h0.rgb - grey) + grey;
    float g = tc2.y;
    float r = rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], float2(h2.x, fp_constants[2].x) * fp_texp[1].xy), 1u).x;
    float gg = rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], float2(h2.y, fp_constants[3].x) * fp_texp[1].xy), 1u).y;
    float b = rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], float2(h2.z, fp_constants[1].x) * fp_texp[1].xy), 1u).z;
    return float4(exp2(log2(r) * g), exp2(g * log2(gg)), exp2(g * log2(b)), exp2(g * log2(h0.w)));
}

// The scene at texture coordinate `uv` (texture 0's own units, before fp_texp).
float4 scene(float2 uv) {
    return rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], uv * fp_texp[0].xy), 0u);
}

// @if TONEMAP
// Filmic tone curve. The scene target holds display-encoded colour (the bloom pass encodes it
// and this pass reads it without decoding), so it is decoded to light (squared: a gamma of 2,
// close to the display's and free, as `pow` is slow on Apple GPUs), spread back out from the
// game's display range (x / (1 - 0.75 x): white becomes 4, mid grey stays near 0.2), and
// brought in again by an extended Reinhard curve with white at 4: a soft roll-off where the
// original clips to white. It runs on the brightest channel and scales the colour by it, so
// hues hold. Re-encoded, a gentle S around the middle adds the film curve's contrast.
// With u = 1 - 0.75 m and hdr = m / u, the curve's t / m is (16u + m) / (16u (u + m)), and the
// encoded result is enc * sqrt(t / m): one scalar divide and square root a pixel.
float3 tonemap(float3 enc) {
    float me = max(enc.r, max(enc.g, enc.b));
    float m = me * me + 1e-5;
    float u = max(1.0 - 0.75 * m, 0.25);
    float3 e = saturate(enc * sqrt((16.0 * u + m) / (16.0 * u * (u + m))));
    return lerp(e, e * e * (3.0 - 2.0 * e), 0.3);
}

// The remaster's colour grade, after the game's (display values). It keeps the original
// palette: no hue shift (the split toning, cool shadows and warm highlights, is gone,
// 2026-12-16), only a light vibrance that lifts muted colours up to 5% and leaves saturated ones.
float3 grade(float3 c) {
    float luma = dot(c, float3(0.2126, 0.7152, 0.0722));
    float spread = max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
    return saturate(luma + (c - luma) * (1.05 - 0.05 * saturate(spread * 2.0)));
}
// @endif

// @if FXAA
// Fast approximate anti-aliasing (after Lottes' FXAA, its console variant, written for this
// pass): four bilinear reads half a pixel off each diagonal give the luma of the 3x3 around the
// pixel; flat pixels (most of the frame) stop there. On an edge, its direction comes from the
// diagonal lumas and two or four reads along it blend the edge, kept only while their luma
// stays within the neighbourhood's (so thin detail isn't washed out). It runs on the scene
// texture's own pixels (the game's 960x704 target at the internal resolution) with its
// bilinear sampler, before the grade; the target holds display-encoded colour, so luma needs
// no curve. SMAA's area and search lookup textures would need two more samplers, past Metal's 16.
float4 scene_n(float2 uvn) {
    return rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uvn, 0.0), 0u);
}

float fxaa_luma(float3 c) {
    return dot(c, float3(0.299, 0.587, 0.114));
}

float4 fxaa(float2 uvn) {
    float2 sz; rsx_tex[0].GetDimensions(sz.x, sz.y);
    float2 px = 1.0 / sz;
    float4 c = scene_n(uvn);
    float m = fxaa_luma(c.rgb);
    float nw = fxaa_luma(scene_n(uvn + px * float2(-0.5, -0.5)).rgb);
    float ne = fxaa_luma(scene_n(uvn + px * float2(0.5, -0.5)).rgb);
    float sw = fxaa_luma(scene_n(uvn + px * float2(-0.5, 0.5)).rgb);
    float se = fxaa_luma(scene_n(uvn + px * float2(0.5, 0.5)).rgb);
    float hi = max(max(nw, ne), max(max(sw, se), m));
    float lo = min(min(nw, ne), min(min(sw, se), m));
    if (hi - lo < max(0.05, hi * 0.125)) return c;
    float2 dir = float2((sw + se) - (nw + ne), (nw + sw) - (ne + se));
    float reduce = max((nw + ne + sw + se) * 0.03125, 1.0 / 128.0);
    dir = clamp(dir / (min(abs(dir.x), abs(dir.y)) + reduce), -8.0, 8.0) * px;
    float4 a = 0.5 * (scene_n(uvn - dir * (1.0 / 6.0)) + scene_n(uvn + dir * (1.0 / 6.0)));
    float4 b = 0.5 * a + 0.25 * (scene_n(uvn - dir * 0.5) + scene_n(uvn + dir * 0.5));
    float lb = fxaa_luma(b.rgb);
    return (lb < lo || lb > hi) ? a : b;
}
// @endif

// The scene colour `h0` to this pass's output: the remaster's tone map, the game's grade and the
// remaster's grade.
float4 finish(float4 h0, float4 tc1, float4 tc2) {
#if TONEMAP
    h0.rgb = tonemap(h0.rgb);
#endif
    float4 o = game_grade(h0, tc1, tc2);
#if TONEMAP
    o.rgb = grade(o.rgb);
#endif
    return o;
}

// @if TAA
// Temporal anti-aliasing at the internal resolution. While this pass reads its history,
// Perihelion offsets the scene's draws by a sub-pixel jitter that cycles over 8 frames
// (rsx_draw_engine.h, "Temporal history"), so each frame samples the scene at a different spot
// inside each pixel; blending each frame into the last frame's output converges on a
// supersampled image. The history is this pass's own output from the last frame, saved before
// the HUD draws, at the display's pixels. It is read where this pixel's picture was last frame:
// the engine's reprojection (fx parameters 8..10, crates/engine/src/fx_params.rs) takes the
// pixel's place and depth this frame (the scene's depth buffer, which Perihelion binds as
// rsx_scene_depth for a history pass) to last frame's screen, exact for still geometry under
// any camera turn or move. Moving things (a swinging arm, a running enemy) are read where they
// were: Perihelion's velocity twins record each moving draw's motion per pixel (rsx::velocity,
// which the engine turns on while TAA is), and that motion is used wherever it was recorded for
// the surface the depth buffer shows, the camera's reprojection elsewhere. History that still
// disagrees falls outside the colours of the pixel's 3x3 neighbourhood, a box narrowed to the
// neighbourhood's mean plus or minus 1.25 standard deviations (variance clipping), and is pulled
// back into it (taken on the scene's own pixels, then put through the same tone map and grade as
// the pixel, which keep the order of values), so it can't smear or ghost.
Texture2D rsx_history : register(t64);
Texture2D rsx_scene_depth : register(t60);
[[vk::binding(73, 0)]] ByteAddressBuffer rsx_velocity;
// Next frame's history, stored by this draw (Perihelion VK_FX_HISTORY_OUT): the backend needs no
// copy of the target after it, so no pass break before the HUD. A 1x1 dummy where the backend
// copies instead (a target that isn't rgba8), which the size check leaves alone.
[[vk::binding(74, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> rsx_history_out;

// The motion recorded at uv (0..1 of the screen) this frame, in history pixels, current minus
// last frame; false where none was, or where the recorded mover isn't the surface the depth
// buffer shows there (a still thing in front of it, whose pixel it doesn't own).
bool taa_velocity(float2 uv, float z, float2 hd, out float2 v) {
    v = 0;
    uint vw = rsx_velocity.Load(0u), vh = rsx_velocity.Load(4u);
    if (rsx_velocity.Load(12u) == 0u || vw == 0u || vh == 0u) return false;
    uint2 p = min(uint2(uv * float2(vw, vh)), uint2(vw - 1u, vh - 1u));
    uint m = rsx_velocity.Load(16u + (p.y * vw + p.x) * 4u);
    if (m == 0xFFFFFFFFu || abs((float)(m >> 16) / 65535.0 - z) > 0.001) return false;
    v = (float2((m >> 8) & 255u, m & 255u) - 128.0) * 0.5 * hd / float2(vw, vh);
    return true;
}

float4 taa_scene(float2 uvn) {
    return rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uvn, 0.0), 0u);
}

// The history at pixel position p, bilinear: one filtered read through the scene's sampler
// (texture 0's, bilinear: this pass scales the scene to the display with it), where four loads
// and the weights by hand took four. Kept within the outer pixels' centres, so the sampler's
// edge mode never matters.
float3 taa_history(float2 p, float2 hd) {
    p = clamp(p, 0.5, hd - 0.5);
    return rsx_history.SampleLevel(rsx_samp[0], p / hd, 0.0).rgb;
}

// `o` is the pixel in the space the history is in: the scene's own colour where this draw
// stores the history itself (`lin`, rsx_history_out bound), so the box needs no finish (one a
// pixel, after, where it took four); else the finished colour, as the copied target holds.
float4 taa(float4 o, float2 pos, float2 uvn, float4 tc1, float4 tc2, bool lin) {
    float2 hd; rsx_history.GetDimensions(hd.x, hd.y);
    if (hd.x < 2.0) return o;   // the first frame, or the target changed size
    if (rsx_fx_params[11].x < -0.5) return o;   // a cut: nothing of last frame belongs here
    // Where this pixel was last frame, in the history's pixels: by its own recorded motion, else
    // by the camera's.
    float2 prev = pos;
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
        // Recorded motion comes in half pixels of the velocity buffer (0.67 history pixels across
        // at 2x, where the scene is 1920 wide and the history 2560): within that rounding of the
        // camera's motion, the pixel moved with the camera, and the camera's exact position
        // stops the rounding's bands (dashes on the ground, streaks on walls) showing.
        float2 vd = float2(rsx_velocity.Load(0u), rsx_velocity.Load(4u));
        if (cam && all(vd > 0.0) && all(abs(cprev - prev) <= 0.3 * hd / vd)) prev = cprev;   // no size, no snap
        if (any(prev < 0.0) || any(prev > hd)) return o;   // off last frame's screen
    } else if (rsx_fx_params[11].x > 0.5) {
        if (!cam) return o;   // behind last frame's camera
        prev = cprev;
        if (any(prev < 0.0) || any(prev > hd)) return o;   // off last frame's screen
    }
    float2 sz; rsx_tex[0].GetDimensions(sz.x, sz.y);
    float2 px = 1.0 / sz;
    // The pixel's 3x3 neighbourhood: its range, narrowed to its mean +- 1.25 deviations.
    // The centre is the pixel itself where `o` is still the scene's colour (the same read).
    float3 c = lin ? o.rgb : taa_scene(uvn).rgb, lo = c, hi = c, m1 = c, m2 = c * c;
    [unroll] for (int i = 0; i < 8; i++) {
        int k = i < 4 ? i : i + 1;
        float2 d = float2(k % 3 - 1, k / 3 - 1);
        float3 s = taa_scene(uvn + d * px).rgb;
        lo = min(lo, s); hi = max(hi, s);
        m1 += s; m2 += s * s;
    }
    m1 /= 9.0;
    float3 sd = sqrt(max(m2 / 9.0 - m1 * m1, 0.0));
    // A pixel whose colour changed a lot since last frame is likely something the reprojection
    // misses: a mover with no recorded motion, or background a moving thing has just uncovered
    // (its own recorded motion lands on history where the mover still was). Its box closes in
    // on the mean and its history weighs less, so a swinging limb doesn't drag last frame's
    // colours along. Where the reprojection is right, history agrees and nothing changes.
    float3 hr = taa_history(prev, hd);
    float3 fm = m1;
    if (!lin) fm = finish(float4(m1, 1.0), tc1, tc2).rgb;
    float change = saturate(length(hr - o.rgb) / (length(fm) + 0.05) * 2.0 - 0.5);
    sd *= lerp(1.25, 0.5, change);
    lo = max(lo, m1 - sd); hi = min(hi, m1 + sd);
    float3 flo = lo, fhi = hi;
    if (!lin) { flo = finish(float4(lo, 1.0), tc1, tc2).rgb; fhi = finish(float4(hi, 1.0), tc1, tc2).rgb; }
    float3 h = clamp(hr, min(flo, fhi), max(flo, fhi));
    return float4(lerp(h, o.rgb, lerp(0.125, 0.4, change)), o.a);
}
// @endif

// @if HIT_FX
// A hit on the hero: for a moment the picture's edges darken and redden and its colours split
// towards the edges (chromatic aberration), fading over 0.6 s (fx parameter 1.x, from the
// engine). Nothing while it is 0. The split grows with the distance from the centre measured in
// 16:9 widths (fx parameter 11.y, the picture's width over 16:9), so a wider screen's middle
// splits as 16:9 did and its far sides don't split many times more.
float4 hit_fx(float4 h0, float2 uv, float4 tc1, float4 tc2) {
    float hit = rsx_fx_params[1].x;
    if (hit <= 0.001) return h0;
    float2 sz; rsx_tex[0].GetDimensions(sz.x, sz.y);
    float2 uvn = uv * fp_texp[0].xy;
    float2 d = uvn - 0.5;
    float wk = max(rsx_fx_params[11].y, 1.0);
    float2 da = d * float2(wk, 1.0);
    float2 off = da * dot(da, da) * 0.025 * hit / float2(wk, 1.0);
    h0.r = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uvn + off, 0.0), 0u).r;
    h0.b = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], uvn - off, 0.0), 0u).b;
    float vig = smoothstep(0.15, 0.75, length(d * float2(sz.x / sz.y, 1.0)));
    h0.rgb = lerp(h0.rgb, h0.rgb * float3(0.8, 0.25, 0.25), vig * hit * 0.6);
    return h0;
}
// @endif

// HDR highlights (Perihelion VK_FX_HDR_GAIN): with HDR output, this pass stores its picture before
// the HUD and how far each pixel goes past paper white, as a share of the display's headroom, for
// the presentation pass; HUD pixels, which no longer match the picture, stay at paper white. The
// share comes from the scene's own light: its encoded brightest channel spread back out as the
// tone map does (x / (1 - 0.75 x), the game's white at 4) and ramped from 1 to 4, so mid-tones
// stay as in SDR and only what the game drew near or at white (sky, emissives, explosions) rises.
// A 1x1 dummy in SDR, which the size check leaves alone.
[[vk::binding(81, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> rsx_hdr_gain;
float4 hdr_out(float4 o, float4 h0, float2 pos) {
    uint2 hp = uint2(pos), hs;
    rsx_hdr_gain.GetDimensions(hs.x, hs.y);
    if (hs.x > 1u && all(hp < hs)) {
        float me = max(h0.r, max(h0.g, h0.b));
        float m = me * me;
        float light = m / max(1.0 - 0.75 * m, 0.25);
        rsx_hdr_gain[hp] = float4(saturate(o.rgb), smoothstep(1.0, 4.0, light));
    }
    return o;
}
// @if CUTSCENE_FRAME
// In-game cutscenes in the game's own 16:9 frame on a wider or taller screen. The 3D view is
// widened Hor+ (or Vert+, crates/engine/src/aspect.rs), so its middle 16:9 shows exactly what
// the game's own view did; black outside it frames the cutscene as the game composed it, as the
// movies are. `uv` is the pass's tc0, 0 to 1 across the display (the game draws its scene over
// the whole display with it). fx parameter 11.y is the picture's width over 16:9 (1 at 16:9, 0
// before the engine set it) and 1.y the cutscene, eased, so the bars slide in from the edges.
// Before the HUD, so subtitles and prompts stay on top.
// A pre-rendered movie (11.z) gets no bars here: it fills the whole frame and the present shows
// it in its own shape. With cutscene edge lighting (11.w) the side bars are not black but a soft
// glow of the picture's edge: the outer columns inside the 16:9 part, blurred over a tall
// window and dimmed, fading towards the screen's sides, like a TV's ambient backlight. Only bar
// pixels pay for its 12 samples.
float4 cutscene_frame(float4 o, float2 uv, float4 tc1, float4 tc2) {
    float k = rsx_fx_params[11].y, cut = rsx_fx_params[1].y;
    if (cut <= 0.001 || k <= 0.0 || abs(k - 1.0) < 1e-3 || rsx_fx_params[11].z > 0.5) return o;
    float2 h = k >= 1.0 ? float2(0.5 / k, 0.5) : float2(0.5, 0.5 * k);
    float2 edge = 0.5 - (0.5 - h) * saturate(cut);
    // The bars are placed in display units (`uv`); samples scale to texture 0's units after.
    float2 d = abs(uv - 0.5);
    if (!any(d > edge)) return o;
    if (rsx_fx_params[11].w < 0.5 || k < 1.0 || d.y > edge.y)
        return float4(0.0, 0.0, 0.0, o.a);
    float side = uv.x < 0.5 ? -1.0 : 1.0;
    float bar = max(0.5 - edge.x, 1e-4);
    float t = saturate((d.x - edge.x) / bar);
    float3 c = 0.0;
    [unroll] for (int i = 0; i < 4; i++) {
        float x = 0.5 + side * (edge.x - (0.004 + 0.012 * i) / k);
        [unroll] for (int j = -1; j <= 1; j++) {
            float y = clamp(uv.y + j * 0.12, 0.0, 1.0);
            c += rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], float2(x, y) * fp_texp[0].xy, 0.0), 0u).rgb;
        }
    }
    float4 g = finish(float4(c / 12.0, 1.0), tc1, tc2);
    float fade = (1.0 - t) * (1.0 - t) * 0.35 + 0.05;
    return float4(g.rgb * fade * saturate(cut), o.a);
}
// @endif

float4 main(PSInput input) : SV_TARGET {
#if TAA
    float4 h0 = scene(input.tc0.xy);   // TAA takes FXAA's place
#elif FXAA
    float4 h0 = fxaa(input.tc0.xy * fp_texp[0].xy);
#else
    float4 h0 = scene(input.tc0.xy);
#endif
#if HIT_FX && !TAA
    h0 = hit_fx(h0, input.tc0.xy, input.tc1, input.tc2);
#endif
#if TAA
// @if TAA
    // Where this draw stores the history (a real rsx_history_out, not the 1x1 dummy), it keeps it
    // in the scene's colour and resolves there, then finishes once; else the copied target holds
    // the finished picture and the resolve works on that, as before.
    uint2 hp = uint2(input.position.xy), hs;
    rsx_history_out.GetDimensions(hs.x, hs.y);
    const bool lin = hs.x > 1u;
    float4 o, f = (float4)0;
    if (lin) {
        float4 r = taa(h0, input.position.xy, input.tc0.xy * fp_texp[0].xy, input.tc1, input.tc2, true);
        r = (r == r) ? r : (float4)0;
        if (all(hp < hs)) rsx_history_out[hp] = saturate(r);
        o = finish(r, input.tc1, input.tc2);
    } else {
        f = finish(h0, input.tc1, input.tc2);
        o = taa(f, input.position.xy, input.tc0.xy * fp_texp[0].xy, input.tc1, input.tc2, false);
    }
// @endif
// @if HIT_FX
#if HIT_FX
    // The hit goes on after TAA, at full strength: its clamp (from the un-hit scene) would
    // otherwise pull the hit back out of the history, leaving about an eighth of it. It stays
    // out of a scene-colour history.
    if (rsx_fx_params[1].x > 0.001) {
        if (lin) f = finish(h0, input.tc1, input.tc2);
        o.rgb += finish(hit_fx(h0, input.tc0.xy, input.tc1, input.tc2), input.tc1, input.tc2).rgb - f.rgb;
    }
#endif
// @endif
    o = (o == o) ? o : (float4)0;
#else
    float4 o = finish(h0, input.tc1, input.tc2);
    o = (o == o) ? o : (float4)0;
#endif
#if CUTSCENE_FRAME
// @if CUTSCENE_FRAME
    o = cutscene_frame(o, input.tc0.xy, input.tc1, input.tc2);
// @endif
#endif
    return hdr_out(o, h0, input.position.xy);
}
