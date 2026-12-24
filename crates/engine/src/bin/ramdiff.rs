//! Finds game state in `APH_RAMDUMP` snapshots (crates/engine `ramdump.rs`).
//!
//! `ramdiff vary [--min X] [--max Y] [--limit N] RAM...`
//!   big-endian floats that stay finite in `[min, max]` in every snapshot, take at least three
//!   values, and both rise and fall somewhere in the series: a meter that fills and empties.
//! `ramdiff seq u32|u16|f32 V1,V2,... RAM...`
//!   addresses whose value in snapshot i is Vi (an ammo count set to known values).
//! `ramdiff peek u32|u16|f32 ADDR,ADDR,... RAM...`
//!   the values at the given hex guest addresses in each snapshot (to check a candidate).
//!
//! Output: one line per candidate, the guest address and its value in each snapshot.

use aphelion_engine::ramdump;
use std::path::PathBuf;
use std::process::ExitCode;

struct Snap {
    recs: Vec<(u32, Vec<u8>)>,
}

impl Snap {
    fn load(p: &std::path::Path) -> Result<Self, String> {
        let mut recs = ramdump::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        recs.sort_by_key(|r| r.0);
        Ok(Self { recs })
    }
    fn bytes(&self, ea: u32, n: usize) -> Option<&[u8]> {
        let i = self.recs.partition_point(|r| r.0 <= ea).checked_sub(1)?;
        let (s, d) = &self.recs[i];
        let o = (ea - s) as usize;
        d.get(o..o + n)
    }
    fn f32(&self, ea: u32) -> Option<f32> {
        self.bytes(ea, 4)
            .map(|b| f32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn val(&self, ea: u32, ty: Ty) -> Option<f64> {
        match ty {
            Ty::U32 => self
                .bytes(ea, 4)
                .map(|b| f64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))),
            Ty::U16 => self
                .bytes(ea, 2)
                .map(|b| f64::from(u16::from_be_bytes([b[0], b[1]]))),
            Ty::F32 => self.f32(ea).map(f64::from),
        }
    }
}

#[derive(Clone, Copy)]
enum Ty {
    U32,
    U16,
    F32,
}

/// Whether a series looks like a meter: at least three values, a rise and a fall.
fn meter_like(v: &[f32]) -> bool {
    let mut d: Vec<f32> = v.to_vec();
    d.sort_by(f32::total_cmp);
    d.dedup();
    let rise = v.windows(2).any(|w| w[1] > w[0]);
    let fall = v.windows(2).any(|w| w[1] < w[0]);
    d.len() >= 3 && rise && fall
}

fn run(args: &[String]) -> Result<(), String> {
    let mode = args
        .first()
        .ok_or("usage: ramdiff vary|seq|peek ...")?
        .as_str();
    if mode == "peek" {
        return peek(args);
    }
    let mut i = 1;
    let (mut min, mut max, mut limit) = (0.0f32, 1.5f32, 200usize);
    let mut ty = Ty::U32;
    let mut want: Vec<f64> = Vec::new();
    if mode == "seq" {
        ty = ty_of(args.get(1)).map_err(|e| format!("seq {e}"))?;
        want = args
            .get(2)
            .ok_or("seq needs values")?
            .split(',')
            .map(|s| s.parse().map_err(|_| format!("bad value {s}")))
            .collect::<Result<_, _>>()?;
        i = 3;
    }
    while i < args.len() && args[i].starts_with("--") {
        let v = args.get(i + 1).ok_or("flag needs a value")?;
        match args[i].as_str() {
            "--min" => min = v.parse().map_err(|_| "bad --min")?,
            "--max" => max = v.parse().map_err(|_| "bad --max")?,
            "--limit" => limit = v.parse().map_err(|_| "bad --limit")?,
            f => return Err(format!("unknown flag {f}")),
        }
        i += 2;
    }
    let files: Vec<PathBuf> = args[i..].iter().map(PathBuf::from).collect();
    if files.len() < 2 || (mode == "seq" && files.len() != want.len()) {
        return Err("need at least two snapshots (and one value per snapshot for seq)".into());
    }
    // Candidates from the first snapshot, then narrowed one snapshot at a time (two in memory).
    let first = Snap::load(&files[0])?;
    let step: u32 = if matches!(ty, Ty::U16) { 2 } else { 4 };
    let mut cand: Vec<(u32, Vec<f64>)> = Vec::new();
    for (s, d) in &first.recs {
        for o in (0..d.len().saturating_sub(step as usize - 1)).step_by(step as usize) {
            let ea = s + o as u32;
            let Some(v) = first.val(ea, if mode == "vary" { Ty::F32 } else { ty }) else {
                continue;
            };
            let keep = if mode == "vary" {
                v.is_finite() && v >= f64::from(min) && v <= f64::from(max)
            } else {
                v == want[0]
            };
            if keep {
                cand.push((ea, vec![v]));
            }
        }
    }
    drop(first);
    for (k, f) in files.iter().enumerate().skip(1) {
        let s = Snap::load(f)?;
        cand.retain_mut(|(ea, vals)| {
            let Some(v) = s.val(*ea, if mode == "vary" { Ty::F32 } else { ty }) else {
                return false;
            };
            let ok = if mode == "vary" {
                v.is_finite() && v >= f64::from(min) && v <= f64::from(max)
            } else {
                v == want[k]
            };
            vals.push(v);
            ok
        });
        eprintln!("after {}: {} candidates", f.display(), cand.len());
    }
    if mode == "vary" {
        cand.retain(|(_, v)| meter_like(&v.iter().map(|&x| x as f32).collect::<Vec<_>>()));
    }
    println!("{} candidates", cand.len());
    for (ea, v) in cand.iter().take(limit) {
        let s: Vec<String> = v.iter().map(|x| format!("{x:.3}")).collect();
        println!("{ea:08X} {}", s.join(" "));
    }
    Ok(())
}

fn ty_of(s: Option<&String>) -> Result<Ty, String> {
    match s.map(String::as_str) {
        Some("u32") => Ok(Ty::U32),
        Some("u16") => Ok(Ty::U16),
        Some("f32") => Ok(Ty::F32),
        _ => Err("needs u32, u16 or f32".into()),
    }
}

fn peek(args: &[String]) -> Result<(), String> {
    let ty = ty_of(args.get(1))?;
    let eas = args
        .get(2)
        .ok_or("peek needs addresses")?
        .split(',')
        .map(|a| {
            u32::from_str_radix(a.trim_start_matches("0x"), 16)
                .map_err(|_| format!("bad address {a}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut rows: Vec<Vec<String>> = vec![Vec::new(); eas.len()];
    for f in &args[3..] {
        let s = Snap::load(std::path::Path::new(f))?;
        for (row, &ea) in rows.iter_mut().zip(&eas) {
            row.push(
                s.val(ea, ty)
                    .map_or_else(|| "-".into(), |v| format!("{v:.3}")),
            );
        }
    }
    for (ea, row) in eas.iter().zip(rows) {
        println!("{ea:08X} {}", row.join(" "));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ramdiff: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::meter_like;

    #[test]
    fn a_meter_rises_and_falls() {
        assert!(meter_like(&[0.1, 0.5, 0.9, 0.3]));
        assert!(!meter_like(&[0.1, 0.5, 0.9, 1.0]));
        assert!(!meter_like(&[0.5, 0.5, 0.5]));
        assert!(!meter_like(&[0.0, 1.0, 0.0]));
    }
}
