//! The record file's layout. The replay crate reads it, and its build script includes this file on
//! its own: linking the whole engine there needs the game's runtime.

/// `APHPPU`, then the format version.
pub const MAGIC: [u8; 8] = *b"APHPPU\x00\x01";
/// Bytes before the entry registers.
pub const HEADER: usize = 40;

/// A record's fixed header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The guest address of the recorded function.
    pub func: u32,
    /// `sizeof(ppu_context)` as the lift compiled it.
    pub ctx_size: u32,
    /// The host page size the recorder tracked pages at.
    pub page_size: u32,
    /// Indirect-call targets the call took.
    pub n_icall: u32,
    /// Pages the call touched, with their contents at entry.
    pub n_read: u32,
    /// Pages the call wrote, with their contents at exit.
    pub n_written: u32,
    /// How long the call took in the recording child, in ns (page faults included).
    pub run_ns: u64,
}

impl Header {
    pub fn to_bytes(self) -> [u8; HEADER] {
        let mut b = [0u8; HEADER];
        b[..8].copy_from_slice(&MAGIC);
        for (i, v) in [
            self.func,
            self.ctx_size,
            self.page_size,
            self.n_icall,
            self.n_read,
            self.n_written,
        ]
        .into_iter()
        .enumerate()
        {
            b[8 + 4 * i..12 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        b[32..40].copy_from_slice(&self.run_ns.to_le_bytes());
        b
    }

    pub fn parse(b: &[u8]) -> Option<Header> {
        if b.len() < HEADER || b[..8] != MAGIC {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes(b[8 + 4 * i..12 + 4 * i].try_into().unwrap());
        Some(Header {
            func: w(0),
            ctx_size: w(1),
            page_size: w(2),
            n_icall: w(3),
            n_read: w(4),
            n_written: w(5),
            run_ns: u64::from_le_bytes(b[32..40].try_into().unwrap()),
        })
    }

    /// The whole record's size.
    pub fn record_len(&self) -> usize {
        let ps = self.page_size as usize;
        HEADER
            + 2 * self.ctx_size as usize
            + 4 * self.n_icall as usize
            + (4 + ps) * (self.n_read + self.n_written) as usize
    }
}

/// One recorded call.
pub struct Record<'a> {
    pub head: Header,
    pub entry_ctx: &'a [u8],
    pub exit_ctx: &'a [u8],
    pub icalls: Vec<u32>,
    /// (guest address, contents at entry) of every page the call touched.
    pub read: Vec<(u32, &'a [u8])>,
    /// (guest address, contents at exit) of every page the call wrote.
    pub written: Vec<(u32, &'a [u8])>,
}

impl<'a> Record<'a> {
    pub fn parse(b: &'a [u8]) -> Option<Record<'a>> {
        let head = Header::parse(b)?;
        if b.len() != head.record_len() {
            return None;
        }
        let cs = head.ctx_size as usize;
        let ps = head.page_size as usize;
        let mut at = HEADER;
        let mut take = |n: usize| {
            let s = &b[at..at + n];
            at += n;
            s
        };
        let entry_ctx = take(cs);
        let exit_ctx = take(cs);
        let words = |s: &[u8]| -> Vec<u32> {
            s.as_chunks::<4>()
                .0
                .iter()
                .map(|c| u32::from_le_bytes(*c))
                .collect()
        };
        let icalls = words(take(4 * head.n_icall as usize));
        let mut pages = |n: u32| {
            let addrs = words(take(4 * n as usize));
            addrs.into_iter().map(|a| (a, take(ps))).collect::<Vec<_>>()
        };
        let read = pages(head.n_read);
        let written = pages(head.n_written);
        Some(Record {
            head,
            entry_ctx,
            exit_ctx,
            icalls,
            read,
            written,
        })
    }
}
