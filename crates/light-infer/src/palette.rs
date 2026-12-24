//! `light-infer palette`: two captures of the same view (Classic and Remastered) compared square
//! by square, the check that re-placed lights keep each region's colours.

use std::fmt::Write as _;
use std::path::Path;

/// An 8-bit RGB or RGBA PNG as linear-free sRGB values 0 to 1, row by row: (width, height,
/// pixels).
fn read(path: &Path) -> Result<(usize, usize, Vec<[f32; 3]>), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut d = png::Decoder::new(std::io::BufReader::new(f));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = d
        .read_info()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0; r.output_buffer_size().unwrap_or(0)];
    let info = r
        .next_frame(&mut buf)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let step = match info.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        c => return Err(format!("{}: {c:?}, not RGB", path.display())),
    };
    let (w, h) = (info.width as usize, info.height as usize);
    let px = buf[..info.buffer_size()]
        .chunks_exact(info.line_size)
        .flat_map(|row| row[..w * step].chunks_exact(step))
        .map(|p| [p[0], p[1], p[2]].map(|v| f32::from(v) / 255.0))
        .collect();
    Ok((w, h, px))
}

/// Each of `grid` by `grid` squares' average colour.
fn squares(w: usize, h: usize, px: &[[f32; 3]], grid: usize) -> Vec<[f32; 3]> {
    let mut sum = vec![([0.0f64; 3], 0usize); grid * grid];
    for (i, p) in px.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let s = &mut sum[(y * grid / h) * grid + x * grid / w];
        for k in 0..3 {
            s.0[k] += f64::from(p[k]);
        }
        s.1 += 1;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)] // averages
    sum.iter()
        .map(|(c, n)| c.map(|v| (v / (*n).max(1) as f64) as f32))
        .collect()
}

/// The comparison as text: a line a square (its Classic and Remastered colour, 0 to 255, and
/// the shift: the largest channel's difference over the Classic brightness), then the worst
/// and the mean shift.
///
/// # Errors
/// Either capture doesn't read, or they differ in size.
pub fn compare(classic: &Path, remastered: &Path, grid: usize) -> Result<String, String> {
    let grid = grid.clamp(1, 32);
    let (w, h, a) = read(classic)?;
    let (w2, h2, b) = read(remastered)?;
    if (w, h) != (w2, h2) {
        return Err(format!("sizes differ: {w}x{h} and {w2}x{h2}"));
    }
    let (sa, sb) = (squares(w, h, &a, grid), squares(w, h, &b, grid));
    let mut out = String::new();
    let _ = writeln!(out, "square classic remastered shift");
    let mut shifts = Vec::new();
    for (i, (c, r)) in sa.iter().zip(&sb).enumerate() {
        let s = shift(*c, *r);
        shifts.push(s);
        let rgb = |v: [f32; 3]| v.map(|x| (x * 255.0).round()).map(|x| format!("{x:.0}"));
        let _ = writeln!(
            out,
            "{},{} {} {} {:.1}%",
            i % grid,
            i / grid,
            rgb(*c).join("/"),
            rgb(*r).join("/"),
            s * 100.0
        );
    }
    let worst = shifts.iter().copied().fold(0.0f32, f32::max);
    #[allow(clippy::cast_precision_loss)] // a square count
    let mean = shifts.iter().sum::<f32>() / shifts.len() as f32;
    let _ = writeln!(
        out,
        "palette {grid}x{grid}: worst shift {:.1}%, mean {:.2}%",
        worst * 100.0,
        mean * 100.0
    );
    Ok(out)
}

/// The largest channel's difference over the first colour's brightness.
fn shift(c: [f32; 3], r: [f32; 3]) -> f32 {
    let d = (0..3).map(|i| (r[i] - c[i]).abs()).fold(0.0f32, f32::max);
    d / crate::lum(c).max(0.02)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) {
        let file = std::fs::File::create(path).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(file), w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let mut wr = e.write_header().unwrap();
        let data: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .flat_map(|(x, y)| f(x, y))
            .collect();
        wr.write_image_data(&data).unwrap();
    }

    #[test]
    fn squares_that_keep_their_colour_shift_nothing_and_a_changed_one_shows() {
        let dir = std::env::temp_dir().join(format!("light-infer-palette-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.png"), dir.join("b.png"));
        write(&a, 8, 8, |_, _| [100, 120, 140]);
        // Shading moved within the top-left square (its average stays); the bottom-right one
        // is brighter.
        write(&b, 8, 8, |x, y| match (x < 4, y < 4) {
            (true, true) if (x + y) % 2 == 0 => [90, 110, 130],
            (true, true) => [110, 130, 150],
            (false, false) => [150, 170, 190],
            _ => [100, 120, 140],
        });
        let r = compare(&a, &b, 2).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let lines: Vec<&str> = r.lines().collect();
        assert_eq!(lines[1], "0,0 100/120/140 100/120/140 0.0%");
        assert!(lines[4].starts_with("1,1 100/120/140 150/170/190 "), "{r}");
        assert!(r.contains("palette 2x2: worst shift 42."), "{r}");
    }
}
