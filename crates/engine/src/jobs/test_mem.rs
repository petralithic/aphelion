//! Main memory for the jobs' tests.

use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, View};

use super::fields::LockMfc;

/// Main memory from 0 on, whose transfers are done at once, with the runtime's rule for a list: each
/// element starts on a new quadword.
pub struct Mem(pub Vec<u8>);

impl Mem {
    pub fn w(&self, at: u32) -> u32 {
        u32::from_be_bytes(self.0[at as usize..][..4].try_into().expect("four bytes"))
    }
    pub fn f(&self, at: u32) -> f32 {
        f32::from_bits(self.w(at))
    }
    pub fn set(&mut self, at: u32, words: &[u32]) {
        for (to, w) in self.0[at as usize..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(words)
        {
            *to = w.to_be_bytes();
        }
    }
    pub fn set_f(&mut self, at: u32, floats: &[f32]) {
        self.set(at, &floats.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
    }
}

impl Mfc for Mem {
    fn dma(&mut self, ls: &Ls, lsa: u32, ea: u32, size: u32, _: u32, c: u32) {
        let mut one = |lsa: u32, ea: u32, size: u32| {
            let there = &mut self.0[ea as usize..][..size as usize];
            if c & 0x40 == 0 {
                there.copy_from_slice(&ls.bytes_at(lsa, size as usize));
                return;
            }
            for (i, b) in there.iter().enumerate() {
                let at = (lsa as usize + i) & (LS_SIZE - 1);
                // SAFETY: masked into the test's local store, which `ls` views.
                unsafe { *ls.as_ptr().cast_mut().add(at) = *b };
            }
        };
        if c & 4 == 0 {
            return one(lsa, ea, size);
        }
        let mut to = lsa & !15;
        for e in (ea..ea + size).step_by(8) {
            let (n, ea) = (ls.w(e) & 0x7FFF, ls.w(e + 4));
            one(to | (ea & 15), ea, n);
            to += n.next_multiple_of(16);
        }
    }
    fn wait_all(&mut self, _: u32) {}
    fn view(&mut self, _: &Ls, ea: u32, size: u32) -> Option<View> {
        let there = &self.0[ea as usize..][..size as usize];
        // SAFETY: the test's own memory, which outlives its job.
        Some(unsafe { View::new(there.as_ptr(), size) })
    }
}

impl LockMfc for Mem {
    fn atomic_stat(&mut self) -> u32 {
        0
    }
    fn clock(&mut self) -> u32 {
        0
    }
}
