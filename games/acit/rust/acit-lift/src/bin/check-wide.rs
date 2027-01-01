//! Lists the jobs' kernels that lost their vector instructions, in a built engine library.
//!
//!     check-wide LIBRARY
//!
//! LIBRARY is the x86-64 library the game links: `libaphelion_engine.a`, under
//! `aphelion-engine/<target>/release` in the game's build folder.
//!
//! `simd::wide!` gives a kernel the instructions past SSE2. A function or closure of the kernel
//! that isn't inlined into it has none of them, and calls a function for each shuffle, fma and
//! compare (crates/engine/src/jobs/simd.rs). This prints every such function with its calls, the
//! most first, and fails if there is one.

use object::read::archive::ArchiveFile;
use object::{File, Object, ObjectSection, ObjectSymbol, RelocationTarget};
use std::collections::BTreeMap;
use std::process::ExitCode;

/// The mangled names of `core::arch`'s modules for what a kernel uses past SSE2.
const PAST_SSE2: [&str; 6] = [
    "3x865ssse3",
    "3x865sse41",
    "3x865sse42",
    "3x863fma",
    "3x863avx",
    "3x864avx2",
];

/// Whether `symbol` is a `core::arch` function a processor with only SSE2 can't run.
fn past_sse2(symbol: &str) -> bool {
    symbol
        .split_once("9core_arch")
        .is_some_and(|(_, rest)| PAST_SSE2.iter().any(|m| rest.starts_with(m)))
}

/// Whether `symbol` is code of the jobs, or a copy of the standard library's made for it.
fn of_the_jobs(symbol: &str) -> bool {
    symbol.contains("15aphelion_engine4jobs")
}

/// Adds the calls in `file` to `calls`, by the function they are in.
fn count(file: &File, calls: &mut BTreeMap<String, usize>) -> object::Result<()> {
    let mut starts: Vec<_> = file
        .symbols()
        .filter(|s| s.is_definition())
        .filter_map(|s| Some((s.section_index()?.0, s.address(), s.name().ok()?)))
        .collect();
    starts.sort_unstable();
    for section in file.sections() {
        for (at, relocation) in section.relocations() {
            let RelocationTarget::Symbol(to) = relocation.target() else {
                continue;
            };
            if !past_sse2(file.symbol_by_index(to)?.name()?) {
                continue;
            }
            let at = (section.index().0, section.address() + at);
            let next = starts.partition_point(|&(s, a, _)| (s, a) <= at);
            let Some(&(s, _, name)) = next.checked_sub(1).map(|i| &starts[i]) else {
                continue;
            };
            if s == at.0 && of_the_jobs(name) {
                *calls.entry(name.into()).or_default() += 1;
            }
        }
    }
    Ok(())
}

fn check(path: &str) -> Result<BTreeMap<String, usize>, Box<dyn std::error::Error>> {
    let data = std::fs::read(path)?;
    let (mut calls, mut jobs) = (BTreeMap::new(), false);
    for member in ArchiveFile::parse(&*data)?.members() {
        // The archive has other members than objects (import stubs, metadata).
        let Ok(file) = File::parse(member?.data(&*data)?) else {
            continue;
        };
        jobs |= file.symbols().any(|s| s.name().is_ok_and(of_the_jobs));
        count(&file, &mut calls)?;
    }
    if !jobs {
        return Err("no code of the jobs in it".into());
    }
    Ok(calls)
}

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: check-wide LIBRARY");
        return ExitCode::from(2);
    };
    let calls = match check(&path) {
        Ok(calls) => calls,
        Err(why) => {
            eprintln!("check-wide: {path}: {why}");
            return ExitCode::from(2);
        }
    };
    let mut calls: Vec<_> = calls.into_iter().collect();
    calls.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    for (name, n) in &calls {
        println!("{n:5} {name}");
    }
    if calls.is_empty() {
        println!("check-wide: every kernel is inlined");
        ExitCode::SUCCESS
    } else {
        println!("check-wide: {} functions outside simd::wide!", calls.len());
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ops_past_sse2_count() {
        let core = "_RNvNtNtNtCs37hdgs4l8Oh_4core9core_arch3x86";
        assert!(past_sse2(&format!("{core}5ssse316__mm_shuffle_epi8")));
        assert!(past_sse2(&format!("{core}3fma12__mm_fmadd_ps.llvm.1103")));
        assert!(!past_sse2(&format!("{core}4sse212__mm_add_epi32")));
        assert!(!past_sse2(&format!("{core}3sse10__mm_add_ps")));
        // A copy of `array::map` for a vector type names the type.
        assert!(!past_sse2(
            "_RINvMsm_4core5array9core_arch3x867___m128ij4_7try_map"
        ));
    }
}
