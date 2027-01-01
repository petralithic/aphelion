//! Pixel shaders, through Perihelion's replacement hook (`rsx_draw_engine_set_ps_replace`).
//!
//! The draw engine translates each fragment program the game uses to HLSL once, when it first
//! builds a pipeline for it, and asks this hook whether to compile something else instead.
//! A Crack in Time already lights per pixel (a light pre-pass with diffuse and specular light
//! buffers, a full-screen sun program and a sun shadow mask), so the remastered lighting replaces those programs, by hash, with shaders in
//! `crates/engine/shaders/` ([`REPLACEMENTS`]).
//!
//! Each lighting effect is its own remaster switch ([`EFFECTS`]). A replacement is compiled
//! with a `#define` for each effect that is on, and only when one of the effects it carries is
//! on; with none on the game's own program runs. The hook is only asked when a pipeline is
//! built, so the set of effects that are on is also a salt in every pipeline key
//! (`rsx_draw_engine_set_ps_salt`): with none on the salt is 0 and the keys (and the shipped
//! pipeline list) are the game's; each other set builds its own pipelines once, so F4 and the
//! switches move between sets. The salt and the hook read the same atomic, so a pipeline built
//! while a switch flips can at worst hold the other set until it is built again.
//!
//! `APH_PS_DUMP=DIR` writes each new program's HLSL to `DIR/<hash>.hlsl` (the hash is
//! `RSX_FP_DEBUG`'s, as the draw observer reports it), to find the programs to replace.
//! `ps-check` compiles the shader files as the Metal backend does.

use crate::remaster::{Feature, on};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Softer shadow edges: twelve rotated PCF taps for the sun and the spot lights.
pub const SOFT_SHADOWS: Feature = Feature {
    key: "soft_shadows",
    label: "Soft shadows",
    help: "Sun and spot light shadows take twelve rotated filter taps as wide as the game's four: rounder, softer edges for about the same cost.",
    remastered: true,
};

/// Screen-space contact shadows towards the sun and from the point lights.
pub const CONTACT_SHADOWS: Feature = Feature {
    key: "contact_shadows",
    label: "Contact shadows",
    help: "Short shadows traced through the depth buffer: small contacts the sun's shadow map misses, shadows from point lights, which cast none in the original, and finer contact under spot lights. Costs up to 12 depth reads a lit pixel.",
    remastered: true,
};

/// A smooth falloff in place of the game's linear one.
pub const LIGHT_FALLOFF: Feature = Feature {
    key: "light_falloff",
    label: "Smooth light falloff",
    help: "Point and spot lights fade out on a smooth curve over the same radius and cone, without the hard rim of the original's linear falloff. Free.",
    remastered: true,
};

/// Bloom that doesn't flicker on single bright pixels.
pub const STABLE_BLOOM: Feature = Feature {
    key: "stable_bloom",
    label: "Stable bloom",
    help: "The bloom's downsample weights each sample by its brightness (a Karis average), so small specular sparkles stop flickering through the glow. Free.",
    remastered: true,
};

/// Ambient occlusion folded into the sun term.
pub const AMBIENT_OCCLUSION: Feature = Feature {
    key: "ambient_occlusion",
    label: "Ambient occlusion",
    help: "Creases, corners and the ground around objects darken where little light reaches, from the depth buffer (8 samples a pixel). Applies to sunlit areas.",
    remastered: true,
};

/// Ray-traced lighting: shadows for the sun, the spot lights and the point lights, and the
/// sun's bounce light (GI). Opt-in (its setting) while round 6.11's black Remastered captures are
/// open; when on, it runs wherever the backend traces in hardware
/// ([`perihelion_runtime::rsx::rt::hardware`]); elsewhere the raster shadows run instead, unless
/// its switch forces the CPU tracer ([`rt_traceable`]).
pub const RT_SHADOWS: Feature = Feature {
    key: "rt_shadows",
    label: "Ray-traced lighting",
    help: "Shadows traced against the scene's own triangles (the sun and spot lights without shadow map blur or bias, and point lights, which cast none in the original), and sunlight bouncing off walls and the ground. On where the GPU traces in hardware (Metal on Apple silicon, Vulkan ray query); elsewhere the raster shadows run instead (APH_REMASTER_RT_SHADOWS=1 forces the CPU tracer there). 2x on the Mac: about 5.7 ms a frame with it on (round 6.9). Off by default while ray-traced Remastered captures come out black (round 6.11); its setting turns it on.",
    remastered: false,
};

/// Ray-traced reflections (with ray-traced lighting on): where screen-space reflections find
/// nothing.
pub const RT_REFLECTIONS: Feature = Feature {
    key: "rt_reflections",
    label: "Ray-traced reflections",
    help: "With ray-traced lighting on: glossy floors, metal and wet stone reflect what is off screen or hidden, where screen-space reflections find nothing (there the original look stays). Traced at a quarter of GI's resolution, one block in four a frame, kept over 8 frames, and only on surfaces glossy enough to show a reflection. Takes effect at the next start.",
    remastered: true,
};

/// Particles that fade where they meet geometry.
pub const SOFT_PARTICLES: Feature = Feature {
    key: "soft_particles",
    label: "Soft particles",
    help: "Smoke, dust, fire and sparks fade out as they reach the ground and walls behind them instead of cutting a hard line into them (the game does this for only some emitters). One depth copy per effects pass.",
    remastered: true,
};

/// Hotter, brighter cores on fire, blasts and muzzle flashes.
pub const BLAST_GLOW: Feature = Feature {
    key: "blast_glow",
    label: "Blast glow",
    help: "The bright cores of fire, explosions and muzzle flashes burn whiter and feed the bloom, so blasts glow instead of looking flat. Free.",
    remastered: true,
};

/// Heat shimmer behind fire and blasts.
pub const HEAT_HAZE: Feature = Feature {
    key: "heat_haze",
    label: "Heat haze",
    help: "The scene behind hot fire and blasts shimmers, refracted by the flames' own shape. Costs a copy of the screen per effects pass. Off in Remastered (Rift Apart's blasts don't use it); turn it on here.",
    remastered: false,
};

/// Screen-space reflections on glossy surfaces.
pub const SSR: Feature = Feature {
    key: "ssr",
    label: "Screen-space reflections",
    help: "Glossy floors, metal and wet stone reflect what is on screen, fading at the screen's edges and where the reflection leaves the picture (there the original look stays). Traced at half resolution: one ray for each 2x2 pixels.",
    remastered: true,
};

/// Short point lights from blasts.
pub const BLAST_LIGHT: Feature = Feature {
    key: "blast_light",
    label: "Blast light",
    help: "Explosions, fire and muzzle flashes light the ground and walls around them for a moment (up to 8 flash lights a frame, fading over about 0.2 s). Unshadowed.",
    remastered: true,
};

/// Wet ground and walls.
pub const WETNESS: Feature = Feature {
    key: "wetness",
    label: "Wetness",
    help: "Ground and walls look rain-soaked: darker, glossier (they reflect with screen-space reflections on) and with a few droplets catching the light. How wet comes from APH_WETNESS (0 to 1, default 0.6) until rain drives it.",
    remastered: false,
};

/// Puddles on flat ground.
pub const PUDDLES: Feature = Feature {
    key: "puddles",
    label: "Puddles",
    help: "Patches of standing water on flat ground that mirror the scene (with screen-space reflections) and the sky where the reflection finds nothing; with wetness on, rain rings ripple them.",
    remastered: false,
};

/// Steady, flickering light from fires.
pub const FIRE_LIGHT: Feature = Feature {
    key: "fire_lights",
    label: "Fire light",
    help: "Fires, torches and burning wreckage light their surroundings with a soft flicker, through the same flash lights as blast light (dimmer warm particles count too). Unshadowed.",
    remastered: false,
};

/// Water that refracts, foams at the shore and carries a second wave layer.
pub const WATER: Feature = Feature {
    key: "water",
    label: "Water",
    help: "Pools, rivers and falls bend the scene behind them with their waves, foam where they meet the shore and rocks, and carry a second, finer wave layer across the first. One depth and one screen copy per pass with water; about 0.2 ms at 2x in Krell Canyon.",
    remastered: true,
};

/// Surface detail from the texture pack's normal maps.
pub const MATERIALS_NORMAL: Feature = Feature {
    key: "materials_normal",
    label: "Material normal maps",
    help: "Surfaces with a texture pack's normal map catch the light on their bumps and grooves: the light pre-pass bends each pixel's normal by the map. Alpha-tested surfaces (foliage, grates, fences) only: the game's other surface programs carry no texture coordinates to read a map with (material surface detail covers those). Needs texture packs on.",
    remastered: true,
};

/// Gloss that varies across a surface, from the texture pack's roughness maps.
pub const MATERIALS_ROUGH: Feature = Feature {
    key: "materials_rough",
    label: "Material roughness maps",
    help: "Highlights vary across a surface with the texture pack's roughness map, keeping the material's own gloss on average. Same surfaces as material normal maps. Needs texture packs on.",
    remastered: true,
};

/// Glow from the texture pack's emissive maps, added to the game's own lit material programs.
pub const MATERIALS_EMISSIVE: Feature = Feature {
    key: "materials_emissive",
    label: "Material glow maps",
    help: "Lit surfaces whose texture has a glow map in the texture pack (lamps, screens, lava) glow with it. Needs texture packs on.",
    remastered: true,
};

/// Metal from the texture pack's metal maps, in the game's own lit material programs.
pub const MATERIALS_METAL: Feature = Feature {
    key: "materials_metal",
    label: "Material metal maps",
    help: "Surfaces the texture pack marks as metal lose their diffuse light and take their colour into their highlights, so metal reads as metal. Needs texture packs on.",
    remastered: true,
};

/// Relief and varied highlights on every lit surface, from the texture pack's normal and
/// roughness maps, in the game's own lit material programs.
pub const MATERIALS_DETAIL: Feature = Feature {
    key: "materials_detail",
    label: "Material surface detail",
    help: "Every lit surface with a texture pack's maps shows them, not only the alpha-tested ones the normal and roughness maps reach: grooves in the normal map darken the surface's light, and its highlights follow the roughness map. An approximation in the final material pass (it doesn't know where the light comes from). Needs texture packs on.",
    remastered: true,
};

/// Character skin (#589): skin and thin parts let light spread under them (with_lit, `LIT_SSS`).
pub const CHARACTER_SSS: Feature = Feature {
    key: "character_skin",
    label: "Skin light",
    help: "Characters' skin lets light spread a little under it: the light on skin softens, reddest at its edges, and thin parts such as ears glow warm with the light around them. Only on textures a texture pack marks as skin (aph-materials --parts); everything else looks as before. An approximation in the final material pass, in the texture's own colours.",
    remastered: true,
};

/// Character detail (#589): pores, weave and grain in characters' skin, cloth and leather
/// (with_maps, `mat_char_slope`).
pub const CHARACTER_DETAIL: Feature = Feature {
    key: "character_detail",
    label: "Skin and cloth detail",
    help: "Fine relief on characters: pores in skin, a weave in cloth and a grain in leather, a few texels across in the texture pack's maps, fading out with distance so it never shimmers. Only on textures a texture pack marks with those parts (aph-materials --parts). Needs the material normal maps on.",
    remastered: true,
};

/// Wet eyes (#589, with_lit `LIT_EYES`).
pub const CHARACTER_EYES: Feature = Feature {
    key: "character_eyes",
    label: "Wet eyes",
    help: "Characters' eyes look wet and deep: a bright clear highlight on the cornea from the light around them, and the iris and pupil sink a little under it. Only on textures a texture pack marks as eyes (aph-materials --parts).",
    remastered: true,
};

/// Cloth and leather sheen (#589, with_lit `LIT_SHEEN`).
pub const CHARACTER_SHEEN: Feature = Feature {
    key: "character_sheen",
    label: "Cloth and leather sheen",
    help: "Characters' cloth catches the light softly in its own colour, with a faint fuzz, and leather takes a waxy gloss. Only on textures a texture pack marks as cloth or leather (aph-materials --parts).",
    remastered: true,
};

/// Worn metal and armour (#589, with_lit `LIT_WEAR`).
pub const CHARACTER_WEAR: Feature = Feature {
    key: "character_wear",
    label: "Worn metal and armour",
    help: "Robots' metal and characters' armour show wear: raised edges rubbed bright and grime in the cavities, found from the texture pack's roughness map. Only on textures a texture pack marks as armour (aph-materials --parts).",
    remastered: true,
};

/// Glowing surfaces light the scene: the texture pack's per-texture emitted light, read by the
/// ray-traced GI's material table (and the screen-space emissive lights once they land).
pub const EMISSIVE_LIGHTS: Feature = Feature {
    key: "emissive_lights",
    label: "Glowing surfaces light the scene",
    help: "Surfaces the texture pack marks as glowing (lamps, screens, lava) cast their colour onto what is around them. Needs texture packs on.",
    remastered: true,
};

/// Lights placed where the level's baked light came from, at [`PLACE_BIT`].
pub const PLACED_LIGHTS: Feature = Feature {
    key: "placed_lights",
    label: "Placed lights",
    help: "Where the level's baked lighting was lit by lamps, glowing plants or light bouncing off the ground, real point, spot and area lights now stand in their place (from the level's light file in the light pack, made by light-infer from the game's own lightmaps). Surfaces turn their shading towards them, and the baked light they stand for is taken back where they reach, so nothing is lit twice and each area keeps its colours. The game's own lights are unchanged. A few instructions per lit pixel, only on levels with a light file.",
    // On in Remastered: it does nothing on a level without a light file in the pack, and each
    // light's baked share is worked out so the areas it reaches keep their average colour.
    remastered: true,
};

/// The emissive lights merged into a light list once a frame (scene_fog.hlsl, EMISSIVE_MERGE).
pub const EMISSIVE_MERGE: Feature = Feature {
    key: "emissive_lights_merged",
    label: "Glow lights merged once a frame",
    help: "With glowing surfaces lighting the scene on, their lights are gathered into a list once a frame (the eight strongest) and each pixel takes only the ones that reach it, instead of placing every glowing tile's light in every pixel of the screen. Much cheaper at high resolutions; a light arrives one frame later. Off: the per-pixel path.",
    remastered: true,
};

/// Smoke shaded by the sun and lit from inside by blasts.
pub const LIT_SMOKE: Feature = Feature {
    key: "lit_smoke",
    label: "Lit smoke",
    help: "Smoke and dust read as volumes: the side towards the sun lighter, the far side and thick cores darker, and smoke near a blast or fire glowing with its light for a moment. Particle pixels only; no extra texture reads.",
    remastered: true,
};

/// A refraction ring from each blast.
pub const SHOCKWAVE: Feature = Feature {
    key: "shockwave",
    label: "Shockwaves",
    help: "Big explosions send a ring of bent air out across the scene over a third of a second, with a slight colour split at its edge. Only blasts strong enough for full blast light; muzzle flashes and fires don't ripple. Free with no blast in view.",
    remastered: true,
};

/// The shader effects, in the order of their `#define` bits.
pub const EFFECTS: [&Feature; 17] = [
    &SOFT_SHADOWS,
    &CONTACT_SHADOWS,
    &LIGHT_FALLOFF,
    &STABLE_BLOOM,
    &AMBIENT_OCCLUSION,
    &SOFT_PARTICLES,
    &BLAST_GLOW,
    &HEAT_HAZE,
    &SSR,
    &BLAST_LIGHT,
    &WETNESS,
    &PUDDLES,
    &FIRE_LIGHT,
    &WATER,
    &LIT_SMOKE,
    &SHOCKWAVE,
    &RT_SHADOWS,
];
const DEFINES: [&str; 17] = [
    "SOFT_SHADOWS",
    "CONTACT_SHADOWS",
    "LIGHT_FALLOFF",
    "STABLE_BLOOM",
    "AMBIENT_OCCLUSION",
    "SOFT_PARTICLES",
    "BLAST_GLOW",
    "HEAT_HAZE",
    "SSR",
    "BLAST_LIGHT",
    "WETNESS",
    "PUDDLES",
    "FIRE_LIGHT",
    "WATER",
    "LIT_SMOKE",
    "SHOCKWAVE",
    "RT_SHADOWS",
];

const SOFT: Effects = 1;
const CONTACT: Effects = 2;
const FALLOFF: Effects = 4;
const BLOOM: Effects = 8;
const AO: Effects = 16;
const SOFT_PART: Effects = 32;
const GLOW: Effects = 64;
const HAZE: Effects = 128;
const REFLECT: Effects = 256;
const FLASH: Effects = 512;
const WET: Effects = 1024;
const PUDDLE: Effects = 2048;
const FIRE: Effects = 4096;
const WAVES: Effects = 8192;
const SMOKE: Effects = 16384;
const SHOCK: Effects = 32768;
const RT: Effects = 1 << 16;

/// Filmic tone curve and colour grade on the final image.
pub const TONEMAP: Feature = Feature {
    key: "tonemap",
    label: "Filmic tone map and grade",
    help: "A filmic curve on the final image: deeper shadows, a soft roll-off where the original clips to white, then a light vibrance that keeps the original palette's hues. Before the HUD; free.",
    remastered: true,
};

/// Edge anti-aliasing on the final image.
pub const FXAA: Feature = Feature {
    key: "fxaa",
    label: "Anti-aliasing (FXAA)",
    help: "Smooths jagged edges the game leaves (it has no anti-aliasing of its own): edges are found by contrast and resampled along their length, before the HUD. About 0.1 ms; slightly softer texture detail.",
    remastered: true,
};

/// Temporal anti-aliasing at the internal resolution.
pub const TAA: Feature = Feature {
    key: "taa",
    label: "Anti-aliasing (TAA)",
    help: "Temporal anti-aliasing: the scene is drawn at a slightly different spot inside each pixel every frame and blended with the frames before, so edges and fine detail come out supersampled and stop crawling, before the HUD. Moving characters are followed by their own recorded motion (Vulkan), so a swinging arm doesn't smear. Takes FXAA's place while on.",
    remastered: true,
};

/// A wider, smoother bloom from the game's own blur levels.
pub const WIDE_BLOOM: Feature = Feature {
    key: "wide_bloom",
    label: "Wide bloom",
    help: "The bloom's blur levels are combined with tent-filtered upsampling (a dual-filter pyramid) and weighted towards the widest, so bright lights glow in a soft, wide halo instead of a blocky one. About 0.05 ms.",
    remastered: true,
};

/// Light shafts through gaps towards the sun.
pub const SUN_SHAFTS: Feature = Feature {
    key: "sun_shafts",
    label: "Sun shafts",
    help: "Rays of sunlight through the gaps between trees, buildings and characters, traced towards the sun through the depth buffer (8 steps shared by each 2x2 block of pixels), only while the sun faces the camera. Off in Remastered (about 0.35 ms at 2x with the sun in view, past the post budget; a cinematic option); turn it on here.",
    remastered: false,
};

/// Haze that glows towards the sun.
pub const FOG_SCATTER: Feature = Feature {
    key: "fog_scatter",
    label: "Sunlit fog",
    help: "The game's distance and height fog glows warm towards the sun and stays as it was away from it, as haze scatters sunlight. Free.",
    remastered: true,
};

/// A lens flare and glare when the sun is in view.
pub const LENS_FLARE: Feature = Feature {
    key: "lens_flare",
    label: "Lens flare",
    help: "A soft glare, a light streak and faint coloured ghosts when the sun is on screen and not hidden behind the scene. Free when the sun is out of view. Off in Remastered (about 0.6 ms at 2x with the sun in view; a cinematic option); turn it on here.",
    remastered: false,
};

/// Blur from the camera's turn.
pub const MOTION_BLUR: Feature = Feature {
    key: "motion_blur",
    label: "Camera motion blur",
    help: "Fast camera turns blur the scene along its motion (6 samples a pixel, a quarter of a frame's shutter, at most 12 pixels); the hero and everything up to a little past him stay sharp, without a ghost of him in the blur. From the camera's turn only: moving characters don't blur. Costs nothing while the camera holds still. Off in Remastered (a cinematic option); turn it on here.",
    remastered: false,
};

/// Depth of field in cutscenes.
pub const DOF: Feature = Feature {
    key: "dof",
    label: "Cutscene depth of field",
    help: "In cutscenes and menus over the game (whenever the game's own camera isn't running) what is in front of and behind the subject (the nearest thing down the screen's middle) blurs, easing in and out. 10 samples a pixel then; nothing in play. Off in Remastered (a cinematic option); turn it on here.",
    remastered: false,
};

/// Colour split and red edges when the hero is hit.
pub const HIT_FX: Feature = Feature {
    key: "hit_fx",
    label: "Hit effects",
    help: "A hit on the hero splits the picture's colours towards its edges and reddens them for a moment, when his health falls.",
    remastered: true,
};

/// Fog lit by the sun through the shadow map: light shafts in the air.
pub const VOLUMETRIC_FOG: Feature = Feature {
    key: "volumetric_fog",
    label: "Volumetric fog",
    help: "The air between the camera and the scene catches the sunlight, and the shadows of trees, cliffs and buildings cut it into shafts: the fog pass steps along each pixel's view ray through the game's sun shadow map. Only towards the sun: air away from it adds nothing, so shadows keep their depth and the palette stays the game's. Up to 16 shadow-map reads a pixel, none where the sun is behind the camera.",
    remastered: false,
};

/// Smoke that churns and fire that burns through a heat ramp.
pub const BILLOWING_FX: Feature = Feature {
    key: "billowing_fx",
    label: "Billowing smoke and fire",
    help: "Smoke and fire puffs churn with moving detail instead of sliding flat sprites: smoke edges break into wisps and its insides roll (shaded by lit smoke when that is on), flames run from white-hot cores through orange to dark red tips, and a few embers glint at their edges. Particle pixels only; a few noise reads each.",
    remastered: true,
};

/// A smoke and fire volume over each big blast.
pub const BLAST_VOLUMES: Feature = Feature {
    key: "blast_volumes",
    label: "Volumetric explosions",
    help: "Big explosions grow a real cloud of fire and smoke that rises and thins over about two and a half seconds: ray-marched at a quarter of the pixels, lit by the sun with its own shadow and from inside by the fireball, and cut by anything in front of it. The billowing sprites stay underneath. About 1 ms at 2x while a big blast fills a quarter of the screen; free with none.",
    remastered: true,
};

/// Chunks thrown out by big blasts.
pub const DEBRIS: Feature = Feature {
    key: "debris",
    label: "Debris",
    help: "Big explosions throw out a dozen glowing chunks of rock and metal that tumble, bounce twice on the ground around the blast and settle, lit by the sun and cooling from orange. About 0.2 ms at 2x during a blast.",
    remastered: true,
};

/// Sparks and scorch marks where shots land.
pub const IMPACTS: Feature = Feature {
    key: "impacts",
    label: "Weapon impacts",
    help: "Where shots and small blasts land, a burst of sparks flies off the surface and a scorch mark stays for several seconds, glowing hot at first. Up to four at a time. Under 0.1 ms at 2x.",
    remastered: true,
};

/// Heat shimmer over big blasts, at [`HEAT_BIT`].
pub const BLAST_HEAT: Feature = Feature {
    key: "blast_heat",
    label: "Blast heat shimmer",
    help: "For two seconds after a big explosion the air over it shimmers: the scene behind the hot cloud wavers as through rising heat, strongest at its core and fading as it cools. Needs one of blast light, fire light, lit smoke or shockwaves (they find the blasts). Nothing runs without a blast.",
    remastered: true,
};

/// Blast clouds in the sun's shadows and casting their own, at [`ACTION_BIT`].
pub const BLAST_SHADOW: Feature = Feature {
    key: "blast_shadows",
    label: "Blast cloud shadows",
    help: "Explosion clouds darken in the shade of cliffs and buildings (they read the sun's shadow map) and cast a soft shadow of their own on the ground and walls under them, the way smoke blots out the sun. Needs blast volumes for the first part and one of blast light, fire light, lit smoke or shockwaves (they find the blasts). Nothing runs without a blast.",
    remastered: true,
};

/// The hero's weapon fire lighting what is near it, per weapon, at [`ACTION_BIT`] + 1.
pub const WEAPON_FIRE: Feature = Feature {
    key: "weapon_fire",
    label: "Weapon fire light",
    help: "Each shot flashes at the muzzle and lights the ground and walls near Ratchet for a moment, in the colour of the weapon's own flash, stronger and longer for heavy weapons (Negotiator, Constructo Shotgun, Plasma Striker) than for rapid ones. Needs one of blast light, fire light, lit smoke or shockwaves (they find the flash). Nothing runs without a shot.",
    remastered: true,
};

/// Ripples and splashes in the water (needs [`WATER`]), at [`WATER_BIT`].
pub const WATER_RIPPLES: Feature = Feature {
    key: "water_ripples",
    label: "Water ripples and splashes",
    help: "Rings run out through the water from whatever stands in it (Ratchet wading, enemies, posts) and from blasts and shots that land, with a burst of foam where they hit. Needs Water. Twelve depth reads per water pixel; nothing without water in view.",
    // Off in Remastered until its contact test stops firing on shallow ground: the 2026-12-17
    // replay showed a dither of rings across the grass in fxturn16 and the shore in rcap02.
    remastered: false,
};

/// The post-processing and atmosphere effects. Their `#define` bits start at [`POST_BIT`],
/// after the lighting and fx effects (flash, wetness, puddles, fire, water, smoke, shockwave at
/// 9..15) and ray-traced lighting (16).
pub const POST_EFFECTS: [&Feature; 11] = [
    &TONEMAP,
    &FXAA,
    &WIDE_BLOOM,
    &SUN_SHAFTS,
    &FOG_SCATTER,
    &LENS_FLARE,
    &MOTION_BLUR,
    &DOF,
    &HIT_FX,
    &TAA,
    &VOLUMETRIC_FOG,
];
const POST_DEFINES: [&str; 11] = [
    "TONEMAP",
    "FXAA",
    "WIDE_BLOOM",
    "SUN_SHAFTS",
    "FOG_SCATTER",
    "LENS_FLARE",
    "MOTION_BLUR",
    "DOF",
    "HIT_FX",
    "TAA",
    "VOL_FOG",
];
/// The first post effect's bit.
pub const POST_BIT: u32 = 17;

/// A set of effects, one bit each: the pipeline key's salt ([`salt`]) and the `#define`s a
/// replacement builds with ([`with_defines`]). Wider than the original 32 bits since the
/// remaster's branches each add theirs (2026-12-16).
///
/// Bit registry (claim a bit here before using it; each group's first bit is its `*_BIT`):
/// - 0 to 16: [`EFFECTS`], the lighting and particle effects (16 is `RT`, ray-traced shadows);
/// - 17 to 26: [`POST_EFFECTS`] from [`POST_BIT`] (26 is `TEMPORAL`, TAA);
/// - 27: volumetric fog, the last of [`POST_EFFECTS`] (`VOLF`);
/// - 28: billowing smoke and fire, [`FX_EFFECTS`] from [`FX_BIT`] (branch fx/blast);
/// - 29 to 34: the texture pack's material effects (normal, roughness, emissive, emissive
///   lights, metal, surface detail; branch feat/material-maps);
/// - 35: water ripples, [`WATER_EFFECTS`] from [`WATER_BIT`];
/// - 36 to 38: the explosions in the world, [`WORLD_EFFECTS`] from [`WORLD_BIT`] (volumes,
///   debris, weapon fire; branch fx/blast);
/// - 39: per-object motion blur, [`CAMERA_EFFECTS`] from [`CAMERA_BIT`] (`OMBLUR`);
/// - 40: the emissive lights merged once a frame, [`LIGHT_EFFECTS`] from [`LIGHT_BIT`] (`EMERGE`);
/// - 41: heat shimmer over big blasts, [`HEAT_EFFECTS`] from [`HEAT_BIT`] (`BHEAT`);
/// - 46 and 47: the blast clouds' shadows and the hero's weapon fire, [`ACTION_EFFECTS`] from
///   [`ACTION_BIT`] (`BSHADE`, `WFIRE`);
/// - 41 to 43: claimed in round 6 (41 blast heat; 42 and 43 the water's refraction and foam);
/// - 44 and 45: ray-traced water reflections (`RTW`) and ray-traced ambient occlusion in place
///   of the screen-space one (`RTAO`), [`REFLECT_EFFECTS`] from [`REFLECT_BIT`];
/// - 46 to 48: claimed by other branches (weapon fire, blast shadows, wakes);
/// - 49: lights placed where the baked light came from, [`PLACE_EFFECTS`] from [`PLACE_BIT`]
///   (`PLACED`);
/// - 50: ray-traced shadows from every point light (`RTP`), [`SHADOW_EFFECTS`] from
///   [`SHADOW_BIT`];
/// - 51 to 55: character materials (round 6);
/// - 56: in-game cutscenes in the game's 16:9 frame, [`FRAME_EFFECTS`] from [`FRAME_BIT`]
///   (`CFRAME`; branch fx/ultrawide);
/// - 57: haze over distance, the second of [`FRAME_EFFECTS`] (`AIR`);
/// - 58 to 63: free.
/// - 41 to 50: claimed by other round 6 branches (blast heat, water refraction and foam, ray-traced
///   water reflections and AO, water effects, ray-traced point-light shadows);
/// - 51: character skin, [`CHARACTER_EFFECTS`] from [`CHARACTER_BIT`], `CHAR_SSS` (#589);
/// - 52: character detail, `CHAR_DETAIL` (#589);
/// - 53: character wet eyes, `CHAR_EYES` (#589);
/// - 54: character cloth and leather sheen, `CHAR_SHEEN` (#589);
/// - 55: character worn metal and armour, `CHAR_WEAR` (#589);
/// - 58 to 63: free.
pub type Effects = u64;

const TONE: Effects = 1 << POST_BIT;
const AA: Effects = 1 << (POST_BIT + 1);
const WBLOOM: Effects = 1 << (POST_BIT + 2);
const SHAFTS: Effects = 1 << (POST_BIT + 3);
const SCATTER: Effects = 1 << (POST_BIT + 4);
const FLARE: Effects = 1 << (POST_BIT + 5);
const MBLUR: Effects = 1 << (POST_BIT + 6);
const FOCUS: Effects = 1 << (POST_BIT + 7);
const HIT: Effects = 1 << (POST_BIT + 8);
const TEMPORAL: Effects = 1 << (POST_BIT + 9);
const VOLF: Effects = 1 << (POST_BIT + 10);

/// The particle effect billowing smoke and fire, at [`FX_BIT`].
pub const FX_EFFECTS: [&Feature; 1] = [&BILLOWING_FX];
const FX_DEFINES: [&str; 1] = ["BILLOW"];
pub const FX_BIT: u32 = 28;
/// The explosions in the world (volumes, debris, weapon fire), from [`WORLD_BIT`].
pub const WORLD_EFFECTS: [&Feature; 3] = [&BLAST_VOLUMES, &DEBRIS, &IMPACTS];
const WORLD_DEFINES: [&str; 3] = ["BLAST_VOL", "DEBRIS", "IMPACTS"];
pub const WORLD_BIT: u32 = 36;
const BILLOW: Effects = 1 << FX_BIT;
const BVOL: Effects = 1 << WORLD_BIT;
const DEBRIS_FX: Effects = 1 << (WORLD_BIT + 1);
const IMPACT: Effects = 1 << (WORLD_BIT + 2);
/// The water's interaction, at [`WATER_BIT`].
pub const WATER_EFFECTS: [&Feature; 1] = [&WATER_RIPPLES];
const WATER_DEFINES: [&str; 1] = ["WATER_RIPPLES"];
pub const WATER_BIT: u32 = 35;
const RIPPLE: Effects = 1 << WATER_BIT;
/// The water's refraction past the game's: the scene behind bent by the waves.
pub const WATER_REFRACT: Feature = Feature {
    key: "water_refract",
    label: "Water refraction",
    help: "The ground and anything under the water bends with the waves, more where the water is deep, from the scene behind it (never what stands in front). Needs Water. Off, the water keeps the game's own blend (the sea its own shorter bend). One colour read per water pixel.",
    remastered: true,
};
/// Shore foam and whitecaps.
pub const WATER_FOAM: Feature = Feature {
    key: "water_foam",
    label: "Shore foam and whitecaps",
    help: "Where water meets the ground it whitens in broken bands the waves move, from how close the ground behind it is; on the open sea the steepest waves break into whitecaps. Needs Water. Off, the water meets the shore as the game drew it.",
    remastered: true,
};
/// Refraction and foam, each its own switch, from [`WATER_PARTS_BIT`].
pub const WATER_PARTS_EFFECTS: [&Feature; 2] = [&WATER_REFRACT, &WATER_FOAM];
const WATER_PARTS_DEFINES: [&str; 2] = ["WATER_REFRACT", "WATER_FOAM"];
/// The first of the water's parts (42 and 43 in the registry).
pub const WATER_PARTS_BIT: u32 = 42;
const REFRACT: Effects = 1 << WATER_PARTS_BIT;
const SHORE: Effects = 1 << (WATER_PARTS_BIT + 1);
/// Wakes and splashes round whatever moves through the water, from the moby bounds job.
pub const WATER_WAKES: Feature = Feature {
    key: "water_wakes",
    label: "Water wakes",
    help: "Ratchet, enemies and shots moving through the water leave wakes and splashes, from where the game places them each frame (the moby bounds job: any moving thing at the water's depth). Needs Water ripples, and replaces their depth-based contacts (those stay the fallback with this off). Up to 32 nearest moving things, a few reads each per water pixel.",
    remastered: false,
};
/// The wakes, at [`WAKE_BIT`] (48 in the registry).
pub const WAKE_EFFECTS: [&Feature; 1] = [&WATER_WAKES];
const WAKE_DEFINES: [&str; 1] = ["WATER_WAKES"];
pub const WAKE_BIT: u32 = 48;
const WAKES: Effects = 1 << WAKE_BIT;
/// Blur from each thing's own motion, on top of the camera's.
pub const OBJECT_MOTION_BLUR: Feature = Feature {
    key: "object_motion_blur",
    label: "Per-object motion blur",
    help: "With camera motion blur on, moving characters, enemies and objects blur along their own motion too, also while the camera holds still: each scene draw that moved since the last frame is drawn a second way that records where its pixels were (Perihelion's velocity twins, Vulkan only), and the blur follows that wherever it was recorded, the camera's turn elsewhere. Costs a second vertex transform on moving draws; on other backends the camera blur stays as it is. Off in Remastered (a cinematic option); turn it on here.",
    remastered: false,
};

/// The camera effects after the registry's claimed groups; their `#define` bits start at
/// [`CAMERA_BIT`].
pub const CAMERA_EFFECTS: [&Feature; 1] = [&OBJECT_MOTION_BLUR];
const CAMERA_DEFINES: [&str; 1] = ["OBJECT_MBLUR"];
/// The first camera effect's bit.
pub const CAMERA_BIT: u32 = 39;
const OMBLUR: Effects = 1 << CAMERA_BIT;

/// The vertex constants only the camera changes in A Crack in Time's scene programs: the eye
/// (c7, which the programs subtract positions from) and the view-projection rows (c8..c11, the
/// ones ray tracing's world capture reads, [`crate::remaster::RT_WORLD_VP`]). A draw whose
/// constants changed only there gets no velocity twin (Perihelion `set_camera_constants`).
const CAMERA_CONSTANTS: u64 = 1 << 7 | 0xF << crate::remaster::RT_WORLD_VP;
/// How the emissive lights reach the scene, from [`LIGHT_BIT`].
pub const LIGHT_EFFECTS: [&Feature; 1] = [&EMISSIVE_MERGE];
const LIGHT_DEFINES: [&str; 1] = ["EMISSIVE_MERGE"];
/// The first light effect's bit.
pub const LIGHT_BIT: u32 = 40;
const EMERGE: Effects = 1 << LIGHT_BIT;

/// In-game cutscenes keep the game's framing on a wider or taller screen.
pub const CUTSCENE_FRAME: Feature = Feature {
    key: "cutscene_frame",
    label: "Cutscenes in 16:9",
    help: "On a screen wider or taller than 16:9, in-game cutscenes keep the 16:9 framing the game composed them in, with black bars at the sides (or above and below), as the movies have; play keeps the full width. The bars ease in and out with the cutscene and the HUD and subtitles stay on top. Free. Off shows cutscenes at the full width.",
    remastered: true,
};

/// Air between the near and the far. Off in Remastered until it has been seen in play.
pub const DEEP_AIR: Feature = Feature {
    key: "deep_air",
    label: "Deep air",
    help: "Far scenery fades into light haze, thicker near the ground and warmer towards the sun, so the distance reads as distance. What is within a few steps stays clear.",
    remastered: false,
};

/// How the picture is framed and the air in it, from [`FRAME_BIT`].
pub const FRAME_EFFECTS: [&Feature; 2] = [&CUTSCENE_FRAME, &DEEP_AIR];
const FRAME_DEFINES: [&str; 2] = ["CUTSCENE_FRAME", "DEEP_AIR"];
/// The first framing effect's bit.
pub const FRAME_BIT: u32 = 56;
const CFRAME: Effects = 1 << FRAME_BIT;
const AIR: Effects = 1 << (FRAME_BIT + 1);
/// What ray tracing takes over beyond the shadows, from [`REFLECT_BIT`].
pub const REFLECT_EFFECTS: [&Feature; 2] = [&RT_WATER_REFLECT, &RT_AMBIENT_OCCLUSION];
const REFLECT_DEFINES: [&str; 2] = ["RT_WATER_REFLECT", "RT_AO"];
/// The first reflection effect's bit.
pub const REFLECT_BIT: u32 = 44;
const RTW: Effects = 1 << REFLECT_BIT;
const RTAO: Effects = 1 << (REFLECT_BIT + 1);

/// Ray-traced ambient occlusion in place of the screen-space one (needs [`AMBIENT_OCCLUSION`]
/// and ray-traced lighting).
pub const RT_AMBIENT_OCCLUSION: Feature = Feature {
    key: "rt_ambient_occlusion",
    label: "Ray-traced ambient occlusion",
    help: "With ray-traced lighting and Ambient occlusion on: the traced bounce light's own visibility (the rays' hits within a few metres, kept over 16 frames) is the occlusion, and the sun pass skips its screen-space samples (8 a pixel). Creases darken by what the rays find rather than by the depth buffer, and nothing halos at screen edges. Off by default while it is new.",
    remastered: false,
};

/// Ray-traced shadows from every point light the main view draws (with ray-traced lighting on):
/// the game's own point lights, and the lights the remaster shades in a list (blast and fire
/// light, the glow of emissive surfaces); without it they keep their raster shadows (contact
/// shadows when those are on).
pub const RT_POINT_SHADOWS: Feature = Feature {
    key: "rt_point_shadows",
    label: "Ray-traced point-light shadows",
    help: "With ray-traced lighting on: every point light casts traced shadows, the game's own (which cast none in the original) and the remaster's flashes from blasts, fire and muzzle flashes and the light of glowing surfaces. One ray per light every second pixel each way, at most two lights a pixel (the strongest there), only where the light reaches and faces the surface, answered a frame late. Off: point lights keep the raster fallback (contact shadows when on).",
    remastered: true,
};

/// The point-light shadows' switch, at [`SHADOW_BIT`].
pub const SHADOW_EFFECTS: [&Feature; 1] = [&RT_POINT_SHADOWS];
const SHADOW_DEFINES: [&str; 1] = ["RT_POINT"];
/// The point-light shadows' bit (46 to 49 are other branches').
pub const SHADOW_BIT: u32 = 50;
const RTP: Effects = 1 << SHADOW_BIT;

/// Ray-traced reflections on water (needs [`WATER`] and ray-traced lighting).
pub const RT_WATER_REFLECT: Feature = Feature {
    key: "rt_water_reflect",
    label: "Ray-traced water reflections",
    help: "With ray-traced lighting and Water on: the open sea reflects what the traced rays find, where they find it, over the game's planar reflection (which stays wherever they don't). One ray per 4x4 pixels at most, kept over 8 frames. Off by default while it is new.",
    remastered: false,
};

/// The level's placed lights, from [`PLACE_BIT`] (a rewrite of the lit material programs, as
/// the material effects are, but with no texture pack needed).
pub const PLACE_EFFECTS: [&Feature; 1] = [&PLACED_LIGHTS];
const PLACE_DEFINES: [&str; 1] = ["PLACED_LIGHTS"];
/// The placed lights' bit (41 to 48 are other branches').
pub const PLACE_BIT: u32 = 49;
const PLACED: Effects = 1 << PLACE_BIT;

/// Character surface shading (#589), from [`CHARACTER_BIT`]: it reads the part a texture pack
/// writes into a character texture's roughness map (blue: a third cloth or leather, two thirds
/// skin, one an eye; alpha three quarters for thin skin), so other textures are unchanged.
pub const CHARACTER_EFFECTS: [&Feature; 5] = [
    &CHARACTER_SSS,
    &CHARACTER_DETAIL,
    &CHARACTER_EYES,
    &CHARACTER_SHEEN,
    &CHARACTER_WEAR,
];
const CHARACTER_DEFINES: [&str; 5] = [
    "CHARACTER_SSS",
    "CHARACTER_DETAIL",
    "CHARACTER_EYES",
    "CHARACTER_SHEEN",
    "CHARACTER_WEAR",
];
/// The first character effect's bit.
pub const CHARACTER_BIT: u32 = 51;
const CHAR_SSS: Effects = 1 << CHARACTER_BIT;
const CHAR_DETAIL: Effects = 1 << (CHARACTER_BIT + 1);
const CHAR_EYES: Effects = 1 << (CHARACTER_BIT + 2);
const CHAR_SHEEN: Effects = 1 << (CHARACTER_BIT + 3);
const CHAR_WEAR: Effects = 1 << (CHARACTER_BIT + 4);
/// Every character effect (they read the pack's maps as the material effects do).
const CHARACTER_ALL: Effects = CHAR_SSS | CHAR_DETAIL | CHAR_EYES | CHAR_SHEEN | CHAR_WEAR;
/// The blasts' heat, from [`HEAT_BIT`].
pub const HEAT_EFFECTS: [&Feature; 1] = [&BLAST_HEAT];
const HEAT_DEFINES: [&str; 1] = ["BLAST_HEAT"];
/// The first heat effect's bit.
pub const HEAT_BIT: u32 = 41;
const BHEAT: Effects = 1 << HEAT_BIT;
/// The blast clouds' shadows and the hero's weapon fire, from [`ACTION_BIT`] (42 to 45 are the
/// water and RT branches').
pub const ACTION_EFFECTS: [&Feature; 2] = [&BLAST_SHADOW, &WEAPON_FIRE];
const ACTION_DEFINES: [&str; 2] = ["BLAST_SHADOW", "WEAPON_FIRE"];
/// The first of these effects' bits.
pub const ACTION_BIT: u32 = 46;
const BSHADE: Effects = 1 << ACTION_BIT;
const WFIRE: Effects = 1 << (ACTION_BIT + 1);
/// Weapon fire's muzzle record (two 48-byte sets by frame parity) in the flash-light buffer's
/// kept half (blast_fx.hlsl `MUZ_AT` to `MUZ_END`): after the merged emissive lights (4096 to
/// 5216), clear of the water's wake contacts (6144 to 7184).
pub const FX_KEEP_MUZZLE: std::ops::Range<u32> = 5216..5312;

/// The effects that read `rsx_fx_params` ([`crate::fx_params`]).
const PARAMS: Effects = WET
    | FLASH
    | FIRE
    | SHOCK
    | PUDDLE
    | WAVES
    | SMOKE
    | SHAFTS
    | SCATTER
    | FLARE
    | MBLUR
    | FOCUS
    | HIT
    | TEMPORAL
    | BVOL
    | DEBRIS_FX
    | IMPACT
    | PLACED
    | CFRAME
    | AIR
    | BHEAT
    | WFIRE;

/// The texture pack's material effects, from [`MATERIAL_BIT`] (the G-buffer programs read the
/// maps the draw engine binds at t20 and t21; shaders/material_head.hlsl).
pub const MATERIAL_EFFECTS: [&Feature; 6] = [
    &MATERIALS_NORMAL,
    &MATERIALS_ROUGH,
    &MATERIALS_EMISSIVE,
    &EMISSIVE_LIGHTS,
    &MATERIALS_METAL,
    &MATERIALS_DETAIL,
];
const MATERIAL_DEFINES: [&str; 6] = [
    "MATERIALS_NORMAL",
    "MATERIALS_ROUGH",
    "MATERIALS_EMISSIVE",
    "EMISSIVE_LIGHTS",
    "MATERIALS_METAL",
    "MATERIALS_DETAIL",
];
/// The first material effect's bit (the registry at [`Effects`]: 29 to 34).
pub const MATERIAL_BIT: u32 = 29;
const MAT_NORMAL: Effects = 1 << MATERIAL_BIT;
const MAT_ROUGH: Effects = 1 << (MATERIAL_BIT + 1);
const MAT_EMISSIVE: Effects = 1 << (MATERIAL_BIT + 2);
const EMIT: Effects = 1 << (MATERIAL_BIT + 3);
const MAT_METAL: Effects = 1 << (MATERIAL_BIT + 4);
const MAT_DETAIL: Effects = 1 << (MATERIAL_BIT + 5);
/// Every material effect that rewrites a game program.
const MAT_REWRITES: Effects =
    MAT_NORMAL | MAT_ROUGH | MAT_EMISSIVE | MAT_METAL | MAT_DETAIL | PLACED;
/// Every material effect, the emissive lights included (not the placed lights, which need no pack).
const MATERIAL_ALL: Effects = (MAT_REWRITES & !PLACED) | EMIT;

/// What [`with_lit`] writes into a lit material program: the emissive map's glow, ...
pub const LIT_GLOW: u32 = 1;
/// ... the glow added to the emissive lights' screen tiles (with [`LIT_GLOW`]), ...
pub const LIT_LIGHTS: u32 = 2;
/// ... metal from the metal map, ...
pub const LIT_METAL: u32 = 4;
/// ... and relief and highlights from the normal and roughness maps, ...
pub const LIT_DETAIL: u32 = 8;
/// ... and the level's placed lights ([`crate::placed_lights`]) in place of the baked light
/// they stand for.
pub const LIT_PLACED: u32 = 16;
/// ... with the placed lights' traced shadows (`rt_point_shadows`): the program reads the
/// fog pass's answers from the late visibility buffer's light-list page (rt_list_read.hlsl), as
/// a Perihelion exchange draw (set 1, no visibility bit). Only with [`LIT_PLACED`].
pub const LIT_PLACED_RT: u32 = 32;

/// The placed lights' shading, for a lit material program (after its albedo is known): each
/// light in `rsx_fx_params` (crates/engine/src/fx_params.rs: the clip to world rows at 13 to
/// 16, the lights at 17 on, two float4s each, their count at 33, their shapes at 34 on) lights
/// the surface by its direction, its shape (a spot's cone, an area light's wrap) and a smooth
/// falloff to its radius, less the share of it the level's baked light already holds (the
/// light's w: its light averaged over the baked surfaces it reaches), so the surfaces' average
/// stays the bake's while their shading turns to face the light. The surface's world position comes from the pixel's place on the light
/// buffer's screen and its depth, its normal from that position's derivatives.
pub const PLACED_HLSL: &str = r"// PLACED_LIGHTS (crates/engine/src/placed_lights.rs)
float3 placed_light(float3 alb, float4 pos) {
    uint n = min((uint)(rsx_fx_params[33].x + 0.5), 8u);
    float2 uv = pos.xy * fp_alpha.yw * fp_texp[5].xy;
    float4 c = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, pos.z, 1.0);   // as TAA (post_final.hlsl)
    float4 w4 = float4(dot(rsx_fx_params[13], c), dot(rsx_fx_params[14], c), dot(rsx_fx_params[15], c), dot(rsx_fx_params[16], c));
    float3 w = w4.xyz / w4.w;
    float3 nrm = cross(ddx_fine(w), ddy_fine(w));
    float3 cam = float3(rsx_fx_params[4].w, rsx_fx_params[5].w, rsx_fx_params[6].w);
    nrm = dot(nrm, nrm) > 1e-20 ? normalize(nrm) : normalize(cam - w);
    if (dot(nrm, cam - w) < 0.0) nrm = -nrm;
    float3 sum = (float3)0;
#if PLACED_RT
    // The frame before's answers round this pixel, in the capture's pixels (the light buffer's
    // screen may differ from the target's size).
    bool rt = rtl_page();
    RtlNb nb = rtl_none();
    if (rt) nb = rtl_gather_page(uint2(saturate(uv) * float2(ph_rt.width - 1u, ph_rt.height - 1u) + 0.5), length(w - cam));
#define PLACED_VIS(i) (rt ? rtl_vis(nb, RTL_PLACED + (i)) : 1.0)
#else
#define PLACED_VIS(i) 1.0
#endif
    [loop] for (uint i = 0u; i < n; i++) {
        float4 a = rsx_fx_params[17u + 2u * i], b = rsx_fx_params[18u + 2u * i];
        float3 l = a.xyz - w;
        float d2 = dot(l, l);
        float q = saturate(1.0 - d2 / (a.w * a.w));
        float att = q * q / (1.0 + 4.0 * d2 / (a.w * a.w));
        float3 ln = l * rsqrt(max(d2, 1e-8));
        float ndl = saturate(dot(nrm, ln));
        // The light's shape (slots 34 on): a spot fades out at its cone, an area light's
        // light wraps past the surface's edge by the size it covers from here.
        float4 s = rsx_fx_params[34u + i];
        float cone = 1.0;
        if (s.w > 0.0) {
            float c = dot(-ln, s.xyz);
            cone = smoothstep(s.w, s.w + 0.35 * (1.0 - s.w), c);
        } else if (s.w < 0.0) {
            float sa = saturate(-s.w * rsqrt(max(d2, 1e-8)));
            ndl = saturate((dot(nrm, ln) + sa) / (1.0 + sa));
        }
        // Traced shadows (PLACED_RT): where the light is blocked the change goes, and the
        // bake, which holds the level's own shadows, stays.
        sum += b.rgb * (att * cone * (ndl - b.w)) * PLACED_VIS(i);
    }
    sum = all(isfinite(sum)) ? sum : (float3)0;
    return alb * sum;
}
";

/// The placed lights' traced shadows in a lit program ([`LIT_PLACED_RT`]): ray tracing's push
/// constants and the light-list page's reader. Naming `ph_rt_vis` without `ph_rt_req` makes the
/// program a Perihelion exchange draw.
const PLACED_RT_HLSL: &str = concat!(
    "#define PLACED_RT 1\nstruct PhRtPush { float4 vp; int base; uint on; float scale; uint pad; uint mode; uint bit; uint width; uint cap; uint height; uint list; };\n[[vk::push_constant]] ConstantBuffer<PhRtPush> ph_rt;\n",
    include_str!("../shaders/rt_list_read.hlsl"),
);
/// ... and light spreading under characters' skin ([`CHARACTER_SSS`]). The character flags start at
/// 64: 16 and 32 are the placed lights' (`LIT_PLACED`, `LIT_PLACED_RT`).
pub const LIT_SSS: u32 = 64;
/// ... wet eyes ([`CHARACTER_EYES`]).
pub const LIT_EYES: u32 = 128;
/// ... cloth and leather sheen ([`CHARACTER_SHEEN`]).
pub const LIT_SHEEN: u32 = 256;
/// ... worn metal and armour ([`CHARACTER_WEAR`]).
pub const LIT_WEAR: u32 = 512;

/// The game's lit material programs (the light pre-pass's last step: they read the diffuse and
/// specular light buffers on units 5 and 6 and the albedo on unit 0, and write one colour, or
/// several targets with the colour first) with the emissive map at t22 added to their colour,
/// sampled at the coordinates unit 0 was sampled with (kept as the program computed them there,
/// so registers changed after the sample don't move the glow). `None` for any other program.
///
/// With `lights` (`EMISSIVE_LIGHTS`, where the backend has the effects' light buffer) the
/// program also adds its glow to the screen tiles of the emissive lights ([`EMISSIVE_LIGHT`]),
/// which the scene fog pass later in the frame turns into point lights.
#[must_use]
pub fn with_glow(hlsl: &str, lights: bool) -> Option<String> {
    with_lit(hlsl, LIT_GLOW | if lights { LIT_LIGHTS } else { 0 })
}

/// A lit material program ([`with_glow`]) with the texture pack's material written in: `glow`
/// adds the emissive map (and with `lights` its emissive lights); `metal` takes the metal map
/// (t21's green, where the roughness map is) as metalness: a metal's diffuse light goes and its
/// specular light takes the albedo's colour. The light buffers and the albedo are read again
/// at the end at the coordinates the program sampled them with, and the change is added to its
/// colour: `metal * ((albedo - 1) * specular - albedo * diffuse)`, never below black. `detail`
/// darkens the diffuse light where the normal map slopes (`z⁴`, at most 60%: grooves and the
/// sides of bumps; the light's direction isn't known here) and scales the specular light by the
/// roughness map against the texture's average, half to one and a half times (as the G-buffer
/// programs' `mat_gloss`). `lit` is a set of [`LIT_GLOW`], [`LIT_LIGHTS`], [`LIT_METAL`] and
/// [`LIT_DETAIL`]. `None` for any other program or with none of glow, metal and detail on.
#[must_use]
pub fn with_lit(hlsl: &str, lit: u32) -> Option<String> {
    let glow = lit & LIT_GLOW != 0;
    // The emissive lights write a buffer from the pixel shader, which on Apple GPUs turns off
    // hidden-surface removal and moves the depth test after the shader: every covered fragment
    // of the lit pass would be shaded, overdraw included. So the writer goes only into programs
    // that can take an early depth test unchanged (no discard, no depth output), which then
    // say so ([earlydepthstencil]); the others keep their glow without lighting the scene.
    let lights =
        glow && lit & LIT_LIGHTS != 0 && !hlsl.contains("discard") && !hlsl.contains("SV_Depth");
    let metal = lit & LIT_METAL != 0;
    let detail = lit & LIT_DETAIL != 0;
    let placed = lit & LIT_PLACED != 0;
    let sss = lit & LIT_SSS != 0;
    let eyes = lit & LIT_EYES != 0;
    let sheen = lit & LIT_SHEEN != 0;
    let wear = lit & LIT_WEAR != 0;
    let shade = metal || detail || sss || wear || sheen || eyes;
    if !(glow || shade || placed)
        || !hlsl.contains("rsx_tex[5].Sample")
        || !hlsl.contains("rsx_tex[6].Sample")
    {
        return None;
    }
    let main = hlsl.find(" main(PSInput input)")?;
    let body = main + hlsl[main..].find("{\n")? + 2;
    // Where unit `u` is first sampled: (the start of its line, its indent, its coordinates, and
    // the sample call's span).
    let site = |u: u32| -> Option<(usize, &str, &str, usize, usize)> {
        let needle = format!("rsx_tex[{u}].Sample(rsx_samp[{u}], ");
        let call = body + hlsl[body..].find(&needle)?;
        let at = call + needle.len();
        let uv = paren_arg(hlsl, at)?;
        // The statement's own temporaries (`_v`) aren't there before it.
        if uv
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|w| w.len() == 2 && w.starts_with('_'))
        {
            return None;
        }
        let line = hlsl[..at].rfind('\n')? + 1;
        let indent = &hlsl[line..line + hlsl[line..].find(|c: char| c != ' ')?];
        Some((line, indent, uv, call, at + uv.len() + 1))
    };
    let (out, decl) = ["\n    float4 _o = ", "\n    float4 _o0 = "]
        .iter()
        .find_map(|d| hlsl.rfind(d).map(|o| (o + 1, &d[1..])))?;
    let line_end = out + hlsl[out..].find(";\n")?;
    let expr = &hlsl[out + decl.len()..line_end];
    // Edits to the program before its output: (start, end, text), an insertion where they meet.
    // Unit 0's coordinates are kept where it is sampled (registers can change after).
    let (l0, i0, uv0, c0, e0) = site(0)?;
    let mut keep = vec![(l0, l0, format!("{i0}_mat_uv = {uv0}; _mat_k = 1.0;\n"))];
    // What the shading reads of the albedo (unit 0) and the light buffers (5, 6): the value the
    // program sampled itself, kept in `_s{u}`, where that sample runs on every path (a statement
    // at the top level of `main`); else the same texel read again at the end.
    let mut reread = Vec::new();
    if shade {
        for (u, (l, i, uv, c, e)) in [(0u32, (l0, i0, uv0, c0, e0)), (5, site(5)?), (6, site(6)?)] {
            if i == "    " {
                if sss && u == 5 {
                    keep.push((l, l, format!("{i}_light_uv5 = {uv};\n")));
                }
                keep.push((l, l, format!("{i}_s{u} = {};\n", &hlsl[c..e])));
                keep.push((c, e, format!("_s{u}")));
            } else {
                if u != 0 {
                    keep.push((l, l, format!("{i}_light_uv{u} = {uv};\n")));
                }
                reread.push(u);
            }
        }
    }
    if keep.iter().any(|k| k.1 > out) {
        return None;
    }
    keep.sort_by_key(|k| (k.0, k.1));
    let mut add = Vec::new();
    let mut at_end = String::new();
    if glow {
        at_end.push_str("    float3 _glow = _mat_k * _rsx_srgb_dec_hi(rsx_mat_emissive.Sample(rsx_samp[0], _mat_uv)).rgb;\n");
        if lights {
            at_end.push_str("    emissive_add(input.position.xy, _glow);\n");
        }
        add.push("_glow");
    }
    if shade {
        // The roughness map's alpha says whether the texture has maps (the backend's stand-in
        // is transparent black); without them the rest is skipped, a branch the whole draw takes
        // the same way, so its reads take explicit gradients. The albedo and the light buffers
        // are the program's own samples where it kept them (`_s{u}`), else read again.
        at_end.push_str(concat!(
            "    float2 _mgx = ddx(_mat_uv), _mgy = ddy(_mat_uv);\n",
            "    float4 _mr = rsx_mat_rough.Sample(rsx_samp[0], _mat_uv);\n",
            "    float3 _alb = (float3)0, _ld = (float3)0, _ls = (float3)0;\n",
        ));
        for u in [5u32, 6] {
            if reread.contains(&u) {
                at_end.push_str(&format!(
                    "    float2 _lgx{u} = ddx(_light_uv{u}), _lgy{u} = ddy(_light_uv{u});\n"
                ));
            }
        }
        at_end.push_str("    [branch] if (_mr.a >= 0.5) {\n");
        for (u, v) in [(0u32, "_alb"), (5, "_ld"), (6, "_ls")] {
            let s = if !reread.contains(&u) {
                format!("_s{u}")
            } else if u == 0 {
                "rsx_tex[0].SampleGrad(rsx_samp[0], _mat_uv, _mgx, _mgy)".to_string()
            } else {
                format!("rsx_tex[{u}].SampleGrad(rsx_samp[{u}], _light_uv{u}, _lgx{u}, _lgy{u})")
            };
            at_end.push_str(&format!("        {v} = rsx_texmode({s}, {u}u).rgb;\n"));
        }
        if detail {
            at_end.push_str(concat!(
                "        _dn = rsx_mat_normal.SampleGrad(rsx_samp[0], _mat_uv, _mgx, _mgy);\n",
                "        _gavg = rsx_mat_rough.SampleLevel(rsx_samp[0], _mat_uv, 15.0).r;\n",
            ));
        }
        at_end.push_str("    }\n");
    }
    if sss {
        // Skin (blue near two thirds) and thin skin (alpha near three quarters). The diffuse light
        // is blurred around the pixel, over three pixels and six (eight taps each, at its own
        // screen step), and the skin takes the blur by channel: red most, blue least, so light
        // softens into skin and its edges warm. Thin parts add a little of the wide blur in the
        // albedo's warm colour (light through an ear). Only redistributes the texture's light
        // in its own colours.
        at_end.push_str(concat!(
            "    float2 _spx = ddx(_light_uv5), _spy = ddy(_light_uv5);\n",
            "    float _skin = _mr.a < 0.5 ? 0.0 : _mat_k * saturate(1.0 - abs(_mr.b - 0.667) * 6.0);\n",
            "    float _thin = _skin * saturate((1.0 - _mr.a) * 4.0);\n",
            "    float3 _sss_d = (float3)0;\n",
            "    [branch] if (_skin > 0.01) {\n",
            "        float3 _bn = (float3)0, _bw = (float3)0;\n",
            "        [unroll] for (int _t = 0; _t < 8; _t++) {\n",
            "            float2 _dir = float2(cos(_t * 0.785398), sin(_t * 0.785398));\n",
            "            float2 _so = _dir.x * _spx + _dir.y * _spy;\n",
            "            _bn += rsx_texmode(rsx_tex[5].SampleLevel(rsx_samp[5], _light_uv5 + 3.0 * _so, 0.0), 5u).rgb;\n",
            "            _bw += rsx_texmode(rsx_tex[5].SampleLevel(rsx_samp[5], _light_uv5 + 6.0 * _so, 0.0), 5u).rgb;\n",
            "        }\n",
            "        _bn *= 0.125; _bw *= 0.125;\n",
            "        float3 _lsss = float3(lerp(_ld.r, _bw.r, 0.7), lerp(_ld.g, lerp(_bn.g, _bw.g, 0.5), 0.45), lerp(_ld.b, _bn.b, 0.2));\n",
            "        float3 _trans = _alb * float3(1.0, 0.45, 0.3) * dot(_bw, (float3)0.3333);\n",
            "        _sss_d = _skin * _alb * (_lsss - _ld) + 0.35 * _thin * _trans;\n",
            "        _sss_d = (asuint(dot(_sss_d, (float3)1)) & 0x7fffffffu) < 0x7f800000u ? _sss_d : (float3)0;\n",
            "    }\n",
        ));
        add.push("_sss_d");
    }
    if eyes {
        // Eyes (blue one): the darker texels (iris pattern, pupil) sink under the cornea and
        // the lighter keep their light; a clear wet coat adds a tight white highlight from the
        // specular light (squared: only where it is already bright).
        at_end.push_str(concat!(
            "    float _eye = _mr.a < 0.5 ? 0.0 : _mat_k * saturate((_mr.b - 0.833) * 6.0);\n",
            "    float3 _eye_d = (float3)0;\n",
            "    [branch] if (_eye > 0.01) {\n",
            "        float _el = dot(_alb, float3(0.2126, 0.7152, 0.0722));\n",
            "        float3 _deep = _alb * lerp(0.75, 1.1, saturate(_el * 2.0));\n",
            "        float _ws = dot(_ls, (float3)0.3333);\n",
            "        _eye_d = _eye * ((_deep - _alb) * _ld + (float3)(2.0 * _ws * _ws + 0.6 * _ws));\n",
            "        _eye_d = (asuint(dot(_eye_d, (float3)1)) & 0x7fffffffu) < 0x7f800000u ? _eye_d : (float3)0;\n",
            "    }\n",
        ));
        add.push("_eye_d");
    }
    if sheen {
        // Cloth and leather (blue a third). Cloth: the highlight tinted by the fibres' colour
        // (their own colour, never a new one) and a faint fuzz of diffuse light; leather (the
        // pack's rougher than 0.6 is cloth) a waxy gloss.
        at_end.push_str(concat!(
            "    float _sh = _mr.a < 0.5 ? 0.0 : _mat_k * saturate(1.0 - abs(_mr.b - 0.333) * 6.0);\n",
            "    float3 _sheen_d = (float3)0;\n",
            "    [branch] if (_sh > 0.01) {\n",
            "        float _lea = saturate((0.6 - _mr.r) * 10.0);\n",
            "        _sheen_d = _sh * lerp(0.35 * _ls * (sqrt(max(_alb, 0.0)) - 1.0) + 0.15 * _ld * _alb, 0.5 * _ls, _lea);\n",
            "        _sheen_d = (asuint(dot(_sheen_d, (float3)1)) & 0x7fffffffu) < 0x7f800000u ? _sheen_d : (float3)0;\n",
            "    }\n",
        ));
        add.push("_sheen_d");
    }
    if wear {
        // Armour and robot metal (blue none, alpha three quarters). Against the texture's
        // average roughness (its smallest mip): smoother texels are raised edges rubbed bright
        // (more specular, more so on metal), rougher ones cavities holding grime (less light).
        at_end.push_str(concat!(
            "    float _arm = (_mr.a < 0.5 || _mr.b > 0.17) ? 0.0 : _mat_k * saturate((0.875 - _mr.a) * 8.0);\n",
            "    float3 _wear_d = (float3)0;\n",
            "    [branch] if (_arm > 0.01) {\n",
            "        float _wavg = rsx_mat_rough.SampleLevel(rsx_samp[0], _mat_uv, 15.0).r;\n",
            "        float _edge = saturate((_wavg - _mr.r) * 10.0);\n",
            "        float _cavg = saturate((_mr.r - _wavg) * 10.0);\n",
            "        float _wm = saturate(_mr.g);\n",
            "        _wear_d = _arm * (_ls * (lerp(0.4, 1.0, _wm) * _edge) + _edge * _wm * 0.15 * _alb * _ld - _cavg * 0.3 * (_alb * _ld + _ls));\n",
            "        _wear_d = (asuint(dot(_wear_d, (float3)1)) & 0x7fffffffu) < 0x7f800000u ? _wear_d : (float3)0;\n",
            "    }\n",
        ));
        add.push("_wear_d");
    }
    if metal {
        at_end.push_str("    float _metal = _mr.a < 0.5 ? 0.0 : _mat_k * _mr.g;\n    float3 _metal_d = _metal > 0.0 ? _metal * ((_alb - 1.0) * _ls - _alb * _ld) : (float3)0;\n");
        add.push("_metal_d");
    }
    if detail {
        at_end.push_str(concat!(
            "    float2 _dxy = _dn.xy * 2.0 - 1.0;\n",
            "    float _dz = _dn.a < 0.5 ? 1.0 : sqrt(saturate(1.0 - dot(_dxy, _dxy)));\n",
            "    float _cav = lerp(1.0, _dz * _dz * _dz * _dz, 0.6 * _mat_k);\n",
            "    float _gk = _mr.a < 0.5 ? 1.0 : lerp(1.0, clamp((1.0 - 0.85 * saturate(_mr.r)) / max(1.0 - 0.85 * saturate(_gavg), 0.05), 0.5, 1.5), _mat_k);\n",
            "    _gk = (asuint(_gk) & 0x7fffffffu) < 0x7f800000u ? _gk : 1.0;\n",
            "    float3 _detail_d = (_dn.a < 0.5 && _mr.a < 0.5) ? (float3)0 : _alb * _ld * (_cav - 1.0) + _ls * (_gk - 1.0);\n",
        ));
        add.push("_detail_d");
    }
    if placed {
        at_end.push_str("    float3 _placed = placed_light(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], _mat_uv), 0u).rgb, input.position);\n");
        add.push("_placed");
    }
    let sum = add.join(" + ");
    let srgb = expr
        .strip_prefix("rsx_srgb_enc(")
        .and_then(|e| e.strip_suffix(')'));
    let new_expr = if !(shade || placed) {
        // The glow only adds: no floor needed.
        srgb.map_or_else(
            || format!("{expr} + float4(_mat_gam(_glow), 0.0)"),
            |inner| format!("rsx_srgb_enc({inner} + float4(_glow, 0.0))"),
        )
    } else if let Some(inner) = srgb {
        format!("rsx_srgb_enc(max({inner} + float4({sum}, 0.0), 0.0))")
    } else {
        // A plain colour: the change in the same (gamma) space, roughly.
        format!("max({expr} + float4(_mat_gam({sum}) - _mat_gam(-({sum})), 0.0), 0.0)")
    };
    // x^(1/2.2) with x = 0 kept out of pow: fast-math pow (MoltenVK's Metal) is undefined
    // there, and a NaN or huge value at one pixel in a hundred drew dotted streaks.
    let mut decls = String::from(
        "float3 _mat_gam(float3 v) { v = saturate(v); return pow(max(v, 1e-6), 1.0 / 2.2) * (float3)(v > 0.0); }\n",
    );
    if glow {
        decls.push_str("// MATERIALS_EMISSIVE: the texture pack's glow map for unit 0 (black where none).\nTexture2D rsx_mat_emissive : register(t22);\n");
        if lights {
            decls.push_str(EMISSIVE_LIGHT);
        }
    }
    if placed {
        if lit & LIT_PLACED_RT != 0 {
            decls.push_str(PLACED_RT_HLSL);
        }
        decls.push_str(PLACED_HLSL);
    }
    if detail {
        decls.push_str("// MATERIALS_DETAIL: the texture pack's normal map for unit 0 (X, Y in R, G).\nTexture2D rsx_mat_normal : register(t20);\n");
    }
    if shade {
        decls.push_str("// MATERIALS_METAL / MATERIALS_DETAIL: the texture pack's roughness (R) and metal (G) map for unit 0.\nTexture2D rsx_mat_rough : register(t21);\n");
    }
    let mut locals = String::from("    float2 _mat_uv = (float2)0;\n    float _mat_k = 0.0;\n");
    for u in [0u32, 5, 6] {
        if shade && !reread.contains(&u) {
            locals.push_str(&format!("    float4 _s{u} = (float4)0;\n"));
        } else if shade && u != 0 {
            locals.push_str(&format!("    float2 _light_uv{u} = (float2)0;\n"));
        }
        if sss && u == 5 && !reread.contains(&u) {
            locals.push_str("    float2 _light_uv5 = (float2)0;\n");
        }
    }
    if detail {
        // Read in the mapped branch with the albedo and lights (shade is on with detail).
        locals.push_str("    float4 _dn = (float4)0;\n    float _gavg = 0.0;\n");
    }
    let start = main_line(hlsl, main);
    let early = if lights { "[earlydepthstencil]\n" } else { "" };
    let head = if placed {
        // The parameters after fp_texp, where the draw engine puts them for a program that names them.
        let h = &hlsl[..start];
        if !h.contains("float4 fp_texp[16];\n") {
            return None;
        }
        h.replacen(
            "float4 fp_texp[16];\n",
            &format!(
                "float4 fp_texp[16];\n    float4 rsx_fx_params[{}];\n",
                crate::fx_params::PLACED_END
            ),
            1,
        )
    } else {
        hlsl[..start].to_string()
    };
    let mut t = format!("{}{decls}{early}{}{locals}", head, &hlsl[start..body]);
    let mut from = body;
    for (l, e, k) in keep {
        t.push_str(&hlsl[from..l]);
        t.push_str(&k);
        from = e;
    }
    t.push_str(&hlsl[from..out]);
    t.push_str(&at_end);
    t.push_str(&format!("{decl}{new_expr}"));
    t.push_str(&hlsl[line_end..]);
    Some(t)
}

/// The game's G-buffer programs (the light pre-pass's first step: a normal, the vertex's or
/// the game's own normal map's, halved and biased into the target, gloss in alpha; no light
/// buffers) with the texture pack's maps for the texture at unit 0 written in, as the
/// hand-written replacements do (shaders/material_head.hlsl): `normal` bends the normal by the
/// normal map, `rough` varies the gloss by the roughness map. The maps are read before the
/// program's first texture sample (so before its alpha test), at unit 0's coordinates, or where
/// it doesn't sample unit 0, at its first sample's with unit 0's scale (the material's other
/// maps share its coordinates). `None` for any other program, or with neither on.
#[must_use]
pub fn with_maps(hlsl: &str, normal: bool, rough: bool) -> Option<String> {
    with_maps_char(hlsl, normal, rough, false)
}

/// [`with_maps`], with `char_detail` ([`CHARACTER_DETAIL`]) adding characters' fine relief to
/// the bent normal (`mat_normal_char`; with `normal` only).
#[must_use]
pub fn with_maps_char(hlsl: &str, normal: bool, rough: bool, char_detail: bool) -> Option<String> {
    const WRITE: &str = "float4(normalize(";
    const OUT: &str = "\n    float4 _o = rsx_srgb_enc(";
    if !(normal || rough)
        || hlsl.contains("rsx_tex[5].Sample")
        || hlsl.contains("rsx_tex[6].Sample")
    {
        return None;
    }
    let main = hlsl.find("float4 main(PSInput input) : SV_TARGET {\n")?;
    let body = main + hlsl[main..].find("{\n")? + 2;
    // The normal written to the target: the only `float4(normalize(..), 1.0)) / 2.0`.
    let mut writes = hlsl.match_indices(WRITE).filter_map(|(i, _)| {
        let n_at = i + "float4(".len();
        let arg = paren_arg(hlsl, n_at + "normalize(".len())?;
        let n_end = n_at + "normalize(".len() + arg.len() + 1;
        hlsl[n_end..]
            .starts_with(", 1.0)) / 2.0;")
            .then_some((n_at, n_end))
    });
    let (n_at, n_end) = writes.next()?;
    if writes.next().is_some() {
        return None;
    }
    // Unit 0's coordinates, else the first sample's at unit 0's scale.
    let uv = |at: usize, unit: &str| -> Option<String> {
        let arg = paren_arg(hlsl, at)?;
        if unit == "0" {
            return Some(arg.to_string());
        }
        let scale = format!(" * fp_texp[{unit}].xy");
        Some(format!(
            "{} * fp_texp[0].xy",
            arg.strip_suffix(scale.as_str())?
        ))
    };
    let first = body + hlsl[body..].find("rsx_tex[")?;
    let unit_end = first + "rsx_tex[".len() + hlsl[first + "rsx_tex[".len()..].find(']')?;
    let first_unit = &hlsl[first + "rsx_tex[".len()..unit_end];
    let zero = hlsl[body..]
        .find("rsx_tex[0].Sample(rsx_samp[0], ")
        .map(|i| body + i + "rsx_tex[0].Sample(rsx_samp[0], ".len());
    let coords = match zero {
        Some(z) => uv(z, "0")?,
        None => uv(
            unit_end + format!("].Sample(rsx_samp[{first_unit}], ").len(),
            first_unit,
        )?,
    };
    if coords
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w.len() == 2 && w.starts_with('_'))
    {
        return None;
    }
    let line = hlsl[..first].rfind('\n')? + 1;
    let indent = &hlsl[line..line + hlsl[line..].find(|c: char| c != ' ')?];
    // The coordinates' registers must be set by then: input and constants only.
    if coords.contains(['h', 'r'])
        && coords
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|w| {
                let b = w.as_bytes();
                b.len() >= 2 && matches!(b[0], b'h' | b'r') && b[1..].iter().all(u8::is_ascii_digit)
            })
    {
        return None;
    }
    if n_at < line {
        return None;
    }
    let out = hlsl.rfind(OUT)? + 1;
    let out_end = out + hlsl[out..].find(";\n")?;
    let reg = hlsl[out + OUT.len() - 1..out_end].strip_suffix(')')?;
    if !reg.bytes().all(|b| b.is_ascii_alphanumeric()) || out < n_end {
        return None;
    }
    let n_expr = &hlsl[n_at..n_end];
    let n_new = if normal && char_detail {
        format!("mat_normal_char({n_expr}, _mat)")
    } else if normal {
        format!("mat_normal({n_expr}, _mat)")
    } else {
        n_expr.to_string()
    };
    let o_new = if rough {
        format!("    float4 _o = rsx_srgb_enc(float4({reg}.xyz, mat_gloss({reg}.w, _mat)))")
    } else {
        hlsl[out..out_end].to_string()
    };
    let head = include_str!("../shaders/material_head.hlsl");
    let maps = &head[head.find("Texture2D rsx_mat_normal")?..];
    Some(format!(
        "{}// MATERIALS_NORMAL / MATERIALS_ROUGH: the texture pack's maps for unit 0.\n{maps}{}    Mat _mat;\n    _mat.nrm = (float4)0; _mat.rough = (float4)0; _mat.avg = 0.0; _mat.duv1 = (float2)0; _mat.duv2 = (float2)0; _mat.uv = (float2)0;\n{}{indent}_mat = mat_read({coords});\n{}{n_new}{}{o_new}{}",
        &hlsl[..main],
        &hlsl[main..body],
        &hlsl[body..line],
        &hlsl[line..n_at],
        &hlsl[n_end..out],
        &hlsl[out_end..]
    ))
}

/// The text of the call argument starting at `at` (up to its closing parenthesis, on the line).
fn paren_arg(hlsl: &str, at: usize) -> Option<&str> {
    let mut depth = 0i32;
    let end = hlsl[at..].char_indices().find_map(|(i, c)| {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some(at + i),
            ')' => depth -= 1,
            ';' | '\n' => return Some(usize::MAX),
            _ => {}
        }
        None
    })?;
    hlsl.get(at..end)
}

/// The start of the line `at` is on.
fn main_line(hlsl: &str, at: usize) -> usize {
    hlsl[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// The emissive lights' writer, for [`with_glow`]: one pixel in 16 (a 4 x 4 grid) adds its
/// glow to its screen tile in the effects' light buffer (Perihelion's `rsx_fx_lights`, bytes
/// 2832 to 3343, zeroed at each frame's turn): 4 x 4 tiles of 8 words each (weight, x and y in
/// the tile, r, g, b as fixed point; tile 0's last word is the mask of tiles with any glow).
/// The screen's size at bytes 8 and 12 is the fog pass's, from the frame before.
pub const EMISSIVE_LIGHT: &str = "[[vk::binding(79, 0)]] RWByteAddressBuffer rsx_fx_lights;
void emissive_add(float2 pos, float3 g) {
    uint2 ip = uint2(pos);
    if (((ip.x | ip.y) & 3u) != 0u) return;
    uint wq = (uint)(saturate(max(g.r, max(g.g, g.b))) * 16.0 + 0.5);
    if (wq == 0u) return;
    float2 sz = asfloat(rsx_fx_lights.Load2(8));
    if (sz.x < 1.0) return;
    float2 uv = saturate(pos / sz) * 4.0;
    uint2 tq = min(uint2(uv), uint2(3u, 3u));
    float2 f = uv - float2(tq);
    uint at = 2832u + (tq.x + tq.y * 4u) * 32u;
    if (rsx_fx_lights.Load(at) > 400000u) return;
    float3 col = min(g, 4.0) * 64.0;
    rsx_fx_lights.InterlockedOr(2860u, 1u << (tq.x + tq.y * 4u));
    rsx_fx_lights.InterlockedAdd(at, wq);
    rsx_fx_lights.InterlockedAdd(at + 4u, wq * (uint)(f.x * 1023.0));
    rsx_fx_lights.InterlockedAdd(at + 8u, wq * (uint)(f.y * 1023.0));
    rsx_fx_lights.InterlockedAdd(at + 12u, wq * (uint)col.r);
    rsx_fx_lights.InterlockedAdd(at + 16u, wq * (uint)col.g);
    rsx_fx_lights.InterlockedAdd(at + 20u, wq * (uint)col.b);
}
";

/// Every effect with its bit and `#define`: [`EFFECTS`] from bit 0, [`POST_EFFECTS`] from
/// [`POST_BIT`], [`FX_EFFECTS`] from [`FX_BIT`], [`WORLD_EFFECTS`] from [`WORLD_BIT`],
/// [`WATER_EFFECTS`] from [`WATER_BIT`], [`WATER_PARTS_EFFECTS`] from [`WATER_PARTS_BIT`],
/// [`WAKE_EFFECTS`] from [`WAKE_BIT`], [`CAMERA_EFFECTS`] from [`CAMERA_BIT`],
/// [`LIGHT_EFFECTS`] from [`LIGHT_BIT`], [`FRAME_EFFECTS`] from [`FRAME_BIT`], [`PLACE_EFFECTS`] from [`PLACE_BIT`],
/// [`MATERIAL_EFFECTS`] from [`MATERIAL_BIT`], [`REFLECT_EFFECTS`] from [`REFLECT_BIT`],
/// [`SHADOW_EFFECTS`] from [`SHADOW_BIT`], [`HEAT_EFFECTS`] from [`HEAT_BIT`],
/// [`ACTION_EFFECTS`] from [`ACTION_BIT`].
pub fn all_effects() -> impl Iterator<Item = (Effects, &'static Feature, &'static str)> {
    let first = EFFECTS.into_iter().zip(DEFINES).enumerate();
    let post = POST_EFFECTS.into_iter().zip(POST_DEFINES).enumerate();
    let fx = FX_EFFECTS.into_iter().zip(FX_DEFINES).enumerate();
    let world = WORLD_EFFECTS.into_iter().zip(WORLD_DEFINES).enumerate();
    let water = WATER_EFFECTS.into_iter().zip(WATER_DEFINES).enumerate();
    let wakes = WAKE_EFFECTS.into_iter().zip(WAKE_DEFINES).enumerate();
    let parts = WATER_PARTS_EFFECTS
        .into_iter()
        .zip(WATER_PARTS_DEFINES)
        .enumerate();
    let camera = CAMERA_EFFECTS.into_iter().zip(CAMERA_DEFINES).enumerate();
    let light = LIGHT_EFFECTS.into_iter().zip(LIGHT_DEFINES).enumerate();
    let frame = FRAME_EFFECTS.into_iter().zip(FRAME_DEFINES).enumerate();
    let place = PLACE_EFFECTS.into_iter().zip(PLACE_DEFINES).enumerate();
    let character = CHARACTER_EFFECTS
        .into_iter()
        .zip(CHARACTER_DEFINES)
        .enumerate();
    let heat = HEAT_EFFECTS.into_iter().zip(HEAT_DEFINES).enumerate();
    let action = ACTION_EFFECTS.into_iter().zip(ACTION_DEFINES).enumerate();
    let mat = MATERIAL_EFFECTS
        .into_iter()
        .zip(MATERIAL_DEFINES)
        .enumerate();
    let refl = REFLECT_EFFECTS.into_iter().zip(REFLECT_DEFINES).enumerate();
    let shadow = SHADOW_EFFECTS.into_iter().zip(SHADOW_DEFINES).enumerate();
    first
        .map(|(i, (f, d))| (1 << i, f, d))
        .chain(post.map(|(i, (f, d))| (1 << (POST_BIT as usize + i), f, d)))
        .chain(fx.map(|(i, (f, d))| (1 << (FX_BIT as usize + i), f, d)))
        .chain(world.map(|(i, (f, d))| (1 << (WORLD_BIT as usize + i), f, d)))
        .chain(water.map(|(i, (f, d))| (1 << (WATER_BIT as usize + i), f, d)))
        .chain(parts.map(|(i, (f, d))| (1 << (WATER_PARTS_BIT as usize + i), f, d)))
        .chain(wakes.map(|(i, (f, d))| (1 << (WAKE_BIT as usize + i), f, d)))
        .chain(camera.map(|(i, (f, d))| (1 << (CAMERA_BIT as usize + i), f, d)))
        .chain(light.map(|(i, (f, d))| (1 << (LIGHT_BIT as usize + i), f, d)))
        .chain(frame.map(|(i, (f, d))| (1 << (FRAME_BIT as usize + i), f, d)))
        .chain(place.map(|(i, (f, d))| (1 << (PLACE_BIT as usize + i), f, d)))
        .chain(character.map(|(i, (f, d))| (1 << (CHARACTER_BIT as usize + i), f, d)))
        .chain(heat.map(|(i, (f, d))| (1 << (HEAT_BIT as usize + i), f, d)))
        .chain(action.map(|(i, (f, d))| (1 << (ACTION_BIT as usize + i), f, d)))
        .chain(mat.map(|(i, (f, d))| (1 << (MATERIAL_BIT as usize + i), f, d)))
        .chain(refl.map(|(i, (f, d))| (1 << (REFLECT_BIT as usize + i), f, d)))
        .chain(shadow.map(|(i, (f, d))| (1 << (SHADOW_BIT as usize + i), f, d)))
}

/// One replacement: the program it replaces, its shader file and the effects it carries.
pub struct Replacement {
    pub hash: u64,
    pub source: &'static str,
    pub effects: Effects,
}

/// Replacement pixel shaders by fragment program hash: whole HLSL programs with the original's
/// inputs, bindings and outputs. Each `main` is written for the remaster (never an edited copy
/// of the game's); the binding and sampling helpers are Perihelion's decompiler runtime.
pub const REPLACEMENTS: &[Replacement] = &[
    // The light pre-pass's full-screen sun shadow mask.
    Replacement {
        hash: 0x5a3c_7cc7_56b6_7295,
        source: include_str!("../shaders/sun_shadow.hlsl"),
        effects: SOFT | CONTACT | AO | REFLECT | RT | VOLF | RTAO | BSHADE,
    },
    // Point lights (unshadowed in the original).
    Replacement {
        hash: 0x174e_cce8_fe49_d0dc,
        source: include_str!("../shaders/point_light.hlsl"),
        effects: CONTACT | FALLOFF | RT | RTP,
    },
    // Shadowed spot lights.
    Replacement {
        hash: 0x8b0c_1990_5759_95bb,
        source: include_str!("../shaders/spot_light.hlsl"),
        effects: SOFT | CONTACT | FALLOFF | RT,
    },
    Replacement {
        hash: 0xc4fa_ac54_5901_0e6c,
        source: include_str!("../shaders/bloom.hlsl"),
        effects: BLOOM,
    },
    // Effects: fogged particles (smoke, dust, sparks, fire) and their dissolving kind, each in
    // the game's hard version and its soft one (which already fades against depth).
    Replacement {
        hash: 0x263b_7eee_0538_4f11,
        source: concat!(
            include_str!("../shaders/fx_inputs.hlsl"),
            include_str!("../shaders/particle_head.hlsl"),
            include_str!("../shaders/particle_fog.hlsl")
        ),
        effects: SOFT_PART | GLOW | HAZE | FLASH | FIRE | SMOKE | SHOCK | BILLOW,
    },
    Replacement {
        hash: 0x0b87_7d3b_262a_f485,
        source: concat!(
            include_str!("../shaders/fx_inputs.hlsl"),
            include_str!("../shaders/particle_head.hlsl"),
            include_str!("../shaders/particle_fog_soft.hlsl")
        ),
        effects: GLOW | HAZE | FLASH | FIRE | SMOKE | SHOCK | BILLOW,
    },
    Replacement {
        hash: 0xe5ba_6618_f609_80f8,
        source: concat!(
            include_str!("../shaders/fx_inputs.hlsl"),
            include_str!("../shaders/particle_head.hlsl"),
            include_str!("../shaders/particle_dissolve.hlsl")
        ),
        effects: SOFT_PART | GLOW | HAZE | FLASH | FIRE | SMOKE | SHOCK | BILLOW,
    },
    Replacement {
        hash: 0x6c01_820b_26b4_c6bc,
        source: concat!(
            include_str!("../shaders/fx_inputs.hlsl"),
            include_str!("../shaders/particle_head.hlsl"),
            include_str!("../shaders/particle_dissolve_soft.hlsl")
        ),
        effects: GLOW | HAZE | FLASH | FIRE | SMOKE | SHOCK | BILLOW,
    },
    // The scene fog pass after the lit materials, with screen-space reflections and blast light.
    Replacement {
        hash: 0x3af4_5089_0a80_22da,
        source: concat!(
            include_str!("../shaders/fx_inputs.hlsl"),
            include_str!("../shaders/scene_fog_head.hlsl"),
            include_str!("../shaders/scene_post.hlsl"),
            include_str!("../shaders/shockwave.hlsl"),
            include_str!("../shaders/blast_fx.hlsl"),
            include_str!("../shaders/rt_set1.hlsl"),
            "// @if RT_POINT\n#if RT_SHADOWS && RT_POINT\n",
            include_str!("../shaders/rt_list_read.hlsl"),
            "#endif\n// @endif\n",
            include_str!("../shaders/rt_lights.hlsl"),
            include_str!("../shaders/scene_fog.hlsl")
        ),
        effects: REFLECT
            | FLASH
            | WET
            | PUDDLE
            | FIRE
            | SHOCK
            | SHAFTS
            | SCATTER
            | FLARE
            | MBLUR
            | FOCUS
            | RT
            | VOLF
            | BVOL
            | DEBRIS_FX
            | IMPACT
            | OMBLUR
            | EMIT
            | EMERGE
            | PLACED
            | RTP
            | BHEAT
            | BSHADE
            | WFIRE
            | AIR,
    },
    // Water (Krell Canyon's pools and falls): waves, refraction and shore foam.
    Replacement {
        hash: 0x80c8_cafe_dab4_6bd2,
        source: concat!(
            "#define FP_N 36\n",
            include_str!("../shaders/fx_inputs.hlsl"),
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/water_sun.hlsl"),
            include_str!("../shaders/water_touch.hlsl"),
            include_str!("../shaders/rt_water.hlsl"),
            include_str!("../shaders/water.hlsl")
        ),
        effects: WAVES | RIPPLE | REFRACT | SHORE | WAKES | RTW,
    },
    // 0xd73e_2d05_218d_96cf (Zolar's lily-pad pools) stays the game's own: it also draws the
    // wet ground in the grassland, where the added waves and refraction changed the grass
    // (2026-12-17 replay, fxturn16). Its water.hlsl path (WATER_POOL) waits for a mask that
    // keeps them to the water.
    // Zolar's open sea: stronger and finer waves, further refraction, shore foam, whitecaps and
    // the sun's glint over the game's own refraction and planar reflection.
    Replacement {
        hash: 0x1861_ca8c_59b0_1035,
        source: concat!(
            "#define FP_N 25\n",
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/water_sea_head.hlsl"),
            include_str!("../shaders/water_sun.hlsl"),
            include_str!("../shaders/water_touch.hlsl"),
            include_str!("../shaders/rt_water.hlsl"),
            include_str!("../shaders/water_sea.hlsl")
        ),
        effects: WAVES | RIPPLE | REFRACT | SHORE | WAKES | RTW,
    },
    // The same open water with a mask and a third target (Krell Canyon, Gimlick).
    Replacement {
        hash: 0x7a78_37c8_3bfe_6256,
        source: concat!(
            "#define FP_N 26\n#define SEA_MASKED 1\n",
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/water_sea_head.hlsl"),
            include_str!("../shaders/water_sun.hlsl"),
            include_str!("../shaders/water_touch.hlsl"),
            include_str!("../shaders/rt_water.hlsl"),
            include_str!("../shaders/water_sea.hlsl")
        ),
        effects: WAVES | RIPPLE | REFRACT | SHORE | WAKES | RTW,
    },
    // The bloom's combine of its blur levels, and its add onto the scene.
    Replacement {
        hash: 0xf897_5290_be02_8158,
        source: concat!(
            "#define FP_N 9\n",
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/bloom_combine.hlsl")
        ),
        effects: WBLOOM,
    },
    Replacement {
        hash: 0xfdf9_ab22_ae23_3c23,
        source: concat!(
            "#define FP_N 1\n",
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/bloom_add.hlsl")
        ),
        effects: WBLOOM,
    },
    // The final pass: the scene scaled to the display and the game's grade, before the HUD.
    Replacement {
        hash: 0xb096_1d4a_cc0a_003a,
        source: concat!(
            "#define FP_N 4\n",
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/came_from.hlsl"),
            include_str!("../shaders/post_final.hlsl")
        ),
        effects: TONE | AA | HIT | TEMPORAL | CFRAME,
    },
    // The light pre-pass's G-buffer writes for alpha-tested surfaces: with a gloss map at unit 5,
    // and with a constant gloss. The only G-buffer programs with texture coordinates and no
    // normal map of the game's own.
    Replacement {
        hash: 0x692a_7c10_b454_4abd,
        source: concat!(
            "#define FP_N 4\n",
            include_str!("../shaders/material_head.hlsl"),
            include_str!("../shaders/gbuffer_cutout_glossmap.hlsl")
        ),
        effects: MAT_NORMAL | MAT_ROUGH,
    },
    Replacement {
        hash: 0xac79_57cc_8c09_5016,
        source: concat!(
            "#define FP_N 2\n",
            include_str!("../shaders/material_head.hlsl"),
            include_str!("../shaders/gbuffer_cutout.hlsl")
        ),
        effects: MAT_NORMAL | MAT_ROUGH,
    },
];

/// The pipeline key salt for a set of effects (0 for none): a different one for each set.
#[must_use]
pub const fn salt(effects: Effects) -> u64 {
    if effects == 0 {
        0
    } else {
        SALT_KEY ^ effects.wrapping_mul(SALT_MUL)
    }
}

const SALT_KEY: u64 = 0x5245_4D41_5354_4552; // "REMASTER"
const SALT_MUL: u64 = 0x9E37_79B9_7F4A_7C15;
/// `SALT_MUL`'s inverse mod 2^64 (it is odd), by Newton's iteration.
const SALT_INV: u64 = {
    let mut x = SALT_MUL;
    let mut i = 0;
    while i < 6 {
        x = x.wrapping_mul(2u64.wrapping_sub(SALT_MUL.wrapping_mul(x)));
        i += 1;
    }
    x
};

/// Whether a pipeline key's salt changes only the final pass's anti-aliasing ([`crate::smooth_edges`]
/// in Classic) or nothing: every other program then stays the game's own text, which is what the
/// shipped shader keys build ahead.
#[must_use]
pub const fn keeps_game_programs(salt: u64) -> bool {
    effects_of(salt) & !(AA | TEMPORAL) == 0
}

/// The effect set a pipeline key's salt stands for ([`salt`] backwards).
pub const fn effects_of(salt: u64) -> Effects {
    if salt == 0 {
        0
    } else {
        (salt ^ SALT_KEY).wrapping_mul(SALT_INV)
    }
}

unsafe extern "C" {
    fn rsx_draw_engine_set_ps_replace(
        f: Option<unsafe extern "C" fn(u64, *const c_char) -> *const c_char>,
    );
    fn rsx_draw_engine_set_ps_salt(salt: u64);
    fn rsx_draw_engine_ps_salt_building() -> u64;
    static rsx_draw_engine_fx_lights_ok: std::ffi::c_int;
}

/// The effect set last given to the draw engine (as its salt); the hook reads the set back
/// from the salt of the key it builds for ([`effects_of`]), never from here.
static EFFECTS_ON: AtomicU64 = AtomicU64::new(0);

fn dump_dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = PathBuf::from(std::env::var_os("APH_PS_DUMP")?);
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    })
    .as_ref()
}

/// The dump file for a program.
#[must_use]
pub fn dump_path(dir: &std::path::Path, hash: u64) -> PathBuf {
    dir.join(format!("{hash:016x}.hlsl"))
}

/// `source` with a `#define` line for each effect in `effects`, and without the blocks
/// (`// @if NAME` to `// @endif`, not nested) whose effect is off. Naming a frame input
/// (`rsx_scene_depth`, `rsx_scene_color`) makes the backend copy it, so a frame input's
/// declaration and helpers sit in a block of the effects that use it, and a variant without
/// those effects never mentions it.
#[must_use]
pub fn with_defines(source: &str, effects: Effects) -> String {
    let mut s = String::with_capacity(source.len() + 64);
    for (bit, _, d) in all_effects() {
        if effects & bit != 0 {
            s.push_str("#define ");
            s.push_str(d);
            s.push_str(" 1\n");
        }
    }
    let on = |names: &str| {
        names.split_whitespace().any(|n| {
            all_effects()
                .find(|e| e.2 == n)
                .is_some_and(|(bit, _, _)| effects & bit != 0)
        })
    };
    let mut skip = false;
    for line in source.split_inclusive('\n') {
        let t = line.trim_start();
        if let Some(names) = t.strip_prefix("// @if ") {
            skip = !on(names);
        } else if t.starts_with("// @endif") {
            skip = false;
        } else if !skip {
            s.push_str(line);
        }
    }
    s
}

/// Whether TAA asks for per-object motion: on unless `APH_TAA_VELOCITY=0`. Off, TAA reprojects
/// every pixel by the camera (exact for the world; movers lean on the clamp), and the velocity
/// twins, their atomics and the buffer's clear go unless object motion blur wants them.
/// Read once.
fn taa_velocity_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("APH_TAA_VELOCITY").map_or(true, |v| v.trim() != "0"))
}

/// The velocity twins are wanted for object motion blur, or for TAA unless it was told not to.
const fn velocity_wanted(want: Effects, taa_velocity: bool) -> bool {
    want & OMBLUR != 0 || (taa_velocity && want & TEMPORAL != 0)
}

/// How wet the ground is with wetness on: `APH_WETNESS` (0 to 1), default 0.6.
fn wet_amount() -> f32 {
    std::env::var("APH_WETNESS")
        .ok()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map_or(0.6, |v| v.clamp(0.0, 1.0))
}

/// The ray-traced shadows' isolation switches, as defines (empty with none set):
/// `PH_RT_NORMAL_BIAS` (a factor of the start offset, along the surface normal too; 0 or unset:
/// off) and `RT_KEEP_MAP`, on with `PH_RT_WORLD_STATIC=1` (only kept scenery is traced, so the
/// shadow map keeps the moving casters' shadows) unless `PH_RT_KEEP_MAP=0`, or forced on with
/// `PH_RT_KEEP_MAP=1`.
fn rt_switches(
    normal_bias: Option<&str>,
    world_static: Option<&str>,
    keep_map: Option<&str>,
) -> String {
    let mut s = String::new();
    if let Some(b) = normal_bias
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|b| b.is_finite() && *b > 0.0)
    {
        s.push_str(&format!(
            "#define RT_NORMAL_BIAS 1\n#define RT_NORMAL_BIAS_K {:.3}\n",
            b.min(8.0)
        ));
    }
    let keep = match keep_map.map(str::trim) {
        Some("0") => false,
        Some("1") => true,
        _ => world_static.is_some_and(|v| v.trim() == "1"),
    };
    if keep {
        s.push_str("#define RT_KEEP_MAP 1\n");
    }
    s
}

/// A ray-traced shadow setting as the runtime reads it: its environment table, where
/// [`crate::remaster::RT_ENV`]'s defaults go (`std::env` never sees those, so with it the
/// default `PH_RT_WORLD_STATIC=1` left `RT_KEEP_MAP` off), else the OS value.
fn rt_env(k: &str) -> Option<String> {
    let p = perihelion_runtime::env::get(k.as_bytes());
    // SAFETY: the table hands out null or NUL-terminated values that live for the process.
    (!p.is_null()).then(|| {
        unsafe { std::ffi::CStr::from_ptr(p) }
            .to_string_lossy()
            .into_owned()
    })
}

/// The text the backend compiles for a replacement with `used` on: [`with_defines`], the
/// wetness amount when wetness is on, and the ray-traced shadows' switches ([`rt_switches`])
/// when they are on.
#[must_use]
pub fn compiled(source: &str, used: Effects) -> String {
    let mut s = with_defines(source, used);
    if used & RT != 0 {
        let env = rt_env;
        let sw = rt_switches(
            env("PH_RT_NORMAL_BIAS").as_deref(),
            env("PH_RT_WORLD_STATIC").as_deref(),
            env("PH_RT_KEEP_MAP").as_deref(),
        );
        s.insert_str(0, &sw);
    }
    if used & WET == 0 {
        return s;
    }
    format!("#define WET_AMOUNT {:.3}\n{s}", wet_amount())
}

/// The replacement for `hash` with `effects` on: its source and the effects it takes, or
/// `None` when it carries none of them (the game's program then runs).
#[must_use]
pub fn replacement(hash: u64, effects: Effects) -> Option<(&'static str, Effects)> {
    let r = REPLACEMENTS.iter().find(|r| r.hash == hash)?;
    let used = r.effects & needs_water(effects);
    // The placed lights only ride along: the fog pass takes them for ray-traced GI's composite
    // (scene_fog_head.hlsl `placed_direct`), never runs for them alone.
    (used & !PLACED != 0).then_some((r.source, used))
}

/// The depth of field's half-resolution passes (Perihelion's `rsx::fx_half`, before the scene
/// fog pass): the downsample with each pixel's blur, then the gather. They bind as the fog
/// pass's own program, so they share its head (the constant block) and scene_post.hlsl's DOF
/// helpers. `None` when the depth of field is off in `effects`.
#[must_use]
pub fn dof_half_programs(effects: Effects) -> Option<[String; 2]> {
    const HEAD: &str = concat!(
        include_str!("../shaders/scene_fog_head.hlsl"),
        include_str!("../shaders/scene_post.hlsl")
    );
    (effects & FOCUS != 0).then(|| {
        [
            include_str!("../shaders/dof_down.hlsl"),
            include_str!("../shaders/dof_gather.hlsl"),
        ]
        .map(|m| with_defines(&format!("{HEAD}{m}"), FOCUS))
    })
}

/// The program of the frame's motion image (Perihelion's `rsx::motion`), for the final pass when it
/// reads one.
#[must_use]
pub fn motion_program() -> String {
    with_defines(
        concat!(
            "#define FP_N 4\n",
            include_str!("../shaders/post_head.hlsl"),
            include_str!("../shaders/came_from.hlsl"),
            include_str!("../shaders/motion.hlsl")
        ),
        TEMPORAL,
    )
}

/// The compiled text for a replacement, built once per (hash, effects) and kept for the
/// program's life (a few programs times at most eight sets).
fn variant(hash: u64, source: &str, used: Effects) -> *const c_char {
    static CACHE: OnceLock<Mutex<HashMap<(u64, Effects), &'static CStr>>> = OnceLock::new();
    let mut c = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    c.entry((hash, used))
        .or_insert_with(|| {
            let s = CString::new(compiled(source, used)).unwrap_or_default();
            Box::leak(s.into_boxed_c_str())
        })
        .as_ptr()
}

/// The effects that change a rewritten game program: the material rewrites and the character
/// shading (which rewrites the same programs, with no material switch needed).
const fn rewrite_key(effects: Effects) -> Effects {
    effects & (MAT_REWRITES | CHARACTER_ALL | RTP)
}

/// A game program rewritten for the material effects ([`rewritten`]), built once per program
/// and set (null when it takes none).
fn rewrite_variant(hash: u64, hlsl: &str, effects: Effects, lights: bool) -> *const c_char {
    type Rewrites = HashMap<(u64, Effects, bool), Option<&'static CStr>>;
    static CACHE: OnceLock<Mutex<Rewrites>> = OnceLock::new();
    let key = rewrite_key(effects);
    let mut c = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    c.entry((hash, key, lights))
        .or_insert_with(|| {
            let s = CString::new(rewritten(hlsl, key, lights)?).ok()?;
            Some(&*Box::leak(s.into_boxed_c_str()))
        })
        .map_or(std::ptr::null(), |s| s.as_ptr())
}

/// A game program with the material effects in `effects` written in: the glow for a lit
/// material program ([`with_glow`]), the normal and roughness maps for a G-buffer program
/// ([`with_maps`]). `None` when it is neither, or the effects it would take are off.
#[must_use]
pub fn rewritten(hlsl: &str, effects: Effects, lights: bool) -> Option<String> {
    let bit = |b: Effects, l: u32| if effects & b != 0 { l } else { 0 };
    let lit = bit(MAT_EMISSIVE, LIT_GLOW | if lights { LIT_LIGHTS } else { 0 })
        | bit(MAT_METAL, LIT_METAL)
        | bit(MAT_DETAIL, LIT_DETAIL)
        | bit(PLACED, LIT_PLACED)
        | if effects & PLACED != 0 {
            bit(RTP, LIT_PLACED_RT)
        } else {
            0
        }
        | bit(CHAR_SSS, LIT_SSS)
        | bit(CHAR_WEAR, LIT_WEAR)
        | bit(CHAR_SHEEN, LIT_SHEEN)
        | bit(CHAR_EYES, LIT_EYES);
    if let Some(g) = with_lit(hlsl, lit) {
        return Some(g);
    }
    with_maps_char(
        hlsl,
        effects & MAT_NORMAL != 0,
        effects & MAT_ROUGH != 0,
        effects & CHAR_DETAIL != 0,
    )
}

/// The texture pack's material rewrite of a program no replacement covers (null when the
/// material switches are off or the program has nothing to rewrite).
fn material_variant(hash: u64, hlsl: *const c_char, effects: Effects) -> *const c_char {
    if rewrite_key(effects) == 0 || hlsl.is_null() {
        return std::ptr::null();
    }
    // SAFETY: the draw engine passes NUL-terminated text, valid for the call.
    let text = unsafe { CStr::from_ptr(hlsl) }.to_string_lossy();
    // The light buffer only where the backend binds it (the draw engine would otherwise drop
    // the program, glow and all).
    // SAFETY: a plain int the backend sets once at start-up.
    let lights = effects & EMIT != 0 && unsafe { rsx_draw_engine_fx_lights_ok } != 0;
    rewrite_variant(hash, &text, effects, lights)
}

unsafe extern "C" fn replace(hash: u64, hlsl: *const c_char) -> *const c_char {
    // Shell fur: this pipeline's vertex program carries shell heights (fur.rs, whose hook ran
    // just before for this pipeline and named this program), so it is cut, replaced or not.
    // Read first, so the pairing clears on every call.
    let fur = crate::fur::take_paired(hash);
    std::panic::catch_unwind(|| {
        if let Some(dir) = dump_dir()
            && !hlsl.is_null()
        {
            let p = dump_path(dir, hash);
            if !p.exists() {
                // SAFETY: the draw engine passes NUL-terminated text, valid for the call.
                let text = unsafe { CStr::from_ptr(hlsl) }.to_bytes();
                let _ = std::fs::write(&p, text);
            }
        }
        // The set the pipeline's key was made with (the switches can change between the key
        // and this call; the text must match the key it is cached under).
        // SAFETY: a plain read on the C side, on this (the RSX) thread during the call.
        let effects = effects_of(unsafe { rsx_draw_engine_ps_salt_building() });
        let out = replacement(hash, effects).map_or_else(
            || material_variant(hash, hlsl, effects),
            |(src, used)| variant(hash, src, used),
        );
        let Some(lit) = fur else {
            return out;
        };
        fur_cut(hash, if out.is_null() { hlsl } else { out }, lit).unwrap_or(out)
    })
    .unwrap_or(std::ptr::null())
}

/// `text` (the draw engine's translation or a replacement variant) cut into fur strands, kept
/// for the process, once per program and text, as replacements are.
fn fur_cut(hash: u64, text: *const c_char, lit: bool) -> Option<*const c_char> {
    /// Program, text and whether it is lit as fur.
    type Key = (u64, u64, bool);
    static CUT: OnceLock<Mutex<HashMap<Key, &'static CStr>>> = OnceLock::new();
    if text.is_null() {
        return None;
    }
    // SAFETY: NUL-terminated text, the draw engine's for the call or a leaked variant.
    let src = unsafe { CStr::from_ptr(text) }.to_str().ok()?;
    let key = (hash, perihelion_mesh::fur::text_hash(src), lit);
    let mut c = CUT
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(s) = c.get(&key) {
        return Some(s.as_ptr());
    }
    let s: &'static CStr = Box::leak(
        CString::new(crate::fur::ps(src, lit)?)
            .ok()?
            .into_boxed_c_str(),
    );
    c.insert(key, s);
    Some(s.as_ptr())
}

/// The effects that run given whether the backend can trace: without it the ray-traced
/// lighting drops out and the light shaders build without it (their raster shadows).
#[must_use]
const fn traceable(want: Effects, available: bool) -> Effects {
    if available { want } else { want & !RT }
}

/// Whether ray-traced lighting can run: on a backend that traces in hardware (Metal on a device
/// that ray traces, Vulkan with ray query), or on the native CPU tracer only when its switch
/// forces it (`APH_REMASTER_RT_SHADOWS=1`), which is too slow to be the Remastered default.
/// Without a tracer at all, never: the raster shadows stay, as in the raster Remastered look.
#[must_use]
pub const fn rt_traceable(available: bool, hardware: bool, forced: bool) -> bool {
    available && (hardware || forced)
}

/// Ray-traced ambient occlusion replaces the screen-space one: without ray tracing or that one
/// it drops out.
#[must_use]
const fn rt_ao(want: Effects) -> Effects {
    if want & RT == 0 || want & AO == 0 {
        want & !RTAO
    } else {
        want
    }
}

/// Traced water reflections ride on ray-traced lighting and the water replacements.
#[must_use]
const fn water_reflect(want: Effects) -> Effects {
    if want & RT == 0 || want & WAVES == 0 {
        want & !RTW
    } else {
        want
    }
}

/// Traced point-light shadows ride on ray-traced lighting: without it they drop out (and the
/// point lights keep their raster fallback).
#[must_use]
const fn rt_point(want: Effects) -> Effects {
    if want & RT == 0 { want & !RTP } else { want }
}

/// Ripples, refraction and foam ride on the water replacements: without water they drop out.
#[must_use]
const fn needs_water(want: Effects) -> Effects {
    // The wakes are a way of finding the ripples' contacts: nothing without ripples.
    let want = if want & RIPPLE == 0 {
        want & !WAKES
    } else {
        want
    };
    if want & WAVES == 0 {
        want & !(RIPPLE | REFRACT | SHORE | WAKES)
    } else {
        want
    }
}

/// The effects that run given that per-object motion blur adds to the camera's: without camera
/// motion blur it has nothing to add to and drops out.
#[must_use]
const fn object_blur(want: Effects) -> Effects {
    if want & MBLUR != 0 {
        want
    } else {
        want & !OMBLUR
    }
}

/// Registers the hook (once, from the frame end).
pub fn install() {
    // SAFETY: `replace` lives for the program; the hook is atomic on the C side.
    unsafe { rsx_draw_engine_set_ps_replace(Some(replace)) };
}

/// Once a frame (the main thread's frame end): follows the look and the effect switches.
/// Ray-traced shadows only count where the backend traces in hardware ([`rt_traceable`]);
/// elsewhere the other effects run as if it were off.
pub fn frame_end() {
    let mut want = 0;
    for (bit, f, _) in all_effects() {
        if on(f) {
            want |= bit;
        }
    }
    // The material effects only with a pack's maps to read: without them the rewritten programs
    // would only add their extra reads and arithmetic.
    if !crate::texpack::maps_drawn() {
        want &= !(MATERIAL_ALL | CHARACTER_ALL);
    }
    // The placed lights only on a level with a light file (no pack needed).
    if !crate::placed_lights::active() {
        want &= !PLACED;
    }
    // The merge is how the emissive lights reach the scene: nothing without them.
    if want & EMIT == 0 {
        want &= !EMERGE;
    }
    want = rt_point(object_blur(rt_ao(water_reflect(needs_water(traceable(
        want,
        rt_traceable(
            perihelion_runtime::rsx::rt::available(),
            perihelion_runtime::rsx::rt::hardware(),
            crate::remaster::switched_on(&RT_SHADOWS),
        ),
    ))))));
    // Before the salt, so the pipelines the new salt builds see it.
    perihelion_runtime::rsx::rt::set_enabled(want & RT != 0);
    // Scene pipelines get their velocity twins (Perihelion rsx::velocity) while per-object blur or
    // TAA reads them.
    perihelion_runtime::rsx::velocity::set_wanted(velocity_wanted(want, taa_velocity_on()));
    // Draws that moved only with the camera are left to the readers' depth reprojection, which
    // is exact for them: no twin, no atomics.
    perihelion_runtime::rsx::velocity::set_camera_constants(CAMERA_CONSTANTS);
    crate::fx_params::set_wanted(want & PARAMS != 0);
    crate::water_wakes::set_wanted(want & WAKES != 0);
    crate::fx_params::tick();
    // The depth of field's passes: given once, wanted while a cutscene's blur shows (the fog
    // pass reads their result only then, by the same eased amount).
    if want & FOCUS != 0 {
        static GIVEN: std::sync::Once = std::sync::Once::new();
        GIVEN.call_once(|| {
            if let Some([down, gather]) = dof_half_programs(want) {
                perihelion_runtime::rsx::fx_half::set_programs(&down, &gather);
            }
        });
    }
    perihelion_runtime::rsx::fx_half::set_frame(
        want & FOCUS != 0 && crate::fx_params::cutscene() > 0.01,
    );
    if EFFECTS_ON.swap(want, Ordering::Relaxed) != want {
        // SAFETY: a plain atomic store on the C side.
        unsafe { rsx_draw_engine_set_ps_salt(salt(want)) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fog pass reads the runtime's DDGI probes at its stride (80 bytes: light, then the
    /// depth harmonics it tests visibility with). It read 64, and no probe ever matched.
    #[test]
    fn the_fog_pass_reads_probes_at_the_runtime_stride() {
        use perihelion_runtime::rsx::rt::gip::{DDGI_BYTES, DDGI_PROBES};
        assert_eq!(DDGI_BYTES, 80 + DDGI_PROBES as u64 * 80);
        let src = include_str!("../shaders/scene_fog.hlsl");
        assert!(src.contains("uint a = b + 80u + j * 80u;"));
        assert!(src.contains("ph_rt_gi.Load4(a + 64u)") && src.contains("ddgi_vis(m1, m2, -pd"));
        // The composite rescales the baked ambient, capped, with the contact term.
        assert!(src.contains("#define RT_GI_DEPTH 1") && src.contains("rt_gi_contact(g, vp, nn"));
    }

    /// Two branches adding effects can each take the same bit, and a merge then gives two
    /// effects one bit, mixing their shaders and caches. Each named bit must be its `#define`'s
    /// place in the lists, every bit and `#define` used once, and the post effects after the rest.
    #[test]
    fn a_replacement_with_all_its_effects_off_is_skipped() {
        for r in REPLACEMENTS {
            assert_eq!(replacement(r.hash, !r.effects), None, "{:#x}", r.hash);
            assert!(replacement(r.hash, r.effects).is_some(), "{:#x}", r.hash);
        }
    }

    #[test]
    fn every_effect_has_its_own_bit() {
        let named = [
            (SOFT, "SOFT_SHADOWS"),
            (CONTACT, "CONTACT_SHADOWS"),
            (FALLOFF, "LIGHT_FALLOFF"),
            (BLOOM, "STABLE_BLOOM"),
            (AO, "AMBIENT_OCCLUSION"),
            (SOFT_PART, "SOFT_PARTICLES"),
            (GLOW, "BLAST_GLOW"),
            (HAZE, "HEAT_HAZE"),
            (REFLECT, "SSR"),
            (FLASH, "BLAST_LIGHT"),
            (WET, "WETNESS"),
            (PUDDLE, "PUDDLES"),
            (FIRE, "FIRE_LIGHT"),
            (WAVES, "WATER"),
            (SMOKE, "LIT_SMOKE"),
            (SHOCK, "SHOCKWAVE"),
            (RT, "RT_SHADOWS"),
            (TONE, "TONEMAP"),
            (HIT, "HIT_FX"),
            (VOLF, "VOL_FOG"),
            (RIPPLE, "WATER_RIPPLES"),
            (CFRAME, "CUTSCENE_FRAME"),
            (AIR, "DEEP_AIR"),
            (RTW, "RT_WATER_REFLECT"),
            (RTAO, "RT_AO"),
            (RTP, "RT_POINT"),
            (REFRACT, "WATER_REFRACT"),
            (SHORE, "WATER_FOAM"),
            (WAKES, "WATER_WAKES"),
        ];
        let all: Vec<_> = all_effects().collect();
        for (bit, define) in named {
            let at = all.iter().find(|e| e.2 == define).map(|e| e.0);
            assert_eq!(
                at,
                Some(bit),
                "{define}'s constant is not its place in the lists"
            );
        }
        let mut bits = std::collections::HashSet::new();
        let mut defines = std::collections::HashSet::new();
        for (bit, _, define) in &all {
            assert!(bits.insert(*bit), "bit {bit:#x} used twice");
            assert!(defines.insert(*define), "{define} listed twice");
        }
        assert_eq!(
            POST_BIT as usize,
            EFFECTS.len(),
            "post effects must follow the others"
        );
        assert!(
            POST_BIT as usize + POST_EFFECTS.len() <= 28,
            "bit 28 up is claimed (Effects)"
        );
        assert!(
            FX_BIT as usize + FX_EFFECTS.len() <= 29,
            "29 to 35 are claimed"
        );
        assert!(
            WATER_BIT as usize + WATER_EFFECTS.len() <= 36,
            "36 up is the world effects'"
        );
        assert!(
            WORLD_BIT as usize + WORLD_EFFECTS.len() <= CAMERA_BIT as usize,
            "39 up is claimed"
        );
        assert!(CAMERA_BIT as usize + CAMERA_EFFECTS.len() <= LIGHT_BIT as usize);
        assert!(LIGHT_BIT as usize + LIGHT_EFFECTS.len() <= FRAME_BIT as usize);
        assert!(FRAME_BIT as usize + FRAME_EFFECTS.len() <= 64);
        assert!(LIGHT_BIT as usize + LIGHT_EFFECTS.len() <= REFLECT_BIT as usize);
        assert!(REFLECT_BIT as usize + REFLECT_EFFECTS.len() <= 46);
        // 46 to 48 are other branches'; the placed lights hold 49 and the point-light
        // shadows 50.
        assert!(PLACE_BIT as usize + PLACE_EFFECTS.len() <= SHADOW_BIT as usize);
        assert_eq!(SHADOW_BIT, 50);
        assert!(SHADOW_BIT as usize + SHADOW_EFFECTS.len() <= 64);
        assert!(
            LIGHT_BIT as usize + LIGHT_EFFECTS.len() <= 41,
            "41 is blast heat's"
        );
        assert!(
            WATER_PARTS_BIT as usize + WATER_PARTS_EFFECTS.len() <= 44,
            "44 up is rt_water_reflect's and the effects agent's"
        );
        assert!(LIGHT_BIT as usize + LIGHT_EFFECTS.len() <= CHARACTER_BIT as usize);
        // 41 to 50 are other round 6 branches' (blast heat, water, ray tracing): the
        // characters start at 51 and none of their bits may land below it.
        assert_eq!(CHARACTER_BIT, 51, "41 to 50 are claimed");
        assert!(CHARACTER_BIT as usize + CHARACTER_EFFECTS.len() <= 64);
        for (i, _) in CHARACTER_EFFECTS.iter().enumerate() {
            let bit: Effects = 1 << (CHARACTER_BIT as usize + i);
            assert_eq!(
                all.iter().filter(|e| e.0 == bit).count(),
                1,
                "character bit {bit:#x} used once"
            );
        }
        assert_eq!(
            all.iter().find(|e| e.2 == "CHARACTER_SSS").map(|e| e.0),
            Some(CHAR_SSS)
        );
        assert_eq!(
            all.iter().find(|e| e.2 == "CHARACTER_WEAR").map(|e| e.0),
            Some(CHAR_WEAR)
        );
        assert_eq!(
            all.iter().find(|e| e.2 == "CHARACTER_SHEEN").map(|e| e.0),
            Some(CHAR_SHEEN)
        );
        assert_eq!(
            all.iter().find(|e| e.2 == "CHARACTER_EYES").map(|e| e.0),
            Some(CHAR_EYES)
        );
        assert_eq!(
            all.iter().find(|e| e.2 == "CHARACTER_DETAIL").map(|e| e.0),
            Some(CHAR_DETAIL)
        );
        assert!(LIGHT_BIT as usize + LIGHT_EFFECTS.len() <= HEAT_BIT as usize);
        assert!(HEAT_BIT as usize + HEAT_EFFECTS.len() <= 42);
        assert!(ACTION_BIT as usize + ACTION_EFFECTS.len() <= 64);
        assert_eq!(
            all.iter().find(|e| e.2 == "EMISSIVE_MERGE").map(|e| e.0),
            Some(EMERGE)
        );
        // The materials hold bits 29 to 34 of the registry.
        assert_eq!(MATERIAL_BIT, 29);
        assert!(MATERIAL_BIT as usize + MATERIAL_EFFECTS.len() <= WATER_BIT as usize);
    }

    #[test]
    fn without_tracing_the_light_shaders_fall_back_to_raster_shadows() {
        let all = SOFT | CONTACT | AO | RT;
        assert_eq!(traceable(all, true), all);
        assert_eq!(traceable(all, false), SOFT | CONTACT | AO);
        // Remastered's default traces only in hardware; the CPU tracer only when forced, and
        // nothing without a tracer, forced or not.
        assert!(rt_traceable(true, true, false));
        assert!(!rt_traceable(true, false, false));
        assert!(rt_traceable(true, false, true));
        assert!(!rt_traceable(false, false, true) && !rt_traceable(false, true, false));
        const { assert!(!RT_SHADOWS.remastered) };
        // The sun shader built without RT_SHADOWS files no rays (the backend gives it no set 1).
        let sun = REPLACEMENTS
            .iter()
            .find(|r| r.effects & RT != 0)
            .expect("an RT shader");
        assert!(
            !with_defines(sun.source, traceable(sun.effects, false))
                .contains("#define RT_SHADOWS 1")
        );
    }

    #[test]
    fn point_light_shadows_trace_only_with_their_switch() {
        // They ride on ray-traced lighting.
        assert_eq!(rt_point(RTP | CONTACT), CONTACT);
        assert_eq!(rt_point(RT | RTP), RT | RTP);
        let point = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x174e_cce8_fe49_d0dc)
            .expect("the point light");
        // Without the switch the program names no set 1 (no visibility bit, no rays) and keeps
        // its contact shadows; with it, it files rays.
        let raster = with_defines(point.source, RT | CONTACT);
        assert!(!raster.contains("ph_rt_req") && !raster.contains("ph_rt_vis"));
        assert!(raster.contains("#define CONTACT_SHADOWS 1"));
        let traced = with_defines(point.source, RT | RTP | CONTACT);
        assert!(traced.contains("ph_rt_req") && traced.contains("#if RT_SHADOWS && RT_POINT"));
        // The fog pass: the list lights' page only with the switch; set 1 with ray tracing.
        let fog = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x3af4_5089_0a80_22da)
            .expect("the fog pass");
        let gi_only = with_defines(fog.source, RT | FLASH | EMIT | EMERGE);
        assert!(gi_only.contains("ph_rt_req") && !gi_only.contains("ph_rt_vis"));
        assert!(gi_only.contains("#define RTL_LIGHT(slot, k, pl) 1.0"));
        let lists = with_defines(fog.source, RT | RTP | FLASH | EMIT | EMERGE);
        assert!(lists.contains("RWByteAddressBuffer ph_rt_vis") && lists.contains("uint list; };"));
        assert!(lists.contains("rtl_file(rtl,"));
        // Without ray tracing the fog pass names no set 1 at all.
        let plain = with_defines(fog.source, FLASH | EMIT | EMERGE);
        assert!(!plain.contains("ph_rt_req") && !plain.contains("ph_rt_vis"));
    }

    #[test]
    fn a_salt_gives_back_its_effect_set() {
        for e in [
            0,
            1,
            0x2a5,
            1 << 15,
            u64::from(u32::MAX),
            1 << 40,
            Effects::MAX,
        ] {
            assert_eq!(effects_of(salt(e)), e);
        }
    }

    #[test]
    fn the_dump_is_named_by_the_program_hash() {
        let p = dump_path(std::path::Path::new("/d"), 0x5a3c_7cc7_56b6_7295);
        assert_eq!(p, PathBuf::from("/d/5a3c7cc756b67295.hlsl"));
    }

    /// A lit material program in the decompiler's shape: light on units 5 and 6, albedo on 0.
    fn lit(uv: &str, out: &str) -> String {
        format!(
            "float4 _rsx_srgb_dec_hi(float4 c) {{ return c; }}\nfloat4 main(PSInput input) : SV_TARGET {{\n    float4 h0 = (float4)0;\n    {{ float4 _v = rsx_tex[5].Sample(rsx_samp[5], input.position.xy); h0.x = _v.x; }}\n    {{ float4 _v = rsx_tex[0].Sample(rsx_samp[0], {uv}); h0.yzw = _v.yzw; }}\n    {{ float4 _v = rsx_tex[6].Sample(rsx_samp[6], input.position.xy); h0.y = _v.y; }}\n    float4 _o = {out};\n    return (_o == _o) ? _o : (float4)0;\n}}\n"
        )
    }

    #[test]
    fn placed_lights_go_into_lit_programs_with_the_parameters_after_fp_texp() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let cb = "cbuffer PSConstants : register(b1) {\n    float4 fp_constants[10];\n    float4 fp_alpha;\n    float4 fp_texp[16];\n};\n";
        let src = format!("{cb}{}", lit(uv, "rsx_srgb_enc(h0)"));
        let p = with_lit(&src, LIT_PLACED).unwrap();
        assert!(p.contains(&format!(
            "float4 fp_texp[16];\n    float4 rsx_fx_params[{}];\n}};",
            crate::fx_params::PLACED_END
        )));
        assert!(p.contains("float3 placed_light(float3 alb, float4 pos)"));
        assert!(p.contains("_placed = placed_light(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], _mat_uv), 0u).rgb, input.position);"));
        // It can take light back, so the result is floored.
        assert!(p.contains("rsx_srgb_enc(max(h0 + float4(_placed, 0.0), 0.0))"));
        // The slots the shader reads are the engine's.
        assert_eq!(crate::fx_params::INV_CLIP, 13);
        assert_eq!(crate::fx_params::PLACED, 17);
        assert_eq!(crate::fx_params::PLACED_COUNT, 33);
        assert_eq!(crate::fx_params::PLACED_SHAPE, 34);
        assert!(p.contains("float4 s = rsx_fx_params[34u + i];"));
        // A program without the constant block's fp_texp takes none.
        assert!(with_lit(&lit(uv, "h0"), LIT_PLACED).is_none());
        // Without traced point-light shadows it names no set 1 (Perihelion's class: plain).
        assert!(!p.contains("ph_rt_vis") && !p.contains("ph_rt_req"));
        // With them it reads the light-list page as an exchange draw (ph_rt_vis, no ph_rt_req).
        let rt = rewritten(&src, PLACED | RTP, false).unwrap();
        assert!(
            rt.contains("#define PLACED_RT 1\n") && rt.contains("RWByteAddressBuffer ph_rt_vis")
        );
        assert!(rt.contains("* PLACED_VIS(i);") && !rt.contains("ph_rt_req"));
        assert_eq!(rewritten(&src, PLACED, false), Some(p));
        // The traced shadows alone rewrite nothing.
        assert!(rewritten(&src, RTP, false).is_none());
    }

    #[test]
    fn lit_programs_get_the_glow_map_at_unit_0s_coordinates() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let g = with_glow(&lit(uv, "rsx_srgb_enc(h0)"), false).unwrap();
        assert!(g.contains("Texture2D rsx_mat_emissive : register(t22);\nfloat4 main("));
        // The coordinates are kept where unit 0 is sampled, and the glow read with them.
        let keep = g
            .find(&format!("    _mat_uv = {uv}; _mat_k = 1.0;\n"))
            .unwrap();
        assert!(keep < g.find("rsx_tex[0].Sample(rsx_samp[0], ").unwrap());
        assert!(g.contains("rsx_mat_emissive.Sample(rsx_samp[0], _mat_uv)"));
        assert!(g.contains("float4 _o = rsx_srgb_enc(h0 + float4(_glow, 0.0));"));
        assert!(g.ends_with("    return (_o == _o) ? _o : (float4)0;\n}\n"));
        let plain = with_glow(&lit(uv, "h0"), false).unwrap();
        assert!(plain.contains("float4 _o = h0 + float4(_mat_gam(_glow), 0.0);"));
        assert!(
            plain.contains("float3 _mat_gam(float3 v)"),
            "pow never sees 0"
        );
        // Coordinates from its own registers: kept as they were at the sample.
        let own = with_glow(&lit("((r3).xyzw).xy * fp_texp[0].xy", "h0"), false).unwrap();
        assert!(own.contains("    _mat_uv = ((r3).xyzw).xy * fp_texp[0].xy; _mat_k = 1.0;\n"));
        assert!(
            with_glow(&lit("_v.xy", "h0"), false).is_none(),
            "the statement's own temporary"
        );
        // Several targets: the glow goes on the first (the colour).
        let mrt = lit(uv, "rsx_srgb_enc(h0)")
            .replace("float4 main(PSInput input) : SV_TARGET {", "PSOutput main(PSInput input) {")
            .replace("    float4 _o = rsx_srgb_enc(h0);\n    return (_o == _o) ? _o : (float4)0;\n", "    PSOutput _out;\n    float4 _o0 = rsx_srgb_enc(h0);\n    _out.t0 = _o0;\n    float4 _o1 = rsx_srgb_enc(h4);\n    _out.t1 = _o1;\n    return _out;\n");
        let m = with_glow(&mrt, false).unwrap();
        assert!(m.contains("float4 _o0 = rsx_srgb_enc(h0 + float4(_glow, 0.0));"));
        assert!(m.contains("float4 _o1 = rsx_srgb_enc(h4);"));
        assert!(
            with_glow(&lit(uv, "h0").replace("rsx_tex[6]", "rsx_tex[7]"), false).is_none(),
            "not a lit material"
        );
        assert!(
            !g.contains("rsx_fx_lights"),
            "no light buffer without lights"
        );
    }

    /// A G-buffer program in the decompiler's shape: unit 0's alpha, the vertex normal halved
    /// and biased, an alpha test, gloss in w.
    fn gbuffer(uv: &str) -> String {
        format!(
            "float4 main(PSInput input) : SV_TARGET {{\n    float4 h0 = (float4)0, h1 = (float4)0;\n    {{ float4 _v = (float4)(rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], {uv}), 0u)); h1.w = _v.w; }}\n    {{ float4 _v = (float4)(float4(normalize(((input.tc0).xyzw).xyz), 1.0)) / 2.0; h0.xyz = _v.xyz; }}\n    {{ float4 _v = (float4)(((h0).xyzw) + ((fp_constants[0]).xyzw)); h0.xyzw = _v.xyzw; }}\n    if (h1.w < fp_constants[1].x) discard;\n    float4 _o = rsx_srgb_enc(h0);\n    return (_o == _o) ? _o : (float4)0;\n}}\n"
        )
    }

    #[test]
    fn gbuffer_programs_get_the_normal_and_roughness_maps() {
        let uv = "((input.tc1).xyzw).xy * fp_texp[0].xy";
        let m = with_maps(&gbuffer(uv), true, true).unwrap();
        assert!(m.contains("Texture2D rsx_mat_normal : register(t20);"));
        let read = m.find(&format!("    _mat = mat_read({uv});\n")).unwrap();
        assert!(read < m.find("rsx_tex[0].Sample(rsx_samp[0], ").unwrap());
        assert!(
            read < m.find(") discard;").unwrap(),
            "read before the alpha test"
        );
        assert!(
            m.contains("float4(mat_normal(normalize(((input.tc0).xyzw).xyz), _mat), 1.0)) / 2.0")
        );
        assert!(m.contains("float4 _o = rsx_srgb_enc(float4(h0.xyz, mat_gloss(h0.w, _mat)));"));
        let n = with_maps(&gbuffer(uv), true, false).unwrap();
        assert!(
            n.contains("float4 _o = rsx_srgb_enc(h0);"),
            "gloss untouched"
        );
        let r = with_maps(&gbuffer(uv), false, true).unwrap();
        assert!(
            r.contains("float4(normalize(((input.tc0).xyzw).xyz), 1.0)"),
            "normal untouched"
        );
        // No unit 0 sample: the first sample's coordinates at unit 0's scale.
        let one = gbuffer(uv).replace(
            &format!("rsx_tex[0].Sample(rsx_samp[0], {uv}), 0u)"),
            "rsx_tex[1].Sample(rsx_samp[1], ((input.tc0).xyzw).xy * fp_texp[1].xy), 1u)",
        );
        let o = with_maps(&one, true, true).unwrap();
        assert!(o.contains("    _mat = mat_read(((input.tc0).xyzw).xy * fp_texp[0].xy);\n"));
        // A normal from the game's own normal map (a register) is bent too.
        let own = gbuffer(uv).replace(
            "normalize(((input.tc0).xyzw).xyz)",
            "normalize(((h2).xyzw).xyz)",
        );
        assert!(
            with_maps(&own, true, false)
                .unwrap()
                .contains("mat_normal(normalize(((h2).xyzw).xyz), _mat)")
        );
        assert!(with_maps(&gbuffer(uv), false, false).is_none());
        assert!(
            with_maps(&lit(uv, "rsx_srgb_enc(h0)"), true, true).is_none(),
            "a lit program takes the glow instead"
        );
        assert_eq!(
            rewritten(&gbuffer(uv), MAT_NORMAL | MAT_ROUGH | MAT_EMISSIVE, false),
            with_maps(&gbuffer(uv), true, true)
        );
    }

    #[test]
    fn lit_flags_are_distinct_bits_and_the_characters_skip_16() {
        let flags = [
            LIT_GLOW, LIT_LIGHTS, LIT_METAL, LIT_DETAIL, LIT_SSS, LIT_EYES, LIT_SHEEN, LIT_WEAR,
        ];
        let mut seen = 0u32;
        for f in flags {
            assert_eq!(f.count_ones(), 1, "{f} is one bit");
            assert_eq!(seen & f, 0, "{f} used twice");
            seen |= f;
        }
        // 16 is fx/placed-lights' LIT_PLACED.
        assert_eq!(seen & 16, 0);
    }

    #[test]
    fn a_character_switch_alone_rewrites_and_keys_the_program() {
        // With no material switch on, the character shading still rewrites the lit program,
        // and each switch is its own cache entry.
        assert_eq!(rewrite_key(CHAR_SSS), CHAR_SSS);
        assert_eq!(rewrite_key(CHAR_SSS | WET), CHAR_SSS);
        assert_ne!(rewrite_key(CHAR_SSS | MAT_METAL), rewrite_key(MAT_METAL));
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        assert!(rewritten(&lit(uv, "rsx_srgb_enc(h0)"), CHAR_SSS, false).is_some());
    }

    #[test]
    fn character_detail_bends_the_mapped_normal_by_the_part() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let m = with_maps_char(&gbuffer(uv), true, true, true).unwrap();
        assert!(m.contains(
            "float4(mat_normal_char(normalize(((input.tc0).xyzw).xyz), _mat), 1.0)) / 2.0"
        ));
        assert!(m.contains("float2 mat_char_slope(Mat mat)"));
        assert!(m.contains("_mat.uv = (float2)0;"));
        // Off, or without the normal map, the normal is bent as before.
        assert_eq!(
            with_maps_char(&gbuffer(uv), true, true, false),
            with_maps(&gbuffer(uv), true, true)
        );
        assert!(
            !with_maps_char(&gbuffer(uv), false, true, true)
                .unwrap()
                .contains("mat_normal_char(normalize")
        );
    }

    #[test]
    fn eyes_shading_comes_only_from_its_part_and_adds_to_the_output() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let k = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_EYES).unwrap();
        assert!(k.contains(
            "float _eye = _mr.a < 0.5 ? 0.0 : _mat_k * saturate((_mr.b - 0.833) * 6.0);"
        ));
        assert!(k.contains("float4 _o = rsx_srgb_enc(max(h0 + float4(_eye_d, 0.0), 0.0));"));
        assert!(!k.contains("_sss_d") && !k.contains("_metal_d"));
        let all = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_SSS | LIT_EYES | LIT_METAL).unwrap();
        assert!(all.contains("float4(_sss_d + _eye_d + _metal_d, 0.0)"));
        assert!(
            !with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_METAL)
                .unwrap()
                .contains("_eye_d")
        );
    }

    #[test]
    fn sheen_shading_comes_only_from_its_part_and_adds_to_the_output() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let k = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_SHEEN).unwrap();
        assert!(k.contains("float _lea = saturate((0.6 - _mr.r) * 10.0);"));
        assert!(k.contains("float4 _o = rsx_srgb_enc(max(h0 + float4(_sheen_d, 0.0), 0.0));"));
        assert!(!k.contains("_sss_d") && !k.contains("_metal_d"));
        let all = with_lit(
            &lit(uv, "rsx_srgb_enc(h0)"),
            LIT_SSS | LIT_SHEEN | LIT_METAL,
        )
        .unwrap();
        assert!(all.contains("float4(_sss_d + _sheen_d + _metal_d, 0.0)"));
        assert!(
            !with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_METAL)
                .unwrap()
                .contains("_sheen_d")
        );
    }

    #[test]
    fn wear_shading_comes_only_from_its_part_and_adds_to_the_output() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let k = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_WEAR).unwrap();
        assert!(k.contains("float _arm = (_mr.a < 0.5 || _mr.b > 0.17) ? 0.0 : _mat_k * saturate((0.875 - _mr.a) * 8.0);"));
        assert!(k.contains("float4 _o = rsx_srgb_enc(max(h0 + float4(_wear_d, 0.0), 0.0));"));
        assert!(!k.contains("_sss_d") && !k.contains("_metal_d"));
        let all = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_SSS | LIT_WEAR | LIT_METAL).unwrap();
        assert!(all.contains("float4(_sss_d + _wear_d + _metal_d, 0.0)"));
        assert!(
            !with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_METAL)
                .unwrap()
                .contains("_wear_d")
        );
    }

    #[test]
    fn sheen_is_gated_on_its_mask_and_finite_guarded() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let k = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_SHEEN).unwrap();
        let zero = k.find("    float3 _sheen_d = (float3)0;\n").unwrap();
        let gate = k.find("    [branch] if (_sh > 0.01) {\n").unwrap();
        let lea = k
            .find("        float _lea = saturate((0.6 - _mr.r) * 10.0);\n")
            .unwrap();
        let calc = k.find("        _sheen_d = _sh * lerp(").unwrap();
        let guard = k
            .find(concat!(
                "        _sheen_d = (asuint(dot(_sheen_d, (float3)1)) & 0x7fffffffu)",
                " < 0x7f800000u ? _sheen_d : (float3)0;\n",
            ))
            .unwrap();
        assert!(zero < gate && gate < lea && lea < calc && calc < guard);
        assert!(k[guard..].contains("\n    }\n"));
    }

    #[test]
    fn skin_blurs_the_diffuse_light_it_sampled_only_where_the_pack_marks_skin() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let k = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_SSS).unwrap();
        // The diffuse light's coordinates kept beside its sample, before its statement, for
        // the blur at the end.
        let at = k.find("    _light_uv5 = input.position.xy;\n").unwrap();
        assert!(at < k.find("float4 _v = _s5;").unwrap());
        assert!(k.contains("    float2 _light_uv5 = (float2)0;\n"));
        // Skin from the roughness map's blue, thin skin from its alpha; no map, no skin.
        assert!(k.contains(
            "float _skin = _mr.a < 0.5 ? 0.0 : _mat_k * saturate(1.0 - abs(_mr.b - 0.667) * 6.0);"
        ));
        assert!(k.contains("[branch] if (_skin > 0.01) {"));
        assert!(k.contains("rsx_tex[5].SampleLevel(rsx_samp[5], _light_uv5 + 6.0 * _so, 0.0)"));
        assert!(k.contains("float4 _o = rsx_srgb_enc(max(h0 + float4(_sss_d, 0.0), 0.0));"));
        assert!(!k.contains("_metal_d") && !k.contains("rsx_mat_emissive"));
        // The derivatives are taken outside the branch (the whole quad reaches them).
        assert!(k.find("ddx(_light_uv5)").unwrap() < k.find("[branch] if (_skin").unwrap());
        // Off, the program is the plain material rewrite.
        assert!(
            !with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_METAL)
                .unwrap()
                .contains("_skin")
        );
    }

    #[test]
    fn metal_cuts_diffuse_and_tints_specular_from_the_lights_as_sampled() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let m = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_METAL).unwrap();
        assert!(m.contains("Texture2D rsx_mat_rough : register(t21);"));
        assert!(!m.contains("rsx_mat_emissive"), "no glow asked for");
        // Each light buffer's sample kept where the program takes it, before its statement.
        for u in [5, 6] {
            let keep = m
                .find(&format!(
                    "    _s{u} = rsx_tex[{u}].Sample(rsx_samp[{u}], input.position.xy);\n"
                ))
                .unwrap();
            assert!(keep < m.find(&format!("float4 _v = _s{u};")).unwrap());
        }
        assert!(m.contains("float3 _metal_d = _metal > 0.0 ? _metal * ((_alb - 1.0) * _ls - _alb * _ld) : (float3)0;"));
        assert!(
            m.contains("_metal = _mr.a < 0.5 ? 0.0 : _mat_k * _mr.g;"),
            "no map: no metal"
        );
        assert!(m.contains("float4 _o = rsx_srgb_enc(max(h0 + float4(_metal_d, 0.0), 0.0));"));
        let both = with_lit(
            &lit(uv, "rsx_srgb_enc(h0)"),
            LIT_GLOW | LIT_LIGHTS | LIT_METAL,
        )
        .unwrap();
        assert!(both.contains("rsx_srgb_enc(max(h0 + float4(_glow + _metal_d, 0.0), 0.0))"));
        assert_eq!(both.matches("_mat_k = 1.0;").count(), 1, "unit 0 kept once");
        assert!(with_lit(&lit(uv, "rsx_srgb_enc(h0)"), 0).is_none());
        // The switch reaches the rewrite: metal on alone gives the metal program.
        assert_eq!(
            rewritten(&lit(uv, "rsx_srgb_enc(h0)"), MAT_METAL, false),
            Some(m)
        );
        assert!(rewritten(&lit(uv, "rsx_srgb_enc(h0)"), MAT_NORMAL, false).is_none());
    }

    #[test]
    fn detail_darkens_slopes_and_scales_specular_in_lit_programs() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let d = with_lit(&lit(uv, "rsx_srgb_enc(h0)"), LIT_DETAIL).unwrap();
        assert!(d.contains("Texture2D rsx_mat_normal : register(t20);"));
        assert!(d.contains("Texture2D rsx_mat_rough : register(t21);"));
        assert!(!d.contains("_metal"), "no metal asked for");
        // No map (the stand-in's alpha 0) or unit 0 not sampled (_mat_k 0): no change.
        assert!(d.contains("float _dz = _dn.a < 0.5 ? 1.0 : "));
        assert!(
            d.contains("_detail_d = (_dn.a < 0.5 && _mr.a < 0.5) ? (float3)0 : "),
            "no maps: exactly no change"
        );
        assert!(d.contains("float _cav = lerp(1.0, _dz * _dz * _dz * _dz, 0.6 * _mat_k);"));
        assert!(d.contains("float _gk = _mr.a < 0.5 ? 1.0 : lerp(1.0, clamp("));
        assert!(d.contains("0.5, 1.5), _mat_k);"));
        assert!(d.contains("float4 _o = rsx_srgb_enc(max(h0 + float4(_detail_d, 0.0), 0.0));"));
        // The lights as the program sampled them, once each with metal on too.
        let all = with_lit(&lit(uv, "h0"), LIT_METAL | LIT_DETAIL).unwrap();
        assert_eq!(all.matches("        _ld = rsx_texmode(").count(), 1);
        assert!(
            all.contains("[branch] if (_mr.a >= 0.5) {"),
            "no maps: no more reads"
        );
        assert_eq!(all.matches("Texture2D rsx_mat_rough").count(), 1);
        assert!(all.contains("_metal_d + _detail_d"));
        // The switch reaches the rewrite, and the G-buffer programs ignore it.
        assert_eq!(
            rewritten(&lit(uv, "rsx_srgb_enc(h0)"), MAT_DETAIL, false),
            Some(d)
        );
        assert!(rewritten(&gbuffer(uv), MAT_DETAIL, false).is_none());
    }

    #[test]
    fn the_shading_takes_the_programs_own_albedo_and_light_samples() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let all = with_lit(&lit(uv, "h0"), LIT_METAL | LIT_DETAIL).unwrap();
        // Each unit is sampled once, into its keeper, which the statement then reads.
        for (u, c) in [(0, uv), (5, "input.position.xy"), (6, "input.position.xy")] {
            let call = format!("rsx_tex[{u}].Sample(rsx_samp[{u}], {c})");
            assert_eq!(all.matches(&call).count(), 1, "unit {u}");
            assert!(all.contains(&format!("    _s{u} = {call};\n    {{ float4 _v = _s{u};")));
            assert!(all.contains(&format!("float4 _s{u} = (float4)0;")));
        }
        assert!(!all.contains(".SampleGrad(rsx_samp[5]") && !all.contains("_light_uv"));
        assert!(all.contains("        _alb = rsx_texmode(_s0, 0u).rgb;\n"));
        assert!(all.contains("        _ld = rsx_texmode(_s5, 5u).rgb;\n"));
        assert!(all.contains("        _ls = rsx_texmode(_s6, 6u).rgb;\n"));
        // The maps' own reads stay in the one mapped branch.
        assert_eq!(all.matches("[branch] if (_mr.a >= 0.5) {").count(), 1);
        assert_eq!(all.matches("rsx_mat_normal.SampleGrad(").count(), 1);
        // A light sample that doesn't run on every path (inside a block) is read again.
        let nested = lit(uv, "h0").replace(
            "    { float4 _v = rsx_tex[6]",
            "    if (h0.x > 0.5) {\n        { float4 _v = rsx_tex[6]",
        );
        let nested = nested.replace("h0.y = _v.y; }\n", "h0.y = _v.y; }\n    }\n");
        let n = with_lit(&nested, LIT_METAL).unwrap();
        assert!(n.contains("_s5 = rsx_tex[5]") && !n.contains("_s6"));
        assert!(n.contains("        _light_uv6 = input.position.xy;\n"));
        assert!(n.contains("rsx_tex[6].SampleGrad(rsx_samp[6], _light_uv6, _lgx6, _lgy6)"));
        assert!(!n.contains("_light_uv5"));
        // Glow alone keeps no samples.
        let g = with_lit(&lit(uv, "h0"), LIT_GLOW).unwrap();
        assert!(!g.contains("_s0") && !g.contains("_s5"));
    }

    #[test]
    fn with_lights_the_glow_adds_to_the_emissive_tiles_before_the_output() {
        let uv = "((input.tc0).xyzw).xy * fp_texp[0].xy";
        let g = with_glow(&lit(uv, "rsx_srgb_enc(h0)"), true).unwrap();
        assert!(g.contains("RWByteAddressBuffer rsx_fx_lights;"));
        let add = g
            .find("    emissive_add(input.position.xy, _glow);\n")
            .unwrap();
        assert!(g.find("float3 _glow = ").unwrap() < add);
        assert!(add < g.find("    float4 _o = ").unwrap());
        // The buffer write keeps an early depth test (Apple GPUs' hidden-surface removal).
        assert!(g.contains("[earlydepthstencil]\nfloat4 main(PSInput input)"));
        // A program that discards (or writes depth) keeps its glow but lights nothing.
        let cut = lit(uv, "rsx_srgb_enc(h0)").replace(
            "    float4 _o = ",
            "    if (h0.w < 0.5) discard;\n    float4 _o = ",
        );
        let c = with_glow(&cut, true).unwrap();
        assert!(c.contains("float3 _glow = "));
        assert!(!c.contains("emissive_add(") && !c.contains("earlydepthstencil"));
        // Every write lands in Perihelion's emissive range (2832 to 3343): 16 tiles of 32 bytes.
        assert!(EMISSIVE_LIGHT.contains("2832u + (tq.x + tq.y * 4u) * 32u"));
        assert!(
            EMISSIVE_LIGHT.contains("InterlockedOr(2860u,"),
            "tile 0's last word"
        );
        // The fog pass reads the same layout.
        let fog = with_defines(
            REPLACEMENTS
                .iter()
                .find(|r| r.effects & EMIT != 0)
                .unwrap()
                .source,
            EMIT,
        );
        assert!(fog.contains("float3 emissive_light(") && fog.contains("2860u"));
        assert!(
            !with_defines(
                REPLACEMENTS
                    .iter()
                    .find(|r| r.effects & EMIT != 0)
                    .unwrap()
                    .source,
                0
            )
            .contains("float3 emissive_light("),
            "off: no reader"
        );
    }

    #[test]
    fn the_game_program_runs_unless_an_effect_it_carries_is_on() {
        let sun = REPLACEMENTS[0].hash;
        assert!(replacement(sun, 0).is_none());
        assert!(replacement(sun, FALLOFF).is_none());
        assert_eq!(replacement(sun, SOFT | FALLOFF).map(|r| r.1), Some(SOFT));
        assert!(replacement(0, SOFT | CONTACT | FALLOFF).is_none());
        for r in REPLACEMENTS.iter().filter(|r| r.effects & RT != 0) {
            assert_eq!(replacement(r.hash, RT).map(|r| r.1), Some(RT));
        }
    }

    #[test]
    fn each_effect_set_has_its_own_salt_and_none_keeps_the_game_keys() {
        assert_eq!(salt(0), 0);
        let s: std::collections::HashSet<u64> = (0..1 << POST_BIT).map(salt).collect();
        assert_eq!(s.len(), 1 << POST_BIT);
        assert!((1..1 << POST_BIT).all(|e| salt(e) != 0));
        // The post effects' bits (POST_BIT up), alone and over every lighting set.
        let post: Effects = all_effects()
            .map(|e| e.0)
            .filter(|b| *b >= 1 << POST_BIT)
            .sum();
        let mut sets: Vec<Effects> = (0..1 << POST_BIT).collect();
        for (bit, _, _) in all_effects().filter(|e| e.0 >= 1 << POST_BIT) {
            sets.extend((0..1 << POST_BIT).map(|e| e | bit));
        }
        sets.push(post);
        sets.push(post | ((1 << POST_BIT) - 1));
        let s: std::collections::HashSet<u64> = sets.iter().map(|e| salt(*e)).collect();
        assert_eq!(
            s.len(),
            sets.iter().collect::<std::collections::HashSet<_>>().len()
        );
        assert!(sets.iter().all(|e| *e == 0 || salt(*e) != 0));
    }

    /// A replacement is installed only while one of its own keys is on: with all of them off
    /// the game's own program runs (so an off switch is the original, and a bisect can trust it).
    #[test]
    fn with_its_keys_off_a_replacement_leaves_the_games_program() {
        for r in REPLACEMENTS {
            assert!(replacement(r.hash, !r.effects).is_none(), "{:016x}", r.hash);
            assert!(replacement(r.hash, r.effects).is_some(), "{:016x}", r.hash);
        }
    }

    /// The muzzle record's bytes are the shader's, and no other kept range takes them.
    #[test]
    fn the_muzzle_record_has_its_own_kept_bytes() {
        let src = include_str!("../shaders/blast_fx.hlsl");
        assert!(src.contains(&format!("#define MUZ_AT {}u", FX_KEEP_MUZZLE.start)));
        assert!(src.contains(&format!("#define MUZ_END {}u", FX_KEEP_MUZZLE.end)));
        for other in [4096..5216u32, 6144..7184] {
            assert!(FX_KEEP_MUZZLE.end <= other.start || other.end <= FX_KEEP_MUZZLE.start);
        }
        const { assert!(FX_KEEP_MUZZLE.end <= 8192) };
    }

    /// The muzzle record is double-buffered by frame parity so `bfx_record` (pixel 0,0) writes
    /// this frame's set while every pixel reads the previous frame's set with no same-draw race.
    #[test]
    fn the_muzzle_record_is_double_buffered_by_frame_parity() {
        let src = include_str!("../shaders/blast_fx.hlsl");
        assert_eq!(FX_KEEP_MUZZLE.end - FX_KEEP_MUZZLE.start, 96);
        assert!(src.contains("#define MUZ_STRIDE 48u"));
        assert!(src.contains("uint muz_set(uint cur)"));
        assert!(src.contains("muz_set(0u)"));
        assert!(src.contains("muz_set(1u)"));
        for bad in [
            "Load4(MUZ_AT",
            "Load3(MUZ_AT",
            "Store4(MUZ_AT",
            "Store3(MUZ_AT",
        ] {
            assert!(!src.contains(bad), "single-buffered muzzle access: {bad}");
        }
        let rec = src.find("void bfx_record(").unwrap();
        let copy = rec + src[rec..].find("uint mps = muz_set(0u);").unwrap();
        let guard = rec + src[rec..].find("if (!bfx_world()").unwrap();
        assert!(copy < guard, "carry-over must run before early returns");
    }

    #[test]
    fn only_the_effects_that_read_the_parameters_name_them() {
        for r in REPLACEMENTS {
            let off = with_defines(r.source, r.effects & !PARAMS);
            assert!(!off.contains("rsx_fx_params"), "{:016x}", r.hash);
            if r.effects & PARAMS != 0 {
                let on = with_defines(r.source, r.effects & PARAMS);
                assert!(on.contains("rsx_fx_params"), "{:016x}", r.hash);
            }
        }
    }

    #[test]
    fn post_effects_have_their_own_bits_and_defines() {
        let bits: Vec<Effects> = all_effects().map(|e| e.0).collect();
        assert_eq!(
            bits.len(),
            EFFECTS.len()
                + POST_EFFECTS.len()
                + FX_EFFECTS.len()
                + WORLD_EFFECTS.len()
                + WATER_EFFECTS.len()
                + WATER_PARTS_EFFECTS.len()
                + WAKE_EFFECTS.len()
                + CAMERA_EFFECTS.len()
                + LIGHT_EFFECTS.len()
                + FRAME_EFFECTS.len()
                + PLACE_EFFECTS.len()
                + CHARACTER_EFFECTS.len()
                + HEAT_EFFECTS.len()
                + ACTION_EFFECTS.len()
                + MATERIAL_EFFECTS.len()
                + REFLECT_EFFECTS.len()
                + SHADOW_EFFECTS.len()
        );
        assert!(bits.iter().all(|b| b.is_power_of_two()));
        assert_eq!(
            bits.iter().fold(0, |a, b| a | b).count_ones() as usize,
            bits.len()
        );
        assert_eq!(TONE, 1 << EFFECTS.len());
        assert_eq!(
            with_defines("x", TONE | SOFT),
            "#define SOFT_SHADOWS 1\n#define TONEMAP 1\nx"
        );
        assert_eq!(
            with_defines("// @if TONEMAP\na\n// @endif\nb", SOFT),
            "#define SOFT_SHADOWS 1\nb"
        );
        let fin = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0xb096_1d4a_cc0a_003a)
            .unwrap();
        assert!(replacement(fin.hash, (1 << POST_BIT) - 1).is_none());
        assert_eq!(
            replacement(fin.hash, TONE | ((1 << POST_BIT) - 1)).map(|r| r.1),
            Some(TONE)
        );
    }

    #[test]
    fn defines_precede_the_source() {
        assert_eq!(
            with_defines("x", SOFT | FALLOFF),
            "#define SOFT_SHADOWS 1\n#define LIGHT_FALLOFF 1\nx"
        );
        assert_eq!(with_defines("x", 0), "x");
    }

    #[test]
    fn the_emissive_lights_merge_once_a_frame_behind_their_switch() {
        let fog = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x3af4_5089_0a80_22da)
            .unwrap();
        assert!(fog.effects & EMERGE != 0);
        let merged = with_defines(fog.source, EMIT | EMERGE);
        assert!(merged.contains("#define EMISSIVE_MERGE 1\n"));
        for f in [
            "void emissive_merge(",
            "float3 emissive_light_set(",
            "bool emit_merge_ok()",
        ] {
            assert!(merged.contains(f), "{f}");
        }
        // The per-pixel path stays: the switch off, and the fallback where the buffer is 4 KiB.
        assert!(merged.contains("float3 emissive_light(float3 col"));
        let per_pixel = with_defines(fog.source, EMIT);
        assert!(
            !per_pixel.contains("#define EMISSIVE_MERGE"),
            "switch off: its code is there but not compiled"
        );
        // Alone (frame_end drops it without the emissive lights) none of it is left: it sits in
        // the emissive lights' block, under `#if EMISSIVE_MERGE`.
        let alone = with_defines(fog.source, EMERGE);
        assert!(!alone.contains("void emissive_merge(") && !alone.contains("rsx_fx_lights"));
        // A Windows checkout may end the file's lines with \r\n.
        let per_pixel = per_pixel.replace("\r\n", "\n");
        assert!(
            per_pixel.contains("#if EMISSIVE_MERGE\n// The emissive lights merged once a frame")
        );
        // The merged sets sit after Perihelion's first 4 KiB, which the turns zero.
        assert!(merged.contains("#define EMIT_SETS 4096u"));
    }

    #[test]
    fn the_sea_keeps_its_own_scene_copy_and_two_targets() {
        let sea = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x1861_ca8c_59b0_1035)
            .unwrap();
        let on = compiled(sea.source, WAVES);
        // Its own refraction source: no frame copies, no fx buffer (and so no frame turn).
        for name in ["rsx_scene_color", "rsx_scene_depth", "rsx_fx_lights"] {
            assert!(!on.contains(name), "{name}");
        }
        // Two targets: the third is the masked water's only.
        assert!(on.contains("SV_TARGET1") && !on.contains("#define SEA_MASKED"));
        assert!(on.contains("#define FP_N 25") && on.contains("SEA_REFRACT"));
    }

    /// Krell Canyon's falls keep the game's blue, streaked, translucent sheet: no step lerps the
    /// colour to the colourless light or lifts alpha past the game's (plus foam) on steep water
    /// (the aeration that did made them grey-white and the cascades smoky, round 6.7).
    #[test]
    fn krell_falls_keep_the_games_colour_and_alpha() {
        let k = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x80c8_cafe_dab4_6bd2)
            .unwrap();
        let all = with_defines(k.source, WAVES | REFRACT | SHORE | RIPPLE);
        assert!(!all.contains("water_steep") && !all.contains("WATER_AERATE"));
        assert!(all.contains("float a = saturate(max(alpha + add_a, foam * 0.5));"));
    }

    #[test]
    fn refraction_and_foam_are_their_own_switches_on_water() {
        assert_eq!(needs_water(REFRACT | SHORE | TONE), TONE);
        assert_eq!(
            needs_water(REFRACT | SHORE | WAVES),
            REFRACT | SHORE | WAVES
        );
        for h in [
            0x80c8_cafe_dab4_6bd2,
            0x1861_ca8c_59b0_1035,
            0x7a78_37c8_3bfe_6256,
        ] {
            let r = REPLACEMENTS.iter().find(|r| r.hash == h).unwrap();
            let all = with_defines(r.source, WAVES | REFRACT | SHORE);
            assert!(
                all.contains("#define WATER_REFRACT 1") && all.contains("#define WATER_FOAM 1")
            );
            assert!(
                all.contains("#if WATER_REFRACT") && all.contains("WATER_FOAM"),
                "{h:016x}"
            );
            let bare = with_defines(r.source, WAVES);
            assert!(
                !bare.contains("#define WATER_REFRACT") && !bare.contains("#define WATER_FOAM")
            );
        }
        // Off, the Krell water's refraction leaves the colour copy unnamed (so it isn't made).
        let k = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x80c8_cafe_dab4_6bd2)
            .unwrap();
        assert!(!with_defines(k.source, WAVES | SHORE).contains("rsx_scene_color"));
        assert!(with_defines(k.source, WAVES | REFRACT).contains("rsx_scene_color"));
    }

    #[test]
    fn wakes_ride_on_ripples_and_read_perihelions_contacts() {
        assert_eq!(needs_water(WAKES | WAVES), WAVES);
        assert_eq!(needs_water(WAKES | RIPPLE), 0);
        assert_eq!(needs_water(WAKES | RIPPLE | WAVES), WAKES | RIPPLE | WAVES);
        let at = format!(
            "#define WAKE_AT {}u",
            perihelion_runtime::rsx::frame_fx::CONTACTS_AT
        );
        for r in REPLACEMENTS.iter().filter(|r| r.effects & WAKES != 0) {
            let on = compiled(r.source, WAVES | RIPPLE | WAKES);
            assert!(
                on.contains(&at) && on.contains("return r + touch_wakes("),
                "{:016x}",
                r.hash
            );
            assert!(!compiled(r.source, WAVES | RIPPLE).contains("float3 touch_wakes"));
        }
        assert_eq!(perihelion_runtime::rsx::frame_fx::CONTACTS_MAX, 32);
        assert!(WAKE_BIT as usize + WAKE_EFFECTS.len() <= 64);
    }

    #[test]
    fn ripples_run_only_with_water() {
        assert_eq!(needs_water(RIPPLE | TONE), TONE);
        assert_eq!(needs_water(RIPPLE | WAVES), RIPPLE | WAVES);
        for r in REPLACEMENTS.iter().filter(|r| r.effects & RIPPLE != 0) {
            assert!(replacement(r.hash, RIPPLE).is_none(), "{:016x}", r.hash);
            assert_eq!(
                replacement(r.hash, RIPPLE | WAVES).map(|v| v.1),
                Some(RIPPLE | WAVES)
            );
            let on = compiled(r.source, RIPPLE | WAVES);
            assert!(on.contains("touch_record()") && on.contains("rsx_fx_lights"));
            // The contact taps turn alike for every pixel (no per-pixel dither), skip the
            // plane's own depth by a margin and leave banks alone.
            assert!(on.contains("touch_rot()") && !on.contains("touch_rot(pos"));
            assert!(on.contains("touch_w(i,") && on.contains("outer >= 4.0"));
            assert!(
                !compiled(r.source, WAVES).contains("void touch_record"),
                "{:016x}",
                r.hash
            );
        }
        // Every water program carries them.
        for h in [
            0x80c8_cafe_dab4_6bd2,
            0x1861_ca8c_59b0_1035,
            0x7a78_37c8_3bfe_6256,
        ] {
            let r = REPLACEMENTS.iter().find(|r| r.hash == h).unwrap();
            assert_eq!(
                r.effects & !RTW,
                WAVES | RIPPLE | REFRACT | SHORE | WAKES,
                "{h:016x}"
            );
        }
        // The pool program also draws wet ground, so it stays the game's own.
        assert!(!REPLACEMENTS.iter().any(|r| r.hash == 0xd73e_2d05_218d_96cf));
    }

    #[test]
    fn traced_occlusion_replaces_the_screen_space_samples_only_when_on() {
        let sun = REPLACEMENTS
            .iter()
            .find(|r| r.source.contains("ambient_occlusion(view.xyz"))
            .unwrap();
        assert_ne!(sun.effects & RTAO, 0);
        let base = SOFT | CONTACT | AO | RT;
        let off = compiled(sun.source, base);
        let on = compiled(sun.source, base | RTAO);
        // The screen-space samples stay in both (the fallback while the visibility isn't there).
        assert!(
            off.contains("ambient_occlusion(view.xyz") && on.contains("ambient_occlusion(view.xyz")
        );
        assert!(on.contains("bool ssao = !rt_vis_live();"));
        assert!(!off.contains("#define RT_AO 1") && on.contains("#define RT_AO 1"));
        // It needs ray tracing and the screen-space occlusion it replaces; off by default.
        assert_eq!(rt_ao(RTAO | AO), AO);
        assert_eq!(rt_ao(RTAO | RT), RT);
        assert_eq!(rt_ao(RTAO | RT | AO), RTAO | RT | AO);
        const { assert!(!RT_AMBIENT_OCCLUSION.remastered) };
    }

    #[test]
    fn traced_water_reflections_make_an_exchange_draw_only_when_on() {
        // Every water replacement takes them (the pool program stays the game's own).
        for h in [
            0x1861_ca8c_59b0_1035,
            0x7a78_37c8_3bfe_6256,
            0x80c8_cafe_dab4_6bd2,
        ] {
            let r = REPLACEMENTS.iter().find(|r| r.hash == h).unwrap();
            assert_ne!(r.effects & RTW, 0, "{h:016x}");
            let on = compiled(r.source, WAVES | RTW);
            assert!(on.contains("rtw_reflect(input.position.xy, "), "{h:016x}");
            assert!(!on.contains("ph_rt_req"), "{h:016x}");
            assert!(!compiled(r.source, WAVES).contains("ph_rt_gi"), "{h:016x}");
        }
        let sea = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x1861_ca8c_59b0_1035)
            .unwrap();
        // Off: no ray tracing named at all (the backend leaves set 1 alone).
        let off = compiled(sea.source, WAVES);
        assert!(!off.contains("ph_rt_gi") && !off.contains("ph_rt_req"));
        // On: the exchange alone, so Perihelion's ps_class makes it a draw with no late bit.
        let on = compiled(sea.source, WAVES | RTW);
        assert!(on.contains("RWByteAddressBuffer ph_rt_gi"), "{on}");
        assert!(!on.contains("ph_rt_req"));
        assert!(on.contains("rtw_reflect(input.position.xy, input.tc1.w)"));
        // It needs ray-traced lighting and the water replacements; off by default.
        assert_eq!(water_reflect(RTW | WAVES), WAVES);
        assert_eq!(water_reflect(RTW | RT), RT);
        assert_eq!(water_reflect(RTW | RT | WAVES), RTW | RT | WAVES);
        const { assert!(!RT_WATER_REFLECT.remastered) };
    }

    #[test]
    fn the_masked_open_water_keeps_its_mask_and_three_targets() {
        let w = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x7a78_37c8_3bfe_6256)
            .unwrap();
        let on = compiled(w.source, WAVES);
        for name in ["rsx_scene_color", "rsx_scene_depth", "rsx_fx_lights"] {
            assert!(!on.contains(name), "{name}");
        }
        assert!(on.contains("SV_TARGET2") && on.contains("discard"));
        assert!(on.contains("#define FP_N 26") && on.contains("#define SEA_MASKED 1"));
        // With ripples the open water names only the flash-light buffer, never a frame copy.
        let rip = compiled(w.source, WAVES | RIPPLE);
        assert!(rip.contains("RWByteAddressBuffer rsx_fx_lights"));
        assert!(!rip.contains("rsx_scene_depth") && !rip.contains("rsx_scene_color"));
    }

    #[test]
    fn frame_inputs_are_named_only_by_the_effects_that_read_them() {
        for r in REPLACEMENTS {
            let off = with_defines(r.source, r.effects & !(HAZE | REFRACT));
            assert!(!off.contains("rsx_scene_color"), "{:016x}", r.hash);
        }
        let fog = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x263b_7eee_0538_4f11)
            .unwrap();
        assert!(with_defines(fog.source, HAZE).contains("rsx_scene_color"));
        for r in REPLACEMENTS {
            let off = with_defines(
                r.source,
                r.effects & !(SOFT_PART | WAVES | RIPPLE | TEMPORAL),
            );
            assert!(!off.contains("rsx_scene_depth"), "{:016x}", r.hash);
        }
        assert!(with_defines(fog.source, SOFT_PART).contains("rsx_scene_depth"));
        // The flash-light buffer (blast light, emissive lights, the sun pass handing its rows to
        // wetness and puddles, the frame clock the pool's waves and the billowing smoke drift by,
        // and the sun pass
        // handing its shadow transform to volumetric fog) makes the backend turn a frame at its
        // first user.
        for r in REPLACEMENTS {
            let off = with_defines(
                r.source,
                r.effects
                    & !(FLASH
                        | WET
                        | PUDDLE
                        | FIRE
                        | SMOKE
                        | SHOCK
                        | WAVES
                        | VOLF
                        | BILLOW
                        | BVOL
                        | DEBRIS_FX
                        | IMPACT
                        | BHEAT
                        | BSHADE
                        | WFIRE
                        | RIPPLE
                        | WAKES
                        | EMIT),
            );
            assert!(!off.contains("rsx_fx_lights"), "{:016x}", r.hash);
        }
        assert!(with_defines(fog.source, FLASH).contains("rsx_fx_lights"));
    }

    /// Volumetric fog and the blast clouds' shadows keep the sun pass's shadow map (unit 5) only
    /// while one is on: the marker
    /// and the second kept texture cost a descriptor and a kept image every frame otherwise.
    #[test]
    fn volumetric_fog_keeps_the_shadow_map_only_while_on() {
        let find = |hash| REPLACEMENTS.iter().find(|r| r.hash == hash).unwrap();
        let sun = find(0x5a3c_7cc7_56b6_7295);
        let fog = find(0x3af4_5089_0a80_22da);
        assert!(sun.effects & VOLF != 0 && fog.effects & VOLF != 0);
        let sun_on = with_defines(sun.source, VOLF);
        assert!(sun_on.contains("RSX_KEEP_UNIT_5") && sun_on.contains("vol_handoff"));
        let fog_on = with_defines(fog.source, VOLF);
        assert!(fog_on.contains("rsx_kept_tex2") && fog_on.contains("rsx_fx_lights"));
        // The blast clouds' shadows read the same map without the fog.
        assert!(sun.effects & BSHADE != 0 && fog.effects & BSHADE != 0);
        assert!(with_defines(sun.source, BSHADE).contains("RSX_KEEP_UNIT_5"));
        assert!(with_defines(fog.source, BSHADE).contains("rsx_kept_tex2"));
        for r in REPLACEMENTS {
            let off = with_defines(r.source, r.effects & !(VOLF | BSHADE));
            assert!(!off.contains("RSX_KEEP_UNIT_5"), "{:016x}", r.hash);
            assert!(!off.contains("rsx_kept_tex2"), "{:016x}", r.hash);
        }
    }

    /// TAA reads where moving things were from the velocity buffer while it is on (the engine
    /// asks for the twins then), keeps the camera's reprojection and clamps its history to a
    /// variance-clipped 3x3 box, and names none of it while off.
    #[test]
    fn taa_reprojects_moving_things_by_their_recorded_motion() {
        let fin = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0xb096_1d4a_cc0a_003a)
            .unwrap();
        assert!(fin.effects & TEMPORAL != 0);
        let on = with_defines(fin.source, TEMPORAL);
        assert!(on.contains("rsx_velocity") && on.contains("taa_velocity(uv, z, hd, mv)"));
        let motion = motion_program();
        assert!(motion.contains("rsx_velocity") && motion.contains("came_from(i.pos.xy"));
        assert!(on.contains("rsx_fx_params[11].x > 0.5") && on.contains("m2 / 9.0"));
        assert!(!with_defines(fin.source, TONE | AA).contains("rsx_velocity"));
    }

    /// The camera's constants are the eye and the four view-projection rows, nothing a draw owns
    /// (its model rows from c32, ray tracing's [`crate::remaster::RT_MODEL`]).
    #[test]
    fn taa_wants_velocity_only_while_its_switch_is_on() {
        assert!(velocity_wanted(TEMPORAL, true));
        assert!(!velocity_wanted(TEMPORAL, false));
        assert!(
            velocity_wanted(TEMPORAL | OMBLUR, false),
            "object blur still wants it"
        );
        assert!(!velocity_wanted(0, true));
    }

    #[test]
    fn camera_constants_are_the_eye_and_the_view_projection() {
        assert_eq!(CAMERA_CONSTANTS, 0b1111_1000_0000);
        assert_eq!(CAMERA_CONSTANTS >> crate::remaster::RT_MODEL, 0);
    }

    /// Per-object motion blur names the velocity buffer only while it is on (the backend orders
    /// a barrier before, and keeps the twins' writes for, every program that names it), and
    /// only with camera motion blur, which it adds to.
    #[test]
    fn object_motion_blur_reads_the_velocity_buffer_only_while_on() {
        let fog = REPLACEMENTS
            .iter()
            .find(|r| r.hash == 0x3af4_5089_0a80_22da)
            .unwrap();
        assert!(fog.effects & OMBLUR != 0);
        let on = with_defines(fog.source, MBLUR | OMBLUR);
        assert!(on.contains("rsx_velocity") && on.contains("object_motion_blur("));
        for r in REPLACEMENTS {
            let off = with_defines(r.source, r.effects & !(OMBLUR | TEMPORAL));
            assert!(!off.contains("rsx_velocity"), "{:016x}", r.hash);
        }
        assert_eq!(object_blur(MBLUR | OMBLUR), MBLUR | OMBLUR);
        assert_eq!(object_blur(OMBLUR | TONE), TONE);
        let all: Vec<_> = all_effects().collect();
        assert!(all.iter().any(|e| e.0 == 1 << 39 && e.2 == "OBJECT_MBLUR"));
    }

    #[test]
    fn rt_isolation_switches() {
        assert_eq!(rt_switches(None, None, None), "");
        assert_eq!(rt_switches(Some("0"), Some("0"), None), "");
        assert_eq!(
            rt_switches(Some("1.5"), None, None),
            "#define RT_NORMAL_BIAS 1\n#define RT_NORMAL_BIAS_K 1.500\n"
        );
        assert_eq!(
            rt_switches(None, Some("1"), None),
            "#define RT_KEEP_MAP 1\n"
        );
        assert_eq!(rt_switches(None, Some("1"), Some("0")), "");
        assert_eq!(
            rt_switches(None, None, Some("1")),
            "#define RT_KEEP_MAP 1\n"
        );
        assert_eq!(
            rt_switches(Some("nan"), None, None),
            "",
            "a value that isn't a number is off"
        );
    }

    #[test]
    fn rt_switches_read_the_runtime_table() {
        // RT_ENV's defaults go only into the runtime's table (remaster::rt_defaults), never
        // the OS environment: the shader switches must read them there.
        let k = "PH_RT_TEST_SWITCH_TABLE";
        assert_eq!(rt_env(k), None);
        perihelion_runtime::env::set(k.as_bytes(), Some(b"1"), false);
        assert!(std::env::var(k).is_err());
        assert_eq!(rt_env(k).as_deref(), Some("1"));
        assert_eq!(
            rt_switches(None, rt_env(k).as_deref(), None),
            "#define RT_KEEP_MAP 1\n"
        );
    }
}
