// ---- Remastered main: water (replaces 80c8cafedab46bd2 and, with WATER_POOL, d73e2d05218d96cf) ----
// The game's lit water material (Krell Canyon's pools and falls): an albedo of two scrolling
// layers (units 0 and 8) and a third over the normal map's scroll (unit 9), a scrolling normal
// map (unit 1) scaled by tc3.w, baked light (unit 4 against the basis in unit 14, shadowed by
// unit 5's mask) plus the light pre-pass's buffer (unit 6, doubled), a cube-map reflection
// (unit 7, tc3..tc5 the tangent frame) tinted towards the albedo, then fog; alpha-blended into
// three targets (colour, unfogged colour, the material mask). The game's constants pick that
// path in every draw seen (c0.z, c1.zy, c3.y off; reflection on by c12.x).
//
// The remaster adds, behind the colour target's own blend:
// - a second wave layer: the normal map again, rotated, finer and scrolling across the first,
//   so the surface stops reading as one sliding texture;
// - with WATER_REFRACT, refraction: the scene behind (the colour target before the draw, t61)
//   bent by the waves, more where the water is deep, never pulling in what is in front of it
//   (off, the colour copy isn't made);
// - with WATER_FOAM, shore foam: where the scene behind is close (depth copy, t60) the water
//   whitens in broken bands driven by the waves;
// - falls keep the game's own colour and alpha: a steep sheet (Krell Canyon's falls and the
//   cascades below its pools) is the game's blue, streaked, translucent albedo, so nothing here
//   whitens it or makes it more opaque (an earlier aeration turned them grey-white and smoky);
// - Fresnel on the cube-map reflection: more of it where the water is seen edge on;
// - sun glints: the sun's mirror image in the waves (the sun from the engine's fx params), a hot core
//   and a wider sheen, where the sun reaches the water (unit 5's shadow mask; water_sun.hlsl).
// - with WATER_RIPPLES, ripples and splashes (water_touch.hlsl): rings round whatever stands in
//   the water, found in the depth copy, and round blasts and shots that land, on the slope (so
//   they bend the refraction and the reflection) and in the foam.
// The blend stays the game's (source alpha over the target): the colour written is solved so
// the blend yields the refracted mix, so the target's alpha is what the game's would be.
//
// WATER_POOL: the still-water material (Zolar's lily-pad pools, the Valkyrie Fleet): no scroll
// of its own; two normal maps (units 1 and 9) and two albedos (0 and 8) blended by a mask
// (unit 12 at tc4.w, tc5.w), the same lighting, reflection and three targets. Its main is the
// game's program as decompiled, with the shared parts added: a drifting wave layer on its
// normal (it has none: time from the fx buffer) and refraction; no foam (still, shallow water).
// @if WATER
// The decompiler's cube array cut to the units this program reads (up to 7): the full 16
// would cover t48..t63 on Metal and collide with the frame inputs at t60 and t61; Vulkan's
// binding 48 takes a shorter array.
TextureCube rsx_texcube[8] : register(t48);
#ifdef RSX_FRAGCOORD_W_IS_RCP
#define WATER_INV_W(p) ((p).w)
#else
#define WATER_INV_W(p) (1.0 / (p).w)
#endif
#define WTX(u, c) rsx_texmode(rsx_tex[u].Sample(rsx_samp[u], (c) * fp_texp[u].xy), u)
#define C(i) fp_constants[i]

struct PSOutput {
    float4 t0 : SV_TARGET0;
    float4 t1 : SV_TARGET1;
    float4 t2 : SV_TARGET2;
};

// How far the scene behind is past the water, as a fraction of the water's own distance (as
// fx_soft): 0 at the shore line, large in open water and where nothing is behind (the sky).
float water_depth_ratio(float z, int2 p) {
    float zs = rsx_scene_depth.Load(int3(p, 0)).r;
    if (zs >= 1.0) return 1e3;
    return (1.0 - z) / max(1.0 - zs, 1e-7) - 1.0;
}

// @endif
// @if WATER_REFRACT
// Refraction, solved through the game's blend (o.rgb * a + dst * (1 - a)): the colour that
// makes the result the water over the bent scene. Thin water bends little; below a third opaque
// the solve runs away, so faint water keeps the plain blend.
float4 water_refract(float4 o, float a, float2 slope, float depth, float4 pos) {
    float w = saturate(depth / 0.04);
    float2 size;
    rsx_scene_color.GetDimensions(size.x, size.y);
    int2 p = int2(pos.xy);
    int2 q = int2(clamp(pos.xy + slope * (0.03 * size.y) * w, 0.0, size - 1.0));
    if (water_depth_ratio(pos.z, q) < 0.0) q = p;   // in front of the water
    float3 dst = rsx_scene_color.Load(int3(p, 0)).rgb;
    float3 bent = rsx_scene_color.Load(int3(q, 0)).rgb;
    if (a > 0.33 && a < 1.0) o.rgb = saturate(o.rgb + (bent - dst) * (1.0 - a) / a);
    return o;
}
// @endif
// @if WATER

// Shore foam: shallow water whitens in bands the waves break up. A narrow band only: falls and
// thin sheets lie close over their rock everywhere, so a wide band would whiten them whole.
float water_foam(float depth, float2 slope) {
    float shore = 1.0 - saturate(depth / 0.015);
    float chop = saturate(length(slope) * 2.5);
    return shore * smoothstep(0.35, 0.8, chop + 0.5 * shore) * 0.8;
}

#if WATER_RIPPLES
// Interaction (water_touch.hlsl) at the water's pixel `pos`: the contact ripples from the depth
// copy plus the impact rings. `depth0` is the water's depth there (water_depth_ratio), `zdx`
// and `zdy` its plane's depth slope on screen, `squash` how square on it is seen. xy the slope
// (screen directions), z the foam.
float3 water_touch(float4 pos, float depth0, float squash, float zdx, float zdy) {
    touch_record();
    float3 r = touch_rings(pos.xy, squash);
#if WATER_WAKES
    return r + touch_wakes(pos.xy, 1.0 / max(WATER_INV_W(pos), 1e-6), squash);
#endif
    if (depth0 < 0.03) return r;                 // shallow: the shore foam's
    float2 size;
    rsx_scene_depth.GetDimensions(size.x, size.y);
    float view = 1.0 / max(WATER_INV_W(pos), 1e-6);
    float rpx = clamp(TOUCH_REACH * 0.9 * size.y / view, 3.0, 96.0);
    float band = 2.0 * TOUCH_REACH / view;       // how far in front of the plane still stands in it
    float margin = 0.1 / view;                   // 10 cm: the plane's own depth never counts
    float rot = touch_rot();
    float2 dir = 0;
    float hit = 0, outer = 0;
    [unroll] for (uint i = 0; i < 12u; i++) {
        float2 o = touch_tap(i, rpx, rot);
        int2 q = int2(clamp(pos.xy + o, 0.0, size - 1.0));
        float w = touch_w(i, water_depth_ratio(pos.z + o.x * zdx + o.y * zdy, q), band, margin);
        hit += w;
        outer += i < 8u ? w : 0.0;
        dir += w * normalize(o);
    }
    return r + touch_contact_end(dir, hit, outer, touch_time());
}
#endif

#if !WATER_POOL
PSOutput main(PSInput input) {
    float t = C(8).x;
    float2 uv = input.tc0.xy;
#if WATER_RIPPLES
    // Screen derivatives, before any branch: the map's coordinate and the plane's depth.
    float2 uvdx = ddx(uv), uvdy = ddy(uv);
    float zdx = ddx(input.position.z), zdy = ddy(input.position.z);
#endif
    float4 mask = WTX(2, uv);
    float4 l8 = WTX(8, uv + float2(0.0, C(9).x * t));
    float4 l0 = WTX(0, uv + float2(0.0, C(10).x * t));
    float4 alb = lerp(l0, l8, l8.w);
    float2 uvn = uv + float2(0.0, C(11).x * t);
    float3 n1 = WTX(1, uvn).xyz;
    float4 l9 = WTX(9, uvn);
    alb = lerp(alb, l9, l9.w);

    // The second wave layer: rotated by about 37 degrees, 1.7 times finer, drifting across.
    float2 uv2 = float2(0.8 * uv.x - 0.6 * uv.y, 0.6 * uv.x + 0.8 * uv.y) * 1.7
        + float2(0.45, -0.6) * C(11).x * t;
    float3 n2 = WTX(1, uv2).xyz;
    float3 nm = (n1 + 0.85 * n2) / 1.85;               // in the map's own encoding
    float mid = ((uint)fp_texp[1].w & 1u) != 0u ? 0.0 : 0.5;
    float2 slope = (n1.xy - mid) + 0.85 * (n2.xy - mid);   // signed, both layers
    float depth = water_depth_ratio(input.position.z, int2(input.position.xy));
#if WATER_RIPPLES
    float3 touch = water_touch(input.position, depth, abs(normalize(input.tc2.xyz).z), zdx, zdy);
    float2 ts = touch_to_map(touch.xy, uvdx, uvdy);
    slope += ts;
    nm.xy += ts / 1.85;
#endif
    float3 n =float3((nm.xy - mid) * 1.3 + mid, nm.z) * float3(input.tc3.w, input.tc3.w, 1.0);   // waves 30% steeper

    // The game's lighting.
    float3 basis = WTX(14, input.tc0.zw).xyz;
    float3 bake = WTX(4, input.tc0.zw).xyz * (input.tc1.z * dot(n, basis));
    float lum = dot(bake, C(13).xyz);
    float2 spos = input.position.xy * fp_alpha.yw;
    float sh = WTX(5, spos).z;
    float lit = saturate(((lum - C(14).w) * sh + C(15).w) / lum);
    float4 lb = WTX(6, spos) * C(17).x;
    float3 light = bake * lit + lb.xyz + mask.z;
    float3 col = alb.xyz * light;
    float alpha = alb.w * input.tc1.y;
    float add_a = C(16).x;

    float3 glint = 0.0;
    if (C(12).x != 0.0) {
        float3 v = normalize(input.tc2.xyz);
        float d = 2.0 * dot(n, -v);
        float3 r = -(n * d + v);
        float iw = WATER_INV_W(input.position);
        float3 rw = r.y * (input.tc5 * iw).xyz + r.x * (input.tc4 * iw).xyz + r.z * (input.tc3 * iw).xyz;
        float4 cube = rsx_texmode(rsx_texcube[7].Sample(rsx_samp[7], rw), 7u);
#if RT_WATER_REFLECT
        // The traced reflection over the cube map where its rays hit (rt_water.hlsl), before the
        // game's tint and mask.
        float4 rtr = rtw_reflect(input.position.xy, 1.0 / max(WATER_INV_W(input.position), 1e-6));
        cube.xyz = lerp(cube.xyz, rtr.rgb, rtr.a);
#endif
        float3 refl = cube.xyz * max(cube.w + C(21).z, C(22).x) + lb.w * C(24).w;
        refl *= (alb.xyz - C(19).xyz) * C(20).w + C(20).xyz;
        refl *= input.tc2.w * mask.x * alpha;
        // Added: Fresnel (water seen edge on mirrors more; the game's reflection is flat), as
        // on the pools: up to 3 times at grazing, unchanged seen from above.
        refl *= 1.0 + 2.0 * pow(1.0 - saturate(abs(dot(normalize(n), v))), 5.0);
        col += refl;
        add_a = alpha > 0.0 ? dot(refl, C(27).xyz) : C(23).x;
        glint = water_sun(rw) * sh;
    }

    // Shore foam, brightening the water towards its light rather than replacing it.
    float foam = 0.0;
#if WATER_FOAM
    foam = water_foam(depth, slope);
#endif
#if WATER_RIPPLES
    foam = saturate(foam + touch.z);
#endif
    float3 col_game = col;
    col = lerp(col, col * 0.6 + light * 0.45, foam);
    col += glint;

    float3 fogged = lerp(col, C(34).xyz, saturate(input.tc1.w));
    float a = saturate(max(alpha + add_a, foam * 0.5));
    a = saturate(a + dot(glint, (float3)0.1));
    float4 o = rsx_srgb_enc(float4(fogged, a));

#if WATER_REFRACT
    o = water_refract(o, a, slope, depth, input.position);
#endif

    PSOutput r;
    r.t0 = (o == o) ? o : (float4)0;
    float4 o1 = rsx_srgb_enc(float4(col_game, lb.w));
    r.t1 = (o1 == o1) ? o1 : (float4)0;
    float4 o2 = rsx_srgb_enc(float4(mask.x, input.tc3.w, mask.z, mask.w));
    r.t2 = (o2 == o2) ? o2 : (float4)0;
    return r;
}
#else
PSOutput main(PSInput input) {
    float4 r1 = (float4)0;
    float4 h0 = (float4)0, h1 = (float4)0, h2 = (float4)0, h3 = (float4)0, h4 = (float4)0, h5 = (float4)0, h6 = (float4)0, h7 = (float4)0;
    float4 cc0 = (float4)0; float4 cc1 = (float4)0;
#if WATER_RIPPLES
    // Added: screen derivatives, before any branch (the map's coordinate, the plane's depth).
    float2 uvdx = ddx(input.tc0.xy), uvdy = ddy(input.tc0.xy);
    float zdx = ddx(input.position.z), zdy = ddy(input.position.z);
#endif
    { float4 _v = (float4)((input.tc4).xyzw); h1.xyzw = _v.xyzw; }
    { float4 _v = (float4)((h1).wwww); h2.x = _v.x; }
    { float4 _v = (float4)((input.tc5).xyzw); h4.xyzw = _v.xyzw; }
    { float4 _v = (float4)((h4).wwww); h2.y = _v.y; }
    { float4 _v = (float4)((input.tc1).xyzz); h0.xyw = _v.xyw; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[9].Sample(rsx_samp[9], ((input.tc0).xyzw).xy * fp_texp[9].xy), 9u)); h7.xyz = _v.xyz; }
    { float4 _v = (float4)(float4(normalize(((input.tc2).xyzw).xyz), 1.0)); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[12].Sample(rsx_samp[12], ((h2).xyzw).xy * fp_texp[12].xy), 12u)); h2.x = _v.x; }
    { float4 _v = (float4)(((h2).xxxx) * ((h0).xyzw)); h6.y = _v.y; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], ((input.tc0).xyzw).xy * fp_texp[1].xy), 1u)); h2.xyz = _v.xyz; }
    { float4 _v = (float4)(((h7).xyzw) + (-((h2).xyzw))); h7.xyz = _v.xyz; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[10].Sample(rsx_samp[10], ((input.tc0).xyzw).xy * fp_texp[10].xy), 10u)); h6.xz = _v.xz; }
    { float4 _v = (float4)(((h6).yyyy) * ((h7).xyzw) + ((h2).xyzw)); h5.xyz = _v.xyz; }
    // Added: a drifting wave layer (the normal map again, rotated and finer, in two directions).
    float wt = (float)rsx_fx_lights.Load(4) * 0.001;
    float2 wuv = input.tc0.xy;
    float2 wa = float2(0.8 * wuv.x - 0.6 * wuv.y, 0.6 * wuv.x + 0.8 * wuv.y) * 1.7 + float2(0.03, -0.04) * wt;
    float2 wb = float2(0.6 * wuv.x + 0.8 * wuv.y, -0.8 * wuv.x + 0.6 * wuv.y) * 2.3 + float2(-0.035, -0.02) * wt;
    float wmid = ((uint)fp_texp[1].w & 1u) != 0u ? 0.0 : 0.5;
    float2 wslope = (WTX(1, wa).xy - wmid) + 0.7 * (WTX(1, wb).xy - wmid);
    h5.xy += 0.8 * wslope;
    float depth = water_depth_ratio(input.position.z, int2(input.position.xy));
#if WATER_RIPPLES
    // Added: ripples from what stands in the pool and from impacts (water_touch.hlsl).
    float3 touch = water_touch(input.position, depth, abs(normalize(input.tc2.xyz).z), zdx, zdy);
    h5.xy += touch_to_map(touch.xy, uvdx, uvdy);
#endif
    { float4 _v = (float4)((input.tc3).xyzw); h2.xyzw = _v.xyzw; }
    { float4 _v = (float4)(((h5).xyzw) * ((h2).wwww)); h5.xy = _v.xy; }
    { float4 _v = (float4)(float4(normalize(((h5).xyzw).xyz), 1.0)); h5.xyz = _v.xyz; }
    { float4 _v = (float4)(dot(((h5).xyzw).xyz, (-((h3).xyzw)).xyz)) * 2.0; h2.w = _v.w; }
    { float4 _v = (float4)((-((h5).xyzw)) * ((h2).wwww) + (-((h3).xyzw))); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(((h4).xyzw) * ((h3).yyyy)); h4.xyz = _v.xyz; }
    { float4 _v = (float4)((r1).xyzw); r1.z = _v.z; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[8].Sample(rsx_samp[8], ((input.tc0).xyzw).xy * fp_texp[8].xy), 8u)); h7.xyz = _v.xyz; }
    { float4 _v = (float4)(((h1).xyzz) * ((h3).xxxx) + ((h4).xyzz)); h3.xyw = _v.xyw; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], ((input.tc0).xyzw).xy * fp_texp[0].xy), 0u)); h1.xyz = _v.xyz; }
    { float4 _v = (float4)(((h2).xyzw) * ((h3).zzzz) + ((h3).xywz)); h2.xyz = _v.xyz; }
    float3 rwp = h2.xyz;                               // added: the reflected direction, world
    { float4 _v = (float4)(rsx_texmode(rsx_texcube[7].Sample(rsx_samp[7], ((h2).xyzw).xyz), 7u)); r1.xyzw = _v.xyzw; }
    { float4 _v = (float4)(((h7).xyzw) + (-((h1).xyzw))); h7.xyz = _v.xyz; }
    { float4 _v = (float4)(((h6).yyyy) * ((h7).xyzw) + ((h1).xyzw)); h1.xyz = _v.xyz; }
    { float4 _v = (float4)(((h1).xyzw) * ((h0).xxxx)); h0.xyz = _v.xyz; }
    { float4 _v = (float4)(((r1).xyzw) + ((fp_constants[0]).zzzz)); h5.w = _v.w; }
    { float4 _v = (float4)((fp_constants[1]).xyzw); h1.xyzw = _v.xyzw; }
    { float4 _v = (float4)((-((h1).xyzw)) + ((fp_constants[2]).xyzw)); h1.xyzw = _v.xyzw; }
    { float4 _v = (float4)(max(((h5).xyzw), ((fp_constants[3]).xxxx))); h5.w = _v.w; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[6].Sample(rsx_samp[6], (((input.position * float4(fp_alpha.yw, 1.0, 1.0))).xyzw).xy * fp_texp[6].xy), 6u)); h4.xyzw = _v.xyzw; }
    { float4 _v = (float4)(((r1).xyzw) * ((h5).wwww)); h2.xyz = _v.xyz; }
    // Added: Fresnel on the reflection (grazing water mirrors; the game's is flat).
    h2.xyz *= 1.0 + 3.0 * pow(1.0 - saturate(abs(dot(h5.xyz, normalize(input.tc2.xyz)))), 5.0);
    { float4 _v = (float4)(rsx_texmode(rsx_tex[2].Sample(rsx_samp[2], ((input.tc0).xyzw).xy * fp_texp[2].xy), 2u)); h7.xz = _v.xz; }
    { float4 _v = (float4)(((h6).yyyy) * ((h1).xyzw) + ((fp_constants[4]).xyzw)); h1.xyzw = _v.xyzw; }
    { float4 _v = (float4)(((h6).xzxz) + (-((h7).xzxz))); h6.zw = _v.zw; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[14].Sample(rsx_samp[14], ((input.tc0).zwzz).xy * fp_texp[14].xy), 14u)); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(dot(((h5).xyzw).xyz, ((h3).xyzw).xyz)); h2.w = _v.w; }
    { float4 _v = (float4)(((h4).xyzw) * ((fp_constants[5]).xxxx)); h4.xyzw = _v.xyzw; }
    { float4 _v = (float4)(((h4).wwww) * ((fp_constants[6]).wwww) + ((h2).xyzw)); h2.xyz = _v.xyz; }
    { float4 _v = (float4)(((h0).xyzw) * ((h2).xyzw)); h2.w = _v.w; }
    { float4 _v = (float4)(((h0).xyzw) + (-((h1).xyzw))); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(((h1).wwww) * ((h3).xyzw) + ((h1).xyzw)); h1.xyz = _v.xyz; }
    { float4 _v = (float4)(((h6).yyyy) * ((h6).xyzw) + ((h7).xzxz)); h5.zw = _v.zw; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[4].Sample(rsx_samp[4], ((input.tc0).zwzz).xy * fp_texp[4].xy), 4u)); h3.xyz = _v.xyz; }
    { float4 _v = (float4)(((h2).xyzw) * ((h1).xyzw)); h2.xyz = _v.xyz; }
    { float4 _v = (float4)(((h3).xyzw) * ((h2).wwww)); h3.xyz = _v.xyz; }
    { float4 _v = (float4)((input.tc2).xyzw); h0.w = _v.w; }
    { float4 _v = (float4)(((h5).zzzz) * ((h0).xyzw)); h3.w = _v.w; }
    { float4 _v = (float4)(dot(((h3).xyzw).xyz, ((fp_constants[7]).xyzw).xyz)); h2.w = _v.w; }
    { float4 _v = (float4)(((h2).xyzw) + (-((fp_constants[8]).xyzw))); h0.w = _v.w; }
    { float4 _v = (float4)(rsx_texmode(rsx_tex[5].Sample(rsx_samp[5], (((input.position * float4(fp_alpha.yw, 1.0, 1.0))).xyzw).xy * fp_texp[5].xy), 5u)); h1.z = _v.z; }
    float shp = h1.z;                                  // added: the sun's shadow mask
    { float4 _v = (float4)(((h0).xyzw) * ((h1).zzzz) + ((fp_constants[9]).xyzw)); h0.w = _v.w; }
    { float4 _v = (float4)(((h2).xyzw) * ((h3).wwww)); h1.xyz = _v.xyz; }
    { float4 _v = (float4)(((h0).xyzw) / ((h2).wwww).x); _v = saturate(_v); h1.w = _v.w; }
    { float4 _v = (float4)(dot(((h1).xyzw).xyz, ((fp_constants[10]).xyzw).xyz)); h0.w = _v.w; }
    { float4 _v = (float4)(((h3).xyzw) * ((h1).wwww) + ((h4).xyzw)); h2.xyz = _v.xyz; }
    { float4 _v = (float4)(((h5).xyzw) + ((h0).xyzw)); h0.w = _v.w; }
    { float4 _v = (float4)(((h2).xyzw) + ((h5).wwww)); h2.xyz = _v.xyz; }
    { float4 _v = (float4)(((h0).xyzw) * ((h2).xyzw) + ((h1).xyzw)); h0.xyz = _v.xyz; }
    // Added: refraction (the slope: the wave-bent normal's tangent part). No shore foam: these
    // pools are a thin sheet over the ground, shallow everywhere, and still water doesn't foam.
    float2 slope = h5.xy;
    // Added: the sun's glints where it reaches the pool (unit 5's mask, sampled above).
    float3 glint = water_sun(rwp) * shp;
    h0.xyz += glint;
    h0.w = saturate(h0.w + dot(glint, (float3)0.1));
#if WATER_RIPPLES
    // Added: the foam of a wake or a splash, lightening the pool and making it more opaque.
    float tf = saturate(touch.z);
    h0.xyz = lerp(h0.xyz, h0.xyz * 0.5 + 0.45, tf * 0.8);
    h0.w = saturate(max(h0.w, tf * 0.5));
#endif
    PSOutput r;
    float4 o = rsx_srgb_enc(h0);
#if WATER_REFRACT
    o = water_refract(o, h0.w, slope, depth, input.position);
#endif
    r.t0 = (o == o) ? o : (float4)0;
    float4 o1 = rsx_srgb_enc(h4);
    r.t1 = (o1 == o1) ? o1 : (float4)0;
    float4 o2 = rsx_srgb_enc(h6);
    r.t2 = (o2 == o2) ? o2 : (float4)0;
    return r;
}
#endif
// @endif
