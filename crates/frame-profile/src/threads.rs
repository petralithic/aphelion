//! A process's threads and their CPU times, through proc_pidinfo (macOS). No task port is
//! needed for a process of the same user. The ids are the 64-bit thread ids
//! (`pthread_threadid_np`) the spike sampler records and the game's `[hosttid]` lines print.

// <sys/proc_info.h>: thread ids of a process, and one thread's info by its 64-bit id.
const PROC_PIDLISTTHREADIDS: i32 = 28;
const PROC_PIDTHREADID64INFO: i32 = 15;

pub struct Thread {
    pub id: u64,
    pub name: String,
    /// CPU time so far, in ns.
    pub user: u64,
    pub system: u64,
}

/// Every thread of `pid` with its CPU times. Threads that exit between the list and the
/// read are left out.
pub fn threads(pid: i32) -> Vec<Thread> {
    let mut ids = vec![0u64; 4096];
    // SAFETY: the buffer is valid for the byte length passed; the kernel writes at most that.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDLISTTHREADIDS,
            0,
            ids.as_mut_ptr().cast(),
            (ids.len() * 8) as i32,
        )
    };
    if bytes <= 0 {
        return Vec::new();
    }
    ids.truncate(bytes as usize / 8);
    ids.into_iter().filter_map(|id| thread(pid, id)).collect()
}

/// One thread of `pid` by its 64-bit id, or `None` if it (or the process) is gone.
pub fn thread(pid: i32, id: u64) -> Option<Thread> {
    let mut info: libc::proc_threadinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_threadinfo>() as i32;
    // SAFETY: `info` is a plain C struct of exactly `size` bytes.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDTHREADID64INFO,
            id,
            (&raw mut info).cast(),
            size,
        )
    };
    (n == size).then(|| {
        let name: Vec<u8> = info
            .pth_name
            .iter()
            .take_while(|&&c| c != 0)
            .map(|&c| c as u8)
            .collect();
        Thread {
            id,
            name: String::from_utf8_lossy(&name).into_owned(),
            user: info.pth_user_time,
            system: info.pth_system_time,
        }
    })
}

/// The process's main thread: thread ids only grow, so it's the lowest. The game runs its
/// primary PPU thread (the gameplay loop) on the process's main thread, so this is the main
/// game thread when the log has no `PPU main thread` line (builds before that line, such as
/// br4: its lowest id, 48954449, ran 98.8% of a core in a route while the first logged
/// thread, the RSX walker, was 48954508).
pub fn process_main_tid(pid: i32) -> Option<u64> {
    threads(pid).iter().map(|t| t.id).min()
}

/// The game's main PPU thread id from its log: the `[hosttid] <tid> PPU main thread` line
/// the runtime prints when that thread starts (the thread `frame-phases` finds by its
/// samples reaching the gameplay loop).
pub fn ppu_main_tid(game_log: &str) -> Option<u64> {
    game_log.lines().find_map(|l| {
        let (tid, role) = l.strip_prefix("[hosttid] ")?.split_once(' ')?;
        (role.trim() == "PPU main thread").then(|| tid.parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_tid_from_log() {
        let log = "x\n[hosttid] 77 rsx backend worker\n[hosttid] 1234567 PPU main thread\n";
        assert_eq!(ppu_main_tid(log), Some(1_234_567));
        assert_eq!(
            ppu_main_tid("[hosttid] 5 rsx frame clock / FIFO walker\n"),
            None
        );
    }

    #[test]
    fn own_threads_read() {
        let mut me = 0u64;
        // SAFETY: writes the calling thread's id into `me`.
        unsafe { libc::pthread_threadid_np(0, &mut me) };
        let pid = std::process::id() as i32;
        assert!(threads(pid).iter().any(|t| t.id == me));
        // A thread started now has a higher id than the process's main thread.
        let later = std::thread::spawn(|| {
            let mut id = 0u64;
            // SAFETY: as above.
            unsafe { libc::pthread_threadid_np(0, &mut id) };
            std::thread::sleep(std::time::Duration::from_millis(50));
            id
        });
        let main = process_main_tid(pid).unwrap();
        assert!(main <= me && main < later.join().unwrap());
        let t = thread(pid, me).unwrap();
        assert!(t.user + t.system > 0);
    }
}
