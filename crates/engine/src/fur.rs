//! Shell fur on Lombax and creature meshes: a remaster effect ([`FUR`]) that grows short fur
//! over the surfaces its recipes name ([`RECIPES`], `fur_recipes.txt`; and any a mesh pack's
//! `fur.txt` adds).
//!
//! The work is Perihelion's (`perihelion_mesh::fur`): with the switch on, the mesh hook bakes
//! layered shells into each furry surface's smoothed replacement, in its own vertex layout, so
//! the shells carry the vertices' bones and follow the skeleton. Each shell's height rides in
//! its texture coordinate. The vertex programs that draw those surfaces ([`PROGRAMS`] by the
//! draw engine's hash, [`TEXTS`] by the hash of their text) take the height off again and pass
//! it on in the fog interpolant, and the pixel program built with each of them is cut into
//! round strands that taper to their tips, darker at the roots. Shell 0 is the mesh itself,
//! and a patched program draws a mesh without shells exactly as before, so the patches stay in
//! whatever the switch says. Depth and shadow passes draw the furry surfaces through programs
//! with no texture coordinate, which get no shells. Classic never draws a replacement, so it
//! never has fur; with the switch off the replacements are the plain smoothed meshes.
//!
//! [`TEXTS`] and Ratchet's recipe are curated from the Zolar Forest hero dump (level 2: 1,169
//! skinned meshes over 27 vertex programs), the only skinned dump so far, by rendering each
//! mesh and grouping them by program and surface:
//!
//! - Ratchet's head with his tail (one surface) and his ears: certain. Both are drawn by the
//!   vertex program `2dfa0759cc395ea4` with the texture coordinate in register 3.
//! - His face's moving parts (the same program, 178 versions of one mesh): left plain on
//!   purpose; they are eyelids, brows and mouth, which shells would blur.
//! - His hood and cranium piece, arms and gloves (program `1a75…`): fabric and leather in the
//!   game's paint, left plain. The arm surface `cd050a758ff48288` holds his bare forearm fur
//!   too; it can join his recipe if the integration render shows the fur stopping at the
//!   sleeve. The shoulder pieces `b0f0820def3244d8` are uncertain (fur or cloth) and stay plain.
//! - Clank, the Fongoids (smooth-skinned, programs `188b…` and `705f…`), birds (feathers) and
//!   the mushroom-headed creatures: not furry.
//! - Other Lombaxes (Alister Azimuth, first met in Krell Canyon on Torren IV) and furry
//!   creatures of other planets aren't in this dump. Their surfaces come from a skinned
//!   dump of their levels (`APH_MESH_DUMP_DIR` there, then the same grouping); if they use program
//!   `2dfa…` as Ratchet does, only a recipe for each is needed.
//!
//! `APH_VS_DUMP=DIR` writes each program as built and `DIR/vp-text.txt` (`<vp> <text hash>` a
//! line), from which [`PROGRAMS`] can take the engine's hashes, which don't change with the
//! program text. The mesh hook logs `[mesh] <key>: fur, N shells` for each replacement that
//! grows fur.

use std::cell::Cell;
use std::sync::OnceLock;

use perihelion_mesh::fur::{
    Coverage, Fur, FurLod, Recipe, Sheen, Strands, add_view, parse_recipes, patch_ps_lit, patch_vs,
    text_hash,
};
use perihelion_mesh::hook;

use crate::remaster::{self, Feature};

/// The switch table's row.
pub const FUR: Feature = Feature {
    key: "fur",
    label: "Fur",
    help: "Short fur on Ratchet's head, ears and tail, drawn as layered shells over the smoothed hero meshes. Needs the mesh pack's heroes. Lit as fur (highlights along the strands, deeper shells shadowed, a soft rim) under the game's own lights and shadows. Far-off furry characters draw fewer shells. Furry characters on screen reload when it changes. Off in Remastered until integration check 2 clears it (check 1 drew his neck and tail in rainbow colours).",
    remastered: false,
};

/// Fewer shells far away (perihelion `fur::FurLod`): the world view-projection the skinned
/// programs read (`c8`..`c11`), bones in world space, the position scale in `c18.w` and the
/// offset added after the bones in `c18.xyz` (Ratchet's program, as the integration dump
/// shows), for output up to 3840 pixels wide.
pub const LOD: FurLod = FurLod {
    view_projection: remaster::RT_WORLD_VP,
    model: None,
    position: Some(18),
    half_extent: 1920.0,
};

/// Turns on [`LOD`] when fur is switched on at startup ([`crate::meshpack::install`]): the
/// draw-side cut tracks the vertex constants, a cost not worth paying with fur off.
pub fn install_lod() {
    if remaster::switched_on(&FUR) {
        hook::set_fur_lod(LOD);
    }
}

/// Hands the hook each recipe's coverage masks (`mask SURFACE FILE`, the file in the mesh pack
/// `pack`, since it comes from the game's own textures): fur on that surface grows only on
/// its texels with red 0. A mask that can't be read is left out, and that surface grows fur
/// all over.
pub fn install_coverage(pack: &std::path::Path) {
    for r in recipes() {
        for (surface, file) in &r.masks {
            match coverage(&pack.join(file)) {
                Ok(c) => hook::add_fur_coverage(*surface, c),
                Err(e) => eprintln!("[fur] {}: mask {file}: {e}", r.name),
            }
        }
    }
}

/// A mask image's coverage: its red channel, red 0 for fur.
fn coverage(path: &std::path::Path) -> Result<Coverage, String> {
    let img = crate::texpack::decode_png(path)?;
    let red: Vec<u8> = img.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
    Coverage::from_red(img.w as usize, img.h as usize, &red).ok_or_else(|| "empty image".to_owned())
}

/// The vertex programs (draw engine `vp_cache_hash`) that draw furry meshes, and the
/// attribute register each reads its texture coordinate from.
pub const PROGRAMS: &[(u64, u8)] = &[
    // Ratchet's, as integration check 1 mapped `2dfa0759cc395ea4` (`APH_VS_DUMP`).
    (0xc76a_eb06_07fe_dd1f, 3),
];

/// Vertex programs that draw furry meshes, by lines their text holds (all of them), and the
/// texture coordinate's register. The game builds other versions of a character's program
/// (for the lights in reach, for other passes) that a dump never saw; these share the lines
/// that read the texture coordinate and skin the mesh, so they are cut too. A mesh drawn by
/// one without shells draws as before.
pub const SIGNATURES: &[(&[&str], u8)] = &[(
    // Ratchet's: the coordinate scaled into t0.xy and passed raw in t0.zw, bones from c32.
    &[
        "vp_mul(((v[3]).xyxx),((vp_c[28]).zzzz))",
        "(v[3]).xxxy",
        "vp_c[(32u + a0.",
    ],
    3,
)];

/// The same, by the xxh3 of the program's text as the mesh hook saw it (a mesh dump's
/// `vertex_program`): matched against the text as translated and as the wind patch left it.
pub const TEXTS: &[(u64, u8)] = &[
    // Ratchet's head with his tail, his ears, and his face's moving parts (layout 0..5).
    (0x2dfa_0759_cc39_5ea4, 3),
];

/// The coats of every furry character and creature: `fur_recipes.txt`, a `[creature]` section
/// each (perihelion `fur::parse_recipes`).
pub const RECIPES: &str = include_str!("fur_recipes.txt");

/// [`RECIPES`] parsed; none (and a log line) if the file doesn't parse, which a test rules out.
pub fn recipes() -> &'static [Recipe] {
    static R: OnceLock<Vec<Recipe>> = OnceLock::new();
    R.get_or_init(|| {
        parse_recipes(RECIPES).unwrap_or_else(|e| {
            eprintln!("[fur] fur_recipes.txt: {e}");
            Vec::new()
        })
    })
}

/// Furry surfaces (`perihelion_mesh::subdiv::surface_key`, the pack's `surfaces.txt`), each
/// with its recipe's coat.
pub fn surfaces() -> &'static [(u64, Fur)] {
    static S: OnceLock<Vec<(u64, Fur)>> = OnceLock::new();
    S.get_or_init(|| {
        recipes()
            .iter()
            .flat_map(|r| r.surfaces.iter().map(|&k| (k, r.fur)))
            .collect()
    })
}

/// The strands the patched pixel programs cut: Ratchet's recipe's, the programs in [`TEXTS`]
/// being his.
fn strands() -> Strands {
    recipes()
        .iter()
        .find(|r| r.name == "ratchet")
        .map_or_else(Strands::default, |r| r.strands)
}

/// How Ratchet's coat is lit as fur (perihelion `fur::Sheen`): his pixel program's world
/// normal in `tc3` and tangent in `tc1`, its two lights' directions in `c0` and `c1` with
/// colours `c3` and `c2` (the integration dump's pipe367), for programs that light that way.
/// His albedo is texture 0 at `tc0.zw` times `c8`, so the highlights and rim scale by the light
/// reaching the coat, not by how dark the coat is.
pub const SHEEN: Sheen = Sheen {
    needs: &[
        "normalize((((input.tc3 * _rsx_inv_w(input.position))).xyzw).xyz)",
        "dot(((h0).xyzw).xyz, ((fp_constants[0]).xyzw).xyz)",
        "dot(((h0).xyzw).xyz, ((fp_constants[1]).xyzw).xyz)",
        "rsx_tex[0].Sample(rsx_samp[0], ((input.tc0).zwzz).xy * fp_texp[0].xy)",
        "((h0).xyzw) * ((fp_constants[8]).xyzw)",
    ],
    albedo: Some(
        "rsx_texmode(rsx_tex[0].Sample(rsx_samp[0], ((input.tc0).zwzz).xy * fp_texp[0].xy), 0u) * fp_constants[8]",
    ),
    ..Sheen::new(3, 1, [(0, 3), (1, 2)])
};

thread_local! {
    /// The vertex hook patched the pipeline being built: the hash of its pixel program, which
    /// the draw engine asks the pixel hook for next on this (the RSX) thread (when it asks at
    /// all: a debug override, a fixed program or the static texture modes skip it), to be cut
    /// too. Keyed by that hash, so a pipeline whose pixel hook is skipped can't hand its pairing
    /// to another pipeline's pixel program. With it, whether the vertex program passes the view
    /// direction, so the coat can be lit ([`SHEEN`]).
    static PAIRED: Cell<Option<(u64, bool)>> = const { Cell::new(None) };
}

/// The register `vp` (or its text) reads its texture coordinate from, when it draws fur.
fn register(vp: u64, vs: &str, swayed: Option<&str>) -> Option<u8> {
    register_in(PROGRAMS, TEXTS, vp, vs, swayed).or_else(|| by_signature(SIGNATURES, vs))
}

/// The register, when `vs` holds every line of one of `sigs`.
fn by_signature(sigs: &[(&[&str], u8)], vs: &str) -> Option<u8> {
    sigs.iter()
        .find(|(lines, _)| lines.iter().all(|l| vs.contains(l)))
        .map(|&(_, r)| r)
}

fn register_in(
    programs: &[(u64, u8)],
    texts: &[(u64, u8)],
    vp: u64,
    vs: &str,
    swayed: Option<&str>,
) -> Option<u8> {
    if let Some(&(_, r)) = programs.iter().find(|(h, _)| *h == vp) {
        return Some(r);
    }
    let by_text = |t: &str| {
        let h = text_hash(t);
        texts.iter().find(|(x, _)| *x == h).map(|&(_, r)| r)
    };
    by_text(vs).or_else(|| swayed.and_then(by_text))
}

/// The vertex program for a new pipeline: `swayed` (wind's patch of `vs`, if any) with the
/// shell height taken off, when `vp` draws fur; pairs the pipeline's pixel program `fp` (the
/// draw engine's hash, as the pixel hook gets it) with it. Called for every pipeline the draw
/// engine builds, before its pixel program ([`take_paired`]).
#[must_use]
pub fn vs(vp: u64, fp: u64, vs: &str, swayed: Option<&str>) -> Option<String> {
    let out = register(vp, vs, swayed).and_then(|r| patch_vs(swayed.unwrap_or(vs), r));
    let (out, lit) = match out {
        Some(p) => {
            add_view(&p, remaster::RT_WORLD_VP).map_or((Some(p), false), |l| (Some(l), true))
        }
        None => (None, false),
    };
    PAIRED.set(out.is_some().then_some((fp, lit)));
    if out.is_some() {
        eprintln!("[fur] vertex program {vp:016x} patched");
    }
    out
}

/// Forgets any pairing: the first thing each vertex hook call does.
pub fn unpair() {
    PAIRED.set(None);
}

/// Whether pixel program `fp` belongs to a pipeline with a fur vertex program, and whether that
/// program passes the view (once: it clears, whatever `fp` is).
#[must_use]
pub fn take_paired(fp: u64) -> Option<bool> {
    PAIRED.take().filter(|&(h, _)| h == fp).map(|(_, lit)| lit)
}

/// `ps` cutting shells into strands, lit as fur ([`SHEEN`]) when its vertex program passes the
/// view (`lit`) and it lights as Ratchet's does.
///
/// The Simulator's GPU has no quad operations in pixel programs: there the program goes without
/// its early cut, which changes no pixel.
#[must_use]
pub fn ps(ps: &str, lit: bool) -> Option<String> {
    let cut = patch_ps_lit(ps, strands(), lit.then_some(&SHEEN))?;
    Some(if cfg!(all(target_os = "ios", target_abi = "sim")) {
        format!("#define PH_FUR_NO_QUAD\n{cut}")
    } else {
        cut
    })
}

/// Once a frame: the switch to the hook, for replacements loaded from now on.
pub fn frame_end() {
    static LISTED: std::sync::Once = std::sync::Once::new();
    LISTED.call_once(|| hook::add_fur(surfaces()));
    hook::set_fur(remaster::on(&FUR));
}

#[cfg(test)]
mod tests {
    use super::*;

    const VS: &str = "VSOutput main(VSInput input) {\n    float4 v[16];\n    v[3]=input.a3;\n    precise float4 r[32];\n    VSOutput Out;\n    Out.fog = o[5].xxxx;\n    return Out;\n}\n";

    /// `APH_FUR_VS=FILE` (a dumped translation): what wind and fur make of it.
    #[test]
    #[ignore = "needs APH_FUR_VS"]
    fn dumped_program_through_wind_and_fur() {
        let path = std::env::var("APH_FUR_VS").unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        for listed in [false, true] {
            let swayed =
                perihelion_mesh::wind::patch(&text, perihelion_mesh::wind::Wind::default(), listed);
            let out = vs(1, 9, &text, swayed.as_deref());
            println!(
                "listed {listed}: swayed {} hash {:016x}, fur {}, paired (lit) {:?}",
                swayed.is_some(),
                swayed.as_deref().map_or(0, text_hash),
                out.as_ref().is_some_and(|o| o.contains("ph_fur_k * 16.0")),
                take_paired(9)
            );
            if let (Some(o), Ok(dir)) = (&out, std::env::var("APH_FUR_OUT")) {
                std::fs::write(format!("{dir}/fur-{listed}.vs.hlsl"), o).unwrap();
            }
        }
    }

    #[test]
    fn programs_not_listed_are_left_alone_and_unpaired() {
        assert!(vs(1, 9, VS, None).is_none());
        assert_eq!(take_paired(9), None);
    }

    #[test]
    fn programs_match_by_engine_hash_or_either_text() {
        let swayed = VS.replace("Out.fog", "// swayed\n    Out.fog");
        let (h, hs) = (text_hash(VS), text_hash(&swayed));
        assert_eq!(register_in(&[(7, 3)], &[], 7, VS, None), Some(3));
        assert_eq!(register_in(&[], &[(h, 3)], 1, VS, Some(&swayed)), Some(3));
        assert_eq!(register_in(&[], &[(hs, 4)], 1, VS, Some(&swayed)), Some(4));
        assert_eq!(register_in(&[(7, 3)], &[(h, 3)], 1, "other", None), None);
    }

    #[test]
    fn variants_match_by_their_lines() {
        let sigs: &[(&[&str], u8)] = &[(&["(v[3]).xxxy", "a0."], 3)];
        assert_eq!(
            by_signature(sigs, "x = (v[3]).xxxy; y = vp_c[a0.x];"),
            Some(3)
        );
        assert_eq!(by_signature(sigs, "x = (v[3]).xxxy;"), None);
        // The shipped signature finds the program the dump named.
        let ratchet = "{ float4 _v = (float4)((v[3]).xxxy);\n\
                       { float4 _v = (float4)(vp_mul(((v[3]).xyxx),((vp_c[28]).zzzz)));\n\
                       r = vp_mul(((v[2]).yyyy),((vp_c[(33u + a0.w) & 511u]).xyzw)) + vp_c[(32u + a0.w) & 511u];";
        assert_eq!(by_signature(SIGNATURES, ratchet), Some(3));
        assert!(register(1, VS, None).is_none());
        // The real entries: registers in range and distinct hashes.
        assert!(TEXTS.iter().chain(PROGRAMS).all(|&(_, r)| r < 16));
        let mut hs: Vec<u64> = TEXTS.iter().map(|&(h, _)| h).collect();
        hs.dedup();
        assert_eq!(hs.len(), TEXTS.len());
    }

    #[test]
    fn pairing_follows_the_last_vertex_program() {
        PAIRED.set(Some((9, true)));
        assert_eq!(take_paired(9), Some(true));
        assert_eq!(take_paired(9), None, "cleared once read");
        // A later pipeline whose vertex program draws no fur clears it again.
        PAIRED.set(Some((9, false)));
        let _ = vs(1, 9, VS, None);
        assert_eq!(take_paired(9), None);
        // A pipeline whose pixel hook was skipped can't hand its pairing to another program.
        PAIRED.set(Some((9, false)));
        assert_eq!(take_paired(8), None);
        assert_eq!(
            take_paired(9),
            None,
            "cleared by the other program's call too"
        );
        PAIRED.set(Some((9, false)));
        unpair();
        assert_eq!(take_paired(9), None);
    }

    #[test]
    fn recipes_parse_and_ratchet_keeps_his_coat() {
        let r = parse_recipes(RECIPES).unwrap();
        let ratchet = r.iter().find(|r| r.name == "ratchet").unwrap();
        assert_eq!(
            ratchet.surfaces,
            [0xf3a6_c59a_6dbb_55d4, 0xb748_e11e_db43_ed72]
        );
        assert_eq!(
            ratchet.fur,
            Fur {
                shells: 12,
                length: 90.0,
                density: 384.0,
            }
        );
        // His strands are the defaults the coat was tuned with.
        assert_eq!(ratchet.strands, Strands::default());
        assert_eq!(strands(), Strands::default());
        let mut s: Vec<u64> = surfaces().iter().map(|&(k, _)| k).collect();
        s.sort_unstable();
        s.dedup();
        assert_eq!(s.len(), surfaces().len());
        assert!(
            surfaces()
                .iter()
                .all(|(_, f)| (1..=32).contains(&f.shells) && f.length >= 0.0)
        );
    }

    #[test]
    fn a_mask_image_reads_as_coverage_by_its_red() {
        let dir = std::env::temp_dir().join(format!("aph-fur-mask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("m.png");
        // 2x1: fur (red 0), then skin (red 80).
        crate::texpack::write_png(&f, 2, 1, &[0, 0, 0, 255, 80, 0, 0, 255]).unwrap();
        let c = coverage(&f).unwrap();
        assert!(c.at(0.2, 0.5) && !c.at(0.7, 0.5));
        assert!(coverage(&dir.join("missing.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ratchets_lighting_is_lit_as_fur_when_the_view_comes() {
        let text = format!(
            "struct PSInput {{ float4 position : SV_POSITION; float4 fog : FOG; float4 tc1:TEXCOORD1; float4 tc3:TEXCOORD3; float4 tc7:TEXCOORD7; }};\ncbuffer C {{ float4 fp_constants[10]; }};\nfloat4 main(PSInput input) : SV_TARGET {{\n    float4 h0 = 0;\n    {{ h0.xyz = float4({}, 1.0).xyz; }}\n    float a = {};\n    float b = {};\n    float4 c = {};\n    float4 d = {};\n    return h0;\n}}\n",
            SHEEN.needs[0], SHEEN.needs[1], SHEEN.needs[2], SHEEN.needs[3], SHEEN.needs[4]
        );
        let lit = ps(&text, true).unwrap();
        assert!(
            lit.contains("float3 alb = max((float3)(rsx_texmode("),
            "lit by the light reaching the coat"
        );
        assert!(ps(&text, true).unwrap().contains("input.tc7"));
        assert!(!ps(&text, false).unwrap().contains("input.tc7"));
    }

    #[test]
    fn the_pixel_patch_wraps_a_translated_program() {
        let p = ps(
            "float4 main(PSInput input) : SV_TARGET {\n    return input.tc0;\n}\n",
            true,
        )
        .unwrap();
        // Not lit: it doesn't light the way Ratchet's program does.
        assert!(!p.contains("input.tc7"));
        assert!(p.contains("ph_fur_body(PSInput input)"));
        assert!(p.contains("if (ph_fur_cut) discard;"));
    }
}
