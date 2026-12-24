// Water interaction (WATER_RIPPLES) for every water replacement (water.hlsl, water_sea.hlsl):
// ripples where something stands in the water, and rings with a burst of foam where a blast
// or a shot lands. Needs WATER (shaders.rs turns ripples off without it), and the flash-light
// buffer (fx_inputs.hlsl), which the sea, without fx_inputs, declares itself.
//
// Contact ripples: around each water pixel a ring of depth taps looks for something standing
// through the surface (Ratchet wading, an enemy, a post): scene depth just in front of the
// water's own plane there (the plane's depth carried across by its screen slope, so the bed of
// shallow water never counts). How many taps it covers says how near it is; rings run out from
// it with the frame clock. Shallow water and banks (half the ring or more) are left to the
// shore foam.
//
// Impacts: blasts and shots light flash-light tiles (fx_inputs.hlsl). The first water pixel of
// a frame (a compare-exchange on the frame count) records each tile newly lit in the newest
// ring frame and dark in the 120 ms before it into one of 4 slots in the buffer's free bytes:
// 2644 the frame count last recorded, then two sets of 4 slots (2648 and 2712, 16 bytes a slot:
// time in ms, centre x and y as screen fractions, strength 0 to 1). The frame count's parity
// picks the set written this frame: the recorder carries last frame's set over into it and
// adds, while every pixel reads last frame's (never the one being written, so no pixel sees
// a slot half stored). Bytes 2576 to 2643 are the shockwaves', 2832 up the emissive lights'.
// Each water pixel draws the slots' rings: a short train of crests running out
// over TOUCH_MS, flattened on the screen as the water is seen edge on, with a foam burst at the
// centre for its first moments.
// @if WATER_RIPPLES
#ifndef TOUCH_REACH
#define TOUCH_REACH 0.8         // how far round a contact the ripples run (view units)
#endif
#ifndef TOUCH_AMP
#define TOUCH_AMP 0.35          // the ripples' slope at the contact, in normal-map units
#endif
#ifndef TOUCH_MS
#define TOUCH_MS 1400.0         // an impact ring's life
#endif
#ifndef TOUCH_MIN
#define TOUCH_MIN 400.0         // the least flash tile weight that makes an impact ring
#endif
#define TOUCH_AT 2644u
#define TOUCH_SET_A 2648u
#define TOUCH_SET_B 2712u
// The set written in frame `fc` and the one read (last frame's).
uint touch_set(uint fc, bool written) { return ((fc & 1u) != 0u) == written ? TOUCH_SET_B : TOUCH_SET_A; }

float touch_time() { return (float)rsx_fx_lights.Load(4) * 0.001; }

// The newest ring frame's new tiles into the slots, once a frame.
void touch_record() {
    uint fc = rsx_fx_lights.Load(0);
    uint seen = rsx_fx_lights.Load(TOUCH_AT);
    if (seen == fc) return;
    uint won;
    rsx_fx_lights.InterlockedCompareExchange(TOUCH_AT, seen, fc, won);
    if (won != seen) return;
    uint cs = touch_set(fc, true), ps = touch_set(fc, false);
    [unroll] for (uint k = 0; k < 4u; k++) rsx_fx_lights.Store4(cs + k * 16u, rsx_fx_lights.Load4(ps + k * 16u));
    uint now = rsx_fx_lights.Load(4);
    uint tm[8], mk[8];
    uint ne = 8u;
    [unroll] for (uint e = 0; e < 8u; e++) {
        uint base = 272u + e * 288u;
        tm[e] = rsx_fx_lights.Load(base);
        mk[e] = rsx_fx_lights.Load(base + 60u);
        if (tm[e] != 0u && now - tm[e] < 1000u && (ne == 8u || tm[e] - tm[ne] - 1u < 0x7fffffffu)) ne = e;
    }
    if (ne == 8u) return;
    uint prior = 0u;
    [unroll] for (uint q = 0; q < 8u; q++) {
        if (q != ne && tm[ne] - tm[q] - 1u < 120u) prior |= mk[q];
    }
    uint mask = mk[ne] & ~prior;
    uint nbase = 272u + ne * 288u;
    [loop] while (mask != 0u) {
        uint t = firstbitlow(mask);
        mask &= mask - 1u;
        uint4 s0 = rsx_fx_lights.Load4(nbase + 32u + t * 32u);
        float wt = (float)s0.x;
        if (wt < TOUCH_MIN) continue;
        float2 c = (float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / float2(4.0, 2.0);
        uint slot = 0u, oldest = 0u;
        [unroll] for (uint i = 0; i < 4u; i++) {
            uint age = now - rsx_fx_lights.Load(cs + i * 16u);
            if (age >= oldest) { oldest = age; slot = i; }
        }
        rsx_fx_lights.Store4(cs + slot * 16u, uint4(tm[ne], asuint(c.x), asuint(c.y), asuint(saturate(sqrt(wt / 3000.0)))));
    }
}

// The impact rings at host pixel `pos`: xy the slope they add (screen directions, y down),
// z the foam. `squash` is how square on the water is seen (1 from above, 0 edge on).
float3 touch_rings(float2 pos, float squash) {
    float2 sz = asfloat(rsx_fx_lights.Load2(8));
    if (sz.x < 1.0) return 0;
    uint now = rsx_fx_lights.Load(4);
    float2 su = pos / sz;
    float aspect = sz.x / sz.y;
    float3 acc = 0;
    uint ps = touch_set(rsx_fx_lights.Load(0), false);
    [loop] for (uint i = 0; i < 4u; i++) {
        uint4 sl = rsx_fx_lights.Load4(ps + i * 16u);
        float age = (float)(now - sl.x);
        if (sl.x == 0u || age > TOUCH_MS) continue;
        float k = age / TOUCH_MS;
        float s = asfloat(sl.w);
        float2 d = (su - asfloat(sl.yz)) * float2(aspect, 1.0);
        d.y /= max(squash, 0.25);
        float dist = length(d);
        float reach = 0.03 + 0.12 * s;
        float front = reach * (1.0 - (1.0 - k) * (1.0 - k));
        float wl = 0.006 + 0.008 * s;                 // crest to crest, screen heights
        float x = (front - dist) / wl;                // 0 at the front, crests behind it
        float fade = (1.0 - k) * (1.0 - k) * (0.4 + 0.6 * s);
        if (x > -0.5 && x < 3.0) {
            float env = smoothstep(-0.5, 0.0, x) * saturate(1.0 - x / 3.0);
            float2 u = dist > 1e-5 ? d / dist : (float2)0;
            float wave = sin(6.2831853 * x) * env * fade;
            acc.xy += u * (wave * TOUCH_AMP * 1.5);
            acc.z += max(wave, 0.0) * 0.15;
        }
        float burst = saturate(1.0 - age / 300.0);
        float rb = 0.008 + 0.025 * s;
        acc.z += burst * burst * s * exp(-dist * dist / (rb * rb));
    }
    acc.y *= max(squash, 0.25);
    return acc;
}

// Contact taps: 8 at the reach and 4 at under half of it, turned by `rot`.
float2 touch_tap(uint i, float rpx, float rot) {
    float a = rot + (i < 8u ? (float)i * 0.7853982 : (float)(i - 8u) * 1.5707963 + 0.3926991);
    return float2(cos(a), sin(a)) * (i < 8u ? rpx : 0.45 * rpx);
}
// The taps' turn: the same for every pixel and slowly turning with the clock. Turned per pixel
// the hit count, and so the ripple, changed from one pixel to the next (a dither over the
// water); shared, it only steps at the contours round what stands in it, which read as rings.
float touch_rot() { return touch_time() * 0.9; }
// A tap's weight: scene `zr` (its distance past the water's plane there, as a fraction of the
// water's distance) in front of the plane by more than `margin` (so the plane's own depth and
// its rounding never count) and less than `band`. Outer taps 1, inner 2.
float touch_w(uint i, float zr, float band, float margin) {
    return (zr < -margin && zr > -band) ? (i < 8u ? 1.0 : 2.0) : 0.0;
}

// The contact ripple from the taps' sum: `dir` the weighted directions (in pixels' terms,
// unit offsets) of the taps that found something standing in the water, `hit` their weight
// (8 outer taps of 1, 4 inner of 2), `outer` how many outer taps hit. Half the outer ring or
// more is a bank, a cliff or a big rock rising out of the water, not something standing in it:
// no ripple (the shore foam has the banks). xy the slope (screen directions), z the foam of the
// wake close round it.
float3 touch_contact_end(float2 dir, float hit, float outer, float t) {
    if (hit <= 0.0 || outer >= 4.0) return 0;
    float near = saturate(hit / 8.0);
    float d = 1.0 - near;
    float2 away = -dir / max(length(dir), 1e-5);
    float wave = sin(6.2831853 * (d * 2.5 - t * 1.6)) * near;
    return float3(away * (wave * TOUCH_AMP), 0.5 * near * near * (0.6 + 0.4 * wave));
}

// The ripple slope `s` (screen directions, per pixel) in the normal map's terms: its texture
// coordinate's screen derivatives `dx`, `dy` (taken before any branch) carry it.
float2 touch_to_map(float2 s, float2 dx, float2 dy) {
    float2 m = s.x * dx + s.y * dy;
    float l = length(m);
    return l > 1e-8 ? m * (length(s) / l) : (float2)0;
}
// @endif
// @if WATER_WAKES
// Wakes (WATER_WAKES): the things moving through the scene this frame, from the moby bounds job
// (crates/engine/src/water_wakes.rs, uploaded at each turn by Perihelion's contacts at byte
// 6144: a count, three spare floats, then up to 32 records of 8 floats: screen position as
// pos / size, clip w, world radius, radius in screen heights, how far it moved, two spare).
// Each one at the water's depth here rings outwards from its edge while it moves, with foam
// round it (a splash when it moves fast, a shot or a dive). The depth-copy contacts stand down.
#define WAKE_AT 6144u
#ifndef WAKE_REACH
#define WAKE_REACH 6.0          // how far the wake runs, in the body's radii
#endif
float3 touch_wakes(float2 pos, float view, float squash) {
    float2 sz = asfloat(rsx_fx_lights.Load2(8));
    if (sz.x < 1.0) return 0;
    uint n = min(rsx_fx_lights.Load(WAKE_AT), 32u);
    float2 su = pos / sz;
    float aspect = sz.x / sz.y;
    float t = touch_time();
    float3 acc = 0;
    [loop] for (uint i = 0; i < n; i++) {
        float4 a = asfloat(rsx_fx_lights.Load4(WAKE_AT + 16u + i * 32u));
        float2 b = asfloat(rsx_fx_lights.Load2(WAKE_AT + 32u + i * 32u));
        float2 d = (su - a.xy) * float2(aspect, 1.0);
        d.y /= max(squash, 0.25);
        float x = length(d) / max(b.x, 1e-5);          // in the body's radii from its centre
        if (x > WAKE_REACH) continue;
        // At the water's depth here: the body's own depth, give or take its size and how far
        // out across the water this pixel is from it.
        if (abs(view - a.z) > a.w * (1.5 + x)) continue;
        float k = saturate(b.y / 0.3);                  // how fast it moves
        float e = x - 1.0;                              // radii out from its edge
        float env = smoothstep(-0.5, 0.0, e) * saturate(1.0 - e / (WAKE_REACH - 1.0));
        float wave = sin(6.2831853 * (e * 0.8 - t * 2.0)) * env * k;
        float2 u = x > 1e-4 ? normalize(d) : (float2)0;
        acc.xy += u * (wave * TOUCH_AMP);
        acc.z += saturate(1.0 - abs(e) * 1.5) * k * 0.6;
    }
    acc.y *= max(squash, 0.25);
    return acc;
}
// @endif
