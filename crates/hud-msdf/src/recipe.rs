//! `hud-msdf pack`: bakes a whole vector UI pack from a texture dump, on the player's machine.
//!
//! The recipe lists the game's UI textures by pack key (no images: the keys are hashes) and how
//! each is baked: `msdf` for a one-colour font page or glyph sheet, `layers` for a multi-colour
//! icon or frame. Each line is `<key> <msdf|layers> [the bake's options] [# note]`; blank lines
//! and `#` lines are skipped. The game's recipe (A Crack in Time) is built in; `--recipe FILE`
//! reads another.
//!
//! The dump is `APH_TEXTURE_DUMP_DIR`'s folder (`<key>.png` per texture the game drew). Keys the
//! dump doesn't hold are listed and skipped, so a dump from part of the game bakes that part, and
//! keys already in the pack are kept unless `--force`. The pack folder needs a `pack.txt`
//! (`texture-pack init OUT`); the bakes' side images (`.diff.png`, `.preview.png`) are removed.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The built-in recipe: A Crack in Time's HUD, weapon select, map and pause screens.
const ACIT: &str = include_str!("../../../games/acit/assets/vector-ui.txt");

const USAGE: &str = "hud-msdf pack DUMP OUT [--recipe FILE] [--jobs N] [--force]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Msdf,
    Layers,
}

impl Mode {
    const fn suffix(self) -> &'static str {
        match self {
            Self::Msdf => "msdf",
            Self::Layers => "layers",
        }
    }

    /// The side image the bake writes beside its output.
    const fn side(self) -> &'static str {
        match self {
            Self::Msdf => "diff",
            Self::Layers => "preview",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub mode: Mode,
    /// The bake's own options (`--scale 2`), passed through.
    pub args: Vec<String>,
}

/// A pack key's size and format byte: `<16 hex digits>-<w>x<h>-<2 hex digits>` (texpack.rs
/// `parse_key`).
pub fn parse_key(s: &str) -> Option<(u32, u32, u8)> {
    let mut p = s.split('-');
    let (Some(hash), Some(size), Some(f), None) = (p.next(), p.next(), p.next(), p.next()) else {
        return None;
    };
    let hex = |t: &str, n: usize| t.len() == n && t.bytes().all(|b| b.is_ascii_hexdigit());
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !hex(hash, 16) || !hex(f, 2) {
        return None;
    }
    let (w, h) = size.split_once('x')?;
    if !digits(w) || !digits(h) {
        return None;
    }
    let w = w.parse::<u32>().ok().filter(|&v| v > 0)?;
    let h = h.parse::<u32>().ok().filter(|&v| v > 0)?;
    let fmt = u8::from_str_radix(f, 16).ok()?;
    Some((w, h, fmt))
}

/// Reads a recipe; an error names the line.
pub fn parse(text: &str) -> Result<Vec<Entry>, String> {
    let mut out: Vec<Entry> = Vec::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split_once('#').map_or(raw, |(a, _)| a).trim();
        let mut w = line.split_whitespace();
        let Some(key) = w.next() else { continue };
        let at = |e: &str| format!("recipe line {}: {e}", n + 1);
        if parse_key(key).is_none() {
            return Err(at(&format!("{key}: not a pack key")));
        }
        let mode = match w.next() {
            Some("msdf") => Mode::Msdf,
            Some("layers") => Mode::Layers,
            m => return Err(at(&format!("{key}: msdf or layers, not {m:?}"))),
        };
        if out.iter().any(|e| e.key == key) {
            return Err(at(&format!("{key} is listed twice")));
        }
        out.push(Entry {
            key: key.to_string(),
            mode,
            args: w.map(str::to_string).collect(),
        });
    }
    Ok(out)
}

/// Runs one bake through the tool's own commands.
fn bake_one(e: &Entry, src: &Path, out: &Path) -> Result<(), String> {
    let s = src.to_str().ok_or("path not UTF-8")?;
    let o = out.to_str().ok_or("path not UTF-8")?;
    let r = match e.mode {
        Mode::Msdf => {
            let mut a = vec!["bake".to_string(), s.to_string(), o.to_string()];
            a.extend(e.args.iter().cloned());
            crate::run(&a)
        }
        Mode::Layers => crate::layers_cmd(s, o, &e.args),
    };
    let _ = std::fs::remove_file(crate::with_suffix(out, e.mode.side()));
    r
}

/// What `pack` did, for its last line and the tests.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub baked: usize,
    pub kept: usize,
    pub missing: Vec<String>,
    pub failed: Vec<String>,
}

pub fn pack(dump: &Path, out: &Path, entries: &[Entry], jobs: usize, force: bool) -> Report {
    let mut rep = Report::default();
    let mut todo: Vec<(&Entry, PathBuf, PathBuf)> = Vec::new();
    for e in entries {
        let src = dump.join(format!("{}.png", e.key));
        let dst = out.join(format!("{}.{}.png", e.key, e.mode.suffix()));
        if !src.is_file() {
            rep.missing.push(e.key.clone());
        } else if dst.is_file() && !force {
            rep.kept += 1;
        } else {
            todo.push((e, src, dst));
        }
    }
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..jobs.clamp(1, todo.len().max(1)) {
            s.spawn(|| {
                // Relaxed: the counter only hands out indices; the results go through the lock.
                while let Some((e, src, dst)) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(m) = bake_one(e, src, dst) {
                        let _ = std::fs::remove_file(dst);
                        failed
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(format!("{}: {m}", e.key));
                    }
                }
            });
        }
    });
    rep.failed = failed
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    rep.failed.sort();
    rep.baked = todo.len() - rep.failed.len();
    rep
}

pub fn run(rest: &[String]) -> Result<(), String> {
    let [dump, out, opts @ ..] = rest else {
        return Err(USAGE.into());
    };
    let (mut recipe, mut jobs, mut force) = (None, 2usize, false);
    let mut it = opts.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--force" => force = true,
            "--recipe" => recipe = Some(it.next().ok_or(USAGE)?.clone()),
            "--jobs" => {
                jobs = it
                    .next()
                    .ok_or(USAGE)?
                    .parse()
                    .map_err(|_| "--jobs: a whole number")?;
            }
            _ => return Err(USAGE.into()),
        }
    }
    let text = match &recipe {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?,
        None => ACIT.to_string(),
    };
    let entries = parse(&text)?;
    let (dump, out) = (Path::new(dump), Path::new(out));
    if !dump.is_dir() {
        return Err(format!("{}: not a folder", dump.display()));
    }
    if !out.join("pack.txt").is_file() {
        return Err(format!(
            "{}: no pack.txt (make the pack with `texture-pack init {}` first)",
            out.display(),
            out.display()
        ));
    }
    let rep = pack(dump, out, &entries, jobs, force);
    if !rep.missing.is_empty() {
        println!(
            "not in the dump ({}): {}",
            rep.missing.len(),
            rep.missing.join(" ")
        );
    }
    for f in &rep.failed {
        eprintln!("failed: {f}");
    }
    println!(
        "{} baked, {} already in the pack, {} not in the dump, {} failed, of {}",
        rep.baked,
        rep.kept,
        rep.missing.len(),
        rep.failed.len(),
        entries.len()
    );
    if rep.failed.is_empty() {
        Ok(())
    } else {
        Err(format!("{} bakes failed", rep.failed.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_recipe_reads() {
        let e = parse(ACIT).unwrap();
        assert!(e.iter().any(|e| e.mode == Mode::Msdf));
        assert!(e.iter().any(|e| e.mode == Mode::Layers));
    }

    #[test]
    fn a_line_holds_a_key_a_mode_options_and_a_note() {
        let e = parse("# head\n\n0123456789abcdef-64x32-a8 layers --scale 8  # an icon\n").unwrap();
        assert_eq!(
            e,
            [Entry {
                key: "0123456789abcdef-64x32-a8".into(),
                mode: Mode::Layers,
                args: vec!["--scale".into(), "8".into()],
            }]
        );
    }

    #[test]
    fn bad_lines_are_refused_with_their_number() {
        for (t, want) in [
            ("0123456789abcdef-64x32-a8 vector", "line 1"),
            ("x\n0123456789abcdef-64x32 msdf", "line 1"),
            ("\n0123456789abcdef-64x32 msdf", "line 2"),
            (
                "0123456789abcdef-64x32-a8 msdf\n0123456789abcdef-64x32-a8 layers",
                "twice",
            ),
        ] {
            let r = parse(t);
            assert!(r.as_ref().is_err_and(|m| m.contains(want)), "{t}: {r:?}");
        }
    }

    #[test]
    fn pack_bakes_what_the_dump_holds_and_keeps_what_is_there() {
        let d = std::env::temp_dir().join(format!("hud-msdf-pack-{}", std::process::id()));
        let (dump, out) = (d.join("dump"), d.join("pack"));
        std::fs::create_dir_all(&dump).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        // A 16x16 white square on clear, inset by 4: one shape for both bakes.
        let px: Vec<u8> = (0..16 * 16)
            .flat_map(|i| {
                let (x, y) = (i % 16, i / 16);
                let a = if (4..12).contains(&x) && (4..12).contains(&y) {
                    255
                } else {
                    0
                };
                [255, 255, 255, a]
            })
            .collect();
        let (k1, k2) = ("00000000000000a1-16x16-a8", "00000000000000b2-16x16-a8");
        crate::write_png(&dump.join(format!("{k1}.png")), 16, 16, &px).unwrap();
        crate::write_png(&dump.join(format!("{k2}.png")), 16, 16, &px).unwrap();
        let entries = parse(&format!(
            "{k1} msdf\n{k2} layers\n00000000000000c3-8x8-a8 msdf\n"
        ))
        .unwrap();
        let rep = pack(&dump, &out, &entries, 2, false);
        assert_eq!(rep.baked, 2, "{rep:?}");
        assert_eq!(rep.missing, ["00000000000000c3-8x8-a8"]);
        assert!(rep.failed.is_empty(), "{rep:?}");
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [format!("{k1}.msdf.png"), format!("{k2}.layers.png")]
        );
        let again = pack(&dump, &out, &entries, 2, false);
        assert_eq!((again.baked, again.kept), (0, 2));
        let _ = std::fs::remove_dir_all(d);
    }
}
