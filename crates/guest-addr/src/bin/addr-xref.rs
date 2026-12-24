//! `addr-xref USA_ELF OTHER_ELF ADDR...`: where another build of the game keeps each USA 1.00
//! address, from the two decrypted executables (never committed). How the 1.20 rows of
//! versions/BCUS98124-1.20-host-bindings.tsv were settled.
//!
//! A data address: every USA instruction run that reaches it (through the function's TOC, a
//! pool pointer loaded from it and a displacement, or a `lis`/low-half pair) is found again in
//! the other executable by its masked instructions (one unique place, at most one word
//! different), and the same computation there gives the other address. Each site votes; one
//! answer from many sites is the result. A code address: its masked 32-instruction window's
//! unique place in the other executable.

use std::collections::BTreeMap;
use std::process::ExitCode;

/// One executable's text words, its data segment and each function's TOC.
struct Image {
    text: Vec<u32>,
    text_va: u32,
    data: Vec<u8>,
    data_va: u32,
    toc: u32,
    /// OPD entries (function, TOC), by function.
    tocs: Vec<(u32, u32)>,
}

fn be(b: &[u8], o: usize, n: usize) -> Option<u64> {
    let s = b.get(o..o + n)?;
    Some(s.iter().fold(0, |a, &x| (a << 8) | u64::from(x)))
}

impl Image {
    fn load(path: &str) -> Result<Self, String> {
        let d = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let bad = || format!("{path}: not a PS3 ELF");
        let f = |o: usize, n: usize| be(&d, o, n).ok_or_else(bad);
        let phoff = f(0x20, 8)? as usize;
        let seg = |i: usize| -> Result<(usize, u32, usize), String> {
            let p = phoff + i * 0x38;
            Ok((
                f(p + 8, 8)? as usize,
                f(p + 16, 8)? as u32,
                f(p + 32, 8)? as usize,
            ))
        };
        let ((to, tv, tn), (dof, dv, dn)) = (seg(0)?, seg(1)?);
        let text = (0..tn / 4)
            .map(|i| f(to + 4 * i, 4).map(|w| w as u32))
            .collect::<Result<Vec<_>, _>>()?;
        let data = d.get(dof..dof + dn).ok_or_else(bad)?.to_vec();
        let word = |o: usize| be(&data, o, 4).map_or(0, |w| w as u32);
        let entry = f(0x18, 8)? as u32;
        let toc = word(entry.wrapping_sub(dv) as usize + 4);
        let in_text = |a: u32| a >= tv && ((a - tv) as usize) < tn && a.is_multiple_of(4);
        let in_data = |a: u32| a >= dv && ((a - dv) as usize) < dn;
        let mut tocs: Vec<(u32, u32)> = (0..dn / 8)
            .map(|k| (word(8 * k), word(8 * k + 4)))
            .filter(|&(fa, t)| in_text(fa) && in_data(t))
            .collect();
        tocs.sort_unstable();
        tocs.dedup_by_key(|x| x.0);
        Ok(Self {
            text,
            text_va: tv,
            data,
            data_va: dv,
            toc,
            tocs,
        })
    }

    fn word(&self, va: u32) -> Option<u32> {
        if va >= self.data_va
            && let Some(w) = be(&self.data, (va - self.data_va) as usize, 4)
        {
            return Some(w as u32);
        }
        let i = va.checked_sub(self.text_va)? as usize / 4;
        self.text.get(i).copied()
    }

    /// r2 for the instruction at index `i`: its function's TOC.
    fn r2(&self, i: usize) -> u32 {
        let va = self.text_va + 4 * i as u32;
        match self.tocs.partition_point(|x| x.0 <= va) {
            0 => self.toc,
            k => self.tocs[k - 1].1,
        }
    }

    /// The addresses and loaded words an instruction run starting at `i` computes (when `i`
    /// uses r2 or is a `lis`), following the registers it knows through 16 instructions.
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "PowerPC immediates"
    )]
    fn refs(&self, i: usize) -> Vec<u32> {
        let first = self.text[i];
        let (op0, ra0) = (first >> 26, (first >> 16) & 31);
        if !((matches!(op0, 14 | 32..=55 | 58) && ra0 == 2) || (op0 == 15 && ra0 == 0)) {
            return Vec::new();
        }
        let mut regs = [None::<u32>; 32];
        regs[2] = Some(self.r2(i));
        let mut out = Vec::new();
        for &w in self.text.iter().skip(i).take(16) {
            let op = w >> 26;
            let rd = ((w >> 21) & 31) as usize;
            let ra = ((w >> 16) & 31) as usize;
            let d = i32::from((w & 0xFFFF) as i16) as u32;
            let base = |regs: &[Option<u32>; 32]| if ra == 0 { Some(0) } else { regs[ra] };
            match op {
                14 => {
                    regs[rd] = base(&regs).map(|b| b.wrapping_add(d));
                    out.extend(regs[rd]);
                }
                15 => regs[rd] = base(&regs).map(|b| b.wrapping_add(d << 16)),
                24 => {
                    regs[ra] = regs[rd].map(|b| b | (w & 0xFFFF));
                    out.extend(regs[ra]);
                }
                32..=55 | 58 => {
                    let ea = regs[ra].map(|b| b.wrapping_add(if op == 58 { d & !3 } else { d }));
                    out.extend(ea);
                    if op == 32 || op == 33 {
                        regs[rd] = ea.and_then(|e| self.word(e));
                        out.extend(regs[rd]);
                    } else if matches!(op, 34..=35 | 40..=43 | 46 | 58) {
                        regs[rd] = None;
                    }
                    if op % 2 == 1 && op != 47 && ra != 0 {
                        regs[ra] = ea; // update forms
                    }
                }
                16 | 18 | 19 => break,
                10 | 11 => {}
                _ => {
                    regs[rd] = None;
                    regs[ra] = None;
                }
            }
        }
        out
    }
}

/// An instruction with what moves between builds masked out (as guest-addr's `check`).
const fn mask(w: u32) -> u32 {
    match w >> 26 {
        18 => w & 0xFC00_0003,
        14 | 15 | 24 | 25 | 32..=55 | 58 | 62 => w & 0xFFFF_0000,
        _ => w,
    }
}

/// The unique index where `pat` sits in `hay` with at most `slack` words different.
fn unique(pat: &[u32], hay: &[u32], slack: usize) -> Option<usize> {
    let mut found = None;
    // The last start is the one whose match ends at the last word.
    for j in 0..(hay.len() + 1).saturating_sub(pat.len()) {
        let mut miss = 0;
        for (p, h) in pat.iter().zip(&hay[j..]) {
            if p != h {
                miss += 1;
                if miss > slack {
                    break;
                }
            }
        }
        if miss <= slack {
            if found.is_some() {
                return None;
            }
            found = Some(j);
        }
    }
    found
}

#[allow(
    clippy::many_single_char_names,
    reason = "the two images and the address"
)]
fn data(u: &Image, v: &Image, vm: &[u32], x: u32) -> String {
    const W: usize = 24;
    const B: usize = 10;
    let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
    let (mut sites, mut matched) = (0, 0);
    for i in B..u.text.len().saturating_sub(W) {
        let ui = u.refs(i);
        let Some(k) = ui.iter().position(|&r| r == x) else {
            continue;
        };
        sites += 1;
        let pat: Vec<u32> = u.text[i - B..i - B + W].iter().map(|&w| mask(w)).collect();
        let Some(j) = unique(&pat, vm, 1) else {
            continue;
        };
        matched += 1;
        if let Some(&y) = v.refs(j + B).get(k) {
            *votes.entry(y).or_default() += 1;
        }
    }
    format!("{sites} sites, {matched} found again, votes {votes:X?}")
}

fn code(u: &Image, vm: &[u32], v: &Image, x: u32) -> String {
    const W: usize = 32;
    const B: usize = 12;
    let i = (x.wrapping_sub(u.text_va) / 4) as usize;
    let Some(win) = i.checked_sub(B).and_then(|s| u.text.get(s..s + W)) else {
        return "outside the text".into();
    };
    let pat: Vec<u32> = win.iter().map(|&w| mask(w)).collect();
    unique(&pat, vm, 2).map_or_else(
        || "no unique match".into(),
        |j| format!("code -> {:08X}", v.text_va + 4 * (j + B) as u32),
    )
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [usa, other, addrs @ ..] = args.as_slice() else {
        return Err("usage: addr-xref USA_ELF OTHER_ELF ADDR...".into());
    };
    let (u, v) = (Image::load(usa)?, Image::load(other)?);
    let vm: Vec<u32> = v.text.iter().map(|&w| mask(w)).collect();
    for a in addrs {
        let x =
            u32::from_str_radix(a.trim_start_matches("0x"), 16).map_err(|e| format!("{a}: {e}"))?;
        let what = if x < u.data_va {
            code(&u, &vm, &v, x)
        } else {
            data(&u, &v, &vm, x)
        };
        println!("{x:08X}: {what}");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("addr-xref: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_needs_one_place() {
        let hay = [1, 2, 3, 4, 1, 2, 9, 4, 5];
        assert_eq!(unique(&[3, 4, 1], &hay, 0), Some(2));
        assert_eq!(unique(&[1, 2, 3], &hay, 1), None); // also at 4 with one word different
        assert_eq!(unique(&[7, 7, 7], &hay, 0), None);
        assert_eq!(unique(&[4, 5], &hay, 0), Some(7)); // ends at the last word
        assert_eq!(unique(&[1, 2], &[1, 2, 3, 1, 2], 0), None); // twice, once at the end
        assert_eq!(unique(&[1, 2, 3], &[1, 2], 3), None);
    }

    #[test]
    fn masks_what_moves() {
        // lwz r9, 0x10(r2) and lwz r9, -0x20(r2): the same instruction once masked.
        assert_eq!(mask(0x8122_0010), mask(0x8122_FFE0));
        assert_ne!(mask(0x8122_0010), mask(0x8142_0010));
    }
}
