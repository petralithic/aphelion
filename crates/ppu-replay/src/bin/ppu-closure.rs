//! ppu-closure RECOMP_DIR FUNC... : for each lifted PPU function (hex address), how many
//! lifted functions it can reach, how much source that is, and which runtime services
//! anything in that closure calls ([`lift::feat`]). Used to pick functions the replay
//! bench can record and replay (docs/replay-benchmarks.md): a closure that waits on another
//! thread (`spin`), reads the clock (`timebase`) or calls the firmware (`syscall`, `hle`)
//! can't be replayed exactly.

#[path = "../lift.rs"]
mod lift;

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(dir) = args.next().map(PathBuf::from) else {
        eprintln!("usage: ppu-closure RECOMP_DIR FUNC...");
        std::process::exit(2);
    };
    let t = std::time::Instant::now();
    let l = lift::Lift::index(&dir).unwrap_or_else(|e| {
        eprintln!("{}: {e}", dir.display());
        std::process::exit(1)
    });
    eprintln!(
        "indexed {} functions in {} files, {:.1} s",
        l.funcs.len(),
        l.files.len(),
        t.elapsed().as_secs_f64()
    );
    for a in args {
        let Ok(addr) =
            u32::from_str_radix(a.trim_start_matches("func_").trim_start_matches("0x"), 16)
        else {
            eprintln!("{a}: not a hex address");
            continue;
        };
        let Some(f) = l.funcs.get(&addr) else {
            println!("{addr:08X}: not a lifted function");
            continue;
        };
        let c = l.closure([addr]);
        let bytes: usize = c.iter().map(|x| l.funcs[x].end - l.funcs[x].start).sum();
        let mut all = 0;
        let mut who: Vec<String> = Vec::new();
        for x in &c {
            let g = l.funcs[x].feat;
            all |= g;
            if g != 0 && who.len() < 8 {
                who.push(format!("{x:08X}:{}", lift::feat::names(g)));
            }
        }
        println!(
            "{addr:08X}: own {} | closure {} funcs, {} KB, {} | {}",
            lift::feat::names(f.feat),
            c.len(),
            bytes >> 10,
            lift::feat::names(all),
            who.join(" ")
        );
    }
}
