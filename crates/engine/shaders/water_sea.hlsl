// ---- Remastered main: open water (replaces 1861ca8c59b01035 and, with SEA_MASKED, 7a7837c83bfe6256) ----
// Zolar's open sea (1861ca8c59b01035; also drawn in Krell Canyon, Tombli and Gimlick): the
// game's program already refracts: two normal maps scrolling by tc2 (units 0 and 1) bend the
// scene copy it is given (unit 3, with the depth in unit 2 guarding against pulling in what is
// in front), reflect a planar reflection (unit 4) by a Fresnel lookup (unit 5), absorb by the
// water's thickness and write the normal to a second target. This main is the game's math
// written out, with: the waves steeper and a third, finer layer (unit 0 again, turned and
// scaled, riding tc2's scroll) and a long swell (unit 1 three times longer); the
// refraction bent further by the waves; shore foam where the water under the surface is thin
// and whitecaps on the steepest waves, both broken up by the fine layer; and the sun's glint
// (water_sun.hlsl). It names no frame inputs (it has its own scene copy), so it costs the
// backend no copies.
//
// SEA_MASKED: the same water with a mask (unit 13 at tc5, below c9.x discarded), a third target
// and its constants moved up by one or more (7a7837c83bfe6256, Krell Canyon and Gimlick). Its
// main is the game's program as decompiled, with the same additions.
//
// With WATER_RIPPLES both take water_touch.hlsl's ripples and impact rings, the contact taps
// reading the program's own depth (unit 2) at the unbent screen position.
// @if WATER
#define WTX(u, c) rsx_texmode(rsx_tex[u].Sample(rsx_samp[u], (c) * fp_texp[u].xy), u)
#define C(i) fp_constants[i]
struct PSOutput {
    float4 t0 : SV_TARGET0;
    float4 t1 : SV_TARGET1;
#if SEA_MASKED
    float4 t2 : SV_TARGET2;
#endif
};
#ifndef SEA_CHOP
#define SEA_CHOP 1.6        // the waves' slope over the game's
#endif
#ifndef SEA_FINE
#define SEA_FINE 0.6        // the finer third layer's slope, of the first layer's
#endif
#ifndef SEA_REFRACT
#define SEA_REFRACT 2.5     // how much further the waves bend the scene behind
#endif
#ifndef SEA_SWELL
#define SEA_SWELL 0.8       // the long swell's slope, of the first layer's
#endif
#ifndef SEA_SHORE
#define SEA_SHORE 0.8       // water this thin (view units under the surface) foams at the shore
#endif
#ifndef SEA_CAPS
#define SEA_CAPS 0.35       // whitecaps on the steepest waves, at most
#endif
#if SEA_MASKED
#define SEA_UNBENT(hp) ((hp).xyw * C(15).xyw + C(14).xyw)
#define SEA_DEPTH_K C(17)
#define SEA_LAYER C(1).x    // the first layer's slope scale
#define SEA_UP C(2).y
#else
#define SEA_UNBENT(hp) ((hp).xyw * C(12).xyw + C(11).xyw)
#define SEA_DEPTH_K C(13)
#define SEA_LAYER C(0).x
#define SEA_UP C(1).y
#endif
// A point in the frame's projective coordinates (rows a, b, c as the game's .xyw swizzle) from
// a view-space offset v (the game's order: y, x, z) plus o.
float3 sea_proj(float3 v, float4 a, float4 b, float4 c, float4 o) {
    return v.y * a.xyw + v.x * b.xyw + v.z * c.xyw + o.xyw;
}
float4 sea_at(uint u, float3 p) {
    return rsx_texmode(rsx_tex[u].Sample(rsx_samp[u], p.xy / p.z * fp_texp[u].xy), u);
}
// The finer third layer: unit 0 again, turned about 37 degrees and 2.7 times finer.
float2 sea_fine(float2 uv) {
    float2 uf = float2(0.8 * uv.x - 0.6 * uv.y, 0.6 * uv.x + 0.8 * uv.y) * 2.7 + 0.37;
    return WTX(0, uf).xy;
}
// The long swell under the game's two layers: unit 1 again, turned the other way and about
// three times longer, so it drifts at a third of the game's scroll, as a swell does. The open
// water stops reading as one short chop to the horizon.
float2 sea_swell(float2 uv) {
    float2 us = float2(0.6 * uv.x + 0.8 * uv.y, -0.8 * uv.x + 0.6 * uv.y) * 0.31 + 0.61;
    return WTX(1, us).xy;
}
// Shore foam and whitecaps (WATER_FOAM) and the glint over the game's colour `col`: `refl`
// the reflection, `at` the water's thickness, `wave` the game's wave slope, `n3` the fine
// layer, `w` the reflection's weight, `rv` the reflected view direction, `extra` foam from elsewhere.
float3 sea_finish(float3 col, float3 refl, float at, float2 wave, float2 n3, float w, float3 rv, float extra) {
    float breakup = saturate(0.5 + 0.9 * (n3.x + n3.y));
#if WATER_FOAM
    float shore = 1.0 - saturate(at / SEA_SHORE);
    float steep = length(wave) * SEA_CHOP / max(abs(SEA_UP), 1e-3);
    float caps = smoothstep(0.55, 0.95, steep) * SEA_CAPS;
#else
    float shore = 0.0, caps = 0.0;   // the game's shore
#endif
    float foam = saturate(shore * smoothstep(0.25, 0.7, breakup + 0.6 * shore) * 0.85 + caps * breakup + extra);
    float lum = dot(refl, float3(0.2126, 0.7152, 0.0722));
    col = lerp(col, float3(0.86, 0.9, 0.92) * (0.55 + 0.45 * saturate(lum * 1.5)), foam);
    return col + water_sun(rv) * (1.0 - foam) * w;
}
// @endif
// @if WATER_RIPPLES
// The scene's distance behind host pixel `px` (unbent), in the water's view units.
float sea_scene_dist(float4 pos, float2 px) {
    float4 hp = float4(px, pos.zw) * float4(fp_alpha.yw, 1.0, 1.0);
    return 1.0 / dot(sea_at(2, SEA_UNBENT(hp)), SEA_DEPTH_K);
}
// Interaction (water_touch.hlsl): `dist` the water's view distance at this pixel and `ddist`
// its screen slope, `squash` how square on it is seen. xy the slope (screen directions), z foam.
float3 sea_touch(float4 pos, float dist, float2 ddist, float squash) {
    touch_record();
    float3 r = touch_rings(pos.xy, squash);
#if WATER_WAKES
    return r + touch_wakes(pos.xy, dist, squash);
#endif
    float2 size = asfloat(rsx_fx_lights.Load2(8));
    if (size.x < 1.0 || sea_scene_dist(pos, pos.xy) - dist < SEA_SHORE) return r;   // shallow: the shore foam's
    float rpx = clamp(TOUCH_REACH * 0.9 * size.y / max(dist, 1e-3), 3.0, 96.0);
    float band = 2.0 * TOUCH_REACH / max(dist, 1e-3);
    float margin = 0.1 / max(dist, 1e-3);       // 10 cm: the plane's own depth never counts
    float rot = touch_rot();
    float2 dir = 0;
    float hit = 0, outer = 0;
    [unroll] for (uint i = 0; i < 12u; i++) {
        float2 o = touch_tap(i, rpx, rot);
        float2 q = clamp(pos.xy + o, 0.0, size - 1.0);
        float zr = sea_scene_dist(pos, q) / max(dist + dot(o, ddist), 1e-3) - 1.0;
        float w = touch_w(i, zr, band, margin);
        hit += w;
        outer += i < 8u ? w : 0.0;
        dir += w * normalize(o);
    }
    return r + touch_contact_end(dir, hit, outer, touch_time());
}
// @endif
// @if WATER

#if !SEA_MASKED
PSOutput main(PSInput input) {
#if WATER_RIPPLES
    float2 uvdx = ddx(input.tc2.xy), uvdy = ddy(input.tc2.xy);
    float2 ddist = float2(ddx(input.tc1.w), ddy(input.tc1.w));
#endif
    float2 n1 = WTX(0, input.tc2.xy).xy;
    float2 n2 = WTX(1, input.tc2.zw).xy;
    float2 n3 = sea_fine(input.tc2.xy);
    // The game's slope: the two layers over tc1's base; the remaster's steeper, plus the fine one.
    float2 wave = float2(n1.x * C(0).x + n2.x * C(3).y, n1.y * C(0).x + n2.y * C(2).y);
    float2 fine = n3 * (C(0).x * SEA_FINE) + sea_swell(input.tc2.zw) * (C(0).x * SEA_SWELL);
    float2 slope = input.tc1.xy + SEA_CHOP * wave + fine;
    float3 e = normalize(input.tc0.xyz);
    float tfoam = 0.0;
#if WATER_RIPPLES
    float3 touch = sea_touch(input.position, input.tc1.w, ddist, abs(e.y));
    slope += touch_to_map(touch.xy, uvdx, uvdy) * abs(SEA_LAYER);
    tfoam = touch.z;
#endif
    float3 n = normalize(float3(-slope.x, C(1).y, -slope.y));
    float k = input.tc1.w * C(4).x + C(4).y;
    // Refraction: the game's offset, then further along the waves' own tilt.
    float3 off = k * (C(5).xyx - n) - input.tc0.xyz;
#if WATER_REFRACT
    off.xz -= (SEA_REFRACT - 1.0) * k * float2(n.x, n.z);
#endif
    float3 pr = sea_proj(off, C(6), C(7), C(8), C(9));
    if (1.0 / dot(sea_at(2, pr), C(10)) < input.tc1.w) {   // in front of the water: not bent
        float4 hp = input.position * float4(fp_alpha.yw, 1.0, 1.0);
        pr = SEA_UNBENT(hp);
    }
    float ndv = dot(n, e);
    float thick = 1.0 / dot(sea_at(2, pr), C(13)) - input.tc1.w;
    float3 rv = n * (2.0 * ndv) - e;
    float3 refl = sea_at(4, sea_proj(rv * float3(1.0, -1.0, 1.0), C(14), C(15), C(16), C(17))).rgb;
#if RT_WATER_REFLECT
    float4 rtr = rtw_reflect(input.position.xy, input.tc1.w);
    refl = lerp(refl, rtr.rgb, rtr.a);
#endif
    float3 refr = sea_at(3, pr).rgb;
    float at = abs(thick);
    float trans = exp2(at * -C(19).w * C(20).w);
    float3 col = trans * (refr - C(21).xyz) + C(24).xyz;
    float fres = rsx_texmode(rsx_tex[5].Sample(rsx_samp[5], float2(ndv + C(22).x, input.tc1.y + C(22).x) * 0.5 * fp_texp[5].xy), 5u).x;
    float w = fres * min(abs(ndv * at * C(18).z), 1.0);
    float4 o;
    o.rgb = lerp(col, refl, w);
    o.a = dot(refl, C(23).xyz) * (1.0 - input.tc0.w);
    o.rgb = sea_finish(o.rgb, refl, at, wave, n3, w, rv, tfoam);
    PSOutput r;
    float4 o0 = rsx_srgb_enc(o);
    r.t0 = (o0 == o0) ? o0 : (float4)0;
    float4 o1 = rsx_srgb_enc(float4(n, 0.0));
    r.t1 = (o1 == o1) ? o1 : (float4)0;
    return r;
}
#else
PSOutput main(PSInput input) {
    float4 r0 = (float4)0, r1 = (float4)0, r2 = (float4)0, r3 = (float4)0, r4 = (float4)0;
    float4 h0 = (float4)0, h2 = (float4)0, h3 = (float4)0, h4 = (float4)0, h6 = (float4)0;
    float4 cc0 = (float4)0;
#if WATER_RIPPLES
    // Added: screen derivatives, before any branch or discard.
    float2 uvdx = ddx(input.tc2.xy), uvdy = ddy(input.tc2.xy);
    float2 ddist = float2(ddx(input.tc1.w), ddy(input.tc1.w));
#endif
    { float4 _v = (float4)((input.tc1).xywz); r3.xyz = _v.xyz; }
    { float4 _v = (float4)(((r3).zzzz) * ((fp_constants[0]).xxxx) + ((fp_constants[0]).yyyy)); r1.w = _v.w; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], ((input.tc2).xyzw).xy * fp_texp[0].xy), 0u)); r0.xy = _v.xy; }
    { float4 _v = (float4)(((r0).xxxy) * ((fp_constants[1]).xxxx) + ((r3).xxxy)); r0.zw = _v.zw; }
    { float4 _v = (float4)((fp_constants[2]).yyyy); h6.y = _v.y; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], ((input.tc2).zwzz).xy * fp_texp[1].xy), 1u)); r0.xy = _v.xy; }
    { float4 _v = (float4)(((r0).yyyy) * ((fp_constants[3]).yyyy) + ((r0).xyzw)); h0.w = _v.w; }
    { float4 _v = (float4)(((r0).xyzw) * ((fp_constants[4]).yyyy) + ((r0).zzzz)); h0.x = _v.x; }
    // Added: the waves steeper, the finer third layer, the long swell and the ripples.
    float2 wave = float2(h0.x, h0.w) - input.tc1.xy;
    float2 n3 = sea_fine(input.tc2.xy);
    float2 sl = input.tc1.xy + SEA_CHOP * wave + n3 * (C(1).x * SEA_FINE) + sea_swell(input.tc2.zw) * (C(1).x * SEA_SWELL);
    float tfoam = 0.0;
#if WATER_RIPPLES
    float3 touch = sea_touch(input.position, input.tc1.w, ddist, abs(normalize(input.tc0.xyz).y));
    sl += touch_to_map(touch.xy, uvdx, uvdy) * abs(SEA_LAYER);
    tfoam = touch.z;
#endif
    h0.x = sl.x;
    h0.w = sl.y;
    { float4 _v = (float4)(-((h0).xyzw)); h6.x = _v.x; }
    { float4 _v = (float4)(-((h0).wwww)); h6.z = _v.z; }
    { float4 _v = (float4)(float4(normalize(((h6).xyzw).xyz), 1.0)); h2.xyz = _v.xyz; }
    { float4 _v = (float4)((-((h2).xyzw)) + ((fp_constants[5]).xyxx)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)((input.tc0).xyzw); r0.xyzw = _v.xyzw; }
    { float4 _v = (float4)(((r1).wwww) * ((r2).xyzz) + (-((r0).xyzz))); r2.xyw = _v.xyw; }
    // Added: the refraction bent further along the waves' tilt.
#if WATER_REFRACT
    r2.x -= (SEA_REFRACT - 1.0) * r1.w * h2.x;
    r2.w -= (SEA_REFRACT - 1.0) * r1.w * h2.z;
#endif
    { float4 _v = (float4)(((r2).yyyy) * ((fp_constants[6]).xywz)); r4.xyz = _v.xyz; }
    { float4 _v = (float4)(((r2).xxxx) * ((fp_constants[7]).xywz) + ((r4).xyzw)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[13].Sample(rsx_samp[13], ((input.tc5).xyzw).xy * fp_texp[13].xy), 13u)); r0.x = _v.x; }
    { float4 _v = (float4)(float4(normalize(((input.tc0).xyzw).xyz), 1.0)); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(dot(((h2).xyzw).xyz, ((h3).xyzw).xyz)); r0.z = _v.z; }
    { float4 _v = (float4)(((r2).wwww) * ((fp_constants[8]).xywz) + ((r2).xyzw)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)((r0).zzzz) * 2.0; r2.w = _v.w; }
    { float4 _v = (float4)((float4)(((r0).xyzw) <  ((fp_constants[9]).xxxx)));
      cc0.x = _v.x;
    }
    { float4 _v = (float4)(((r2).xyzz) + ((fp_constants[10]).xyzw)); r3.xyw = _v.xyw; }
    { float4 _v = (float4)(((h2).xyzz) * ((r2).wwww) + (-((h3).xyzz))); r1.xyw = _v.xyw; }
    float3 rv = r1.xyw;                                // added: the reflected view direction
    { float4 _v = (float4)((-((r1).yyyy)) * ((fp_constants[11]).xywz)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)(((r1).xxxx) * ((fp_constants[12]).xywz) + ((r2).xyzw)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[2].Sample(rsx_samp[2], ((r3).xyzw).xy / ((r3).xyzw).w * fp_texp[2].xy), 2u)); r4.xyzw = _v.xyzw; }
    { float4 _v = (float4)(dot(((r4).xyzw), ((fp_constants[13]).xyzw))); r0.x = _v.x; }
    { float4 _v = (float4)((1.0 / ((r0).xyzw).x)); r4.x = _v.x; }
    { float4 _v = (float4)((r3).xywz); r1.xyz = _v.xyz; }
    { float4 _v = (float4)((float4)(((r4).xxxx) <  ((r3).zzzz)));
      cc0.w = _v.w;
    }
    { float4 _v = (float4)((fp_constants[14]).xywz); r4.xyz = _v.xyz; }
    { float4 _v = (float4)((((input.position * float4(fp_alpha.yw, 1.0, 1.0))).xywz) * ((fp_constants[15]).xywz) + ((r4).xyzw));
      float4 _p = (float4)((cc0).wwww != (float4)0.0);
      r1.xyz = (_p.xyz != 0.0) ? _v.xyz : r1.xyz;
    }
    { float4 _v = (float4)(((r1).wwww) * ((fp_constants[16]).xywz) + ((r2).xyzw)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[2].Sample(rsx_samp[2], ((r1).xyzz).xy / ((r1).xyzz).w * fp_texp[2].xy), 2u)); r4.xyzw = _v.xyzw; }
    { float4 _v = (float4)(dot(((r4).xyzw), ((fp_constants[17]).xyzw))); r0.x = _v.x; }
    { float4 _v = (float4)((1.0 / ((r0).xyzw).x)); r0.x = _v.x; }
    { float4 _v = (float4)(((r2).xyzw) + ((fp_constants[18]).xywz)); r2.xyz = _v.xyz; }
    { float4 _v = (float4)((-((r3).zzzz)) + ((r0).xyzw)); r0.x = _v.x; }
    float at = abs(r0.x);                              // added: the water's thickness
    if (any(cc0.xxxx != (float4)0)) discard;
    { float4 _v = (float4)(rsx_texmode(rsx_tex[3].Sample(rsx_samp[3], ((r1).xyzz).xy / ((r1).xyzz).w * fp_texp[3].xy), 3u)); r1.xyz = _v.xyz; }
    { float4 _v = (float4)(((r1).xyzw) + (-((fp_constants[19]).xyzw))); h2.xyz = _v.xyz; }
    { float4 _v = (float4)((abs((r0).xxxx)) * (-((fp_constants[20]).xyzw))); r1.w = _v.w; }
    { float4 _v = (float4)((abs((r0).xxxx)) * ((fp_constants[21]).zzzz)); h2.w = _v.w; }
    { float4 _v = (float4)(((r1).wwww) * ((fp_constants[22]).xxxx)); r0.x = _v.x; }
    { float4 _v = (float4)(exp2(((r0).xyzw).x)); h0.z = _v.z; }
    { float4 _v = (float4)(((r0).zzzz) + ((fp_constants[23]).xxxx)) / 2.0; r0.x = _v.x; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[4].Sample(rsx_samp[4], ((r2).xyzz).xy / ((r2).xyzz).w * fp_texp[4].xy), 4u)); r2.xyz = _v.xyz; }
#if RT_WATER_REFLECT
    // The planar reflection, over which the traced one goes where its rays hit (rt_water.hlsl).
    { float4 rtr = rtw_reflect(input.position.xy, input.tc1.w); r2.xyz = lerp(r2.xyz, rtr.rgb, rtr.a); }
#endif
    { float4 _v = (float4)(((h0).zzzz) * ((h2).xyzw) + ((fp_constants[24]).xyzw)); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(((r0).zzzz) * ((h2).xyzw)); h2.w = _v.w; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[5].Sample(rsx_samp[5], ((r0).xyzw).xy * fp_texp[5].xy), 5u)); r0.x = _v.x; }
    { float4 _v = (float4)(dot(((r2).xyzw).xyz, ((fp_constants[25]).xyzw).xyz)); h0.w = _v.w; }
    { float4 _v = (float4)(((r0).xxxx) * (clamp(abs((h2).xyzw), -1.0, 1.0))); h2.w = _v.w; }
    { float4 _v = (float4)(((r2).xyzw) + (-((h3).xyzw))); h2.xyz = _v.xyz; }
    { float4 _v = (float4)(((h2).wwww) * ((h2).xyzw) + ((h3).xyzw)); h0.xyz = _v.xyz; }
    { float4 _v = (float4)((-((r0).xyzw)) * ((h0).xyzw) + ((h0).xyzw)); h0.w = _v.w; }
    // Added: shore foam, whitecaps, the wake and splashes, and the sun's glint.
    h0.xyz = sea_finish(h0.xyz, r2.xyz, at, wave, n3, h2.w, rv, tfoam);
    PSOutput _out;
    float4 _o0 = rsx_srgb_enc(h0);
    _out.t0 = (_o0 == _o0) ? _o0 : (float4)0;
    float4 _o1 = rsx_srgb_enc(h4);
    _out.t1 = (_o1 == _o1) ? _o1 : (float4)0;
    float4 _o2 = rsx_srgb_enc(h6);
    _out.t2 = (_o2 == _o2) ? _o2 : (float4)0;
    return _out;
}
#endif
// @endif
