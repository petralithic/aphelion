// @if BLAST_VOL DEBRIS IMPACTS BLAST_HEAT WEAPON_FIRE
// Explosions and weapon fire in the world, for the scene fog pass (scene_fog.hlsl calls
// bfx_record from its first pixel and blast_fx from every pixel, before the fog).
//
// A blast is a flash-light tile (fx_inputs.hlsl) lit in the ring's newest frame and in none of
// the 250 ms before, as for the shockwave. The first pixel finds it on screen, reads the depth
// there and keeps it in world space (rsx_fx_params 4..6, the view to world rows), so it stays put
// while the camera moves: big blasts (weight from BFX_BIG, as the shockwave's) in one of three
// slots for a smoke and fire volume and debris, smaller fresh flashes (shots landing) in one of
// four for sparks and a scorch mark. Each slot keeps the blast's radius in world units, measured
// from its size on screen at its depth, and everything below is scaled by it, so no world unit
// is assumed. Two sets by the frame count's parity, as the shockwave's: the first pixel carries
// the previous frame's set into this frame's and records there, every pixel reads the previous
// frame's. Bytes 3696 to 3887 and 3888 to 4079 (192 each: three 32-byte blasts, time, radius,
// centre xyz, size, frame count; then four 24-byte impacts, time, centre xyz, radius), 4080 the last ring
// frame recorded. Nothing is recorded before the engine has the view to world rows (a replay
// without RSX_FX_VIEW). The ring is filled by the particles' flash lights, so these need one of
// blast light, fire light, lit smoke or shockwaves on (all are in Remastered).
#ifndef BFX_BIG
#define BFX_BIG 1500.0          // the least tile weight of a big blast
#endif
#ifndef BFX_HIT
#define BFX_HIT 150.0           // the least tile weight of an impact
#endif
#ifndef BFX_HIT_NEAR
#define BFX_HIT_NEAR 6.0        // flashes nearer than this (world units) are the hero's muzzle, not impacts
#endif
#define BFX_SET_A 3696u
#define BFX_SET_B 3888u
#define BFX_LAST 4080u
#define BFX_BIGS 3u
#define BFX_HITS 4u
uint bfx_set(uint cur) { return ((rsx_fx_lights.Load(0) & 1u) ^ cur ^ 1u) != 0u ? BFX_SET_B : BFX_SET_A; }
uint bfx_big(uint set, uint i) { return set + i * 32u; }
#ifndef BFX_MAX_FRAMES
#define BFX_MAX_FRAMES 600u     // a blast slot ends after this many frames even if the clock stops
#endif
// Whether the big blast at `at` (`q0` its first 16 bytes) is under `life` ms old, and its age.
// A slot ends by the clock or, should the clock stop or jump back, by the frame count; one with
// a radius that is not a positive finite number never draws.
bool bfx_live(uint at, uint4 q0, float life, out float age) {
    age = (float)(rsx_fx_lights.Load(4) - q0.x);
    float r0 = asfloat(q0.y);
    return q0.x != 0u && age <= life && rsx_fx_lights.Load(0) - rsx_fx_lights.Load(at + 24u) < BFX_MAX_FRAMES
        && isfinite(r0) && r0 > 0.0;
}
uint bfx_hit(uint set, uint i) { return set + 96u + i * 24u; }

#if WEAPON_FIRE
// The hero's weapon fire: a fresh flash nearer than BFX_HIT_NEAR (the muzzle) is kept in world
// space with its colour (the weapon's own flash), and lights the surfaces around it for its
// weapon's life (muz_profile). Two 48-byte sets by the frame count's parity in the buffer's
// kept half, after the merged emissive lights (scene_fog.hlsl EMIT_END): time, frame count,
// weight, spare; world position, spare; colour, spare. The first pixel carries the previous
// frame's set into this frame's and records there, while every pixel reads the previous
// frame's, so no pixel races with the writer.
#define MUZ_AT 5216u
#define MUZ_STRIDE 48u
#define MUZ_END 5312u
#ifndef MUZ_MIN
#define MUZ_MIN 30.0            // the least tile weight of a muzzle flash
#endif
#ifndef MUZ_GAIN
#define MUZ_GAIN 1.0
#endif
bool muz_ok() { uint n; rsx_fx_lights.GetDimensions(n); return n >= MUZ_END; }
uint muz_set(uint cur) { return MUZ_AT + ((rsx_fx_lights.Load(0) & 1u) ^ cur ^ 1u) * MUZ_STRIDE; }
// Strength, range (world units) and life (ms) of each weapon's flash, by the game's weapon id
// (rsx_fx_params[12].x - 1; crates/engine/src/ds_weapons.rs): heavy guns flash big and long,
// rapid ones short, and the wrench, gadgets and the Omnisoaker not at all.
static const float3 MUZ_PROFILE[23] = {
    float3(0.0, 0.0, 1.0),      // 0 Omniwrench
    float3(0.0, 0.0, 1.0),      // 1 Time Bomb
    float3(0.6, 4.0, 80.0),     // 2 Mr. Zurkon
    float3(0.8, 5.0, 70.0),     // 3 Buzz Blades
    float3(2.6, 10.0, 160.0),   // 4 Negotiator
    float3(1.6, 8.0, 130.0),    // 5 Sonic Eruptor
    float3(1.4, 7.0, 110.0),    // 6 Mag-Net Launcher
    float3(0.8, 5.0, 90.0),     // 7 Cryomine Glove
    float3(2.4, 9.0, 120.0),    // 8 Plasma Striker
    float3(1.0, 6.0, 100.0),    // 9 Dynamo of Doom
    float3(2.0, 9.0, 160.0),    // 10 Rift Inducer 5000
    float3(0.9, 5.0, 90.0),     // 11 Tesla Spikes
    float3(1.0, 6.0, 110.0),    // 12 Groovitron Glove
    float3(0.6, 4.0, 80.0),     // 13 Chimp-o-Matic
    float3(1.6, 8.0, 60.0),     // 14 RYNO V
    float3(1.0, 6.0, 90.0),     // 15 Spiral of Death
    float3(1.2, 6.0, 70.0),     // 16 Constructo Pistol
    float3(0.8, 5.0, 90.0),     // 17 Constructo Bomb
    float3(2.4, 9.0, 140.0),    // 18 Constructo Shotgun
    float3(0.0, 0.0, 1.0),      // 19 Swingshot
    float3(0.0, 0.0, 1.0),      // 20 Omnisoaker
    float3(0.0, 0.0, 1.0),      // 21 Hoverboots
    float3(0.8, 5.0, 80.0)      // 22 Booper
};
// The weapon in hand's profile: a middling flash when the engine has not said (a replay, an
// older Perihelion) or for an id past the table.
float3 muz_profile() {
    uint id = (uint)(rsx_fx_params[12].x + 0.5);
    return id == 0u || id > 23u ? float3(1.2, 6.0, 100.0) : MUZ_PROFILE[id - 1u];
}
// The live muzzle flash: its world position (xyz) and age in ms (w), or w < 0 for none.
float4 muz_live(out float3 c) {
    c = (float3)0.0;
    if (!muz_ok()) return float4(0.0, 0.0, 0.0, -1.0);
    uint ps = muz_set(0u);
    uint4 q0 = rsx_fx_lights.Load4(ps);
    float age = (float)(rsx_fx_lights.Load(4) - q0.x);
    uint fc = rsx_fx_lights.Load(0);
    if (q0.x == 0u || q0.y == fc || fc - q0.y > 60u || age > muz_profile().z) return float4(0.0, 0.0, 0.0, -1.0);
    c = asfloat(rsx_fx_lights.Load3(ps + 32u));
    return float4(asfloat(rsx_fx_lights.Load3(ps + 16u)), age);
}
#endif

bool bfx_world() { return dot(rsx_fx_params[4].xyz, rsx_fx_params[4].xyz) > 0.5; }
// Whether any blast or impact in the previous frame's set can still draw: the same answer at every
// pixel (all read the same words), so the pass skips the volume, debris and impacts outright on
// the frames without one, most of them.
bool bfx_any() {
    uint ps = bfx_set(0u), now = rsx_fx_lights.Load(4), fc = rsx_fx_lights.Load(0);
    bool any = false;
    [unroll] for (uint i = 0; i < BFX_BIGS; i++) {
        uint at = bfx_big(ps, i), t = rsx_fx_lights.Load(at);
        any = any || (t != 0u && now - t <= 2600u /* BVOL_MS, over DEB_MS */ && fc - rsx_fx_lights.Load(at + 24u) < BFX_MAX_FRAMES);
    }
    [unroll] for (uint i = 0; i < BFX_HITS; i++) {
        uint t = rsx_fx_lights.Load(bfx_hit(ps, i));
        any = any || (t != 0u && now - t <= 7000u);   // HIT_MS
    }
#if WEAPON_FIRE
    float3 mc;
    any = any || muz_live(mc).w >= 0.0;
#endif
    return any;
}
// The axis signs from the pass's view position p to the game's view space (as wet_s).
float3 bfx_s(float3 ray) {
    float sz = ray.z < 0.0 ? -1.0 : 1.0;
    float2 uv = ray.xy / ray.z;
    return float3(ddx_fine(uv.x) < 0.0 ? sz : -sz, ddy_fine(uv.y) < 0.0 ? sz : -sz, sz);
}
float3 bfx_cam() { return float3(rsx_fx_params[4].w, rsx_fx_params[5].w, rsx_fx_params[6].w); }
// A direction from p space to world and back (the rows are a rotation).
float3 bfx_dir_w(float3 d, float3 s) {
    float3 v = d * s;
    return float3(dot(rsx_fx_params[4].xyz, v), dot(rsx_fx_params[5].xyz, v), dot(rsx_fx_params[6].xyz, v));
}
float3 bfx_dir_p(float3 d, float3 s) {
    return (rsx_fx_params[4].xyz * d.x + rsx_fx_params[5].xyz * d.y + rsx_fx_params[6].xyz * d.z) * s;
}
float3 bfx_world_of(float3 p, float3 s) { return bfx_dir_w(p, s) + bfx_cam(); }
float3 bfx_p_of(float3 wp, float3 s) { return bfx_dir_p(wp - bfx_cam(), s); }

float bfx_hash(uint x) {
    x ^= x >> 16; x *= 0x7feb352du; x ^= x >> 15; x *= 0x846ca68bu; x ^= x >> 16;
    return (float)(x & 0xffffu) / 65535.0;
}
float bfx_h3(float3 p) {
    p = frac(p * 0.1031);
    p += dot(p, p.zyx + 31.32);
    return frac((p.x + p.y) * p.z);
}
float bfx_noise(float3 p) {
    float3 i = floor(p), f = frac(p);
    f = f * f * (3.0 - 2.0 * f);
    float a = lerp(bfx_h3(i), bfx_h3(i + float3(1, 0, 0)), f.x);
    float b = lerp(bfx_h3(i + float3(0, 1, 0)), bfx_h3(i + float3(1, 1, 0)), f.x);
    float c = lerp(bfx_h3(i + float3(0, 0, 1)), bfx_h3(i + float3(1, 0, 1)), f.x);
    float d = lerp(bfx_h3(i + float3(0, 1, 1)), bfx_h3(i + float3(1, 1, 1)), f.x);
    return lerp(lerp(a, b, f.y), lerp(c, d, f.y), f.z);
}
// The flame ramp: temperature 0 to 1 to colour, dark red through orange and yellow to white.
float3 bfx_flame(float k) {
    return float3(saturate(k * 2.4), saturate(k * 2.2 - 0.55), saturate(k * 3.0 - 2.0)) * (0.35 + 0.65 * k);
}
// The sun, towards it, in world space (straight up until the sun pass has been seen).
float3 bfx_sun_w() {
    float4 sv = rsx_fx_params[0];
    if (!(sv.w > 0.0)) return float3(0.0, 1.0, 0.0);
    return normalize(float3(dot(rsx_fx_params[4].xyz, sv.xyz), dot(rsx_fx_params[5].xyz, sv.xyz), dot(rsx_fx_params[6].xyz, sv.xyz)));
}

// The first pixel's record (a, b and rz map guest pixels to p as fog_view does).
void bfx_record(float2 a, float2 b, float rz, float3 s) {
    uint now = rsx_fx_lights.Load(4);
    uint cs = bfx_set(1u), ps = bfx_set(0u);
    [unroll] for (uint k = 0; k < 12u; k++) rsx_fx_lights.Store4(cs + k * 16u, rsx_fx_lights.Load4(ps + k * 16u));
#if WEAPON_FIRE
    bool mok = muz_ok();
    uint mcs = muz_set(1u);
    if (mok) {
        uint mps = muz_set(0u);
        [unroll] for (uint j = 0u; j < 3u; j++) rsx_fx_lights.Store4(mcs + j * 16u, rsx_fx_lights.Load4(mps + j * 16u));
    }
#endif
    if (!bfx_world() || !all(isfinite(a)) || !all(isfinite(b))) return;
    uint tm[8], mk[8];
    uint ne = 8u;
    [unroll] for (uint e = 0; e < 8u; e++) {
        uint base = 272u + e * 288u;
        tm[e] = rsx_fx_lights.Load(base);
        mk[e] = rsx_fx_lights.Load(base + 60u);
        if (tm[e] != 0u && now - tm[e] < 1000u && (ne == 8u || tm[e] - tm[ne] - 1u < 0x7fffffffu)) ne = e;
    }
    if (ne == 8u || tm[ne] == rsx_fx_lights.Load(BFX_LAST)) return;
    rsx_fx_lights.Store(BFX_LAST, tm[ne]);
    uint prior = 0u;
    [unroll] for (uint q = 0; q < 8u; q++) {
        if (q != ne && tm[ne] - tm[q] - 1u < 250u) prior |= mk[q];
    }
    uint mask = mk[ne] & ~prior;
    uint nbase = 272u + ne * 288u;
    float2 gsz = 1.0 / fp_texp[1].xy;
#if WEAPON_FIRE
    float mbest = 0.0;
    float3 mwp = (float3)0.0, mcol = (float3)0.0;
    const float least = min(BFX_HIT, MUZ_MIN);
#else
    const float least = BFX_HIT;
#endif
    [loop] while (mask != 0u) {
        uint t = firstbitlow(mask);
        mask &= mask - 1u;
        uint4 s0 = rsx_fx_lights.Load4(nbase + 32u + t * 32u);
        float wt = (float)s0.x;
        if (wt < least) continue;
        float2 c = (float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / float2(4.0, 2.0);
        float2 gp = c * gsz;
        float d = dot(rsx_texmode(rsx_tex[1].SampleLevel(rsx_samp[1], gp * fp_texp[1].xy, 0.0), 1u).xyz, fp_constants[0].xyz);
        if (d > fp_constants[1].x) continue;                    // over the sky: nothing to stand on
        float wv = d * fp_constants[3].z + fp_constants[3].w;
        float3 p = float3((gp - b) / a * rz, rz) / wv;
        if (!all(isfinite(p))) continue;
        float size = saturate(sqrt(wt / 6000.0));
        bool big = wt >= BFX_BIG;
        float rs = big ? 0.04 + 0.12 * size : 0.012 + 0.02 * size;   // its radius in screen heights
        // Its radius at most a quarter of its distance (the largest, 0.16 screen heights, is under
        // that at any field of view up to 90 degrees): a flat derivative at the first pixel
        // cannot make one that swallows the camera.
        float rad = min(abs(rs * gsz.y / a.y * rz / wv), 0.25 * length(p));
        float3 wp = bfx_world_of(p, s);
        if (!all(isfinite(wp)) || !(rad > 0.0)) continue;
#if WEAPON_FIRE
        if (!big && length(p) < BFX_HIT_NEAR) {
            if (wt > mbest) {
                uint2 cg = rsx_fx_lights.Load2(nbase + 48u + t * 32u);
                mbest = wt;
                mwp = wp;
                mcol = float3((float)s0.w, (float)cg.x, (float)cg.y) / (wt * 64.0);
            }
            continue;
        }
        if (wt < BFX_HIT) continue;
#endif
        uint slot = 0u, oldest = 0u;
        if (big) {
            [unroll] for (uint i = 0; i < BFX_BIGS; i++) {
                uint age = now - rsx_fx_lights.Load(bfx_big(cs, i));
                if (age >= oldest) { oldest = age; slot = i; }
            }
            uint at = bfx_big(cs, slot);
            rsx_fx_lights.Store4(at, uint4(tm[ne], asuint(rad), asuint(wp.x), asuint(wp.y)));
            rsx_fx_lights.Store3(at + 16u, uint3(asuint(wp.z), asuint(size), rsx_fx_lights.Load(0)));
        } else {
            if (length(p) < BFX_HIT_NEAR) continue;
            [unroll] for (uint i = 0; i < BFX_HITS; i++) {
                uint age = now - rsx_fx_lights.Load(bfx_hit(cs, i));
                if (age >= oldest) { oldest = age; slot = i; }
            }
            uint at = bfx_hit(cs, slot);
            rsx_fx_lights.Store4(at, uint4(tm[ne], asuint(wp.x), asuint(wp.y), asuint(wp.z)));
            rsx_fx_lights.Store(at + 16u, asuint(rad));
        }
    }
#if WEAPON_FIRE
    if (mbest > 0.0 && mok) {
        rsx_fx_lights.Store4(mcs, uint4(tm[ne], rsx_fx_lights.Load(0), asuint(mbest), 0u));
        rsx_fx_lights.Store4(mcs + 16u, uint4(asuint(mwp), 0u));
        rsx_fx_lights.Store4(mcs + 32u, uint4(asuint(mcol), 0u));
    }
#endif
}
// @endif

// @if BLAST_SHADOW
// The sun's shadow map for the blast clouds (bvol_march, bvol_shade): its size and the view w of
// its transform. Apart from the volume's block so only this switch names the kept map.
float2 bsh_size() { float2 z; rsx_kept_tex2.GetDimensions(z.x, z.y); return z; }
float bsh_vw() { return asfloat(rsx_fx_lights.Load(VOL_HANDOFF + 76u)); }
// @endif

// @if BLAST_VOL
// Volumetric explosions: each big blast grows a cloud (a sphere of BVOL radii broken up by
// noise in world space, rising and thinning over BVOL_MS) with a fireball inside it for the
// first BVOL_FIRE_MS. The view ray is marched through it in BVOL_STEPS steps per pixel, each
// lane of a 2x2 quad at its own quarter of the step, and the quad shares its four results
// (where its depths agree): a quarter-resolution march of four times the steps, rebuilt at
// every pixel against its own depth. Each step's smoke is lit by the sun through two samples
// of the cloud towards it (its own shadow), the sky (the fog colour) and the fireball's glow,
// and the fire adds its own light by the flame ramp. Anything in front cuts it (the march stops
// at the scene's depth). Over the sky it is the same cloud with nothing behind.
//
// BLAST_SHADOW: the sun term of each step also reads the sun pass's shadow map (vol_sc and
// vol_lit, scene_fog_head.hlsl), so a cloud in the shade of a cliff is lit by the sky alone; and
// the cloud shades the surfaces under it (bvol_shade): the sun's ray from each surface point
// through each cloud's sphere, its chord thinning to the rim and the cloud thinning with age,
// darkens what the sun reaches there (surfaces already in the map's shadow keep their light).
#ifndef BVOL_SHADE
#define BVOL_SHADE 0.6          // how much of the light a cloud's core takes from the ground
#endif
#ifndef BVOL_MS
#define BVOL_MS 2600.0          // the cloud's life
#endif
#ifndef BVOL_FIRE_MS
#define BVOL_FIRE_MS 700.0      // the fireball's
#endif
#ifndef BVOL_STEPS
#define BVOL_STEPS 6            // steps per pixel (four lanes make 24 for the quad)
#endif
#ifndef BVOL_DENSITY
#define BVOL_DENSITY 3.0        // extinction across one radius at full density
#endif
#ifndef BVOL_FIRE
#define BVOL_FIRE 3.0           // the fire's brightness
#endif
#ifndef BVOL_SIZE
#define BVOL_SIZE 1.0           // the cloud's radius over the blast's
#endif
float bvol_fbm(float3 q) {
    return 0.55 * bfx_noise(q) + 0.3 * bfx_noise(q * 2.1 + 7.0) + 0.15 * bfx_noise(q * 4.3 + 13.0);
}
// Density and temperature at `q` (world-aligned, in cloud radii from its centre), `age` ms old.
float2 bvol_at(float3 q, float age, float3 off) {
    float r2 = dot(q, q);
    float n = bvol_fbm(q * 1.7 + off);
    float k = age / BVOL_MS;
    float dens = saturate(saturate(1.0 - r2) * (0.6 + 1.2 * n) - 0.4 - 0.35 * k);
    float temp = saturate((1.0 - age / BVOL_FIRE_MS) * (1.3 - 1.6 * sqrt(r2)) * (0.5 + n));
    return float2(dens + 0.5 * temp, temp);
}
// Light added and transmittance (w) along unit ray `dir` up to `tmax`, jittered by `jit`.
float4 bvol_march(float3 dir, float tmax, float3 s, float jit) {
    uint ps = bfx_set(0u);
    float3 acc = 0.0;
    float tr = 1.0;
    float3 up = bfx_dir_p(float3(0.0, 1.0, 0.0), s);
    float3 sunw = bfx_sun_w();
    float3 amb = lerp((float3)0.3, saturate(fp_constants[9].rgb), 0.5);
    // Steps per lane by guest pixels per host pixel: above 1x a guest pixel spans more lanes (a
    // whole quad at 2x), so fewer steps each keep its samples, and the cost per guest pixel, near
    // 1x's (6 at 1x, 3 at 2x).
    int n = clamp((int)(BVOL_STEPS * 2.0 * fp_alpha.y * fp_alpha.w + 0.5), 2, BVOL_STEPS);
#if BLAST_SHADOW
    bool smap = vol_ready();   // uniform
    float svw = bsh_vw();
    float2 ssz = bsh_size();
#endif
    [loop] for (uint i = 0; i < BFX_BIGS; i++) {
        uint at = bfx_big(ps, i);
        uint4 q0 = rsx_fx_lights.Load4(at);
        float age;
        if (!bfx_live(at, q0, BVOL_MS, age)) continue;
        float r0 = asfloat(q0.y) * BVOL_SIZE;
        float3 wc = float3(asfloat(q0.z), asfloat(q0.w), asfloat(rsx_fx_lights.Load(at + 16u)));
        float k = age / BVOL_MS;
        float rad = r0 * (0.5 + (1.0 - exp(-age / 250.0)) + 0.4 * k);
        float3 cp = bfx_p_of(wc, s) + up * (r0 * (0.4 + 1.2 * k));
        // The camera stays outside the cloud: inside it, every pixel would march its full depth.
        rad = min(rad, 0.8 * length(cp));
        float tc = dot(cp, dir);
        float h2 = dot(cp, cp) - tc * tc;
        if (h2 >= rad * rad) continue;
        float dh = sqrt(rad * rad - h2);
        float t0 = max(tc - dh, 0.0), t1 = min(tc + dh, tmax);
        if (t1 <= t0) continue;
        float st = (t1 - t0) / (float)n;
        float3 off = float3(bfx_hash(q0.x) * 17.0, -age * 0.0005, bfx_hash(q0.x + 1u) * 17.0);
        [loop] for (int j = 0; j < n; j++) {
            float t = t0 + st * ((float)j + jit);
            float3 q = bfx_dir_w((dir * t - cp) / rad, s);
            float2 dt = bvol_at(q, age, off);
            if (dt.x <= 1e-3) continue;
            float sh = bvol_at(q + sunw * 0.3, age, off).x + bvol_at(q + sunw * 0.7, age, off).x;
            float lsun = exp(-sh * BVOL_DENSITY * 0.4);
#if BLAST_SHADOW
            if (smap) lsun *= vol_lit(vol_sc(dir * t * s, svw), ssz);
#endif
            float glow = saturate(1.0 - age / (BVOL_FIRE_MS * 1.6)) * saturate(1.0 - length(q));
            float3 lit = float3(0.32, 0.3, 0.28) * (amb + float3(1.0, 0.93, 0.8) * 1.3 * lsun) + float3(1.6, 0.6, 0.18) * (glow * glow * 1.5);
            float a = 1.0 - exp(-dt.x * BVOL_DENSITY * st / rad);
            acc += tr * (a * lit + bfx_flame(dt.y) * (BVOL_FIRE * dt.y * st / rad));
            tr *= 1.0 - a;
            if (tr < 0.01) break;
        }
    }
    return float4(min(acc, 16.0), saturate(tr));
}
#if BLAST_SHADOW
// The light left at surface point `p` (p space) under the clouds: 1 out of their shade.
float bvol_shade(float3 p, float3 s) {
    uint ps = bfx_set(0u);
    float3 up = bfx_dir_p(float3(0.0, 1.0, 0.0), s);
    float3 sunp = bfx_dir_p(bfx_sun_w(), s);
    float od = 0.0;
    [loop] for (uint i = 0; i < BFX_BIGS; i++) {
        uint at = bfx_big(ps, i);
        uint4 q0 = rsx_fx_lights.Load4(at);
        float age;
        if (!bfx_live(at, q0, BVOL_MS, age)) continue;
        float r0 = asfloat(q0.y) * BVOL_SIZE;
        float3 wc = float3(asfloat(q0.z), asfloat(q0.w), asfloat(rsx_fx_lights.Load(at + 16u)));
        float k = age / BVOL_MS;
        float rad = r0 * (0.5 + (1.0 - exp(-age / 250.0)) + 0.4 * k);
        float3 cp = bfx_p_of(wc, s) + up * (r0 * (0.4 + 1.2 * k));
        rad = min(rad, 0.8 * length(cp));
        float3 d = cp - p;
        float tc = dot(d, sunp);
        if (tc <= 0.0) continue;                 // the cloud is not between it and the sun
        float h2 = dot(d, d) - tc * tc;
        float c = saturate(1.0 - h2 / (rad * rad));
        od += sqrt(c) * c * saturate(1.0 - k) * BVOL_DENSITY * 0.5;
    }
    float shade = BVOL_SHADE * (1.0 - exp(-od));
    if (shade <= 0.0) return 1.0;
    if (vol_ready()) shade *= vol_lit(vol_sc(p * s, bsh_vw()), bsh_size());
    return 1.0 - shade;
}
#endif
// @endif

// @if DEBRIS
// Debris: each big blast throws DEB_CHUNKS boxes of rock and metal, sized by the blast, out and
// up from where it went off. Their flight is worked out in closed form from the blast's age
// (no state): arcs under gravity that bounce twice on the ground at the blast's height, losing
// most of their speed and spin each time, then settle. Each pixel traces its ray against the
// chunks of blasts whose reach it crosses (a box each, turned by its spin), and the nearest hit
// in front of the scene is shaded: the sun on its face, the sky, and an orange glow that cools
// over the first second.
#ifndef DEB_MS
#define DEB_MS 2400.0           // how long chunks stay
#endif
#ifndef DEB_CHUNKS
#define DEB_CHUNKS 12u
#endif
#ifndef DEB_GRAVITY
#define DEB_GRAVITY 14.0        // in blast radii a second squared (radii, not metres: no unit is assumed)
#endif
float3 deb_rot(float3 v, float3 ax, float ang) {
    float c = cos(ang), sn = sin(ang);
    return v * c + cross(ax, v) * sn + ax * dot(ax, v) * (1.0 - c);
}
// Chunk `j` of a blast (seed `sd`, radius `r0`) `ts` seconds old: its offset from the blast in
// world space and how far it has turned (radians).
float3 deb_path(uint sd, uint j, float r0, float ts, out float spin) {
    uint h = sd * 31u + j * 977u;
    float ang = 6.2831853 * ((float)j + bfx_hash(h)) / (float)DEB_CHUNKS;
    float sp = (1.6 + 1.4 * bfx_hash(h + 1u)) * r0;
    float out_ = 0.5 + bfx_hash(h + 2u);
    float2 vxz = float2(cos(ang), sin(ang)) * out_ * sp;
    float vy = (1.4 + 1.2 * bfx_hash(h + 3u)) * sp;
    float g = DEB_GRAVITY * r0;
    float y0 = 0.2 * r0, y = 0.0;
    float2 xz = 0.0;
    float t = ts, turn = 0.0, rate = 1.0;
    bool flying = false;
    [unroll] for (uint b = 0; b < 3u; b++) {
        if (!flying) {
            float tf = (vy + sqrt(vy * vy + 2.0 * g * y0)) / g;
            if (t <= tf) {
                y = y0 + vy * t - 0.5 * g * t * t;
                xz += vxz * t;
                turn += t * rate;
                flying = true;
            } else {
                xz += vxz * tf;
                turn += tf * rate;
                t -= tf;
                y0 = 0.0;
                vy = (g * tf - vy) * 0.35;
                vxz *= 0.55;
                rate *= 0.5;
            }
        }
    }
    if (!flying) {
        float ts2 = min(t, 0.25);
        xz += vxz * ts2 * 0.5;
        turn += ts2 * rate;
    }
    spin = turn * (6.0 + 10.0 * bfx_hash(h + 4u));
    return float3(xz.x, y, xz.y);
}
// The nearest chunk along unit ray `dir` before `tmax`: its colour and distance (w; tmax when none).
float4 deb_trace(float3 dir, float tmax, float3 s) {
    uint ps = bfx_set(0u);
    float best = tmax;
    float3 col = 0.0;
    float3 sunp = bfx_dir_p(bfx_sun_w(), s);
    float3 amb = lerp((float3)0.3, saturate(fp_constants[9].rgb), 0.5);
    [loop] for (uint i = 0; i < BFX_BIGS; i++) {
        uint at = bfx_big(ps, i);
        uint4 q0 = rsx_fx_lights.Load4(at);
        float age;
        if (!bfx_live(at, q0, DEB_MS, age)) continue;
        float r0 = asfloat(q0.y);
        float3 wc = float3(asfloat(q0.z), asfloat(q0.w), asfloat(rsx_fx_lights.Load(at + 16u)));
        float3 cp = bfx_p_of(wc, s);
        float reach = r0 * 8.0;                                // no chunk flies further
        float tc = dot(cp, dir);
        if (dot(cp, cp) - tc * tc > reach * reach || tc + reach < 0.0) continue;
        float ts = age / 1000.0;
        float hot = saturate(1.0 - age / 900.0);
        [loop] for (uint j = 0; j < DEB_CHUNKS; j++) {
            float spin;
            float3 off = deb_path(q0.x, j, r0, ts, spin);
            float3 c = cp + bfx_dir_p(off, s);
            uint h = q0.x * 131u + j * 7919u;
            float3 ax = bfx_dir_p(normalize(float3(bfx_hash(h), bfx_hash(h + 1u), bfx_hash(h + 2u)) - 0.5 + 1e-3), s);
            float3 he = r0 * (0.05 + 0.08 * bfx_hash(h + 3u)) * float3(1.0, 0.55 + 0.45 * bfx_hash(h + 4u), 0.7 + 0.3 * bfx_hash(h + 5u));
            float3 o = deb_rot(-c, ax, -spin), d = deb_rot(dir, ax, -spin);
            float3 inv = 1.0 / (abs(d) > 1e-6 ? d : 1e-6);
            float3 ta = (-he - o) * inv, tb = (he - o) * inv;
            float3 tn3 = min(ta, tb), tf3 = max(ta, tb);
            float tn = max(tn3.x, max(tn3.y, tn3.z)), tf = min(tf3.x, min(tf3.y, tf3.z));
            if (!(tn < tf) || tn <= 0.0 || tn >= best) continue;
            best = tn;
            float3 nl = tn == tn3.x ? float3(-sign(d.x), 0, 0) : (tn == tn3.y ? float3(0, -sign(d.y), 0) : float3(0, 0, -sign(d.z)));
            float3 n = deb_rot(nl, ax, spin);
            float3 alb = lerp(float3(0.08, 0.07, 0.06), float3(0.22, 0.19, 0.15), bfx_hash(h + 6u));
            float glow = hot * hot * (0.5 + 0.5 * bfx_hash(h + 7u));
            col = alb * (amb + float3(1.0, 0.93, 0.8) * 1.6 * saturate(dot(n, sunp))) + float3(2.2, 0.75, 0.2) * glow * (0.6 + 0.4 * saturate(dot(n, -dir)));
        }
    }
    return float4(col, best);
}
// @endif

// @if IMPACTS
// Weapon impacts: where a shot or small blast lands, HIT_SPARKS sparks fly off for HIT_SPARK_MS
// (short streaks, thrown up and out and falling, drawn where they are in front of the scene),
// and a scorch mark darkens whatever is within its radius of the point for HIT_MS, ragged by a
// noise in world space and glowing hot for its first 600 ms. Muzzle flashes light the scene
// through blast light; they are kept out here by distance (BFX_HIT_NEAR).
#ifndef HIT_MS
#define HIT_MS 7000.0           // the scorch mark's life
#endif
#ifndef HIT_SPARK_MS
#define HIT_SPARK_MS 380.0
#endif
#ifndef HIT_SPARKS
#define HIT_SPARKS 8u
#endif
#ifndef HIT_SCORCH
#define HIT_SCORCH 1.4          // the scorch mark's radius over the flash's
#endif
float bfx_seg(float2 p, float2 a, float2 b) {
    float2 ab = b - a;
    float h = saturate(dot(p - a, ab) / max(dot(ab, ab), 1e-8));
    return length(p - a - ab * h);
}
// `col` at host pixel `hpos` (scene point `p`, unit ray `dir`, scene distance `tmax`).
float3 bfx_impacts(float3 col, float2 hpos, float3 p, bool sky, float3 dir, float tmax, float2 a, float2 b, float3 s) {
    uint now = rsx_fx_lights.Load(4), ps = bfx_set(0u);
    float3 wp = bfx_world_of(p, s);
    float spark = 0.0;
    float px = 1.3 / max(fp_alpha.w, 1e-3);                // a spark's half width, in host pixels
    [loop] for (uint i = 0; i < BFX_HITS; i++) {
        uint at = bfx_hit(ps, i);
        uint4 q = rsx_fx_lights.Load4(at);
        float age = (float)(now - q.x);
        if (q.x == 0u || age > HIT_MS) continue;
        float3 hc = float3(asfloat(q.y), asfloat(q.z), asfloat(q.w));
        float rd = asfloat(rsx_fx_lights.Load(at + 16u)) * HIT_SCORCH;
        if (!sky) {
            float dd = length(wp - hc) / rd;
            if (dd < 1.4) {
                float nz = bfx_noise(wp / rd * 3.0 + (float)(q.x & 255u));
                float m = 1.0 - smoothstep(0.35, 1.0, dd + (nz - 0.5) * 0.6);
                float fade = 1.0 - smoothstep(HIT_MS * 0.6, HIT_MS, age);
                col *= lerp(1.0, 0.3, m * fade);
                float hot = saturate(1.0 - age / 600.0);
                col += float3(2.4, 0.8, 0.2) * (m * hot * hot * (0.5 + nz));
            }
        }
        if (age > HIT_SPARK_MS) continue;
        float life = 1.0 - age / HIT_SPARK_MS;
        float ts = age / 1000.0;
        float3 hp = bfx_p_of(hc, s);
        [loop] for (uint j = 0; j < HIT_SPARKS; j++) {
            uint h = q.x * 977u + j * 131u;
            float ang = 6.2831853 * ((float)j + bfx_hash(h)) / (float)HIT_SPARKS;
            float v = rd * (6.0 + 8.0 * bfx_hash(h + 1u));
            float3 v0 = float3(cos(ang) * 0.8, 0.6 + 0.8 * bfx_hash(h + 2u), sin(ang) * 0.8) * v;
            float g = rd * 40.0;
            float t0 = max(ts - 0.03, 0.0);
            float3 e0 = hp + bfx_dir_p(v0 * t0 - float3(0.0, 0.5 * g * t0 * t0, 0.0), s);
            float3 e1 = hp + bfx_dir_p(v0 * ts - float3(0.0, 0.5 * g * ts * ts, 0.0), s);
            if (length(e1) > tmax * 1.02) continue;                  // behind the scene
            float2 s0 = (a * e0.xy / e0.z + b) / fp_alpha.yw;
            float2 s1 = (a * e1.xy / e1.z + b) / fp_alpha.yw;
            spark += saturate(1.0 - bfx_seg(hpos, s0, s1) / px) * life;
        }
    }
    return col + min(spark, 1.5) * float3(2.4, 1.5, 0.6);
}
// @endif

// @if BLAST_HEAT
// Heat shimmer: for HEAT_MS after a big blast the air over it bends the scene behind it, a
// sphere rising and growing from the blast (as its cloud does), strongest through its middle
// and fading as it cools. The scene is read again at an offset that wavers in screen space
// with the clock, in screen heights (so the same at every render scale).
#ifndef HEAT_MS
#define HEAT_MS 2000.0
#endif
#ifndef HEAT_AMP
#define HEAT_AMP 0.004          // the most a pixel moves, in screen heights
#endif
// The scene `h0` at texture 0 coordinate `tc0` through the hot air (`ray`, `w`, `sky` as the
// fog pass has them). In uniform control flow (its derivatives come first).
float4 bfx_heat(float2 tc0, float3 ray, float w, bool sky, float4 h0) {
    float2 tpp = float2(ddx(tc0.x), ddy(tc0.y));     // texture 0 per pixel
    float3 s = bfx_s(ray);
    if (!bfx_world()) return h0;
    uint ps = bfx_set(0u);
    float3 dir = normalize(ray);
    float tmax = sky ? 1e9 : length(ray) / w;
    float3 up = bfx_dir_p(float3(0.0, 1.0, 0.0), s);
    float k = 0.0;
    [loop] for (uint i = 0; i < BFX_BIGS; i++) {
        uint at = bfx_big(ps, i);
        uint4 q0 = rsx_fx_lights.Load4(at);
        float age;
        if (!bfx_live(at, q0, HEAT_MS, age)) continue;
        float r0 = asfloat(q0.y);
        float3 wc = float3(asfloat(q0.z), asfloat(q0.w), asfloat(rsx_fx_lights.Load(at + 16u)));
        float rise = age / HEAT_MS;
        float3 cp = bfx_p_of(wc, s) + up * (r0 * (0.6 + 1.5 * rise));
        float rad = min(r0 * (1.2 + 0.8 * rise), 0.8 * length(cp));
        float tc = dot(cp, dir);
        if (tc <= 0.0 || tc - rad > tmax) continue;            // behind the camera or the scene
        float h = sqrt(max(dot(cp, cp) - tc * tc, 0.0)) / max(rad, 1e-4);
        float fade = 1.0 - rise;
        k += saturate(1.0 - h) * fade * fade;
    }
    if (!(k > 1e-3)) return h0;
    float2 hs; rsx_tex[1].GetDimensions(hs.x, hs.y);
    float t = (float)rsx_fx_lights.Load(4) * 0.001;        // seconds
    float2 q = tc0 * fp_texp[0].xy * float2(hs.x / max(hs.y, 1.0), 1.0) * 40.0;
    float2 n = float2(sin(q.y * 1.7 + t * 6.0 + sin(q.x * 0.9 + t * 2.0)),
                      sin(q.x * 1.3 - t * 4.6 + sin(q.y * 1.1 - t * 1.4)));
    float2 px = n * (HEAT_AMP * min(k, 1.0) * hs.y);
    return rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], (tc0 + px * tpp) * fp_texp[0].xy, 0.0), 0u);
}
// @endif

// @if WEAPON_FIRE
// The muzzle's light on the surface at p (p space, normal n) and its flash in front of the scene:
// a point light falling off over the weapon's range, lighting by the surface's own colour (the
// scene's, so its albedo and shading stay) plus a little of its own; the flash a soft glow along
// the view ray past the muzzle for its first 50 ms. Both fade quickly over the weapon's life.
float3 muz_light(float3 col, float3 p, float3 n, float3 dir, bool sky, float3 s) {
    float3 mc;
    float4 m = muz_live(mc);
    if (m.w < 0.0) return col;
    float3 pr = muz_profile();
    if (pr.x <= 0.0) return col;
    float3 mp = bfx_p_of(m.xyz, s);
    float k = saturate(1.0 - m.w / pr.z);
    k *= k;
    float3 lc = mc / max(max(mc.r, max(mc.g, mc.b)), 1e-3);   // the flash's hue at full value
    float e = pr.x * MUZ_GAIN * k;
    if (!sky) {
        float3 l = mp - p;
        float d = length(l);
        float r = pr.y;
        float att = saturate(1.0 - d / r);
        att *= att / (1.0 + d * d / (0.04 * r * r));
        float ndl = saturate(dot(n, l / max(d, 1e-4)));
        float3 li = lc * (e * att * ndl);
        col += col * li + li * 0.04;
    }
    // The flash: brightest on rays passing nearest the muzzle, only in front of the surface.
    float tc = dot(mp, dir);
    if (tc > 0.0 && (sky || tc * tc < dot(p, p))) {
        float h2 = dot(mp, mp) - tc * tc;
        float fr = 0.04 * pr.y;                    // its size: a twenty-fifth of its range
        float g = exp(-h2 / (fr * fr)) * saturate(1.0 - m.w / 50.0);
        col += lc * (g * e * 0.8);
    }
    return col;
}
// @endif

// @if BLAST_VOL DEBRIS IMPACTS BLAST_HEAT WEAPON_FIRE
// The pixel's colour with the blasts' volumes, debris and impacts, at host pixel `hpos` (the
// pass's ray `ray`, depth scale `w`). Every lane must reach this: the volume's quad sharing.
float3 blast_fx(float3 col, float2 hpos, float3 ray, float w, bool sky, float2 a, float2 b, float3 s) {
    if (!bfx_world() || !bfx_any()) return col;          // the same for every pixel
    float3 dir = normalize(ray);
    float tmax = sky ? 1e9 : length(ray) / w;
    float3 p = ray / (sky ? 1.0 : w);
#if WEAPON_FIRE
    // The surface's normal from its neighbours (every lane is here: the test above is uniform).
    float3 pn = cross(ddy_fine(p), ddx_fine(p));
    pn = dot(pn, pn) > 1e-12 ? normalize(pn) : -dir;
    if (dot(pn, dir) > 0.0) pn = -pn;
#endif
#if DEBRIS
    float4 dc = deb_trace(dir, tmax, s);
    float tcut = dc.w;
#else
    float tcut = tmax;
#endif
#if BLAST_VOL
    // Each lane of the 2x2 quad marches its own quarter of the step (the quad shares one noise
    // offset, moving each frame), then takes the lanes whose depth is within a tenth of its own.
    uint2 ip = uint2(hpos);
    float sx = (ip.x & 1u) == 0u ? 1.0 : -1.0, sy = (ip.y & 1u) == 0u ? 1.0 : -1.0;
    float2 qd = floor(hpos * 0.5);
    float ign = frac(52.9829189 * frac(dot(qd, float2(0.06711056, 0.00583715))) + 0.618034 * (float)(rsx_fx_lights.Load(0) & 1023u));
    float jit = ((float)((ip.x & 1u) + 2u * (ip.y & 1u)) + ign) * 0.25;
    float4 v = bvol_march(dir, tcut, s, jit);
    float tc = min(tcut, 1e6);
    float4 vx = v + sx * ddx_fine(v), vy = v + sy * ddy_fine(v);
    float4 vd = vy + sx * ddx_fine(vy);
    float tx = tc + sx * ddx_fine(tc), ty = tc + sy * ddy_fine(tc);
    float td = ty + sx * ddx_fine(ty);
    float lim = 0.1 * tc;
    float wx = abs(tx - tc) < lim ? 1.0 : 0.0, wy = abs(ty - tc) < lim ? 1.0 : 0.0, wd = abs(td - tc) < lim ? 1.0 : 0.0;
    v = (v + vx * wx + vy * wy + vd * wd) / (1.0 + wx + wy + wd);
#endif
#if IMPACTS
    col = bfx_impacts(col, hpos, p, sky, dir, tmax, a, b, s);
#endif
#if BLAST_VOL && BLAST_SHADOW
    if (!sky) col *= bvol_shade(p, s);
#endif
#if WEAPON_FIRE
    col = muz_light(col, p, pn, dir, sky, s);
#endif
#if DEBRIS
    if (dc.w < tmax) col = dc.rgb;
#endif
#if BLAST_VOL
    col = all(v == v) ? col * v.w + v.rgb : col;
#endif
    return col;
}
// @endif
