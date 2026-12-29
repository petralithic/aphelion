// ---- Remastered main ----
// The game's pass: the scene colour (texture 0 at tc0), its linear depth (texture 1 at the
// pixel, packed, decoded by c0; beyond c1.x is sky), the view ray tc1 (z constant across the
// screen, so the view position is tc1 * depth), and from those a distance fog towards c9, a
// fog-colour lookup (texture 2 by distance) and a height term along c2. The fog math below is
// the game's, written out; the reflections are added to the scene colour before it is fogged,
// so far reflections fog like the surface they are on.
//
// The G-buffer comes from the sun pass (sun_shadow.hlsl), which keeps its texture 1 (normals,
// gloss in w) for this pass as rsx_kept_tex.

// @if SSR
Texture2D rsx_kept_tex : register(t62);
// @endif

// @if SSR BLAST_LIGHT FIRE_LIGHT EMISSIVE_LIGHTS
// The packed linear depth at guest pixel `g`.
float fog_depth(float2 g) {
    float3 pk = rsx_texmode(rsx_tex[1].SampleLevel(rsx_samp[1], g * fp_texp[1].xy, 0.0), 1u).xyz;
    return dot(pk, fp_constants[0].xyz);
}

// The view position at guest pixel `g` (the pass's ray there over its depth scale).
float3 fog_view(float2 g, float2 a, float2 b, float rz) {
    return float3((g - b) / a * rz, rz) / (fog_depth(g) * fp_constants[3].z + fp_constants[3].w);
}
// @endif

// @if BLAST_LIGHT FIRE_LIGHT
// Blast light: the flash lights particles left in the backend's buffer (fx_inputs.hlsl,
// fx_light), each tile of the last 8 frames one unshadowed point light. It sits a
// tenth of the way from the surface behind the blast towards the camera, reaches about a
// third of its distance, and fades out over 220 ms. The scene colour stands in for the
// albedo (lit colour times light), with a little added so black surfaces catch it too.
// Any flash light in the last 220 ms (the same for every pixel: the block is skipped as one).
bool blast_any() {
    uint now = rsx_fx_lights.Load(4), m = 0u;
    [unroll] for (uint e = 0; e < 8u; e++) {
        uint base = 272u + e * 288u;
        if (now - rsx_fx_lights.Load(base) <= 220u) m |= rsx_fx_lights.Load(base + 60u);
    }
    return m != 0u;
}

// The merge (once a frame, by the pass's first pixel): each tile's frames become one light
// (strength-weighted position and colour), placed in view space with one depth read. Two sets
// by the frame count's parity, 104 bytes each from BLAST_SETS: the frame count, the mask of
// lit tiles, then per tile the light's view position and colour times strength (six halves).
// Every pixel reads the set the previous frame wrote (finished at the turn between frames), so
// a light arrives one frame late. Per pixel that is one load and one per lit tile, where the
// merge in every pixel cost 3 ms at 2x on an armed Zolar capture.
#define BLAST_SETS 3344u
void blast_merge(float2 a, float2 b, float rz) {
    uint now = rsx_fx_lights.Load(4);
    uint at = BLAST_SETS + (rsx_fx_lights.Load(0) & 1u) * 104u;
    float2 gsz = 1.0 / fp_texp[1].xy;
    float fd[8];
    uint mk[8], fb[8];
    [unroll] for (uint e = 0; e < 8u; e++) {
        fb[e] = 272u + e * 288u;
        float age = (float)(now - rsx_fx_lights.Load(fb[e]));
        float f = saturate(1.0 - age / 220.0);
        fd[e] = f * f;
        mk[e] = age > 220.0 ? 0u : rsx_fx_lights.Load(fb[e] + 60u);
    }
    uint lit = 0u;
    [loop] for (uint t = 0; t < 8u; t++) {
        float st = 0.0;
        float2 uvs = 0.0;
        float3 lcs = 0.0;
        [loop] for (uint e2 = 0; e2 < 8u; e2++) {
            if ((mk[e2] & (1u << t)) == 0u) continue;
            uint4 s0 = rsx_fx_lights.Load4(fb[e2] + 32u + t * 32u);
            if (s0.x == 0u) continue;
            uint2 s1 = rsx_fx_lights.Load2(fb[e2] + 48u + t * 32u);
            float wt = (float)s0.x;
            float k = saturate(sqrt(wt / 3000.0)) * fd[e2];
            st += k;
            uvs += k * ((float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / float2(4.0, 2.0));
            lcs += k * (float3(s0.w, s1.x, s1.y) / (wt * 64.0));
        }
        float3 pl = 0.0, lc = 0.0;
        if (st > 0.0) {
            pl = fog_view(uvs / st * gsz, a, b, rz) * 0.9;
            lc = lcs;                                   // colour (lcs / st) times strength (st)
            if (all(isfinite(pl)) && all(isfinite(lc))) lit |= 1u << t;
        }
        rsx_fx_lights.Store3(at + 8u + t * 12u, uint3(f32tof16(pl.x) | (f32tof16(pl.y) << 16), f32tof16(pl.z) | (f32tof16(lc.r) << 16), f32tof16(lc.g) | (f32tof16(lc.b) << 16)));
    }
    rsx_fx_lights.Store2(at, uint2(rsx_fx_lights.Load(0), lit));
}

// The scene colour `col` at view position `p` (normal `n`) lit by the merged lights.
// With traced point-light shadows (RTL_PARAMS, rt_lights.hlsl) each tile's light is a slot
// (RTL_BLAST + t): offered for this frame's rays and shadowed by the last frame's answer.
float3 blast_light(float3 col, float3 p, float3 n RTL_PARAMS) {
    uint now = rsx_fx_lights.Load(4);
    uint at = BLAST_SETS + ((rsx_fx_lights.Load(0) & 1u) ^ 1u) * 104u;
    uint2 hd = rsx_fx_lights.Load2(at);
    // Not merged last frame (a menu between): by frame count, so a slow frame keeps its lights.
    if (rsx_fx_lights.Load(0) - hd.x != 1u) return col;
    uint mask = hd.y;
    float3 add = 0.0;
    [loop] while (mask != 0u) {
        uint t = firstbitlow(mask);
        mask &= mask - 1u;
        uint3 q = rsx_fx_lights.Load3(at + 8u + t * 12u);
        float3 pl = float3(f16tof32(q.x), f16tof32(q.x >> 16), f16tof32(q.y));
        float3 lc = float3(f16tof32(q.y >> 16), f16tof32(q.z), f16tof32(q.z >> 16));
#if FIRE_LIGHT
        // Flicker: two slow waves per tile (a fire stays in its tile, so it keeps its own).
        float ft = (float)now * 0.001 + (float)t * 1.37;
        lc *= 0.78 + 0.12 * sin(ft * 9.1) + 0.1 * sin(ft * 23.7 + 1.3);
#endif
        float3 l = pl - p;
        float d = length(l);
        float reach = 0.35 * abs(pl.z) + 2.0;
        float att = saturate(1.0 - d / reach);
        att *= att;
        float lam = saturate(dot(n, l / max(d, 1e-3))) * 0.75 + 0.25;
        float3 c = lc * (att * lam);
        add += att > 0.0 ? c * RTL_LIGHT(RTL_BLAST + t, dot(c, float3(0.3, 0.6, 0.1)), pl) : c;
    }
    add = (add == add) ? min(add, 4.0) : (float3)0;
    return col * (1.0 + 1.5 * add) + 0.04 * add;
}
// @endif

// @if EMISSIVE_LIGHTS
// Emissive lights: glowing surfaces light what is near them without ray tracing. The lit
// material programs earlier in the frame added their glow to 4 x 4 screen tiles of the
// effects' light buffer (shaders.rs, EMISSIVE_LIGHT: bytes 2832 to 3343, zeroed at each turn;
// tile 0's last word is the mask of tiles with any glow); each tile is one unshadowed point
// light at its glow's weighted centre, a little in front of the glowing surface, reaching about
// a quarter of its distance. Steady (no fade): the glow is there every frame it is in view.
// Any glow on screen this frame (the same for every pixel: the block is skipped as one).
bool emissive_any() { return rsx_fx_lights.Load(2860u) != 0u; }

float3 emissive_light(float3 col, float3 p, float3 n, float2 a, float2 b, float rz) {
    uint m = rsx_fx_lights.Load(2860u);
    float2 gsz = 1.0 / fp_texp[1].xy;
    float3 add = 0.0;
    [loop] for (uint t = 0; t < 16u; t++) {
        if ((m & (1u << t)) == 0u) continue;
        uint at = 2832u + t * 32u;
        uint4 s0 = rsx_fx_lights.Load4(at);
        if (s0.x == 0u) continue;
        uint2 s1 = rsx_fx_lights.Load2(at + 16u);
        float wt = (float)s0.x;
        // A lamp a few dozen samples across is full strength; one glowing pixel barely shows.
        float strength = saturate(sqrt(wt / 4000.0));
        float2 uvl = (float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / 4.0;
        float3 lc = float3(s0.w, s1.x, s1.y) / (wt * 64.0);
        float3 pl = fog_view(uvl * gsz, a, b, rz) * 0.92;
        float3 l = pl - p;
        float d = length(l);
        float reach = 0.25 * abs(pl.z) + 1.5;
        float att = saturate(1.0 - d / reach);
        att *= att;
        float lam = saturate(dot(n, l / max(d, 1e-3))) * 0.8 + 0.2;
        add += lc * (strength * att * lam);
    }
    add = (add == add) ? min(add, 2.0) : (float3)0;
    return col * (1.0 + 0.8 * add) + 0.03 * add;
}
// @endif

// @if EMISSIVE_LIGHTS
#if EMISSIVE_MERGE
// The emissive lights merged once a frame (EMISSIVE_MERGE). The path above places every glowing
// tile's light in every pixel (a depth read and the placement per tile), and while any glow is
// in view it runs the light block over the whole screen: 4.65 ms at 2x on Zolar (round 3).
// Here the pass's first quad turns the tiles into at most EMIT_MAX lights, the strongest first,
// each with the screen rectangle (guest pixels) its reach can touch, into one of two sets by the
// frame count's parity. Every pixel reads the set the previous frame wrote (a light arrives a
// frame late, as the blast lights do), runs the light block only inside the set's union
// rectangle, and only for the lights whose rectangle holds it. Inside the reach the light is
// the same as above; outside it the path above adds nothing either.
// Layout, in the flash-light buffer's kept half (Perihelion frame_fx.rs KEEP_AT, 8 KiB buffers):
// two sets of EMIT_SET bytes (frame count, light count, the union rectangle as four halves, then
// per light its view position and colour times strength as six floats and its rectangle as four
// halves), then the merge's scratch (EMIT_TILES slots like a light, then their weights).
#define EMIT_SETS 4096u
#define EMIT_MAX 8u
#define EMIT_SET (16u + EMIT_MAX * 32u)
#define EMIT_TILES 16u
#define EMIT_SCRATCH (EMIT_SETS + 2u * EMIT_SET)
#define EMIT_END (EMIT_SCRATCH + EMIT_TILES * 36u)

// The buffer has the kept half (an older Perihelion's 4 KiB buffer takes the path above).
bool emit_merge_ok() {
    uint n;
    rsx_fx_lights.GetDimensions(n);
    return n >= EMIT_END;
}

uint2 emit_rect_pack(float4 r) {
    return uint2(f32tof16(r.x) | (f32tof16(r.y) << 16), f32tof16(r.z) | (f32tof16(r.w) << 16));
}

bool emit_in(float2 g, uint2 r) {
    float4 rc = float4(f16tof32(r.x), f16tof32(r.x >> 16), f16tof32(r.y), f16tof32(r.y >> 16));
    return all(g >= rc.xy) && all(g <= rc.zw);
}

// The set the previous frame merged: (its offset, its light count, its union rectangle); no
// lights when it wasn't merged last frame (a menu between), by frame count.
uint4 emit_set_head() {
    uint at = EMIT_SETS + ((rsx_fx_lights.Load(0) & 1u) ^ 1u) * EMIT_SET;
    uint4 h = rsx_fx_lights.Load4(at);
    return uint4(at, rsx_fx_lights.Load(0) - h.x == 1u ? min(h.y, EMIT_MAX) : 0u, h.zw);
}

// The merge (once a frame, by the pass's first pixel), from this frame's tiles.
void emissive_merge(float2 a, float2 b, float rz) {
    uint m = rsx_fx_lights.Load(2860u);
    float2 gsz = 1.0 / fp_texp[1].xy;
    uint have = 0u;
    // Each glowing tile's light, placed as the path above places it, into the scratch.
    [loop] for (uint t = 0; t < EMIT_TILES; t++) {
        if ((m & (1u << t)) == 0u) continue;
        uint at = 2832u + t * 32u;
        uint4 s0 = rsx_fx_lights.Load4(at);
        if (s0.x == 0u) continue;
        uint2 s1 = rsx_fx_lights.Load2(at + 16u);
        float wt = (float)s0.x;
        float strength = saturate(sqrt(wt / 4000.0));
        float2 uvl = (float2(t & 3u, t >> 2u) + float2(s0.yz) / (wt * 1023.0)) / 4.0;
        float3 lc = float3(s0.w, s1.x, s1.y) / (wt * 64.0) * strength;
        float3 pl = fog_view(uvl * gsz, a, b, rz) * 0.92;
        float k = max(lc.r, max(lc.g, lc.b));
        if (!(k > 0.0) || !all(isfinite(pl)) || !all(isfinite(lc))) continue;
        // The screen rectangle of the sphere the light reaches (outside it the light adds
        // nothing): a point q within `reach` of pl has |q.z| >= |pl.z| - reach, so its
        // projection a * q.xy / q.z + b lies within reach * (1 + |pl.xy| / |pl.z|) /
        // (|pl.z| - reach) of pl's, times |a|, per axis. Two guest pixels of margin for the
        // halves; the whole screen when the sphere reaches the camera's plane.
        float reach = 0.25 * abs(pl.z) + 1.5;
        float az = abs(pl.z);
        float4 rc = float4(0.0, 0.0, gsz);
        if (az > reach * 1.001) {
            float2 c = a * pl.xy / pl.z + b;
            float2 rad = abs(a) * reach * (1.0 + abs(pl.xy) / az) / (az - reach) + 2.0;
            rc = float4(max(c - rad, 0.0), min(c + rad, gsz));
        }
        if (!all(isfinite(rc)) || any(rc.xy > rc.zw)) continue;
        uint s = EMIT_SCRATCH + t * 32u;
        rsx_fx_lights.Store3(s, asuint(pl));
        rsx_fx_lights.Store3(s + 12u, asuint(lc));
        rsx_fx_lights.Store2(s + 24u, emit_rect_pack(rc));
        rsx_fx_lights.Store(EMIT_SCRATCH + EMIT_TILES * 32u + t * 4u, asuint(k));
        have |= 1u << t;
    }
    // The strongest EMIT_MAX into this frame's set, and their union rectangle.
    uint set = EMIT_SETS + (rsx_fx_lights.Load(0) & 1u) * EMIT_SET;
    float4 un = float4(1e30, 1e30, -1e30, -1e30);
    uint n = 0u;
    [loop] for (; n < EMIT_MAX && have != 0u; n++) {
        uint best = firstbitlow(have);
        float bk = -1.0;
        [loop] for (uint w = have; w != 0u; w &= w - 1u) {
            uint t2 = firstbitlow(w);
            float k2 = asfloat(rsx_fx_lights.Load(EMIT_SCRATCH + EMIT_TILES * 32u + t2 * 4u));
            if (k2 > bk) { bk = k2; best = t2; }
        }
        have &= ~(1u << best);
        uint s = EMIT_SCRATCH + best * 32u;
        uint4 q0 = rsx_fx_lights.Load4(s);
        uint4 q1 = rsx_fx_lights.Load4(s + 16u);
        // The tile in the low 4 bits of the colour's red (a change of a few parts in ten
        // million): the light's traced-shadow slot (RTL_EMIT + tile), steady while it glows.
        q0.w = (q0.w & ~15u) | best;
        uint d = set + 16u + n * 32u;
        rsx_fx_lights.Store4(d, q0);
        rsx_fx_lights.Store4(d + 16u, q1);
        float4 rc = float4(f16tof32(q1.z), f16tof32(q1.z >> 16), f16tof32(q1.w), f16tof32(q1.w >> 16));
        un = float4(min(un.xy, rc.xy), max(un.zw, rc.zw));
    }
    uint2 ur = n > 0u ? emit_rect_pack(un) : uint2(0u, 0u);
    rsx_fx_lights.Store4(set, uint4(rsx_fx_lights.Load(0), n, ur));
}

// The scene colour `col` at view position `p` (normal `n`, guest pixel `g`) lit by the set
// `hd` (emit_set_head) holds: the same light as emissive_light, for the lights that reach it.
float3 emissive_light_set(float3 col, float3 p, float3 n, float2 g, uint4 hd RTL_PARAMS) {
    float3 add = 0.0;
    [loop] for (uint i = 0; i < hd.y; i++) {
        uint s = hd.x + 16u + i * 32u;
        if (!emit_in(g, rsx_fx_lights.Load2(s + 24u))) continue;
        float3 pl = asfloat(rsx_fx_lights.Load3(s));
        float3 lc = asfloat(rsx_fx_lights.Load3(s + 12u));
        float3 l = pl - p;
        float d = length(l);
        float reach = 0.25 * abs(pl.z) + 1.5;
        float att = saturate(1.0 - d / reach);
        att *= att;
        float lam = saturate(dot(n, l / max(d, 1e-3))) * 0.8 + 0.2;
        float3 c = lc * (att * lam);
        // Its slot: its tile, which the merge keeps in the low bits of the red.
        add += att > 0.0 ? c * RTL_LIGHT(RTL_EMIT + (rsx_fx_lights.Load(s + 12u) & 15u), dot(c, float3(0.3, 0.6, 0.1)), pl) : c;
    }
    add = (add == add) ? min(add, 2.0) : (float3)0;
    return col * (1.0 + 0.8 * add) + 0.03 * add;
}
#endif
// @endif

// @if SSR

// Lanes of the pixel's 2x2 quad, through the fine derivatives (which differ inside a quad),
// so the quad can share work: the value of the lane across in x, across in y, and the sum and
// minimum over all four. Every lane of the quad must reach these (no branch that splits it).
float qx(float v, float sx) { return v + sx * ddx_fine(v); }
float qy(float v, float sy) { return v + sy * ddy_fine(v); }
float3 qx3(float3 v, float sx) { return v + sx * ddx_fine(v); }
float3 qy3(float3 v, float sy) { return v + sy * ddy_fine(v); }
float qsum(float v, float sx, float sy) { v += qx(v, sx); return v + qy(v, sy); }
float3 qsum3(float3 v, float sx, float sy) { v += qx3(v, sx); return v + qy3(v, sy); }
float qmin(float v, float sx, float sy) { v = min(v, qx(v, sx)); return min(v, qy(v, sy)); }

// The march's step i: its distance along the ray (a start of s0 * (0.5 + jitter), then steps
// of s0 growing by 1.15 each) and its length.
float ssr_t(float s0, float jitter, float i, float gr) { return s0 * (0.5 + jitter) + s0 * (pow(gr, i) - 1.0) / (gr - 1.0); }

// Screen-space reflection at half resolution: one ray per 2x2 quad, from the quad's glossiest
// pixel (`k` is each pixel's reflection weight), its 20 march steps split five to a lane and
// the first hit found over the quad. Each lane then takes the hit shifted by its own offset
// from the ray's pixel (a flat mirror moves the reflection with the pixel), and keeps it only
// on the ray's surface: a pixel at another depth or facing another way (an edge inside the
// quad) keeps the original look. Each point of the march is projected with the pass's ray
// mapping (guest pixel = a * xy / z + b) and tested against the depth there. Returns the
// reflected scene colour in rgb and its weight in a (0 for a miss).
float4 ssr(float3 p, float3 n, float k, float2 g, float2 pos, float2 a, float2 b, float rz, float2 tsc, float2 tof, float pud) {
    float sx = (fmod(floor(pos.x), 2.0) < 0.5) ? 1.0 : -1.0;   // left lanes read right
    float sy = (fmod(floor(pos.y), 2.0) < 0.5) ? 1.0 : -1.0;   // top lanes read below
    float lane = (sx > 0.0 ? 0.0 : 1.0) + (sy > 0.0 ? 0.0 : 2.0);
    // The leader: the largest weight, ties to the lowest lane.
    float key = k * 4.0 + (3.0 - lane) * 1e-3;
    float top = -qmin(-key, sx, sy);
    if (top * 0.25 <= 0.02) return 0;                 // the same for the whole quad: most quads
    float lead = (key == top) ? 1.0 : 0.0;
    float3 p0 = qsum3(p * lead, sx, sy), n0 = qsum3(n * lead, sx, sy);
    float2 g0 = float2(qsum(g.x * lead, sx, sy), qsum(g.y * lead, sx, sy));
    // A puddle-led quad (a flat mirror, mostly reflecting what stands on it) marches 12
    // longer steps, three to a lane, and refines twice: about half the work.
    float pq = qsum(pud * lead, sx, sy);
    float gr = pq > 0.5 ? 1.32 : 1.15, ns = pq > 0.5 ? 3.0 : 5.0;
    float jitter = frac(52.9829189 * frac(dot(floor(pos * 0.5), float2(0.06711056, 0.00583715))));
    float3 r = reflect(normalize(p0), n0);
    float2 gsz = 1.0 / fp_texp[1].xy;                 // the guest screen, in pixels
    float s0 = length(p0) * 0.03 + 0.05;
    // This lane's five steps: the first hit, and the first step that left the screen or went
    // behind the camera (the projected ray is a line, so it does not come back).
    float hit = 99.0, gone = 99.0;
    [loop] for (int j = 0; j < (int)ns; j++) {
        float i = lane * ns + j;
        float t = ssr_t(s0, jitter, i, gr), step_len = s0 * pow(gr, i);
        float3 q = p0 + r * t;
        float2 gq = a * (q.xy / q.z) + b;
        bool out_ = q.z * sign(rz) <= 0.0 || any(gq < 0.0) || any(gq > gsz);
        float gap = abs(q.z) - abs(fog_view(gq, a, b, rz).z);
        bool h = !out_ && gap > 0.0 && gap < step_len * 3.0 + 0.03 * abs(q.z);
        gone = (out_ && gone > 98.0) ? i : gone;
        hit = (h && hit > 98.0) ? i : hit;
    }
    hit = qmin(hit, sx, sy);
    gone = qmin(gone, sx, sy);
    if (!(hit < gone)) return 0;
    // Refine between the hit and the step before it.
    float lo = hit < 0.5 ? 0.0 : ssr_t(s0, jitter, hit - 1.0, gr), hi = ssr_t(s0, jitter, hit, gr);
    [loop] for (int m_ = 0; m_ < (pq > 0.5 ? 2 : 4); m_++) {
        float m = 0.5 * (lo + hi);
        float3 qm = p0 + r * m;
        float2 gm = a * (qm.xy / qm.z) + b;
        if (abs(qm.z) > abs(fog_view(gm, a, b, rz).z)) hi = m; else lo = m;
    }
    float3 qh = p0 + r * hi;
    float2 hg = a * (qh.xy / qh.z) + b + (g - g0);
    float2 e = min(hg, gsz - hg) / (0.1 * gsz);
    float conf = saturate(min(e.x, e.y)) * saturate(2.0 - 2.0 * hit / (4.0 * ns));
    // The depth-aware part: only this pixel's own surface takes the quad's reflection.
    float same = (abs(p.z - p0.z) < 0.02 * abs(p0.z) + 0.01 && dot(n, n0) > 0.9) ? 1.0 : 0.0;
    float3 c = rsx_texmode(rsx_tex[0].SampleLevel(rsx_samp[0], (hg * tsc + tof) * fp_texp[0].xy, 0.0), 0u).rgb;
    return float4(c, conf * same);
}
// @endif

// @if VOL_FOG
// Volumetric fog: the air in front of the scene scatters sunlight wherever the sun reaches
// it, so the shadows of trees and cliffs cut the haze into shafts. Each pixel steps along its
// view ray through the sun pass's shadow map (sun_shadow.hlsl keeps it as rsx_kept_tex2 and
// hands over its cascade transform, vol_handoff): the shadow coordinates are affine in view
// space, so along the ray they are a lerp from the camera's to the ray end's. The light gathered
// (lit steps, each fading with the distance it has crossed) is added before the game's fog,
// so far shafts fog like the surfaces behind them. Unshadowed past the map's edge and past
// VOL_RANGE. The sun pass is a raster shadow map always (the ray-traced sun shadow answers
// per pixel at the surface, not along the ray). The shadow map's helpers (vol_sc, vol_lit) are
// in scene_fog_head.hlsl, shared with the blast clouds. VOL_DEBUG shows the march's own shadow at
// the surface instead (dark: shadowed; magenta: off the map), to line up with the real shadows.
#ifndef VOL_DENSITY
#define VOL_DENSITY 0.012   // scattering per view unit, on top of the game's own fog slope
#endif
#ifndef VOL_GAIN
#define VOL_GAIN 0.35  // light at the sun's own direction through fully lit air
#endif
#define VOL_STEPS 16            // steps per pixel at 1x; above 1x fewer (vol_fog)
#define VOL_RANGE 90.0      // view units marched at most
// The axis signs from p to the game's view space (as wet_s).
float3 vol_s(float3 ray) {
    float sz = ray.z < 0.0 ? -1.0 : 1.0;
    float2 uv = ray.xy / ray.z;
    return float3(ddx_fine(uv.x) < 0.0 ? sz : -sz, ddy_fine(uv.y) < 0.0 ? sz : -sz, sz);
}
// The sunlight scattered towards the camera along direction `dir` (p space, unit) out to `r`.
float3 vol_fog(float3 dir, float r, float3 s, float jitter, float3 fog_col, float slope) {
    float4 sd = asfloat(rsx_fx_lights.Load4(VOL_HANDOFF + 64u));   // sun direction, view w
    // Henyey-Greenstein (g 0.6) over its own peak, with no broad base: 1 looking into the sun,
    // 0.04 across it, 0.016 away. Air away from the sun adds nothing, so the scene keeps its
    // palette and contrast (no grey haze over the shadows); the shafts show towards the sun.
    // Where it would add under 1/255 at most the march is skipped (most of the screen when
    // the camera faces away from the sun).
    float mu = dot(dir, normalize(sd.xyz * s));
    float hb = 1.36 - 1.2 * mu;
    float phase = 0.064 / (hb * sqrt(hb));
    if (phase * VOL_GAIN < 0.004) return (float3)0.0;
    float tmax = min(r, VOL_RANGE);
    float3 sc0 = vol_sc((float3)0.0, sd.w), sc1 = vol_sc(dir * s * tmax, sd.w);
    float2 sz; rsx_kept_tex2.GetDimensions(sz.x, sz.y);
    float sigma = VOL_DENSITY + max(slope, 0.0);
    // Steps per pixel by the render scale: a guest pixel spans 1 / (fp_alpha.y * fp_alpha.w)
    // host pixels, each with its own jitter, so above 1x each takes fewer and the guest pixel
    // keeps its samples (16 at 1x, 8 at 2x: 32 a guest pixel). The transmittance to each step
    // is carried by one multiply a step rather than an exp.
    int n = clamp((int)(VOL_STEPS * sqrt(fp_alpha.y * fp_alpha.w) + 0.5), 4, VOL_STEPS);
    float dt = tmax / (float)n;
    float tr = exp(-sigma * jitter * dt), step_tr = exp(-sigma * dt);
    float acc = 0.0;
    [loop] for (int i = 0; i < n; i++) {
        float f = (i + jitter) / (float)n;
        acc += vol_lit(lerp(sc0, sc1, f), sz) * tr;
        tr *= step_tr;
    }
    acc *= sigma * dt;
    float3 tint = lerp(float3(1.0, 0.9, 0.75), fog_col, 0.35);
    return tint * acc * phase * VOL_GAIN;
}
// @endif

// @if WETNESS PUDDLES
// Wet ground and puddles, anchored in the world: rsx_fx_params 4..6 are the game's view to
// world rows (camera position in w, set by the engine from the sun pass's vertex constants).
// The pass's view position p differs from the game's view space by an axis sign each, found
// from the projection (wet_s). Until the engine has set the rows (or in a replay without
// RSX_FX_VIEW) the stand-in is the view's y for up and p.xz for the ground, which slides as
// the camera moves. PUDDLE_SCALE sets the noise's cells per world unit (about a metre),
// PUDDLE_UP the least up a normal needs to hold water.
#ifndef PUDDLE_SCALE
#define PUDDLE_SCALE 0.5
#endif
#ifndef PUDDLE_LEVEL
#define PUDDLE_LEVEL 0.64   // the noise level water fills up to: higher, fewer puddles
#endif
#ifndef PUDDLE_UP
#define PUDDLE_UP 0.75
#endif
bool wet_world() { return dot(rsx_fx_params[4].xyz, rsx_fx_params[4].xyz) > 0.5; }
// The axis signs from p to the game's view space (its projection: x grows to the left, y up,
// z forward), from how the quad's screen position follows p.
float3 wet_s(float3 ray) {
    float sz = ray.z < 0.0 ? -1.0 : 1.0;
    float2 uv = ray.xy / ray.z;
    return float3(ddx_fine(uv.x) < 0.0 ? sz : -sz, ddy_fine(uv.y) < 0.0 ? sz : -sz, sz);
}
// World up in p space.
float3 wet_up(float3 s) {
    return wet_world() ? normalize(rsx_fx_params[5].xyz * s) : float3(0.0, 1.0, 0.0);
}
// The ground plane's coordinates: world x and z.
float2 wet_plane(float3 p, float3 s) {
    if (!wet_world()) return p.xz;
    float3 v = p * s;
    return float2(dot(rsx_fx_params[4].xyz, v) + rsx_fx_params[4].w,
                  dot(rsx_fx_params[6].xyz, v) + rsx_fx_params[6].w);
}
float wet_hash(float2 c) {   // an integer hash (no sin): cells are whole numbers or near
    uint2 q = uint2(int2(floor(c * 16.0))) * uint2(1597334673u, 3812015801u);
    return (float)((q.x ^ q.y) * 1597334673u) * (1.0 / 4294967296.0);
}
float wet_noise(float2 x) {
    float2 i = floor(x), f = frac(x);
    f = f * f * (3.0 - 2.0 * f);
    return lerp(lerp(wet_hash(i), wet_hash(i + float2(1.0, 0.0)), f.x),
                lerp(wet_hash(i + float2(0.0, 1.0)), wet_hash(i + 1.0), f.x), f.y);
}
float wet_fbm(float2 x) {
    return 0.65 * wet_noise(x) + 0.35 * wet_noise(x * 2.13 + 17.0);
}
// Rain rings: in each cell of the ground plane a drop lands at a random moment of each
// 0.9 s and its ring spreads and fades; returns the water's height (for the normal).
float wet_rings(float2 q, float t) {
    float h = 0.0;
    [unroll] for (int o = 0; o < 2; o++) {
        float2 x = q + o * float2(0.37, 0.61);
        float2 c = floor(x);
        float2 f = frac(x) - 0.5 - (float2(wet_hash(c + 3.1), wet_hash(c + 7.7)) - 0.5) * 0.5;
        float ph = frac(t / 900.0 + wet_hash(c));
        float r = length(f) - ph * 0.45;
        h += exp(-r * r / 0.0012) * (1.0 - ph) * sin(r * 90.0);
    }
    return h;
}
// @endif

// @if RT_SHADOWS
#if RT_SHADOWS
// Ray-traced GI (Perihelion's rsx/rt/gi.rs, the backend's PH_RT_GI=1) through set 1: binding 3
// is the exchange (sun_shadow.hlsl lays it out: "GIEX" at byte 8 when it is one, then the
// quarter-resolution depths from byte 32 and the frame before's filtered GI after them).
// The push constants and ph_rt_req are declared in rt_lights.hlsl (before this file), where
// the list lights' shadows file their rays.
[[vk::binding(3, 1)]] RWByteAddressBuffer ph_rt_gi;
// DDGI probes (exchange header byte 28 bit 2): Perihelion's world-fixed probe grid, 32 x 16 x
// 32 probes around the camera, each L1 spherical harmonics of the light arriving at it. The
// section follows the visibility section: three float4 rows taking ray space (x z, y z, z for
// target pixel (x, y) at view depth z) to world (w: the camera), the grid's first cell's corner
// and the spacing, the target's size, then 80 bytes a probe (Perihelion's PH_DDGI_PROBE_BYTES: four
// float4 of L1 harmonics, then the depth harmonics as eight halves for the visibility test).
static const uint3 DDGI_PD = uint3(32u, 16u, 32u);
// The probes follow the visibility section, and the reflection section (16 bytes a grid
// pixel) when header bit 4 says it is there.
uint ddgi_base() {
    uint q = ph_rt_gi.Load(0);
    return 32u + q * 36u + ((ph_rt_gi.Load(28) & 16u) != 0u ? q * 16u : 0u);
}
// Ray-traced reflections (Perihelion's PH_RT_REFLECT, header bit 4): the grid pixel under
// guest uv `uv` and whether this pixel is that grid pixel's own (its 4x4 block's top left);
// false without the section.
bool rt_refl_cell(float2 uv, out uint i, out bool own) {
    i = 0u;
    own = false;
    if (ph_rt.mode != 3u || ph_rt_gi.Load(8) != 0x58454947u || (ph_rt_gi.Load(28) & 16u) == 0u) return false;
    uint q = ph_rt_gi.Load(0), wh = ph_rt_gi.Load(4);
    uint2 qs = uint2(wh & 0xffffu, wh >> 16);
    if (any(qs == 0u) || (ph_rt.width >> 2) != qs.x || (ph_rt.height >> 2) != qs.y || any(uv < 0.0) || any(uv >= 1.0)) return false;
    float2 f = uv * float2(qs * 4u);
    uint2 gp = uint2(f) >> 2;
    i = gp.y * qs.x + gp.x;
    own = all((uint2(f) & 3u) == 0u);
    return i < q;
}
// The grid pixel's gloss for the rays to pick their pixels and spread by (0: none), stored
// every frame by the pixel that owns it.
void rt_refl_store(float2 uv, float gloss) {
    uint i;
    bool own;
    if (rt_refl_cell(uv, i, own) && own)
        ph_rt_gi.Store(32u + ph_rt_gi.Load(0) * 36u + i * 16u, asuint(isfinite(gloss) ? max(gloss, 0.0) : 0.0));
}
// The traced reflection for this pixel's grid pixel: rgb, and the share of its rays that hit
// (0 where they found nothing or there are none, so the screen-space fallback stays).
float4 rt_refl_fetch(float2 uv) {
    uint i;
    bool own;
    if (!rt_refl_cell(uv, i, own)) return (float4)0;
    uint2 h = ph_rt_gi.Load2(32u + ph_rt_gi.Load(0) * 36u + i * 16u + 8u);
    float4 r = float4(f16tof32(h.x), f16tof32(h.x >> 16), f16tof32(h.y), f16tof32(h.y >> 16));
    if (!all(isfinite(r))) return (float4)0;
    // The count rides in the weight's integer part (Perihelion's running mean).
    float hit = saturate((r.w - floor(r.w)) / 0.875);
    return float4(max(r.rgb, 0.0), r.w >= 1.0 ? hit : 0.0);
}
bool ddgi_on() {
    return ph_rt.mode == 3u && ph_rt_gi.Load(8) == 0x58454947u && (ph_rt_gi.Load(28) & 4u) != 0u;
}
// This pixel's world position (uv on the guest screen, vz its view depth); false without probes.
bool ddgi_world(float2 uv, float vz, out float3 wp) {
    wp = (float3)0;
    if (!ddgi_on()) return false;
    uint b = ddgi_base();
    float4 r0 = asfloat(ph_rt_gi.Load4(b)), r1 = asfloat(ph_rt_gi.Load4(b + 16u)), r2 = asfloat(ph_rt_gi.Load4(b + 32u));
    float4 g = asfloat(ph_rt_gi.Load4(b + 48u)), t = asfloat(ph_rt_gi.Load4(b + 64u));
    float z = abs(vz);
    if (!(g.w > 0.0) || !(z > 0.0) || z > 1e4) return false;
    float3 r = float3(uv * t.xy * z, z);
    wp = float3(dot(r0.xyz, r) + r0.w, dot(r1.xyz, r) + r1.w, dot(r2.xyz, r) + r2.w);
    return all(isfinite(wp));
}
// How far a probe sees towards a surface `r` spacings away in direction `d`, from its depth
// harmonics (distance `m1`, squared `m2`): Perihelion's ph_ddgi_visibility, the same numbers.
float ddgi_vis(float4 m1, float4 m2, float3 d, float r) {
    float mean = max(m1.x * 0.282095 + 0.488603 * (m1.y * d.y + m1.z * d.z + m1.w * d.x), 0.05);
    if (r <= mean) return 1.0;
    float sq = m2.x * 0.282095 + 0.488603 * (m2.y * d.y + m2.z * d.z + m2.w * d.x);
    float var = max(sq - mean * mean, 0.0) + 0.02;
    float dd = r - mean;
    float p = var / (var + dd * dd);
    return p * p * p;
}
// Contact shading at full resolution (RT_GI_CONTACT): the GI's rays and visibility are a
// quarter-resolution grid, too coarse for the crease where a rock meets the ground or a foot
// the floor, so the replaced ambient there read flat. Eight depth taps on two rings round
// guest pixel `g` (3 and 7 guest pixels), each the obscurance of the view position it lands on
// over this pixel's plane (`p` its view position, `n` its normal, `ray`, `drx`, `dry` as
// rt_gi_fog's), within a few pixels' footprint of this one. 1: open, down to 1 - RT_GI_CONTACT.
#ifndef RT_GI_CONTACT
#define RT_GI_CONTACT 0.6
#endif
float rt_gi_contact(float2 g, float3 p, float3 n, float3 ray, float3 drx, float3 dry) {
    if (RT_GI_CONTACT <= 0.0) return 1.0;
    if (dot(n, p) > 0.0) n = -n;   // towards the camera
    float reach = 0.04 * length(p);
    float occ = 0.0;
    [unroll] for (uint k = 0u; k < 8u; k++) {
        float an = float(k) * 0.785398 + ((k & 1u) != 0u ? 0.392699 : 0.0);
        float2 o = float2(cos(an), sin(an)) * ((k & 1u) != 0u ? 7.0 : 3.0);
        float2 tg = g + o;
        float2 tuv = tg * fp_texp[1].xy;
        float3 pk = rsx_texmode(rsx_tex[1].SampleLevel(rsx_samp[1], tuv, 0.0), 1u).xyz;
        float td = dot(pk, fp_constants[0].xyz);
        if (td > fp_constants[1].x) continue;   // sky
        float tw = td * fp_constants[3].z + fp_constants[3].w;
        float3 tr = ray + drx * (o.x * fp_texp[1].x) + dry * (o.y * fp_texp[1].y);
        float3 v = tr / tw - p;
        float dl = length(v);
        if (!(dl > 1e-5)) continue;
        occ += saturate(dot(v, n) / dl - 0.15) * saturate(1.0 - dl / reach);
    }
    return 1.0 - RT_GI_CONTACT * saturate(occ / 8.0 * 1.5);
}
// The bounce the probes round world position `wp` give a surface facing `n` (world), as the
// mean radiance over its hemisphere (irradiance over pi, as the screen GI); w: their weight.
float4 ddgi_irradiance(float3 wp, float3 n) {
    uint b = ddgi_base();
    float4 g = asfloat(ph_rt_gi.Load4(b + 48u));
    float s = g.w;
    float3 c0 = round(g.xyz / s);
    // Probe centres are at (cell + 0.5) * s; a little off the surface so its own probe counts.
    float3 gp = (wp + n * (0.2 * s)) / s - 0.5;
    float3 bc = floor(gp), fr = gp - bc;
    float3 sum = (float3)0;
    float sw = 0.0;
    [unroll] for (uint k = 0u; k < 8u; k++) {
        float3 o = float3(k & 1u, (k >> 1) & 1u, k >> 2);
        float3 cell = bc + o;
        float3 rel = cell - c0;
        if (any(rel < 0.0) || any(rel >= float3(DDGI_PD))) continue;
        int3 ci = int3(cell);
        int3 d = int3(DDGI_PD);
        int3 sl = (ci % d + d) % d;
        uint j = uint(sl.x) + uint(sl.y) * DDGI_PD.x + uint(sl.z) * DDGI_PD.x * DDGI_PD.y;
        // 80 bytes a probe, as the runtime writes them. The 64 read here before (the record
        // before its depth harmonics) never matched a probe's tag, so the probes never filled in.
        uint a = b + 80u + j * 80u;
        float4 e0 = asfloat(ph_rt_gi.Load4(a)), e1 = asfloat(ph_rt_gi.Load4(a + 16u));
        float4 e2 = asfloat(ph_rt_gi.Load4(a + 32u)), e3 = asfloat(ph_rt_gi.Load4(a + 48u));
        float cid = float(uint(ci.x & 255) | (uint(ci.y & 255) << 8) | (uint(ci.z & 255) << 16)) + 1.0;
        // Another cell's, empty, or inside geometry (a quarter of its rays saw back faces).
        if (e0.w != cid || !(e2.w > 0.0) || e1.w > 0.25) continue;
        float3 tri = lerp(1.0 - fr, fr, o);
        float3 tp = (cell + 0.5) * s - wp + 1e-5;
        float3 pd = normalize(tp);
        // Probes behind the surface weigh less (smoothly, as DDGI's wrap shading).
        float wn = (dot(pd, n) + 1.0) * 0.5;
        // And a probe with a wall or floor between it and the surface not at all: Chebyshev's
        // bound from its depth harmonics (ph_ddgi.h ph_ddgi_visibility), so light doesn't leak
        // through into rooms, under ledges and behind rocks.
        uint4 dh = ph_rt_gi.Load4(a + 64u);
        float4 m1 = float4(f16tof32(dh.x), f16tof32(dh.y), f16tof32(dh.z), f16tof32(dh.w));
        float4 m2 = float4(f16tof32(dh.x >> 16), f16tof32(dh.y >> 16), f16tof32(dh.z >> 16), f16tof32(dh.w >> 16));
        float wt = tri.x * tri.y * tri.z * (wn * wn + 0.05) * saturate(e2.w / 4.0) * ddgi_vis(m1, m2, -pd, length(tp) / s);
        // L1 irradiance: pi * L00 * Y00 + 2 pi / 3 * L1m * Y1m(n), over pi.
        float3 irr = e0.rgb * 0.282095 + (2.0 / 3.0) * 0.488603 * (e1.rgb * n.y + e2.rgb * n.z + e3.rgb * n.x);
        if (!all(isfinite(irr))) continue;
        sum += wt * max(irr, 0.0);
        sw += wt;
    }
    return sw > 1e-6 ? float4(sum / sw, saturate(sw * 4.0)) : (float4)0;
}
// The GI at `uv` (the pixel's place on the guest screen, 0..1; `w` its depth scale, the view z going as 1 / w), black without GI. Every
// fourth pixel each way also stores its depth (1 / view z; 0 for the sky) for GI's next
// frame: this pass covers the whole screen, the sun pass only its casters' rectangles.
// `ray` is this pixel's view ray (the view position is ray / w) and `dr` its change per unit
// of uv in x and y (the ray is linear across the screen), so a grid pixel's position comes
// from its depth; `n` is this pixel's surface normal from the view position's derivatives.
// Where the screen grid has no confidence (thin edges, off-grid detail), the DDGI probes at
// world position `wp` facing `wn` (when `has_w`) fill in.
// RT_GI_PLANE=1: the upsample's taps shifted along the ray derivatives and weighted by their
// distance from this pixel's plane too (the fallback if the lean weights halo a small object
// onto the ground round it).
#ifndef RT_GI_PLANE
#define RT_GI_PLANE 0
#endif
float3 rt_gi_fog(float2 uv, float vz, bool sky, float w, float3 scene, float3 ray, float3 drx,
                 float3 dry, float3 n, bool has_w, float3 wp, float3 wn, out float vis, out float sunt,
                 out float cov) {
    vis = 1.0;
    sunt = 1.0;
    // How much of this pixel the GI covers (0 to 1): the screen grid's confidence, then the
    // probes' share where it has none. 0 wherever nothing was traced for it (another target,
    // a cell without depth, an edge), and the game's own ambient stays there.
    cov = 0.0;
    if (ph_rt.mode != 3u || ph_rt_gi.Load(8) != 0x58454947u) return (float3)0;
    uint q = ph_rt_gi.Load(0), wh = ph_rt_gi.Load(4);
    uint2 qs = uint2(wh & 0xffffu, wh >> 16);
    // Only on the target GI runs at (the scene: its width and height over 4 are the grid's), so an
    // offscreen target neither stores over the scene's cells nor takes the scene's GI.
    if (any(qs == 0u) || (ph_rt.width >> 2) != qs.x || (ph_rt.height >> 2) != qs.y || any(uv < 0.0) || any(uv >= 1.0)) return (float3)0;
    float2 f = uv * float2(qs * 4u);
    uint2 gp = uint2(f) >> 2;
    uint i = gp.y * qs.x + gp.x;
    if (i >= q) return (float3)0;
    if (all((uint2(f) & 3u) == 0u)) {
        float a = abs(vz);
        float iz = !sky && isfinite(a) && a > 0.0 && a < 1e4 ? 1.0 / a : 0.0;
        ph_rt_gi.Store(32u + i * 4u, asuint(iz));
        // The albedo section (when the runtime has one): this pixel's hue for GI's hits to
        // take, the scene colour held to luminance 0.5 (the old grey's) and at most 0.9 a
        // channel, so a bounce off it is as bright as before but coloured; and its depth.
        if ((ph_rt_gi.Load(28) & 1u) != 0u) {
            float l = dot(scene, float3(0.2126, 0.7152, 0.0722));
            float3 alb = (l > 0.02 && all(isfinite(scene))) ? min(scene * (0.5 / l), 0.9) : (float3)0.5;
            uint c = uint(alb.r * 255.0 + 0.5) | (uint(alb.g * 255.0 + 0.5) << 8) | (uint(alb.b * 255.0 + 0.5) << 16) | (255u << 24);
            ph_rt_gi.Store2(32u + q * 12u + i * 8u, uint2(c, asuint(iz)));
        }
    }
    if (sky) return (float3)0;
    // Joint-bilateral upsampling: the 2x2 grid pixels around this one (each the top-left of
    // its 4x4 block), bilinear weights times how near each one's depth (from the
    // exchange's depth section) is to this pixel's, so the GI keeps to its surface across depth edges (a
    // character against the ground behind). The GI passes already filter spatially (a-trous);
    // a last 4x4 tent filter here as well, 16 taps a full-resolution pixel, cost about 9 ms a
    // frame at 2x (grcap2).
    float2 t = (f - 0.5) * 0.25;
    int2 b0 = int2(floor(t));
    float sum_w = 0.0;
    float3 sum = (float3)0;
    // The visibility section (header byte 28 bit 1): the GI rays' running ambient visibility
    // per grid pixel, upsampled with the same weights.
    bool has_vis = (ph_rt_gi.Load(28) & 2u) != 0u;
    float2 vsum = 0.0;
    float vsum_w = 0.0, vdep = 0.0, tsum = 0.0;
    [unroll] for (uint k = 0u; k < 4u; k++) {
        int2 o = b0 + int2(k & 1u, k >> 1);
        float2 tw = max(1.0 - abs(float2(o) - t), 0.0);
        int2 c = clamp(o, int2(0, 0), int2(qs) - 1);
        uint j = uint(c.y) * qs.x + uint(c.x);
        float2 cuv = (float2(c * 4) + 0.5) / float2(qs * 4u);
        // The grid pixel's depth from the exchange (1 / |view z|, stored this frame by the sun
        // pass and this pass; 0 for sky or nothing stored), not a depth-texture sample: the
        // texture read and its unpacking were most of this loop's cost.
        float iz = asfloat(ph_rt_gi.Load(32u + j * 4u));
        if (!(iz > 0.0)) continue;                                  // sky, or not stored
        float2 duv = cuv - uv;
#if RT_GI_PLANE
        float3 rk = ray + drx * duv.x + dry * duv.y;
#else
        // Lean (default): the grid pixel taken along this pixel's own view ray, depth ratio only;
        // no ray derivatives or plane term (about 2.4 ms of the upsample at 2x, grcap2).
        float3 rk = ray;
#endif
        float cw = iz * abs(rk.z);                                  // its w: view z = rk.z / w
        float rel = abs(cw / w - 1.0);
        // Half weight 3% apart, a twentieth 13% apart: sloped ground (grazing floors change
        // depth fast between grid pixels) stays smooth, while steps and outlines stay sharp.
        // Times the grid pixel's distance from this pixel's plane (2% of the view distance:
        // half weight): a glove just above the ground is near it in depth but off its plane,
        // so the glove's bounce doesn't halo onto the ground round it, nor the ground's onto it.
#if RT_GI_PLANE
        float3 vk = rk / cw;
        float3 p0 = ray / w;
        float pd = abs(dot(vk - p0, n)) / (0.02 * length(p0) + 1e-6);
        float wt = tw.x * tw.y / ((1.0 + rel * rel * 1000.0) * (1.0 + pd * pd));
#else
        float wt = tw.x * tw.y / (1.0 + rel * rel * 1000.0);
#endif
        tsum += tw.x * tw.y;
        if (has_vis) {
            // w: the samples behind it (1 to 16; 0 from a runtime that doesn't count them, read
            // as settled), so a pixel just restarted weighs less than its settled neighbours.
            float4 vh = asfloat(ph_rt_gi.Load4(32u + q * 20u + j * 16u));
            float vn = vh.w > 0.0 ? vh.w * vh.w : 256.0;
            if (vh.z > 0.0 && all(vh.xy == vh.xy)) { vsum += wt * vn * saturate(vh.xy); vsum_w += wt * vn; vdep += wt; }
        }
        uint2 h = ph_rt_gi.Load2(32u + q * 4u + j * 8u);
        // Zero (no bounce: its rays missed or found nothing lit) counts as zero. Skipping it
        // averaged only the grid pixels whose rays hit something, so a small sunlit object (a
        // glove) haloed the ground round it with its full bounce.
        float3 g = float3(f16tof32(h.x), f16tof32(h.x >> 16), f16tof32(h.y));
        if (!all(isfinite(g))) continue;
        g = max(g, 0.0);
        sum += wt * g;
        sum_w += wt;
    }
    // Confidence: how much of the footprint is on this pixel's own surface (the depth weights
    // over the bare tent weights). A thin edge whose grid pixels all lie on the surface behind
    // it (a glove against the ground) has none, and its GI and occlusion fade out rather than
    // take the background's: the background's bounce bled across silhouettes as a halo.
    float inv_t = 2.0 / max(tsum, 1e-4);
    if (vsum_w > 1e-6) {
        float vc = saturate(vdep * inv_t);
        vis = lerp(1.0, vsum.x / vsum_w, vc);
        sunt = lerp(1.0, vsum.y / vsum_w, vc);
    }
    float conf = sum_w > 1e-6 ? saturate(sum_w * inv_t) : 0.0;
    float3 res = sum_w > 1e-6 ? sum / sum_w * conf : (float3)0;
    cov = conf;
    // Header bit 3 (PH_RT_DDGI_SHOW=1): the probes alone, a check of the probes.
    bool only = (ph_rt_gi.Load(28) & 8u) != 0u;
    if (has_w && (conf < 1.0 || only)) {
        float4 pg = ddgi_irradiance(wp, wn);
        res = only ? pg.rgb * pg.w : res + pg.rgb * pg.w * (1.0 - conf);
        cov = only ? pg.w : conf + pg.w * (1.0 - conf);
    }
    return res;
}
#endif
// @endif

float4 main(PSInput input) : SV_TARGET {
    float2 g = input.position.xy * fp_alpha.yw;   // guest pixel
    float3 pk = rsx_texmode(rsx_tex[1].Sample(rsx_samp[1], g * fp_texp[1].xy), 1u).xyz;
    float d = dot(pk, fp_constants[0].xyz);
    bool sky = d > fp_constants[1].x;
    float3 ray = input.tc1.xyz;
    float len = length(ray);
    float w = d * fp_constants[3].z + fp_constants[3].w;   // the view position is ray / w
    float4 h0 = rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], input.tc0.xy * fp_texp[0].xy), 0u);
#if SHOCKWAVE
    h0 = shockwave(input.position.xy, input.tc0.xy, h0);   // before any lighting edits h0
#endif
// @if BLAST_HEAT
#if BLAST_HEAT
    h0 = bfx_heat(input.tc0.xy, ray, w, sky, h0);           // the same: the scene through the heat
#endif
// @endif
// @if RT_SHADOWS
#if RT_SHADOWS
    // GI, before the fog, as ReShade's RTGI composites over a finished image: the rays'
    // ambient visibility darkens only the ambient part of the colour (the part the sun doesn't
    // light, from the rays' own sun term at the pixel: N.L times a shadow ray), and only
    // bounced sunlight is added: the irradiance the rays gathered (tinted by what they hit)
    // times this pixel's own albedo. This pass has no albedo, so it is the colour over an
    // estimate of the light on it (RT_GI_SHADE in shadow, 1 in full sun): a dark surface (black
    // straps) stays dark under the bounce. Adding light over the game's own ambient made a flat
    // haze. RT_GI_DIRECT: how much of a fully sunlit pixel's colour is the sun's.
    {
        // RT_GI_GAIN 6 and the squared visibility: at 2 and V the change was under 1% of a
        // pixel on average and hard to see side by side (grcap2); 6 and V^2 make the warm
        // bounce on the step faces and the contact shading under the steps and rocks read.
        static const float RT_GI_GAIN = 6.0, RT_GI_DIRECT = 0.85, RT_GI_SHADE = 0.35;
        // RT_GI_REPLACE (default on): the rays' sky and bounce replace the game's ambient;
        // RT_GI_BOOST scales the bounce there. Both overridable by a define for tuning.
#ifndef RT_GI_REPLACE
#define RT_GI_REPLACE 1
#endif
#ifndef RT_GI_BOOST
#define RT_GI_BOOST 2.0
#endif
#ifndef RT_GI_SKY
#define RT_GI_SKY 0.3
#endif
#ifndef RT_GI_LIMIT
#define RT_GI_LIMIT 1.2
#endif
#ifndef RT_GI_FAR
#define RT_GI_FAR 60.0
#endif
#ifndef RT_GI_KEEP_HI
#define RT_GI_KEEP_HI 0.75
#endif
// RT_GI_DEPTH (default on): the GI scales the baked ambient (RT_GI_FLOOR to RT_GI_CAP of it)
// rather than adding its own light; 0 is the previous sum.
#ifndef RT_GI_DEPTH
#define RT_GI_DEPTH 1
#endif
#ifndef RT_GI_FLOOR
#define RT_GI_FLOOR 0.7
#endif
#ifndef RT_GI_CAP
#define RT_GI_CAP 1.1
#endif
        float vis, sunt;
        // The ray per unit of uv, and the surface normal from the view position's derivatives
        // (taken here, in uniform control flow).
        float2 guv = g * fp_texp[1].xy;
        float2 duvp = float2(ddx(guv.x), ddy(guv.y));
        float3 drx = ddx(ray) / (abs(duvp.x) > 1e-9 ? duvp.x : 1e-9);
        float3 dry = ddy(ray) / (abs(duvp.y) > 1e-9 ? duvp.y : 1e-9);
        float3 vp = ray / w;
        float3 nn = cross(ddx(vp), ddy(vp));
        nn = dot(nn, nn) > 1e-20 ? normalize(nn) : float3(0.0, 0.0, 1.0);
        // World position and normal for the DDGI probes (derivatives here, in uniform flow),
        // the normal turned to face the camera.
        float3 wpos;
        bool has_w = ddgi_world(guv, ray.z / w, wpos);
        float3 wn = cross(ddx(wpos), ddy(wpos));
        wn = dot(wn, wn) > 1e-20 ? normalize(wn) : float3(0.0, 1.0, 0.0);
        if (has_w) {
            uint db = ddgi_base();
            float3 cam = float3(asfloat(ph_rt_gi.Load(db + 12u)), asfloat(ph_rt_gi.Load(db + 28u)), asfloat(ph_rt_gi.Load(db + 44u)));
            if (dot(wn, cam - wpos) < 0.0) wn = -wn;
        }
        float cov;
        float3 gi = rt_gi_fog(guv, ray.z / w, sky, w, h0.rgb, ray, drx, dry, nn, has_w, wpos, wn, vis, sunt, cov);
        // Perihelion's PH_RT_GI_GAIN (1 by default) scales it, from the exchange header; 0
        // there (a runtime that doesn't write it) means 1.
        float user_gain = asfloat(ph_rt_gi.Load(12));
        gi *= (user_gain > 0.0 && user_gain <= 16.0) ? user_gain : 1.0;
        float3 albedo = clamp(h0.rgb / lerp(RT_GI_SHADE, 1.0, saturate(sunt)), 0.0, 0.9);
        float3 ambient = h0.rgb * (1.0 - saturate(sunt) * RT_GI_DIRECT);
        // A sunlit pixel takes a third of the bounce: next to direct sun a bounce is a small
        // share of its light, and at full gain a small sunlit object (a glove) haloed the sunlit
        // ground round it with its own colour. Shadowed pixels, where the bounce is most of
        // what lights them, keep all of it.
        float k = RT_GI_GAIN * lerp(1.0, 0.3, saturate(sunt));
#if RT_GI_REPLACE
        // The game's flat ambient replaced, not darkened: what lights the unsunlit part is the
        // sky the GI rays see (RT_GI_SKY of the old fill, times their visibility squared, so
        // open ground keeps most of it and creases, undersides and the forest floor under the
        // canopy lose it) plus the sunlight they bring back off what they hit, at up to the
        // pixel's own colour again. Shadows read deeper and the bounce carries direction: a
        // sunlit wall lights the ground beside it, and nothing lights a crevice evenly.
        float3 add = min(albedo * gi * k * RT_GI_BOOST, h0.rgb * RT_GI_LIMIT + 0.05);
        // Kept from the replacement, back to the game's own light: far surfaces (from
        // RT_GI_FAR view units, fully by twice that), where the rays are sparse and the canopy
        // went flat and grey; and highlights (a channel over RT_GI_KEEP_HI), where the
        // "ambient" share of the colour is mostly specular sparkle (armour). 0 turns either off.
        float keep = 0.0;
        if (RT_GI_FAR > 0.0) keep = saturate(length(vp) / RT_GI_FAR - 1.0);
        if (RT_GI_KEEP_HI > 0.0) keep = max(keep, saturate((max(h0.r, max(h0.g, h0.b)) - RT_GI_KEEP_HI) / max(1.0 - RT_GI_KEEP_HI, 1e-3)));
#if RT_GI_DEPTH
        // Depth without haze (default): the GI rescales the baked ambient it replaces instead
        // of adding its own light. Its estimate of the light there (the rays' sky share by their
        // visibility squared, plus the bounce over the ambient's brightness) becomes a factor
        // on that ambient, at least RT_GI_FLOOR of it times the visibility (open ground keeps
        // its light; only what the rays find occluded darkens) and at most RT_GI_CAP. The
        // bounce's hue tints it by its share, held to 0.8 to 1.25 a channel, so the palette
        // stays the game's. The old sum (ambient * sky + bounce, up to 1.2 of the pixel plus
        // 0.05) darkened the dark quartile by 11 to 25% with less local contrast (round 6.8
        // tour, Molonoth 3% darker but 13% flatter): flat, muddy shadows. The full-resolution
        // contact term then darkens the creases the quarter-resolution rays miss.
        {
            static const float3 L3 = float3(0.2126, 0.7152, 0.0722);
            float v2 = vis * vis;
            float la = max(dot(ambient, L3), 1e-3);
            float lb = dot(add, L3);
            float t = clamp(RT_GI_SKY * v2 + lb / la, RT_GI_FLOOR * v2, RT_GI_CAP);
            float3 hue = lb > 1e-4 ? add / lb : (float3)1;
            float3 tint = clamp(lerp((float3)1, hue, saturate(lb / la / max(t, 1e-3)) * 0.5), 0.8, 1.25);
            float3 amb2 = ambient * t * tint * rt_gi_contact(g, vp, nn, ray, drx, dry);
            // Scaled by the GI's coverage: where nothing was traced (cov 0) the game's own
            // ambient stays (the raster fallback).
            if (!sky) h0.rgb = h0.rgb - (ambient - amb2) * (1.0 - keep) * saturate(cov);
        }
#else
        // Scaled by the GI's coverage: where nothing was traced (cov 0) removing the ambient
        // would leave it dark (check 2's blocks on Zolar), so the game's own light stays.
        if (!sky) h0.rgb = h0.rgb - (ambient * (1.0 - RT_GI_SKY * vis * vis) - add) * (1.0 - keep) * saturate(cov);
#endif
#else
        // And at most half the pixel's own colour again (plus a little for black): a shadowed
        // patch of ground under a sunlit character took its bounce at several times its own
        // light, a bright halo round the glove.
        float3 add = min(albedo * gi * k, h0.rgb * 0.5 + 0.03);
        if (!sky) h0.rgb = h0.rgb - ambient * (1.0 - vis * vis) + add;
#endif
    }
#endif
// @endif

// @if BLAST_LIGHT FIRE_LIGHT LIT_SMOKE SHOCKWAVE EMISSIVE_LIGHTS
#if BLAST_LIGHT || FIRE_LIGHT || LIT_SMOKE || SHOCKWAVE || EMISSIVE_LIGHTS
    if (all(uint2(input.position.xy) == 0u)) {     // the screen's size, for the particles and glow
        float2 hs; rsx_tex[1].GetDimensions(hs.x, hs.y);
        rsx_fx_lights.Store2(8, asuint(hs));
#if SHOCKWAVE
        shock_record();
#endif
    }
#endif
// @endif
#if (SSR || BLAST_LIGHT || FIRE_LIGHT || WETNESS || PUDDLES || EMISSIVE_LIGHTS) && !FX_NOP
#if SSR
    // Gloss from the G-buffer the sun pass kept (normal in xyz, gloss in w).
    float2 ksz; rsx_kept_tex.GetDimensions(ksz.x, ksz.y);
    float gloss = rsx_kept_tex.Load(int3(g * fp_texp[1].xy * ksz, 0)).w;
#if RT_SHADOWS
    // For the reflection rays (every grid pixel, glossy or not, so one gone dull stops them).
    rt_refl_store(g * fp_texp[1].xy, gloss);
#endif
#endif
#if WETNESS
    // Wet: everything but the sky darker (the droplets and rain rings below, on the ground).
    if (!sky) h0.rgb *= lerp(1.0, 0.7, WET_AMOUNT);
#endif
    // The block skips, a whole 2x2 quad at once, where nothing would change: no glossy pixel
    // in the quad (most of the frame), no flash light, no ground facing up (wetness's
    // droplets), or none inside the puddle mask.
    bool fx_run = false;
    float gsx = (fmod(floor(input.position.x), 2.0) < 0.5) ? 1.0 : -1.0;
    float gsy = (fmod(floor(input.position.y), 2.0) < 0.5) ? 1.0 : -1.0;
#if SSR
    float gq = max(gloss, gloss + gsx * ddx_fine(gloss));
    gq = max(gq, gq + gsy * ddy_fine(gq));
    fx_run = gq > 0.045;                              // under it k stays below 2% (faded out)
#endif
#if BLAST_LIGHT || FIRE_LIGHT
    fx_run = fx_run || blast_any();
#endif
#if EMISSIVE_LIGHTS
#if EMISSIVE_MERGE
    // Merged lights: the block runs in the pass's first quad (the merge) and in quads inside the
    // last set's union rectangle; the per-pixel path where the buffer lacks the kept half.
    bool emit_set = emit_merge_ok();
    uint4 emit_hd = emit_set ? emit_set_head() : (uint4)0;
    if (emit_set) {
        float eq = (all(uint2(input.position.xy) < 2u) || (emit_hd.y != 0u && emit_in(g, emit_hd.zw))) ? 1.0 : 0.0;
        eq = max(eq, eq + gsx * ddx_fine(eq));
        eq = max(eq, eq + gsy * ddy_fine(eq));
        fx_run = fx_run || eq > 0.5;
    } else {
        fx_run = fx_run || emissive_any();
    }
#else
    fx_run = fx_run || emissive_any();
#endif
#endif
#if PUDDLES || WETNESS
    {
        float3 pu = ray / (sky ? 1.0 : w);
        float3 nu = normalize(cross(ddx_fine(pu), ddy_fine(pu)));
        nu *= -sign(dot(nu, pu));
        float3 su = wet_s(ray);
        float nuy = dot(nu, wet_up(su));
        // Ground facing up inside the puddle mask (the test below, without its soft edge).
#if WETNESS
        float uq = (!sky && nuy > PUDDLE_UP) ? 1.0 : 0.0;
#else
        float uq = (!sky && nuy > PUDDLE_UP && wet_fbm(wet_plane(pu, su) * PUDDLE_SCALE) > PUDDLE_LEVEL) ? 1.0 : 0.0;
#endif
        uq = max(uq, uq + gsx * ddx_fine(uq));
        uq = max(uq, uq + gsy * ddy_fine(uq));
        fx_run = fx_run || uq > 0.5;
    }
#endif
    if (fx_run)
    {
        // Every lane of a quad runs this (ssr() shares work across the quad), sky with weight 0.
        float wv = sky ? 1.0 : w;
        float3 p = ray / wv;
        // The pass's projection, inverted from its derivatives: guest pixel = a * xy / z + b.
        float2 uv = ray.xy / ray.z;
        float2 a = float2(ddx(g.x) / ddx(uv.x), ddy(g.y) / ddy(uv.y));
        float2 b = g - a * uv;
        // Normal from the view position's change to the neighbouring pixels of the quad (no
        // more depth reads; ragged only on the edges of objects, where the reflection is
        // dropped anyway).
        float3 n = normalize(cross(ddx_fine(p), ddy_fine(p)));
        n *= -sign(dot(n, p));                          // facing the camera
        bool ok = !sky && all(isfinite(a)) && all(isfinite(n)) && all(isfinite(p));
#if RT_SHADOWS && RT_POINT
        // Traced shadows for the list lights (rt_lights.hlsl): the last frame's answers round
        // this pixel, and this pixel's strongest lights for this frame's rays.
        RtlPick rtl = rtl_pick();
        RtlNb rtl_nb = rtl_gather(uint2(input.position.xy), ok ? length(p) : 0.0);
#endif
#if BLAST_LIGHT || FIRE_LIGHT
        if (all(uint2(input.position.xy) == 0u) && all(isfinite(a)) && all(isfinite(b))) blast_merge(a, b, ray.z);
        if (ok) h0.rgb = blast_light(h0.rgb, p, n RTL_PASS);
#endif
#if EMISSIVE_LIGHTS
#if EMISSIVE_MERGE
        if (emit_set) {
            if (all(uint2(input.position.xy) == 0u) && all(isfinite(a)) && all(isfinite(b))) emissive_merge(a, b, ray.z);
            if (ok && emit_hd.y != 0u) h0.rgb = emissive_light_set(h0.rgb, p, n, g, emit_hd RTL_PASS);
        } else if (ok) {
            h0.rgb = emissive_light(h0.rgb, p, n, a, b, ray.z);
        }
#else
        if (ok) h0.rgb = emissive_light(h0.rgb, p, n, a, b, ray.z);
#endif
#endif
#if RT_SHADOWS && RT_POINT
#if PLACED_LIGHTS
        if (ok) rtl_placed(rtl, p, n);
#endif
        if (ok) rtl_file(rtl, uint2(input.position.xy), p, n, a, b);
#endif
        float kp = 0.0;                                 // the puddle's reflection weight
#if WETNESS || PUDDLES
        float3 sv = wet_s(ray);
        float3 upv = wet_up(sv);                        // world up, in p space
        float2 wq = ok ? wet_plane(p, sv) * PUDDLE_SCALE : (float2)0;
        float up = ok ? dot(n, upv) : 0.0;
        float pm = 0.0;
#endif
#if WETNESS
        // Wet: darker, glossier (below), and a few droplets catching the light on the ground.
        float wet = ok ? WET_AMOUNT : 0.0;
        float drop = step(0.9975, wet_hash(floor(wq * 30.0))) * wet * saturate(up * 2.0 - 1.0);
        h0.rgb += drop * (0.15 + 0.6 * h0.rgb);
#endif
#if PUDDLES
        // Puddles: low-frequency noise on the ground plane, on ground that faces up.
        if (up > PUDDLE_UP) pm = smoothstep(PUDDLE_LEVEL, PUDDLE_LEVEL + 0.05, wet_fbm(wq)) * smoothstep(PUDDLE_UP, PUDDLE_UP + 0.1, up);
        float3 np = upv;
#if WETNESS
        // Rain rings on the puddles (the buffer's clock: the time in ms at this frame's turn).
// @if WETNESS
        float rh = ok ? wet_rings(wq * 4.0, (float)rsx_fx_lights.Load(4)) * 0.01 * pm : 0.0;
// @endif
        float3 sx_ = ddx_fine(p), sy_ = ddy_fine(p);
        float3 r1 = cross(sy_, np), r2 = cross(np, sx_);
        float det = dot(sx_, r1);
        float3 pert = abs(det) * np - sign(det) * (ddx_fine(rh) * r1 + ddy_fine(rh) * r2);
        if (all(isfinite(pert)) && dot(pert, pert) > 0.0) np = normalize(pert);
#endif
        float cp = saturate(dot(-normalize(p), np));
        kp = ok ? pm * (0.02 + 0.98 * pow(1.0 - cp, 5.0)) : 0.0;
        if (pm > 0.01) n = np;                          // the water's flat surface
        h0.rgb = lerp(h0.rgb, h0.rgb * 0.5, pm);        // wet ground under the water, darker
        // Where the reflection finds nothing (never black): the wet ground darker still and
        // greyer, so a missed reflection reads as deep water, not paint. The Fresnel term in
        // kp leaves puddles seen from above mostly this dark ground.
        float3 sky_fb = lerp((float3)dot(h0.rgb, float3(0.3, 0.59, 0.11)), h0.rgb, 0.4) * 0.6;
#endif
#if PUDDLES && !SSR
        h0.rgb = lerp(h0.rgb, sky_fb, kp);
#endif
#if PUDDLES && PUDDLE_ORIENT
        {   // red: the normal leans along view z; green/blue: it lines up with +c2 / -c2
            float3 c2n = normalize(fp_constants[2].xyz);
            return float4(abs(n.z) > 0.3 ? 1.0 : 0.0, dot(n, c2n) > 0.8 ? 1.0 : 0.0, dot(n, -c2n) > 0.8 ? 1.0 : 0.0, 1.0);
        }
#endif
#if PUDDLES && PUDDLE_N
        return float4(n * 0.5 + 0.5, 1.0);
#endif
#if PUDDLES && PUDDLE_U
        return float4(upv * 0.5 + 0.5, 1.0);
#endif
#if PUDDLES && PUDDLE_P
        return float4(frac(abs(p) / 100.0), 1.0);
#endif
#if PUDDLES && PUDDLE_DEBUG
        return float4(pm, saturate(up), frac(wq.x) * 0.5 + frac(wq.y) * 0.5, 1.0);
#endif
#if SSR
        float cosv = saturate(dot(-normalize(p), n));
        float fres = 0.04 + 0.96 * pow(1.0 - cosv, 5.0);
        // The G-buffer's gloss is small (a specular power over the light pass's scale): most of
        // Zolar's ground reads 0, stone and metal from about 0.02.
        float k = smoothstep(0.02, 0.25, gloss) * lerp(0.15, 0.85, fres);
        // Below 2% the reflection can't be seen, but its quad still marched: faded out there.
        k *= smoothstep(0.02, 0.06, k);
#if PUDDLES
        k *= 1.0 - pm;
#endif
#if SSR_FORCE
        k = 0.6;   // every surface a mirror, to check the march
#endif
        if (!ok) { k = 0.0; kp = 0.0; p = (float3)0; n = float3(0.0, 0.0, 1.0); }
        // Texture 0's coordinates from the guest pixel (tc0 is linear in it).
        float2 tsc = float2(ddx(input.tc0.x) / ddx(g.x), ddy(input.tc0.y) / ddy(g.y));
#if SSR_NOCALL
        float4 refl = 0;
#else
        float4 refl = ssr(p, n, max(k, kp), g, input.position.xy, a, b, ray.z, tsc, input.tc0.xy - tsc * g, kp > k ? 1.0 : 0.0);
#endif
#if RT_SHADOWS
        // Where the screen-space march found nothing (off screen, behind something), the
        // traced reflection, when the rays hit something there.
        if (k > 0.0) {
            float4 rr = rt_refl_fetch(g * fp_texp[1].xy);
            refl = float4(lerp(rr.rgb, refl.rgb, refl.a), max(refl.a, rr.a));
        }
#endif
        h0.rgb = lerp(h0.rgb, refl.rgb, k * refl.a);
#if PUDDLES
        h0.rgb = lerp(h0.rgb, lerp(sky_fb, refl.rgb, refl.a), kp);
#endif
#if SSR_DEBUG
        return float4(k, refl.a, gloss, 1.0);
#endif
#if SSR_QUAD_CHECK
        // Lane exchange check: each lane's index read back from its three neighbours.
        float sx = (fmod(floor(input.position.x), 2.0) < 0.5) ? 1.0 : -1.0;
        float sy = (fmod(floor(input.position.y), 2.0) < 0.5) ? 1.0 : -1.0;
        float ln = (sx > 0.0 ? 0.0 : 1.0) + (sy > 0.0 ? 0.0 : 2.0);
        float bad = abs(qsum(ln, sx, sy) - 6.0) + abs(qx(ln, sx) - (ln + sx)) + abs(qy(ln, sy) - (ln + 2.0 * sy));
        return float4(bad > 0.01 ? 1.0 : 0.0, 0.0, 0.0, 1.0);
#endif
#endif
    }
#endif

// @if BLAST_VOL DEBRIS IMPACTS BLAST_HEAT WEAPON_FIRE
#if BLAST_VOL || DEBRIS || IMPACTS || BLAST_HEAT || WEAPON_FIRE
    {   // Explosions and weapon fire (blast_fx.hlsl): before motion blur and the fog, so both
        // take them like the scene. In uniform control flow: the volume's quads share work.
        float2 buv = ray.xy / ray.z;
        float2 ba = float2(ddx(g.x) / ddx(buv.x), ddy(g.y) / ddy(buv.y));
        float2 bb = g - ba * buv;
        float3 bs = bfx_s(ray);
        if (all(uint2(input.position.xy) == 0u)) bfx_record(ba, bb, ray.z, bs);
        h0.rgb = blast_fx(h0.rgb, input.position.xy, ray, w, sky, ba, bb, bs);
    }
#endif
// @endif

#if MOTION_BLUR || DOF
    // The remaster's camera effects (scene_post.hlsl). Both read and compute nothing while
    // the camera holds still and no cutscene plays (uniform tests).
#if MOTION_BLUR
    bool post_turn = camera_turned();
// @if OBJECT_MBLUR
    post_turn = post_turn || objects_moved();
// @endif
#else
    bool post_turn = false;
#endif
#if DOF
    bool post_dof = dof_amount() > 0.01;
#else
    bool post_dof = false;
#endif
#if MOTION_BLUR
    if (post_turn) {
        PostView pv = post_view(g, ray, input.tc0.xy);
        // The pivot: the nearest of five points down the screen's middle, where the hero
        // stands (the centre alone is usually the far background).
        float focus = length(post_pos(pv, pv.gsz * 0.5));
        [unroll] for (int fi = 0; fi < 4; fi++) {
            float2 fp = float2(fi == 2 ? 0.42 : (fi == 3 ? 0.58 : 0.5), fi < 2 ? 0.62 + 0.12 * fi : 0.68);
            focus = min(focus, max(length(post_pos(pv, pv.gsz * fp)), 1.0));
        }
        float2 ov = 0;
        bool own = false;
// @if OBJECT_MBLUR
        own = post_view_ok(pv) && object_velocity(pv, g, ov);
        if (own) h0.rgb = object_motion_blur(pv, g, h0.rgb, ov, post_jitter(input.position.xy));
// @endif
        if (post_view_ok(pv) && !own)
            h0.rgb = motion_blur(pv, g, h0.rgb, camera_velocity(pv, g, ray / w, 0.8 * focus), post_jitter(input.position.xy), MB_KEEP * 0.8 * focus);
    }
#endif
#if DOF
    if (post_dof) h0.rgb = depth_of_field(g * fp_texp[1].xy, h0.rgb);
#endif
#endif
    // The game's fog, written out: distance r over the depth-to-view scale, a fog colour
    // lookup by distance (texture 2), a height term along c2, extinction per channel.
    float r = len / w;
// @if VOL_FOG
#if VOL_FOG
    {
        float3 vs = vol_s(ray);   // derivatives: before the uniform branch
        if (vol_ready()) {
            float3 dir = normalize(ray);
            float vr = sky ? VOL_RANGE : r;
            uint2 vp = uint2(input.position.xy);
            float vj = frac(52.9829189 * frac(dot((float2)vp, float2(0.06711056, 0.00583715)))
                            + 0.618034 * (float)(rsx_fx_lights.Load(0) & 63u));
#if VOL_DEBUG
            float2 dsz; rsx_kept_tex2.GetDimensions(dsz.x, dsz.y);
            float3 dsc = vol_sc(dir * vs * vr, asfloat(rsx_fx_lights.Load(VOL_HANDOFF + 76u)));
            bool off = any(dsc.xy <= 0.0) || any(dsc.xy >= 1.0);
            float4 dbg = off ? float4(1.0, 0.0, 1.0, 1.0) : float4(h0.rgb * (0.2 + 0.8 * vol_lit(dsc, dsz)), 1.0);
            return rsx_srgb_enc(dbg);
#endif
            // Screen blend: bright surfaces don't clip, dark ones gain only the light itself.
            float3 vl = vol_fog(dir, vr, vs, vj, fp_constants[9].xyz, fp_constants[7].x);
            h0.rgb += vl * (1.0 - saturate(h0.rgb));
        }
    }
#endif
// @endif
    float hgt = saturate(dot(ray, fp_constants[2].xyz) / len * fp_constants[4].z + fp_constants[4].y);
    float4 h1 = rsx_texmode(rsx_tex[2].Sample(rsx_samp[2], (float2)saturate(r * fp_constants[5].w) * fp_texp[2].xy), 2u);
    float fog = sky ? 0.0 : saturate(min(r * fp_constants[7].x + fp_constants[7].y, fp_constants[8].w));
#if FOG_SCATTER
    float3 fcol = fp_constants[9].xyz;
    if (fog > 0.002 && post_sun_faces(ray.z, -0.2)) fcol = fog_scatter(fcol, normalize(ray));
    float3 c = lerp(h0.rgb, fcol, fog);
#else
    float3 c = lerp(h0.rgb, fp_constants[9].xyz, fog);
#endif
    float3 tint = h1.rgb * fp_constants[12].x;
    c += h1.w * (c * (c + tint * (1.0 - c)) - c);
    float3 ext = -r * fp_constants[6].xyz;
    float3 e = exp2(float3(ext.x * fp_constants[10].x, ext.y * fp_constants[13].y, ext.z * fp_constants[11].x));
    float hw = rsqrt(abs(hgt));
    c += (hw * hw * hw) * fp_constants[15].xyz * (fp_constants[14].x - e);
// @if DEEP_AIR
#if DEEP_AIR
    if (!sky) c = deep_air(c, fp_constants[9].xyz, normalize(ray), normalize(fp_constants[2].xyz), r);
#endif
// @endif
#if SUN_SHAFTS || LENS_FLARE
    // Only while the sun faces the camera (a uniform test: every pixel takes the same branch,
    // so the quads below can share their reads through derivatives).
    if (post_sun_faces(ray.z, 0.0)) {
        PostView pv = post_view(g, ray, input.tc0.xy);
        float pjit = post_jitter(input.position.xy);
        bool pv_ok = post_view_ok(pv);
        float3 sunp = post_sun_screen(pv);
        float3 add = 0;
#if SUN_SHAFTS
        add += sun_shafts(pv, g, sunp, fp_constants[9].xyz, pjit, input.position.xy);
#endif
#if LENS_FLARE
        add += lens_flare(pv, g, sunp, input.position.xy);
#endif
        if (pv_ok) c += add;
    }
#endif
    float4 o = rsx_srgb_enc(float4(c, h0.w));
    return (o == o) ? o : (float4)0;
}
