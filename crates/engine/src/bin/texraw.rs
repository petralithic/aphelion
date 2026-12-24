//! `texraw DIR OUT`: decodes the textures `rsx-gpu-replay --texdump DIR` wrote (`<key>.raw` with
//! `<key>.meta`, `pitch control1`) into `OUT/<key>.png`, as the game's own texture dump would
//! (texdecode.rs, the texture's channel crossbar applied). Formats the decoder doesn't take are
//! counted and skipped. For finding a capture's UI textures (menus, pause screens) that the
//! game's level dumps don't reach.

use aphelion_engine::{texdecode, texpack};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, out] = &args[..] else {
        eprintln!("texraw DIR OUT");
        return ExitCode::FAILURE;
    };
    if let Err(e) = run(Path::new(dir), Path::new(out)) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run(dir: &Path, out: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let (mut done, mut skipped) = (0u32, 0u32);
    for e in std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
    {
        let p = e.path();
        let Some(key) = p
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".raw"))
        else {
            continue;
        };
        // <hash>-<w>x<h>-<fmt>
        let mut parts = key.split('-');
        let (Some(_), Some(size), Some(fmt)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Some((w, h)) = size.split_once('x') else {
            continue;
        };
        let (Ok(w), Ok(h), Ok(fmt)) = (
            w.parse::<u32>(),
            h.parse::<u32>(),
            u32::from_str_radix(fmt, 16),
        ) else {
            continue;
        };
        let meta = std::fs::read_to_string(dir.join(format!("{key}.meta"))).unwrap_or_default();
        let mut m = meta
            .split_whitespace()
            .map(|v| v.parse::<u32>().unwrap_or(0));
        let (pitch, control1) = (m.next().unwrap_or(0), m.next().unwrap_or(0));
        let bytes = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        match texdecode::decode(fmt, w, h, pitch, control1, &bytes) {
            Ok(rgba) => {
                texpack::write_png(&out.join(format!("{key}.png")), w, h, &rgba)?;
                done += 1;
            }
            Err(_) => skipped += 1,
        }
    }
    println!(
        "{done} textures decoded into {}, {skipped} skipped",
        out.display()
    );
    Ok(())
}
