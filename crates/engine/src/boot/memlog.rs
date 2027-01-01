//! `[mem]` once a minute (Windows): what a long session holds. The process's private bytes,
//! working set and OS handles (a host leak shows as a climb), the lines SPU reservations have
//! marked for the PPU's locked store path (`spu::coherency` never unmarks them) with the rate of
//! writes into them, and the Vulkan image pool's live bytes against its blocks (fragmentation).

use std::ffi::{c_uint, c_ulong};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

unsafe extern "C" {
    static g_spu_coh_lines: c_ulong;
    static g_spu_coh_writes: c_ulong;
    static g_ppu_coh_stores: c_ulong;
    fn rsx_vk_pool_stats(live: *mut u64, cap: *mut u64, blocks: *mut c_uint);
}

#[derive(Default)]
pub struct MemLog {
    t0: u64,
    last: u64,
    writes: c_ulong,
    stores: c_ulong,
}

/// The counters, read without a lock (the runtime bumps them unsynchronized; a torn count
/// only skews one line's rate).
fn counters() -> (c_ulong, c_ulong, c_ulong) {
    // SAFETY: plain reads of the runtime's counters.
    unsafe {
        (
            (&raw const g_spu_coh_lines).read_volatile(),
            (&raw const g_spu_coh_writes).read_volatile(),
            (&raw const g_ppu_coh_stores).read_volatile(),
        )
    }
}

impl MemLog {
    /// Once a pass of the frame clock, at `now_us`.
    #[allow(clippy::cast_precision_loss)]
    pub fn pass(&mut self, now_us: u64) {
        let (lines, w, pw) = counters();
        if self.t0 == 0 {
            (self.t0, self.last, self.writes, self.stores) = (now_us.max(1), now_us, w, pw);
            return;
        }
        if now_us - self.last < 60_000_000 {
            return;
        }
        let secs = (now_us - self.last) as f64 / 1e6;
        self.last = now_us;
        // SAFETY: plain queries about this process into structs of the sizes passed.
        let (pm, handles, live, cap, blocks) = unsafe {
            let mut pm: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            pm.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&raw mut pm).cast::<PROCESS_MEMORY_COUNTERS>(),
                pm.cb,
            );
            let mut handles = 0u32;
            GetProcessHandleCount(GetCurrentProcess(), &raw mut handles);
            let (mut live, mut cap, mut blocks) = (0u64, 0u64, 0u32);
            rsx_vk_pool_stats(&raw mut live, &raw mut cap, &raw mut blocks);
            (pm, handles, live, cap, blocks)
        };
        let ppu = f64::from(pw.wrapping_sub(self.stores));
        let spu = f64::from(w.wrapping_sub(self.writes)) - ppu;
        super::sys::elog!(
            "[mem] {} min: private {} MB, working set {} MB, {handles} handles; SPU-reserved lines {lines} (PPU stores into them {:.0}/s, SPU atomic commits {:.0}/s); image pool {} of {} MB live in {blocks} blocks",
            (now_us - self.t0) / 60_000_000,
            pm.PrivateUsage >> 20,
            pm.WorkingSetSize >> 20,
            ppu / secs,
            spu / secs,
            live >> 20,
            cap >> 20
        );
        (self.writes, self.stores) = (w, pw);
    }
}
