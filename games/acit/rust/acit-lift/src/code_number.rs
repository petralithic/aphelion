//! Numbers the program keeps between its functions, which `[[boot.patch]]` may change with
//! `in_code = true`. The lifted code reads those from memory, but holds the instructions itself:
//! changing an instruction would silently do nothing. The function ranges can't tell the two
//! apart, as they run over such numbers, so this looks at what the code does with the word.

/// Checks that the word at `at` is such a number, in the segment `code` loaded at `base`:
///
/// - no instruction runs into it: before it comes an unconditional jump or return, and neither a
///   branch nor a function's address (`entry`) leads to a word from there up to it;
/// - some instruction loads it, from an address built with `lis`.
///
/// What this can't follow is refused.
pub fn check(code: &[u8], base: u32, at: u32, entry: impl Fn(u32) -> bool) -> Result<(), String> {
    let words = || code.as_chunks().0.iter().map(|&w| u32::from_be_bytes(w));
    let index = (at.wrapping_sub(base) / 4) as usize;
    let Some(last) = words().take(index).rposition(leaves) else {
        return Err("no function ends before it: an instruction".into());
    };
    let first = base + 4 * (last as u32 + 1);
    for (pc, word) in (base..).step_by(4).zip(words()) {
        if branch(pc, word).is_some_and(|to| (first..=at).contains(&to)) {
            return Err(format!("an instruction: the branch at {pc:#X} leads to it"));
        }
    }
    if let Some(to) = (first..=at).step_by(4).find(|&a| entry(a)) {
        return Err(format!("an instruction: a function starts at {to:#X}"));
    }
    let mut known = [None; 32];
    if words().any(|w| loads(w, &mut known).is_some_and(|(a, n)| a <= at && at + 4 <= a + n)) {
        return Ok(());
    }
    Err("no code found that loads it".into())
}

/// Whether nothing runs on past the instruction: b, blr, bctr.
fn leaves(word: u32) -> bool {
    word >> 26 == 18 && word & 1 == 0 || matches!(word, 0x4E80_0020 | 0x4E80_0420)
}

/// The target of b, bl, bc and bcl.
fn branch(pc: u32, word: u32) -> Option<u32> {
    let offset = match word >> 26 {
        18 => ((word & 0x03FF_FFFC) << 6).cast_signed() >> 6,
        16 => i32::from((word & 0xFFFC) as u16 as i16),
        _ => return None,
    };
    let from = if word & 2 == 0 { pc } else { 0 };
    Some(from.wrapping_add_signed(offset))
}

/// Follows the addresses `lis` and `addi` build in the registers; a load's address and size.
fn loads(word: u32, known: &mut [Option<u32>; 32]) -> Option<(u32, u32)> {
    let op = word >> 26;
    let (d, a) = ((word >> 21 & 31) as usize, (word >> 16 & 31) as usize);
    let low = i32::from(word as u16 as i16);
    let from = if a == 0 { Some(0) } else { known[a] };
    let (size, low) = match op {
        32 | 33 | 48 | 49 => (4, low),
        50 | 51 => (8, low),
        58 => (if word & 3 == 2 { 4 } else { 8 }, low & !3),
        _ => (0, low),
    };
    let load = from.map(|f| (f.wrapping_add_signed(low), size));
    match op {
        15 => known[d] = from.map(|f| f.wrapping_add((word & 0xFFFF) << 16)),
        14 => known[d] = from.map(|f| f.wrapping_add_signed(low)),
        12 | 13 => known[d] = known[a].map(|f| f.wrapping_add_signed(low)),
        // Stores, compares and float loads leave the registers alone, but for an updated base.
        10 | 11 | 36 | 38 | 44 | 48 | 50 | 52 | 54 | 59 | 63 => {}
        37 | 39 | 45 | 49 | 51 | 53 | 55 | 62 => known[a] = None,
        16 | 18 | 19 if word & 1 == 0 && !leaves(word) => {}
        16 | 18 | 19 => *known = [None; 32],
        _ => (known[d], known[a]) = (None, None),
    }
    load.filter(|_| size != 0)
}

#[cfg(test)]
mod tests {
    const BLR: u32 = 0x4E80_0020;
    const NOP: u32 = 0x6000_0000;

    fn at(code: &[u32], at: u32, entry: u32) -> Result<(), String> {
        let bytes: Vec<u8> = code.iter().flat_map(|w| w.to_be_bytes()).collect();
        super::check(&bytes, 0x1_0000, at, |a| a == entry)
    }

    /// A double at 0x10008 between two functions; the second loads it as Into the Nexus does.
    const CODE: [u32; 10] = [
        NOP,
        BLR,
        0x3F8B_4E81,
        0xC000_0000,
        0x3C60_0001, // lis r3, 1
        NOP,
        0x3063_0010, // addic r3, r3, 0x10
        0xC823_FFF8, // lfd f1, -8(r3)
        0x4800_0004, // b +4
        BLR,
    ];

    #[test]
    fn a_loaded_number_between_functions_passes() {
        at(&CODE, 0x1_0008, 0).unwrap();
        at(&CODE, 0x1_000C, 0).unwrap();
    }

    #[test]
    fn instructions_are_refused() {
        let no = |code: &[u32], a, entry, why: &str| {
            let e = at(code, a, entry).unwrap_err();
            assert!(e.contains(why), "{a:#X}: {e}");
        };
        no(&CODE, 0x1_0000, 0, "an instruction");
        no(&CODE, 0x1_0010, 0, "no code found");
        // In the body of the second function, and its last word, which a branch leads to.
        no(&CODE, 0x1_0018, 0, "no code found");
        no(&CODE, 0x1_0024, 0, "the branch at 0x10020");
        // The same word once a function starts there, or a call goes there, though it is loaded.
        no(&CODE, 0x1_0008, 0x1_0008, "a function starts at 0x10008");
        let mut code = CODE;
        code[8] = 0x4BFF_FFE9; // bl 0x10008
        no(&code, 0x1_0008, 0, "the branch at 0x10020");
        // Nothing loads it.
        code = CODE;
        code[7] = NOP;
        no(&code, 0x1_0008, 0, "no code found");
        // Its address is no longer sure.
        code = CODE;
        code[5] = 0x7C63_1A14; // add r3, r3, r3
        no(&code, 0x1_0008, 0, "no code found");
    }
}
