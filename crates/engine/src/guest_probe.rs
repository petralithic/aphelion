//! Whether guest memory can be read, without asking the kernel for the address-space map.
//!
//! The button prompts ([`crate::prompts`]) check every glyph record and HUD
//! picture they read, several times a second. Off Windows and Apple, `VirtualQuery` is the
//! runtime shim's: it opens `/proc/self/maps` and reads it from the top on every call, holding
//! the kernel's mmap lock, which every `mprotect` on any game thread then waits for. Android
//! measured that at 0.4 to 1.0 s a memory scan and a re-read six times a second through play;
//! desktop Linux ran the same shim. Here a host page is readable when the kernel can copy a byte
//! out of it: a one-byte write of it into a pipe, which fails with `EFAULT` (never a signal,
//! never a demand commit) for a page that is not. A scan reads the maps once ([`scan_ranges`]).
//!
//! The prompts use it on Linux and Android. It builds on every Unix so its tests run on the Mac
//! too.

use std::cell::Cell;

/// The host page size.
pub fn host_page() -> u64 {
    // SAFETY: sysconf has no preconditions.
    let v = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if v > 0 { v as u64 } else { 4096 }
}

/// A thread's probe pipe (read end, write end; -1 until opened), closed when the thread ends.
struct Pipe(Cell<[libc::c_int; 2]>);

impl Drop for Pipe {
    fn drop(&mut self) {
        for f in self.0.get() {
            if f >= 0 {
                // SAFETY: a descriptor this thread opened and nothing else holds.
                unsafe { libc::close(f) };
            }
        }
    }
}

thread_local! {
    static PIPE: Pipe = const { Pipe(Cell::new([-1, -1])) };
}

fn pipe() -> Option<[libc::c_int; 2]> {
    PIPE.with(|p| {
        let fd = p.0.get();
        if fd[0] >= 0 {
            return Some(fd);
        }
        let mut fd = [-1; 2];
        if !open_pipe(&mut fd) {
            return None;
        }
        p.0.set(fd);
        Some(fd)
    })
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn open_pipe(fd: &mut [libc::c_int; 2]) -> bool {
    // SAFETY: `fd` is two writable ints.
    unsafe { libc::pipe2(fd.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) == 0 }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn open_pipe(fd: &mut [libc::c_int; 2]) -> bool {
    // SAFETY: `fd` is two writable ints; then each is a descriptor this function owns.
    unsafe {
        if libc::pipe(fd.as_mut_ptr()) != 0 {
            return false;
        }
        for &f in fd.iter() {
            libc::fcntl(
                f,
                libc::F_SETFL,
                libc::fcntl(f, libc::F_GETFL) | libc::O_NONBLOCK,
            );
            libc::fcntl(f, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    true
}

fn errno() -> libc::c_int {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// Whether the host byte at `p` can be read. Any address can be passed: an unmapped or
/// protected one only makes the kernel's copy fail.
pub fn byte_readable(p: *const u8) -> bool {
    let Some([r, w]) = pipe() else { return false };
    for _ in 0..2 {
        // SAFETY: write() reads one byte at `p` in the kernel, which fails with EFAULT instead
        // of faulting when it is not readable; `w` is this thread's pipe.
        if unsafe { libc::write(w, p.cast(), 1) } == 1 {
            let mut c = 0u8;
            // SAFETY: one writable byte; `r` is this thread's pipe.
            unsafe { libc::read(r, (&raw mut c).cast(), 1) };
            return true;
        }
        if errno() != libc::EAGAIN {
            return false; // EFAULT: not readable
        }
        // A missed drain left the pipe full: empty it and try again.
        let mut junk = [0u8; 4096];
        // SAFETY: `junk` is writable for its length; `r` is this thread's pipe.
        while unsafe { libc::read(r, junk.as_mut_ptr().cast(), junk.len()) } > 0 {}
    }
    false
}

/// Whether guest page address `ga` (relative to `base`) can be read: below 4 GB and readable.
pub fn page_readable(base: *const u8, ga: u64) -> bool {
    ga < 1 << 32 && byte_readable(base.wrapping_add(ga as usize))
}

/// Whether guest `[ea, ea + n)` can be read: one probe a host page.
pub fn readable(base: *const u8, ea: u32, n: u32) -> bool {
    let pg = host_page();
    let end = u64::from(ea) + u64::from(n);
    if end > 1 << 32 {
        return false;
    }
    let mut a = u64::from(ea);
    while a < end {
        if !page_readable(base, a) {
            return false;
        }
        a = (a & !(pg - 1)) + pg;
    }
    true
}

/// Where the readable memory that holds guest `ea` ends: 0 when `ea` is not readable,
/// `0xFFFF_FFFF` when it runs to the top, and it stops looking 128 KB on (far enough for every
/// caller).
pub fn readable_end(base: *const u8, ea: u32) -> u32 {
    let pg = host_page();
    if !page_readable(base, u64::from(ea)) {
        return 0;
    }
    let mut a = (u64::from(ea) & !(pg - 1)) + pg;
    while a < 1 << 32 && a - u64::from(ea) < 0x20000 {
        if !page_readable(base, a) {
            return a as u32;
        }
        a += pg;
    }
    if a >= 1 << 32 { 0xFFFF_FFFF } else { a as u32 }
}

/// The readable guest ranges in `[lo, hi)` from the text of `/proc/self/maps` (in address
/// order), as guest offsets from `vb`; neighbouring mappings are merged (the write watch's
/// read-only runs and the writable pages around them are one piece of memory).
pub fn ranges_from_maps(maps: &str, vb: u64, lo: u32, hi: u32) -> Vec<(u32, u32)> {
    let (glo, ghi) = (vb + u64::from(lo), vb + u64::from(hi));
    let mut out: Vec<(u32, u32)> = Vec::new();
    for line in maps.lines() {
        let Some((range, rest)) = line.split_once(' ') else {
            continue;
        };
        let Some((a, b)) = range.split_once('-') else {
            continue;
        };
        let (Ok(a), Ok(b)) = (u64::from_str_radix(a, 16), u64::from_str_radix(b, 16)) else {
            continue;
        };
        if b <= a || b <= glo {
            continue;
        }
        if a >= ghi {
            break;
        }
        if !rest.starts_with('r') {
            continue;
        }
        let s = (a.max(glo) - vb) as u32;
        let e = (b.min(ghi) - vb) as u32;
        match out.last_mut() {
            Some(last) if last.1 == s => last.1 = e,
            _ => out.push((s, e)),
        }
    }
    out
}

/// [`ranges_from_maps`] of this process's `/proc/self/maps`, read once (empty where there is
/// none).
pub fn scan_ranges(base: *const u8, lo: u32, hi: u32) -> Vec<(u32, u32)> {
    std::fs::read_to_string("/proc/self/maps")
        .map(|m| ranges_from_maps(&m, base as u64, lo, hi))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A guest-like block: `pages` host pages mapped readable, the last `hole` of them made
    /// inaccessible, so probes past the readable part fail as they would in the game.
    struct Block {
        p: *mut u8,
        len: usize,
    }
    impl Block {
        fn new(pages: usize, hole: usize) -> Self {
            let len = pages * host_page() as usize;
            // SAFETY: an anonymous private mapping; checked below.
            let p = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANON,
                    -1,
                    0,
                )
            };
            assert_ne!(p, libc::MAP_FAILED);
            let p = p.cast::<u8>();
            let pg = host_page() as usize;
            // SAFETY: inside the mapping just made.
            assert_eq!(
                unsafe {
                    libc::mprotect(
                        p.add((pages - hole) * pg).cast(),
                        hole * pg,
                        libc::PROT_NONE,
                    )
                },
                0
            );
            Block { p, len }
        }
    }
    impl Drop for Block {
        fn drop(&mut self) {
            // SAFETY: the mapping `new` made.
            unsafe { libc::munmap(self.p.cast(), self.len) };
        }
    }

    #[test]
    fn probes_match_the_protection() {
        let pg = host_page() as u32;
        let b = Block::new(4, 1);
        assert!(page_readable(b.p, 0));
        assert!(page_readable(b.p, u64::from(3 * pg - 1)));
        assert!(!page_readable(b.p, u64::from(3 * pg)));
        assert!(!page_readable(b.p, 1 << 32));
        assert!(readable(b.p, 10, 3 * pg - 10));
        assert!(!readable(b.p, 10, 3 * pg - 9));
        assert!(!readable(b.p, u32::MAX, 2), "past 4 GB");
        assert_eq!(readable_end(b.p, 100), 3 * pg);
        assert_eq!(readable_end(b.p, 3 * pg + 5), 0);
        // Many probes keep the pipe drained.
        for _ in 0..100_000 {
            assert!(page_readable(b.p, 0));
        }
    }

    #[test]
    fn readable_end_stops_128_kb_on() {
        let pg = host_page() as usize;
        let pages = 0x40000 / pg + 2;
        let b = Block::new(pages, 1);
        let end = readable_end(b.p, 0);
        assert!(end >= 0x20000 && end < 0x20000 + pg as u32, "{end:#x}");
    }

    #[test]
    fn maps_text_to_merged_guest_ranges() {
        let vb = 0x7000_0000_0000u64;
        let maps = format!(
            "{:x}-{:x} r--p 00000000 00:00 0\n\
             {:x}-{:x} rw-p 00000000 00:00 0\n\
             {:x}-{:x} ---p 00000000 00:00 0\n\
             {:x}-{:x} rw-p 00000000 00:00 0 [anon]\n\
             {:x}-{:x} r-xp 00000000 00:00 0\n",
            vb - 0x1000,
            vb + 0x2000,
            vb + 0x2000,
            vb + 0x5000,
            vb + 0x5000,
            vb + 0x9000,
            vb + 0x9000,
            vb + 0xA000,
            vb + 0x5000_0000,
            vb + 0x5000_1000,
        );
        assert_eq!(
            ranges_from_maps(&maps, vb, 0x1000, 0x4000_0000),
            vec![(0x1000, 0x5000), (0x9000, 0xA000)]
        );
        assert!(ranges_from_maps("garbage\n", vb, 0, 1).is_empty());
    }
}
