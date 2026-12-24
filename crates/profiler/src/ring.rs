//! The sample ring the signal handler writes and the report reads.
//!
//! A slot is 16 bytes: the ticket sits where padding would be. `tid` is both the published
//! owner and a non-blocking claim (-1 means busy), so a signal never waits for a reader or
//! writer it may have interrupted: it gives up on that slot instead.

use std::alloc::{Layout, alloc_zeroed};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

#[repr(C)]
pub struct Slot {
    pc: UnsafeCell<u64>,
    tid: AtomicI32,
    ticket: UnsafeCell<u32>,
}

const _: () = assert!(size_of::<Slot>() == 16);

// pc and ticket are only touched by whoever holds the claim (tid swapped to -1).
unsafe impl Sync for Slot {}

/// A published sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub pc: u64,
    pub tid: i32,
    pub ticket: u32,
}

impl Slot {
    /// Writes a sample unless someone holds the slot right now (then it is dropped).
    pub fn publish(&self, ticket: u32, pc: u64, tid: i32) -> bool {
        if self.tid.swap(-1, Ordering::Acquire) == -1 {
            return false;
        }
        // SAFETY: the swap above claimed the slot.
        unsafe {
            *self.pc.get() = pc;
            *self.ticket.get() = ticket;
        }
        self.tid.store(tid, Ordering::Release);
        true
    }

    /// The sample published under `ticket`, if it is still there. Empty slots and tickets
    /// overwritten or claimed but not yet published are skipped, also when the 32-bit ticket
    /// counter wraps.
    pub fn read(&self, ticket: u32) -> Option<Sample> {
        let tid = self.tid.swap(-1, Ordering::Acquire);
        if tid == -1 {
            return None;
        }
        // SAFETY: the swap above claimed the slot.
        let (pc, published) = unsafe { (*self.pc.get(), *self.ticket.get()) };
        self.tid.store(tid, Ordering::Release);
        if tid <= 0 || published != ticket {
            return None;
        }
        Some(Sample {
            pc,
            tid,
            ticket: published,
        })
    }
}

/// A power-of-two number of slots and the ticket counter that hands them out.
pub struct Ring {
    slots: Box<[Slot]>,
    next: AtomicU32,
}

impl Ring {
    /// A zeroed ring of `cap` slots (a power of two); None if the memory isn't there.
    pub fn zeroed(cap: usize) -> Option<Ring> {
        assert!(cap.is_power_of_two() && cap <= 1 << 31);
        let layout = Layout::array::<Slot>(cap).ok()?;
        // SAFETY: an all-zero Slot is valid (pc 0, tid 0, ticket 0); the layout is the slice's.
        let p = unsafe { alloc_zeroed(layout) }.cast::<Slot>();
        if p.is_null() {
            return None;
        }
        let slots = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(p, cap)) };
        Some(Ring {
            slots,
            next: AtomicU32::new(0),
        })
    }

    fn slot(&self, ticket: u32) -> &Slot {
        &self.slots[ticket as usize & (self.slots.len() - 1)]
    }

    /// Takes the next ticket and records a sample in its slot. Safe in a signal handler: no
    /// locks, no allocation.
    pub fn record(&self, pc: u64, tid: i32) {
        let ticket = self.next.fetch_add(1, Ordering::Relaxed);
        self.slot(ticket).publish(ticket, pc, tid);
    }

    /// The ticket the next sample gets: samples so far, modulo 2^32.
    pub fn tickets(&self) -> u32 {
        self.next.load(Ordering::Relaxed)
    }

    pub fn capacity(&self) -> u32 {
        self.slots.len() as u32
    }

    /// The samples of tickets `from` up to `to` that are still in the ring.
    pub fn read(&self, from: u32, to: u32) -> impl Iterator<Item = Sample> + '_ {
        let n = to.wrapping_sub(from);
        (0..n).filter_map(move |k| {
            let t = from.wrapping_add(k);
            self.slot(t).read(t)
        })
    }

    #[cfg(test)]
    pub(crate) fn hold(&self, ticket: u32) -> i32 {
        self.slot(ticket).tid.swap(-1, Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn release(&self, ticket: u32, tid: i32) {
        self.slot(ticket).tid.store(tid, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn publish_then_read() {
        let r = Ring::zeroed(8).unwrap();
        r.record(0x1000, 7);
        r.record(0x2000, 9);
        let got: Vec<_> = r.read(0, 2).collect();
        assert_eq!(
            got,
            [
                Sample {
                    pc: 0x1000,
                    tid: 7,
                    ticket: 0
                },
                Sample {
                    pc: 0x2000,
                    tid: 9,
                    ticket: 1
                }
            ]
        );
    }

    #[test]
    fn empty_and_overwritten_slots_are_skipped() {
        let r = Ring::zeroed(4).unwrap();
        assert_eq!(r.read(0, 4).count(), 0);
        for i in 0..6 {
            r.record(i, 5);
        }
        // Tickets 0 and 1 were overwritten by 4 and 5.
        let got: Vec<u32> = r.read(0, 6).map(|s| s.ticket).collect();
        assert_eq!(got, [2, 3, 4, 5]);
    }

    #[test]
    fn held_slot_drops_the_sample_and_the_read() {
        let r = Ring::zeroed(4).unwrap();
        r.record(1, 3);
        let tid = r.hold(0);
        assert_eq!(tid, 3);
        assert_eq!(r.read(0, 1).count(), 0);
        assert!(!r.slot(4).publish(4, 2, 3));
        r.release(0, tid);
        assert_eq!(r.read(0, 1).next().unwrap().pc, 1);
    }

    #[test]
    fn wrapping_tickets() {
        let r = Ring::zeroed(4).unwrap();
        r.next.store(u32::MAX - 1, Ordering::Relaxed);
        for i in 0..4 {
            r.record(100 + i, 2);
        }
        let got: Vec<u64> = r.read(u32::MAX - 1, 2).map(|s| s.pc).collect();
        assert_eq!(got, [100, 101, 102, 103]);
    }

    /// Writers and readers at once on a small ring: a read never returns a torn sample.
    #[test]
    fn no_torn_reads() {
        let r = Arc::new(Ring::zeroed(16).unwrap());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writers: Vec<_> = (1..=4)
            .map(|tid| {
                let r = r.clone();
                std::thread::spawn(move || {
                    for _ in 0..200_000 {
                        let t = r.next.fetch_add(1, Ordering::Relaxed);
                        r.slot(t).publish(t, (u64::from(t) << 32) | tid as u64, tid);
                    }
                })
            })
            .collect();
        let reader = {
            let (r, stop) = (r.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut seen = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let to = r.tickets();
                    for s in r.read(to.wrapping_sub(16), to) {
                        assert_eq!(s.pc, (u64::from(s.ticket) << 32) | s.tid as u64);
                        seen += 1;
                    }
                }
                seen
            })
        };
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
    }
}
