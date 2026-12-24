// Shockwave rings for the scene fog pass (scene_fog.hlsl calls shock_record and shockwave).
// @if SHOCKWAVE
// Shockwaves: a ring of bent air runs out from each big blast. A blast is a flash-light tile
// (fx_inputs.hlsl) lit in the ring's newest frame and in none of the frames of the 250 ms
// before (all the buffer keeps: a flickering thruster or fire never counts), with a weight near blast light's full strength (muzzle flashes and fires stay
// below it, or stay lit, so they don't ripple). The ring lasts longer than the buffer's 8
// frames (66 ms at 120 FPS), so the fog pass's first pixel records each blast in one of four
// slots in the buffer's shared bytes (time in ms, centre x and y as screen fractions, size 0
// to 1, 16 bytes a slot; 2640 the last frame recorded), and every pixel draws the rings from
// the slots. Two sets of slots by the frame count's parity (SHOCK_SETS): the first pixel
// carries the previous frame's set into this frame's and records there, while every pixel
// reads the previous frame's, finished at the turn between frames (no pixel can read a slot
// half written), so a ring starts a frame late. The ring pushes the scene outwards just ahead of its front and
// inwards behind it, splitting red and blue a little at the front.
#ifndef SHOCK_MS
#define SHOCK_MS 350.0          // the ring's life
#endif
#ifndef SHOCK_MIN
#define SHOCK_MIN 1500.0        // the least tile weight that makes a ring
#endif
#ifndef SHOCK_AMP
#define SHOCK_AMP 0.012         // the most the ring bends the scene, in screen heights
#endif
#define SHOCK_SET_A 2576u
#define SHOCK_SET_B 3632u
// This frame's set (cur 1) or the previous frame's (cur 0).
uint shock_set(uint cur) { return ((rsx_fx_lights.Load(0) & 1u) ^ cur ^ 1u) != 0u ? SHOCK_SET_B : SHOCK_SET_A; }
void shock_record() {
    uint now = rsx_fx_lights.Load(4);
    uint cs = shock_set(1u), ps = shock_set(0u);
    [unroll] for (uint k = 0; k < 4u; k++) rsx_fx_lights.Store4(cs + k * 16u, rsx_fx_lights.Load4(ps + k * 16u));
    uint tm[8], mk[8];
    uint ne = 8u;
    [unroll] for (uint e = 0; e < 8u; e++) {
        uint base = 272u + e * 288u;
        tm[e] = rsx_fx_lights.Load(base);
        mk[e] = rsx_fx_lights.Load(base + 60u);
        if (tm[e] != 0u && now - tm[e] < 1000u && (ne == 8u || tm[e] - tm[ne] - 1u < 0x7fffffffu)) ne = e;
    }
    if (ne == 8u || tm[ne] == rsx_fx_lights.Load(2640u)) return;
    rsx_fx_lights.Store(2640u, tm[ne]);
    uint prior = 0u;
    [unroll] for (uint q = 0; q < 8u; q++) {
        if (q != ne && tm[ne] - tm[q] - 1u < 250u) prior |= mk[q];
    }
    uint mask = mk[ne] & ~prior;
    uint nbase = 272u + ne * 288u;
    [loop] while (mask != 0u) {
        uint t = firstbitlow(mask);
        mask &= mask - 1u;
        uint4 s0 = rsx_fx_lights.Load4(nbase + 32u + t * 32u);
        float wt = (float)s0.x;
        if (wt < SHOCK_MIN) continue;
        float2 c = (float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / float2(4.0, 2.0);
        uint slot = 0u, oldest = 0u;
        [unroll] for (uint i = 0; i < 4u; i++) {
            uint age = now - rsx_fx_lights.Load(cs + i * 16u);
            if (age >= oldest) { oldest = age; slot = i; }
        }
        rsx_fx_lights.Store4(cs + slot * 16u, uint4(tm[ne], asuint(c.x), asuint(c.y), asuint(saturate(sqrt(wt / 6000.0)))));
    }
}

#ifndef FLASH_MS
#define FLASH_MS 140.0          // the blast's flash
#endif
#ifndef SPARK_MS
#define SPARK_MS 520.0          // the debris sparks' flight
#endif
#ifndef SPARKS
#define SPARKS 20u              // sparks a blast throws
#endif
float shock_hash(uint x) {
    x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; x ^= x >> 16;
    return (float)(x & 0xffffu) / 65535.0;
}

// Distance from `p` to the segment `a`..`b`.
float shock_seg(float2 p, float2 a, float2 b) {
    float2 ab = b - a;
    float h = saturate(dot(p - a, ab) / max(dot(ab, ab), 1e-8));
    return length(p - a - ab * h);
}

// The scene colour at host pixel `pos` (texture coordinates `tc0`): bent by the live rings, lit
// by each blast's flash (a warm light over the scene around it, strongest in its first frames)
// and crossed by its debris sparks (short bright streaks thrown out and falling).
float4 shockwave(float2 pos, float2 tc0, float4 h0) {
    float2 tpp = float2(ddx(tc0.x), ddy(tc0.y));   // texture 0 per pixel (before any branch)
    float2 hs; rsx_tex[1].GetDimensions(hs.x, hs.y);
    float2 su = pos / hs;
    float aspect = hs.x / hs.y;
    uint now = rsx_fx_lights.Load(4), ps = shock_set(0u);
    float2 dir = 0.0;
    float edge = 0.0, flash = 0.0, spark = 0.0;
    float px1 = 1.0 / hs.y;                        // one pixel, in screen heights
    [loop] for (uint i = 0; i < 4u; i++) {
        uint4 sl = rsx_fx_lights.Load4(ps + i * 16u);
        float age = (float)(now - sl.x);
        if (sl.x == 0u || age > SPARK_MS) continue;
        float size = asfloat(sl.w);
        float2 c = asfloat(sl.yz) * float2(aspect, 1.0);
        float2 p = su * float2(aspect, 1.0);
        float2 d = p - c;
        float dist = length(d);
        if (age <= SHOCK_MS) {
            float k = age / SHOCK_MS;
            float radius = (0.04 + 0.2 * size) * (1.0 - (1.0 - k) * (1.0 - k));
            float width = 0.012 + 0.03 * k;
            float x = (dist - radius) / width;
            float ring = saturate(1.0 - abs(x));
            ring = ring * ring * (3.0 - 2.0 * ring);
            float amp = (1.0 - k) * (1.0 - k) * (0.4 + 0.6 * size);
            float2 u = dist > 1e-4 ? d / dist : (float2)0;
            dir += u * (ring * amp * clamp(-x * 2.0, -1.0, 1.0));
            edge += ring * amp;
        }
        if (age <= FLASH_MS) {
            float f = 1.0 - age / FLASH_MS;
            float rf = 0.1 + 0.22 * size;
            flash += f * f * (0.5 + 0.5 * size) * exp(-dist * dist / (rf * rf));
        }
        float ts = age / 1000.0;                   // seconds of flight
        float reach = (0.2 + 0.5 * size) * ts + 0.6 * ts * ts + 0.02;
        if (dist > reach) continue;
        float life = 1.0 - age / SPARK_MS;
        [loop] for (uint j = 0; j < SPARKS; j++) {
            uint seed = sl.x * 31u + j * 977u;
            float ang = 6.2831853 * ((float)j + shock_hash(seed)) / (float)SPARKS;
            float v = (0.25 + 0.75 * shock_hash(seed + 1u)) * (0.2 + 0.5 * size);
            float2 v0 = float2(cos(ang), sin(ang) * 0.8 - 0.35) * v;   // thrown a little upwards
            float2 g = float2(0.0, 1.2);                               // and falling (y runs down)
            float t0 = max(ts - 0.035, 0.0);
            float2 a = c + v0 * t0 + 0.5 * g * t0 * t0;
            float2 b = c + v0 * ts + 0.5 * g * ts * ts;
            float s = shock_seg(p, a, b) / (1.3 * px1 * (hs.y / 720.0));
            float w = shock_hash(seed + 2u) < 0.75 ? 1.0 : 0.0;       // a few burn out early
            spark += saturate(1.0 - s) * life * lerp(life, 1.0, w);
        }
    }
    float4 m = h0;
    if (edge >= 1e-3) {
        float2 px = dir * (SHOCK_AMP * hs.y);
        float2 tc = tc0 + px * tpp;
        float2 dc = px * tpp * 0.3 * saturate(edge);
        m = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], tc * fp_texp[0].xy, 0.0), 0u);
        m.r = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], (tc + dc) * fp_texp[0].xy, 0.0), 0u).r;
        m.b = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], (tc - dc) * fp_texp[0].xy, 0.0), 0u).b;
    }
    const float3 warm = float3(1.0, 0.7, 0.4);
    flash = min(flash, 1.5);
    m.rgb = m.rgb * (1.0 + flash * 2.5 * warm) + flash * 0.2 * warm;
    m.rgb += min(spark, 1.5) * float3(2.2, 1.4, 0.55);
    return m;
}
// @endif
