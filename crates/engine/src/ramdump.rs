//! `APH_RAMDUMP=<dir>` (test only): guest memory snapshots on request, for finding game state
//! (which weapon, its ammo, the Sonic Eruptor's meter) by diffing two or more moments.
//!
//! When `<dir>/req` appears, the guest memory the game has touched in `0x00010000..0x40000000`
//! goes to `<dir>/ram_<n>.bin` as records `<ea u32 LE><len u32 LE><bytes>`, one per run of
//! pages, and `req` is removed. The present loop calls [`aph_ramdump_poll`] every frame; with the
//! variable unset that is one cached check. Off Windows the arena is one lazily backed mapping,
//! so "touched" is `mincore`'s resident pages: a page never written reads as zeros and costs
//! nothing to leave out. On Windows it is the committed pages, as `VirtualQuery` reports them.
//! `ramdiff` (`src/bin/ramdiff.rs`) reads the files.

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The guest range a snapshot covers: the image, the heap and user memory (not RSX memory).
pub const LO: u32 = 0x0001_0000;
pub const HI: u32 = 0x4000_0000;

/// Runs of `[start, end)` guest offsets from a per-page "touched" map of `[LO, HI)`, merged.
pub fn runs(pages: &[bool], page: u32) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (i, &t) in pages.iter().enumerate() {
        if !t {
            continue;
        }
        let s = LO + (i as u32) * page;
        let e = s + page;
        match out.last_mut() {
            Some(last) if last.1 == s => last.1 = e,
            _ => out.push((s, e)),
        }
    }
    out
}

/// Writes one snapshot of `ranges` of the arena at `base` to `path`; returns the bytes written.
///
/// # Safety
/// Every range must be readable memory of the arena at `base`.
pub unsafe fn write(base: *const u8, ranges: &[(u32, u32)], path: &Path) -> std::io::Result<u64> {
    let mut f = BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?);
    let mut total = 0u64;
    for &(s, e) in ranges {
        let len = e - s;
        f.write_all(&s.to_le_bytes())?;
        f.write_all(&len.to_le_bytes())?;
        // SAFETY: the caller's contract.
        let bytes = unsafe { std::slice::from_raw_parts(base.add(s as usize), len as usize) };
        f.write_all(bytes)?;
        total += u64::from(len);
    }
    f.flush()?;
    Ok(total)
}

/// Reads a snapshot back: its records, in file order.
pub fn read(path: &Path) -> std::io::Result<Vec<(u32, Vec<u8>)>> {
    let d = std::fs::read(path)?;
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= d.len() {
        let ea = u32::from_le_bytes(d[at..at + 4].try_into().unwrap_or_default());
        let len = u32::from_le_bytes(d[at + 4..at + 8].try_into().unwrap_or_default()) as usize;
        at += 8;
        if at + len > d.len() {
            break;
        }
        out.push((ea, d[at..at + len].to_vec()));
        at += len;
    }
    Ok(out)
}

#[cfg(unix)]
fn touched(base: *const u8) -> (Vec<bool>, u32) {
    let page = crate::guest_probe::host_page() as u32;
    let n = ((HI - LO) / page) as usize;
    let mut v = vec![0 as libc::c_char; n];
    // SAFETY: [LO, HI) of the arena is one mapping (boot/guest_vm.rs maps the whole 4 GB space), and `v`
    // has one byte per page of it.
    let r = unsafe {
        libc::mincore(
            base.add(LO as usize) as *mut libc::c_void,
            (HI - LO) as usize,
            v.as_mut_ptr().cast(),
        )
    };
    if r != 0 {
        return (Vec::new(), page);
    }
    (v.iter().map(|&b| b & 1 != 0).collect(), page)
}

#[cfg(windows)]
fn touched(base: *const u8) -> (Vec<bool>, u32) {
    #[repr(C)]
    struct Mbi {
        base: *mut core::ffi::c_void,
        alloc_base: *mut core::ffi::c_void,
        alloc_protect: u32,
        partition: u16,
        size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }
    #[allow(
        clashing_extern_declarations,
        reason = "prompts/host.rs declares it with its own Mbi of the same layout"
    )]
    unsafe extern "system" {
        fn VirtualQuery(a: *const core::ffi::c_void, m: *mut Mbi, n: usize) -> usize;
    }
    const COMMIT: u32 = 0x1000;
    const NOACCESS: u32 = 0x01;
    const GUARD: u32 = 0x100;
    let page = 4096u32;
    let mut v = vec![false; ((HI - LO) / page) as usize];
    let mut a = LO;
    while a < HI {
        // SAFETY: a plain query of this process's address space.
        let mut m: Mbi = unsafe { std::mem::zeroed() };
        if unsafe {
            VirtualQuery(
                base.add(a as usize).cast(),
                &mut m,
                std::mem::size_of::<Mbi>(),
            )
        } == 0
        {
            break;
        }
        let end = (m.base as usize + m.size)
            .saturating_sub(base as usize)
            .min(HI as usize) as u32;
        let end = if end <= a { HI } else { end };
        if m.state == COMMIT && m.protect & (NOACCESS | GUARD) == 0 {
            for p in (a - LO) / page..(end - LO) / page {
                v[p as usize] = true;
            }
        }
        a = end;
    }
    (v, page)
}

fn dir() -> Option<&'static PathBuf> {
    static D: OnceLock<Option<PathBuf>> = OnceLock::new();
    D.get_or_init(|| {
        std::env::var_os("APH_RAMDUMP")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
    .as_ref()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `void aph_ramdump_poll(const uint8_t* vm_base, uint32_t flip)`: takes a snapshot when
/// `$APH_RAMDUMP/req` exists, checking at most every 100 ms.
///
/// # Safety
/// `base` is the guest arena (`vm_base`), mapped over at least `[0, HI)`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_ramdump_poll(base: *const u8, flip: u32) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static N: AtomicU32 = AtomicU32::new(0);
    let Some(d) = dir() else { return };
    let now = now_ms();
    if now < NEXT.load(Ordering::Relaxed) {
        return;
    }
    NEXT.store(now + 100, Ordering::Relaxed);
    let req = d.join("req");
    if std::fs::remove_file(&req).is_err() {
        return;
    }
    let (pages, page) = touched(base);
    let r = runs(&pages, page);
    let out = d.join(format!("ram_{}.bin", N.fetch_add(1, Ordering::Relaxed)));
    // SAFETY: the runs are pages of the arena the OS reports as resident or committed.
    match unsafe { write(base, &r, &out) } {
        Ok(t) => eprintln!(
            "[ramdump] {}: {} MB in {} runs at flip {flip}",
            out.display(),
            t >> 20,
            r.len()
        ),
        Err(e) => eprintln!("[ramdump] {}: {e}", out.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_merge_neighbouring_pages() {
        let p = [true, true, false, true, false, false, true];
        assert_eq!(
            runs(&p, 0x1000),
            vec![
                (LO, LO + 0x2000),
                (LO + 0x3000, LO + 0x4000),
                (LO + 0x6000, LO + 0x7000)
            ]
        );
    }

    #[test]
    fn a_snapshot_reads_back() {
        let mem: Vec<u8> = (0..0x40u8).collect();
        // Fake an arena whose offset LO is mem[0]: base = mem - LO, only [LO, LO+0x40) touched.
        let base = mem.as_ptr().wrapping_sub(LO as usize);
        let path = std::env::temp_dir().join(format!("ramdump-test-{}.bin", std::process::id()));
        // SAFETY: both ranges lie inside `mem`.
        let n = unsafe { write(base, &[(LO, LO + 0x10), (LO + 0x20, LO + 0x30)], &path) }.unwrap();
        assert_eq!(n, 0x20);
        let back = read(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(
            back,
            vec![
                (LO, mem[..0x10].to_vec()),
                (LO + 0x20, mem[0x20..0x30].to_vec())
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn mincore_sees_written_pages_only() {
        let page = crate::guest_probe::host_page() as usize;
        // SAFETY: a private anonymous mapping this test owns.
        let p = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                4 * page,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        assert_ne!(p, libc::MAP_FAILED);
        // SAFETY: inside the mapping.
        unsafe { *(p as *mut u8).add(2 * page) = 1 };
        let mut v = [0 as libc::c_char; 4];
        // SAFETY: the mapping and one byte per page.
        assert_eq!(
            unsafe { libc::mincore(p, 4 * page, v.as_mut_ptr().cast()) },
            0
        );
        // SAFETY: unmapping what this test mapped.
        unsafe { libc::munmap(p, 4 * page) };
        assert_eq!(v.map(|b| b & 1), [0, 0, 1, 0]);
    }
}
