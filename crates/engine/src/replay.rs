//! Recorded runs of SPU job functions, and their replay outside the game.
//!
//! A game run with `APH_RECORD` set ([`crate::record`]) writes, for a sample of each
//! recorded function's runs: the registers and local store at entry, every GET and PUT in
//! order (a GET with the bytes that arrived, a PUT with the bytes it wrote), and the
//! registers and local store at exit. Replaying a run gives the function the same entry
//! state and answers its GETs with the recorded bytes, so it does the same work as in the
//! game; its local store, kept registers and PUTs must then match the recorded ones exactly.
//! The benchmarks (benches/replay.rs here, crates/lifted-replay for the lifted C) time that.
//!
//! The files hold game data: they live outside the repository (docs/replay-benchmarks.md).
//!
//! File: [`MAGIC`], the job number and the format version as u32, then one record per run, each
//! a u32 length and then (all little-endian): the run's time in game (u64 ns), a reserved
//! u32, the 128 entry registers (four u32 each), the entry local store as ranges against the
//! file's base (the first run's entry local store; the first run's ranges are against zeros),
//! the transfers, the 128 exit registers, and the exit local store as ranges against the
//! entry, and (version 2) the channel reads. A range list is a u32 count, then per range its
//! offset and length (u32) and bytes; a transfer is a u8 (1 for a PUT), three pad bytes, LSA,
//! EA and length (u32), and bytes. The lock-line commands are transfers of their 128-byte line
//! (GETLLAR a GET, PUTLLC and PUTLLUC a PUT, whether or not the line was written). The channel
//! reads are a u32 count, then per read the channel and the value (u32): every read but the
//! tag ones, which a replay answers itself, so a replay answers atomic status, events and
//! mailboxes as the game did.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use perihelion_runtime::spu::float::Fpu;
use perihelion_runtime::spu::ls::{LS_SIZE, Ls, Mfc, View};
use perihelion_runtime::spu::private::ch::{RD_ATOMIC_STAT, RD_EVENT_STAT};

use crate::jobs::broad_cmd::Lane;
use crate::jobs::fields::{GETLLAR, LockMfc, PUTLLC};
use crate::jobs::{
    Dead, bp_ring, broad_static, caustics, cloth, dust, effects, groups, joints, moby_bounds,
    moby_prerender, particles, physics, record_sort, sea, shapes, skeleton, sound, tie_render, vtx,
    vtx_job, walkers, wavy_mesh, xform_consts,
};

pub const MAGIC: &[u8; 8] = b"APHREC01";
pub const VERSION: u32 = 2;

pub type Regs = [[u32; 4]; 128];

/// r0, r1, r3 and the callee-saved r80..r127: what every job function's caller keeps.
pub const KEPT: u128 = 0b1011 | (!0u128 << 80);

/// The recorded functions, numbered as the lifter's wrappers call the recorder
/// (games/acit/rust/acit-lift, `RECORDED`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// 429DE002 (job_B89800), the moby bounds batch function at 0x168.
    Bounds,
    /// 43F00602 (job_B63680), the transform-constant job's main function at 0x168.
    Xform,
    /// 4248D602 (job_B9B580), the broad-phase collision job's static query at 0x4B80.
    Collide,
    /// 4248D602 (job_B9B580), the broad-phase collision job's start at 0x6E0 with the update
    /// ring it ends in (0x3460): descriptor, scene block, object table restore and ring.
    BpStart,
    /// 4248D602 (job_B9B580), one update ring record: the handler 0x1D08.
    BpRing,
    /// 4248D602 (job_B9B580), one command: 0x1128 (handing it to the narrow phase through the
    /// control line, the broad query, publishing the work items).
    BpCmd,
    /// 43593402 (job_B8A980), the narrow phase's side of one command: 0xF830 (its callbacks
    /// on each work item, the result, the done bit).
    NpCmd,
    /// 42F58202 (job_B5A280), tie render: the whole job, its main function at 0x818.
    Tie,
    /// 430F5602 (job_B5FC80), moby prerender: the whole job, its main function at 0x14A0.
    Prerender,
    /// 42CE3A02 (job_AFA200), vertex transform: the whole job, its main function at 0x900.
    Vtx,
    /// 42CE3A02 (job_AFA200), the vertex loop at 0x120: fixed-point positions through a 4x4
    /// matrix, with clip flags.
    VtxXf,
    /// 42CE3A02 (job_AFA200), the triangle cull at 0x3D0: gathers each triangle's corners from
    /// 0x120's output and keeps the visible ones' indices.
    VtxCull,
    /// 43192002 (job_BA8800), the record sort: the whole job, its main function at 0x760.
    RecordSort,
    /// 43FB6402 (job_BA7C00), water caustics: the whole job, its main function at 0x818.
    Caustics,
    /// 43150E02 (job_B61B00), wavy meshes: the whole job, its main function at 0x15A8.
    WavyMesh,
    /// 4360B202 (job_B68E80), particles: the parent, whose own functions its modules call.
    Particles,
    /// 433D3602 (job_B39700), physics: the whole job, its main function at 0xB288.
    Physics,
    /// 43BAE602 (job_B87D00), moving parts: the whole job, its main function at 0x1380.
    Joints,
    /// 439E4A02 (job_B5E400), dust in the air: the whole job, its main function at 0xE50.
    Dust,
    /// 42A6E002 (job_BB3980), animation: the whole job, its main function at 0x3078.
    Skeleton,
    /// 437E5002 (job_B55980), cloth and other loose parts: the whole job, its main function at
    /// 0x3778.
    Cloth,
    /// 4346CE02 (job_BAEB80), blended shapes and moving textures: the whole job, its main function
    /// at 0x1DC8.
    Shapes,
    /// 431AFA02 (job_BA9700), effects with programs of their own: the whole job, its main function
    /// at 0x1E8.
    Effects,
    /// 43F5DC02 (job_B25480), physics groups: which bodies are solved together, the whole job, its
    /// main function at 0x5610.
    Groups,
    /// 4372FE02 (job_B18180), which way the things that walk go: the whole job, its main function at
    /// 0x4B58.
    MeshPair,
    /// 42061402 (job_B04E80), the sea (the game's igR2O): the whole job, its main function at
    /// 0x11E78.
    Sea,
    /// 435B1002 (spu_0001, nextsynth), the sound's voices: the whole job, entered at 0x4080.
    Synth,
    /// spu_0002 (lr1), the sound's reverb: the whole job, entered at 0x4080.
    Reverb,
}

impl Job {
    pub const ALL: [Job; 28] = [
        Job::Bounds,
        Job::Xform,
        Job::Collide,
        Job::BpStart,
        Job::BpRing,
        Job::BpCmd,
        Job::NpCmd,
        Job::Tie,
        Job::Prerender,
        Job::Vtx,
        Job::VtxXf,
        Job::VtxCull,
        Job::RecordSort,
        Job::Caustics,
        Job::WavyMesh,
        Job::Particles,
        Job::Physics,
        Job::Joints,
        Job::Dust,
        Job::Skeleton,
        Job::Cloth,
        Job::Shapes,
        Job::Effects,
        Job::Groups,
        Job::MeshPair,
        Job::Sea,
        Job::Synth,
        Job::Reverb,
    ];

    pub fn from_id(id: u32) -> Option<Job> {
        Self::ALL.get(id as usize).copied()
    }
    pub fn id(self) -> u32 {
        self as u32
    }
    /// The name `APH_RECORD` takes and the file's stem.
    pub fn name(self) -> &'static str {
        match self {
            Job::Bounds => "bounds",
            Job::Xform => "xform",
            Job::Collide => "collide",
            Job::BpStart => "bp-start",
            Job::BpRing => "bp-ring",
            Job::BpCmd => "bp-cmd",
            Job::NpCmd => "np-cmd",
            Job::Tie => "tie",
            Job::Vtx => "vtx",
            Job::VtxXf => "vtx-xf",
            Job::VtxCull => "vtx-cull",
            Job::RecordSort => "record-sort",
            Job::Caustics => "caustics",
            Job::WavyMesh => "wavy-mesh",
            Job::Particles => "particles",
            Job::Physics => "physics",
            Job::Joints => "joints",
            Job::Dust => "dust",
            Job::Skeleton => "skeleton",
            Job::Cloth => "cloth",
            Job::Shapes => "shapes",
            Job::Effects => "effects",
            Job::Groups => "groups",
            Job::MeshPair => "mesh-pair",
            Job::Sea => "sea",
            Job::Synth => "synth",
            Job::Reverb => "reverb",
            Job::Prerender => "prerender",
        }
    }
    /// The registers the caller relies on after the call, one bit each.
    pub fn kept(self) -> u128 {
        match self {
            // The transform job also leaves its last tag status in r2.
            Job::Xform => KEPT | 0b100,
            // 0x3460 keeps nothing of r3 after the update handler; the effects, the physics groups,
            // the walkers and the sea return nothing, and the sound's programs how long their first
            // and last steps took.
            Job::BpRing
            | Job::Effects
            | Job::Groups
            | Job::MeshPair
            | Job::Sea
            | Job::Synth
            | Job::Reverb => KEPT & !0b1000,
            // Physics returns nothing either. What it leaves in r3 is from the last helper it ran: the
            // copy of its settings when it takes no step, the heap's words before a step gave its
            // room back, or an address with old stack in its other words when it puts the
            // result. Nobody reads it: the exit code (0x10F78) leaves r3 alone, and the job
            // system, back at 0x3258, sets it on both ways on (0x2CB8, 0x3320) before it reads it.
            Job::Physics => KEPT & !0b1000,
            _ => KEPT,
        }
    }
    /// The part of local store the Rust kernel leaves as it was, for a run with these entry
    /// registers: its own stack frame, dead once it returns.
    pub fn dead(self, regs: &Regs) -> Dead {
        let r1 = regs[1][0];
        match self {
            Job::Tie => tie_render::dead(r1),
            Job::Prerender => moby_prerender::dead(r1),
            Job::WavyMesh => wavy_mesh::dead(r1),
            Job::Caustics => caustics::dead(r1),
            Job::RecordSort => record_sort::dead(r1),
            Job::Particles => particles::whole::dead(r1),
            Job::Physics => physics::native::dead(r1),
            Job::Joints => joints::dead(r1),
            Job::Shapes => shapes::dead(r1),
            Job::MeshPair => walkers::dead(r1),
            Job::Sea => sea::dead(r1),
            Job::Groups => groups::dead(r1),
            Job::Effects => effects::dead(r1),
            Job::Cloth => cloth::dead(r1),
            Job::Skeleton => skeleton::dead(r1),
            Job::Dust => dust::dead(r1),
            Job::Vtx => vtx_job::dead(r1),
            Job::Synth => return sound::synth::dead(r1),
            Job::Reverb => return sound::reverb::dead(r1),
            _ => 0..0,
        }
        .into()
    }
    pub fn file(self, dir: &Path) -> PathBuf {
        dir.join(format!("{}.aphrec", self.name()))
    }
}

/// Where recordings are read from: `APH_REPLAY_DIR`, else `APH_RECORD_DIR`, else
/// `aphelion-replay` in the system's temporary folder.
pub fn default_dir() -> PathBuf {
    for v in ["APH_REPLAY_DIR", "APH_RECORD_DIR"] {
        if let Some(d) = std::env::var_os(v) {
            return d.into();
        }
    }
    std::env::temp_dir().join("aphelion-replay")
}

/// Bytes of a loaded record: a slice of one shared store (the mapped recording, or a record's
/// own buffer), shared by all of that run's ranges and transfers, so a recording of millions
/// of small transfers is one allocation at most a run rather than one a transfer (which the
/// allocator kept after each job, so a full bench of every job held the earlier jobs' freed
/// blocks as well).
#[derive(Clone)]
pub struct Bytes {
    buf: Arc<Store>,
    // u32s keep a transfer at 32 bytes (a full tie recording loads millions of them).
    off: u32,
    len: u32,
}

/// What [`Bytes`] slice: heap bytes, or a whole recording mapped read-only, whose pages are
/// the file's own clean pages, so they don't count in the process's footprint and the kernel
/// can drop them under pressure.
enum Store {
    Heap(Box<[u8]>),
    Map(memmap2::Mmap),
}

impl std::ops::Deref for Store {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Heap(b) => b,
            Self::Map(m) => m,
        }
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        let off = self.off as usize;
        &self.buf[off..off + self.len as usize]
    }
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.len)
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(v: Vec<u8>) -> Self {
        Self {
            len: u32::try_from(v.len()).expect("a recorded range under 4 GiB"),
            buf: Arc::new(Store::Heap(v.into_boxed_slice())),
            off: 0,
        }
    }
}

/// Bytes at one local store offset.
#[derive(Clone, Debug)]
pub struct Range {
    pub off: u32,
    pub bytes: Bytes,
}

/// One GET or PUT.
#[derive(Clone, Debug)]
pub struct Xfer {
    pub put: bool,
    pub lsa: u32,
    pub ea: u32,
    pub data: Bytes,
}

// A full load holds millions of these (32 bytes on 64-bit hosts).
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Xfer>() == 32);

/// One recorded run.
#[derive(Clone)]
pub struct Run {
    /// Its place in the file, from 0.
    pub index: usize,
    /// How long it took in the game (whichever path ran it), in ns.
    pub game_ns: u64,
    /// The entry registers as recorded (128 quadwords, little-endian words): a slice of the
    /// mapped recording, so a loaded run doesn't hold them in its own memory
    /// ([`Run::entry_regs`]).
    pub entry_regs: Bytes,
    /// The entry local store against the recording's base.
    pub entry: Vec<Range>,
    pub xfers: Vec<Xfer>,
    /// The channel reads the replay answers (channel, value), in order.
    pub chans: Vec<(u32, u32)>,
    /// The exit registers, as `entry_regs` ([`Run::exit_reg`]).
    pub exit_regs: Bytes,
    /// The exit local store against the entry.
    pub exit: Vec<Range>,
}

/// Tells one [`Recording`] in memory from another. Its address can't: a recording dropped and the
/// next one read can have the same.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Id(u64);

impl Id {
    /// One no other recording has.
    #[allow(clippy::new_without_default, reason = "each is another")]
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// One job's recorded runs.
pub struct Recording {
    pub id: Id,
    pub job: Job,
    pub base: Box<[u8; LS_SIZE]>,
    pub runs: Vec<Run>,
}

impl Run {
    /// The entry registers.
    pub fn entry_regs(&self) -> Regs {
        std::array::from_fn(|r| {
            self.entry_regs
                .get(16 * r..16 * r + 16)
                .map_or([0; 4], quad)
        })
    }

    /// Register `r` at exit.
    pub fn exit_reg(&self, r: usize) -> [u32; 4] {
        quad(&self.exit_regs[16 * r..16 * r + 16])
    }
}

/// A quadword's four little-endian words.
fn quad(b: &[u8]) -> [u32; 4] {
    std::array::from_fn(|i| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap()))
}

/// Registers as a run holds them (the recording's encoding).
pub fn regs_bytes(r: &Regs) -> Bytes {
    let mut out = Vec::with_capacity(16 * 128);
    put_regs(&mut out, r);
    out.into()
}

impl Recording {
    /// The runs the job's Rust kernel takes ([`rust_takes`]), keeping their indices. It moves
    /// them out of this recording, so a full load isn't held twice.
    pub fn into_rust(mut self) -> Recording {
        let job = self.job;
        self.runs.retain(|r| rust_takes(job, &r.entry_regs()));
        self
    }
}

pub fn zeroed_ls() -> Box<[u8; LS_SIZE]> {
    vec![0u8; LS_SIZE].into_boxed_slice().try_into().unwrap()
}

// ---- Writing (the recorder) ----

/// The 16-byte blocks where `now` differs from `then`, as ranges.
pub fn diff(then: &[u8; LS_SIZE], now: &[u8; LS_SIZE]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (i, (a, b)) in then
        .as_chunks::<16>()
        .0
        .iter()
        .zip(now.as_chunks::<16>().0)
        .enumerate()
    {
        if a != b {
            let off = (i * 16) as u32;
            match out.last_mut() {
                Some((o, n)) if *o + *n == off => *n += 16,
                _ => out.push((off, 16)),
            }
        }
    }
    out
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_regs(out: &mut Vec<u8>, r: &Regs) {
    for q in r {
        for w in q {
            put_u32(out, *w);
        }
    }
}

fn put_ranges(out: &mut Vec<u8>, ranges: &[(u32, u32)], ls: &[u8; LS_SIZE]) {
    put_u32(out, ranges.len() as u32);
    for &(off, n) in ranges {
        put_u32(out, off);
        put_u32(out, n);
        out.extend_from_slice(&ls[off as usize..(off + n) as usize]);
    }
}

/// The file header.
pub fn header(job: Job) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    put_u32(&mut out, job.id());
    put_u32(&mut out, VERSION);
    out
}

/// One run as a record (its length first). `base` is the recording's base, or zeros for
/// the first run.
#[allow(clippy::too_many_arguments)] // one per part of the record, in file order
pub fn encode(
    game_ns: u64,
    base: &[u8; LS_SIZE],
    entry_regs: &Regs,
    entry_ls: &[u8; LS_SIZE],
    xfers: &[Xfer],
    chans: &[(u32, u32)],
    exit_regs: &Regs,
    exit_ls: &[u8; LS_SIZE],
) -> Vec<u8> {
    let mut out = vec![0; 4];
    out.extend_from_slice(&game_ns.to_le_bytes());
    put_u32(&mut out, 0);
    put_regs(&mut out, entry_regs);
    put_ranges(&mut out, &diff(base, entry_ls), entry_ls);
    put_u32(&mut out, xfers.len() as u32);
    for x in xfers {
        out.extend_from_slice(&[x.put as u8, 0, 0, 0]);
        put_u32(&mut out, x.lsa);
        put_u32(&mut out, x.ea);
        put_u32(&mut out, x.data.len() as u32);
        out.extend_from_slice(&x.data);
    }
    put_regs(&mut out, exit_regs);
    put_ranges(&mut out, &diff(entry_ls, exit_ls), exit_ls);
    put_u32(&mut out, chans.len() as u32);
    for &(ch, v) in chans {
        put_u32(&mut out, ch);
        put_u32(&mut out, v);
    }
    let n = (out.len() - 4) as u32;
    out[..4].copy_from_slice(&n.to_le_bytes());
    out
}

// ---- Reading ----

struct Cursor<'a>(&'a [u8]);

/// A [`Cursor`] over a run's shared buffer, handing out [`Bytes`] slices of it.
struct Shared<'a> {
    c: Cursor<'a>,
    buf: &'a Arc<Store>,
    /// Where the cursor's record ends in `buf`.
    end: usize,
}

impl Shared<'_> {
    fn bytes(&mut self, n: usize) -> io::Result<Bytes> {
        let big = || io::Error::new(io::ErrorKind::InvalidData, "recording over 4 GiB");
        let off = u32::try_from(self.end - self.c.0.len()).map_err(|_| big())?;
        let len = u32::try_from(n).map_err(|_| big())?;
        self.c.take(n)?;
        Ok(Bytes {
            buf: Arc::clone(self.buf),
            off,
            len,
        })
    }
    fn ranges(&mut self) -> io::Result<Vec<Range>> {
        let n = self.c.u32()?;
        let mut out = Vec::with_capacity((n as usize).min(self.c.0.len() / 8));
        for _ in 0..n {
            let off = self.c.u32()?;
            let len = self.c.u32()? as usize;
            if off as usize + len > LS_SIZE {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "range past LS"));
            }
            out.push(Range {
                off,
                bytes: self.bytes(len)?,
            });
        }
        Ok(out)
    }
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.0.len() < n {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "record cut short",
            ));
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

fn apply(ls: &mut [u8; LS_SIZE], ranges: &[Range]) {
    for r in ranges {
        let o = r.off as usize;
        ls[o..o + r.bytes.len()].copy_from_slice(&r.bytes);
    }
}

/// Reads a recording: every run, or with `sample` that many spread evenly over it (the
/// first, the last and the rest between, so a sample covers the whole game run).
///
/// It reads the record lengths first, skipping over the bodies, then parses only the picked
/// records. The file is mapped read-only and every range and transfer is a slice of
/// the mapping: its pages are the file's clean pages, which the kernel can drop and which
/// don't count in the process's footprint, so the load holds only the parsed runs (32 bytes
/// a transfer).
pub fn load(path: &Path, sample: Option<usize>) -> io::Result<Recording> {
    let bad = |m: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {m}", path.display()),
        )
    };
    let mut f = io::BufReader::new(std::fs::File::open(path)?);
    let size = f.get_ref().metadata()?.len();
    let mut head = [0u8; 16];
    f.read_exact(&mut head)?;
    let mut c = Cursor(&head);
    if c.take(8)? != MAGIC {
        return Err(bad("not a replay recording"));
    }
    let job = Job::from_id(c.u32()?).ok_or_else(|| bad("unknown job"))?;
    let version = c.u32()?;
    if !(1..=VERSION).contains(&version) {
        return Err(bad("other format version"));
    }
    // Every whole record first (its body's offset and length); a run cut short by the game's
    // exit is dropped, not an error.
    let mut bodies = Vec::new();
    let mut at = 16u64;
    while at + 4 <= size {
        let mut n = [0u8; 4];
        f.read_exact(&mut n)?;
        let n = u64::from(u32::from_le_bytes(n));
        if at + 4 + n > size {
            break;
        }
        bodies.push((at + 4, n as usize));
        f.seek_relative(n as i64)?;
        at += 4 + n;
    }
    let total = bodies.len();
    let picked: Vec<usize> = match sample {
        Some(k) if k < total && k > 1 => (0..k).map(|i| i * (total - 1) / (k - 1)).collect(),
        Some(1) if total > 0 => vec![0],
        _ => (0..total).collect(),
    };
    // The records are slices of the file mapped once (clean file pages, not the process's own
    // memory).
    // SAFETY: a read-only private mapping; a recording isn't rewritten while it's replayed.
    let map = Arc::new(Store::Map(unsafe { memmap2::Mmap::map(f.get_ref())? }));
    let mut base = zeroed_ls();
    let mut runs = Vec::with_capacity(picked.len());
    // Every pick starts with run 0, whose entry state is the base.
    for &index in &picked {
        let (off, n) = bodies[index];
        let start = usize::try_from(off).map_err(|_| bad("too big"))?;
        let end = start + n;
        let mut r = Shared {
            c: Cursor(&map[start..end]),
            buf: &map,
            end,
        };
        let game_ns = r.c.u64()?;
        r.c.u32()?;
        let entry_regs = r.bytes(16 * 128)?;
        let entry = r.ranges()?;
        let nx = r.c.u32()?;
        let mut xfers = Vec::with_capacity((nx as usize).min(r.c.0.len() / 16));
        for _ in 0..nx {
            let put = r.c.take(4)?[0] != 0;
            let (lsa, ea, len) = (r.c.u32()?, r.c.u32()?, r.c.u32()? as usize);
            xfers.push(Xfer {
                put,
                lsa,
                ea,
                data: r.bytes(len)?,
            });
        }
        let exit_regs = r.bytes(16 * 128)?;
        let exit = r.ranges()?;
        let mut chans = Vec::new();
        if version >= 2 {
            let n = r.c.u32()?;
            // The count is the file's: bound it by what's left (8 bytes a read).
            chans.reserve_exact((n as usize).min(r.c.0.len() / 8));
            for _ in 0..n {
                chans.push((r.c.u32()?, r.c.u32()?));
            }
        }
        if index == 0 {
            apply(&mut base, &entry);
        }
        runs.push(Run {
            index,
            game_ns,
            entry_regs,
            entry,
            xfers,
            chans,
            exit_regs,
            exit,
        });
    }
    Ok(Recording {
        id: Id::new(),
        job,
        base,
        runs,
    })
}

/// Whether the benchmarks run in full (`APH_REPLAY_FULL=1`: every recorded run checked and
/// timed, minutes) rather than quick (a sample of [`QUICK_RUNS`], seconds).
pub fn full() -> bool {
    std::env::var("APH_REPLAY_FULL").is_ok_and(|v| v == "1")
}

/// Runs a quick benchmark samples per job, spread over the recording. `APH_REPLAY_RUNS`
/// changes it.
pub const QUICK_RUNS: usize = 64;

/// A job's recording in `dir`, if there is one: every run with [`full`], else a sample.
pub fn load_job(dir: &Path, job: Job) -> Option<Recording> {
    let path = job.file(dir);
    if !path.exists() {
        return None;
    }
    let sample = (!full()).then(|| {
        std::env::var("APH_REPLAY_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(QUICK_RUNS)
    });
    match load(&path, sample) {
        Ok(r) if !r.runs.is_empty() => Some(r),
        Ok(_) => None,
        Err(e) => panic!("{}: {e}", path.display()),
    }
}

// ---- Replay ----

/// A Rust kernel as the replay calls it.
pub type Kernel = fn(&mut Ls, &mut Regs, &mut dyn LockMfc);

/// The Rust kernel for a recorded job, if it has one. A new kernel goes here, and both
/// replay benchmarks (this crate's and crates/lifted-replay) pick it up.
pub fn rust_kernel(job: Job) -> Option<Kernel> {
    match job {
        Job::Bounds => Some(|ls, gpr, mfc| moby_bounds::batch(ls, gpr, mfc, Fpu::current())),
        Job::Xform => Some(|ls, gpr, mfc| xform_consts::run(ls, gpr, mfc)),
        Job::Collide => Some(|ls, gpr, mfc| broad_static::query(ls, gpr, mfc, Fpu::current())),
        Job::BpRing => Some(|ls, gpr, mfc| bp_ring::ring(ls, gpr, mfc, Fpu::current())),
        Job::VtxXf => Some(|ls, gpr, _| {
            vtx::transform(ls.as_ptr().cast_mut(), gpr);
        }),
        Job::VtxCull => Some(|ls, gpr, _| {
            vtx::cull(ls.as_ptr().cast_mut(), gpr);
        }),
        Job::Tie => Some(|ls, gpr, mfc| tie_render::run(ls, gpr, mfc, Fpu::current())),
        Job::Prerender => Some(|ls, gpr, mfc| moby_prerender::run(ls, gpr, mfc, Fpu::current())),
        Job::Vtx => Some(|ls, gpr, mfc| vtx_job::run(ls, gpr, mfc, Fpu::current())),
        Job::WavyMesh => Some(|ls, gpr, mfc| wavy_mesh::run(ls, gpr, mfc, Fpu::current())),
        Job::Caustics => Some(|ls, gpr, mfc| caustics::run(ls, gpr, mfc, Fpu::current())),
        Job::RecordSort => Some(|ls, gpr, mfc| record_sort::run(ls, gpr, mfc)),
        Job::Particles => Some(|ls, gpr, mfc| particles::whole::run(ls, gpr, mfc, Fpu::current())),
        Job::Physics => Some(|ls, gpr, mfc| {
            physics::native::run(ls, gpr, mfc, Fpu::current(), &mut |_| {});
        }),
        Job::Joints => Some(|ls, gpr, mfc| joints::run(ls, gpr, mfc, Fpu::current())),
        Job::Dust => Some(|ls, gpr, mfc| dust::run(ls, gpr, mfc, Fpu::current())),
        Job::Shapes => Some(|ls, gpr, mfc| shapes::run(ls, gpr, mfc, Fpu::current())),
        Job::Effects => Some(|ls, gpr, mfc| effects::run(ls, gpr, mfc, Fpu::current())),
        Job::Groups => Some(|ls, gpr, mfc| groups::run(ls, gpr, mfc, Fpu::current())),
        Job::Sea => Some(|ls, gpr, mfc| sea::run(ls, gpr, mfc, Fpu::current())),
        Job::MeshPair => Some(|ls, gpr, mfc| walkers::run(ls, gpr, mfc, Fpu::current())),
        Job::Cloth => Some(|ls, gpr, mfc| cloth::run(ls, gpr, mfc, Fpu::current())),
        Job::Skeleton => Some(|ls, gpr, mfc| skeleton::run(ls, gpr, mfc, Fpu::current())),
        Job::Synth => Some(|ls, gpr, mfc| sound::synth::run(ls, gpr, mfc, Fpu::current())),
        Job::Reverb => Some(|ls, gpr, mfc| sound::reverb::run(ls, gpr, mfc, Fpu::current())),
        Job::BpStart | Job::BpCmd | Job::NpCmd => None,
    }
}

/// Whether the Rust kernel takes a run with these entry registers (the game runs the others
/// lifted): the replay benchmarks leave the others out of the kernel's checks and timing.
pub fn rust_takes(job: Job, regs: &Regs) -> bool {
    match job {
        Job::Collide => broad_static::supported(regs[1][0], regs[7][0]),
        Job::BpRing => bp_ring::supported(regs[1][0]),
        Job::VtxXf => vtx::transform_takes(regs),
        Job::VtxCull => vtx::cull_takes(regs),
        _ => true,
    }
}

/// The lock-line MFC commands.
const PUTLLUC: u32 = 0xB0;
const PUTQLLUC: u32 = 0xB8;

/// Where `len` bytes at local store address `lsa` start, and how many fit before the end of
/// the store (the rest wrap to 0, as the SPU's addresses do).
fn split(lsa: u32, len: usize) -> (usize, usize) {
    let a = (lsa & (LS_SIZE as u32 - 1)) as usize;
    (a, len.min(LS_SIZE - a))
}

/// The MFC of a replayed run: GETs are answered with the recorded bytes, PUTs are compared
/// with the recorded ones. A GET is matched to the first unanswered recorded GET with the same
/// address and size, so two paths that issue independent GETs in another order still replay;
/// PUTs must come in the recorded order. Channel reads are answered in the recorded order.
/// The first difference is kept in `err`.
pub struct ReplayMfc<'a> {
    ls: *mut u8,
    xfers: &'a [Xfer],
    used: Vec<bool>,
    chans: &'a [(u32, u32)],
    next_chan: usize,
    /// The first recorded GET not yet answered, and the next recorded PUT to compare.
    next_get: usize,
    next_put: usize,
    pub err: Option<String>,
    /// Lock lines read to another place in local store than recorded: where, and where the
    /// recording has it ([`Bench::check`]).
    landed: Vec<[u32; 2]>,
    /// What the last lock-line command gives when the recording doesn't say.
    stat: u32,
    /// The job reads in place ([`ReplayMfc::in_place`]): the part of local store it then leaves as
    /// it happens to be.
    in_place: Option<std::ops::Range<u32>>,
    placed: Option<&'a Placed>,
    open: Option<Open>,
}

/// What a run's GETs bring, each as its address in main memory is aligned: in the recording, a mapped
/// file, they are at any byte, which a job that reads them in place would pay for.
pub struct Placed {
    lines: Vec<Line>,
    at: Vec<usize>,
}

#[repr(align(128))]
#[derive(Clone, Copy)]
struct Line([u8; 128]);

impl Placed {
    pub fn of(run: &Run) -> Self {
        let (mut at, mut end) = (Vec::with_capacity(run.xfers.len()), 0);
        for x in &run.xfers {
            at.push(end + (x.ea & 127) as usize);
            if !x.put {
                end = (at[at.len() - 1] + x.data.len()).next_multiple_of(128);
            }
        }
        let mut lines = vec![Line([0; 128]); end / 128];
        for (x, &at) in run.xfers.iter().zip(&at).filter(|(x, _)| !x.put) {
            for (k, &b) in (at..).zip(&x.data[..]) {
                lines[k / 128].0[k % 128] = b;
            }
        }
        Self { lines, at }
    }
}

/// What a GET at (main memory address, local store address) brings, changed in place.
pub type Change = Box<dyn FnMut(u32, u32, &mut [u8])>;

/// A replay on changed input ([`ReplayMfc::open`]).
struct Open {
    change: Change,
    /// The longest recorded GET at each main memory address, with what was there before the run.
    gets: std::collections::HashMap<u32, Vec<u8>>,
    first: First,
    puts: Vec<(u32, Vec<u8>)>,
    own: Vec<(u32, usize, usize)>,
    /// What the SPU's clock shows: less at each look.
    clock: u32,
}

/// What main memory held before the run, as far as its GETs tell: each byte as the first GET brought
/// it, unless the run had written it by then. A later, longer GET of the same place has what the run
/// wrote in between.
struct First(std::collections::HashMap<u32, Block>);

/// Sixteen bytes, with a bit for each that is known and one for each the run wrote first.
#[derive(Default)]
struct Block {
    bytes: [u8; 16],
    known: u16,
    written: u16,
}

impl First {
    fn of(xfers: &[Xfer]) -> Self {
        let mut blocks = std::collections::HashMap::<u32, Block>::new();
        for x in xfers {
            for (ea, &byte) in (x.ea..).zip(x.data.iter()) {
                let b = blocks.entry(ea >> 4).or_default();
                let (at, bit) = (ea as usize & 15, 1 << (ea & 15));
                if (b.known | b.written) & bit != 0 {
                    continue;
                }
                if x.put {
                    b.written |= bit;
                } else {
                    b.known |= bit;
                    b.bytes[at] = byte;
                }
            }
        }
        Self(blocks)
    }

    /// Puts the bytes that are known over `data`, which is for `ea` on.
    fn over(&self, ea: u32, data: &mut [u8]) {
        for (ea, to) in (ea..).zip(data) {
            if let Some(b) = self.0.get(&(ea >> 4))
                && b.known >> (ea & 15) & 1 != 0
            {
                *to = b.bytes[ea as usize & 15];
            }
        }
    }
}

impl<'a> ReplayMfc<'a> {
    /// A replay whose GETs bring the recorded bytes as `change` leaves them (zeros where the run
    /// recorded none, and round again where it recorded fewer) and whose PUTs are only listed ([`Self::puts`]): for comparing two versions
    /// of a job on input the game wasn't recorded with.
    ///
    /// # Safety
    /// As [`Self::new`].
    pub unsafe fn open(ls: *mut u8, run: &'a Run, change: Change) -> Self {
        // SAFETY: the caller's contract.
        let mut m = unsafe { Self::new(ls, run) };
        let mut gets = std::collections::HashMap::new();
        for (i, x) in run.xfers.iter().enumerate().filter(|(_, x)| !x.put) {
            let best = gets.entry(x.ea).or_insert(i);
            if x.data.len() > run.xfers[*best].data.len() {
                *best = i;
            }
        }
        // Worked out here, so that a test's times don't have it.
        let first = First::of(&run.xfers);
        let gets = gets.into_iter().map(|(ea, i)| {
            let mut data = run.xfers[i].data.to_vec();
            first.over(ea, &mut data);
            (ea, data)
        });
        m.open = Some(Open {
            change,
            gets: gets.collect(),
            first,
            puts: Vec::new(),
            own: Vec::new(),
            clock: 0,
        });
        m
    }

    /// The PUTs of an [`Self::open`] replay so far: addresses and bytes, in order.
    pub fn puts(&self) -> &[(u32, Vec<u8>)] {
        self.open.as_ref().map_or(&[], |o| &o.puts)
    }

    /// The GETs of an [`Self::open`] replay that overlap PUTs the run made before: address, size
    /// and how many PUTs. A version that reads such a block before it is written gets what was
    /// there earlier in the game, which the recording doesn't have.
    pub fn own_reads(&self) -> &[(u32, usize, usize)] {
        self.open.as_ref().map_or(&[], |o| &o.own)
    }

    /// An [`Self::open`] replay's transfer; false when this isn't one.
    fn opened(&mut self, put: bool, lsa: u32, ea: u32, size: u32) -> bool {
        let Some(o) = &mut self.open else {
            return false;
        };
        let size = size as usize;
        let (a, n) = split(lsa, size);
        // SAFETY: both pieces lie inside the local store (`new`'s contract).
        let (head, tail) = unsafe {
            (
                std::slice::from_raw_parts_mut(self.ls.add(a), n),
                std::slice::from_raw_parts_mut(self.ls, size - n),
            )
        };
        if put {
            o.puts.push((ea, [&*head, &*tail].concat()));
            return true;
        }
        let mut data = match o.gets.get(&ea) {
            Some(x) if size <= x.len() => x[..size].to_vec(),
            x => {
                // A longer one than recorded (a changed count) goes round the recorded bytes again.
                let mut data: Vec<u8> = x.map_or_else(
                    || vec![0; size],
                    |x| x.iter().copied().cycle().take(size).collect(),
                );
                o.first.over(ea, &mut data);
                data
            }
        };
        // What the run itself has written there since.
        let mut after = 0;
        for (at, bytes) in &o.puts {
            let from = ea.max(*at);
            let to = (ea + size as u32).min(at + bytes.len() as u32);
            if from < to {
                let (n, there) = ((to - from) as usize, (from - at) as usize);
                data[(from - ea) as usize..][..n].copy_from_slice(&bytes[there..][..n]);
                after += 1;
            }
        }
        if after > 0 {
            o.own.push((ea, size, after));
        }
        (o.change)(ea, lsa, &mut data);
        head.copy_from_slice(&data[..n]);
        tail.copy_from_slice(&data[n..]);
        true
    }

    /// # Safety
    /// `ls` is the local store being replayed into ([`LS_SIZE`] bytes), only this thread's.
    pub unsafe fn new(ls: *mut u8, run: &'a Run) -> Self {
        Self {
            ls,
            xfers: &run.xfers,
            used: vec![false; run.xfers.len()],
            chans: &run.chans,
            next_chan: 0,
            next_get: 0,
            next_put: 0,
            err: None,
            landed: Vec::new(),
            stat: 0,
            in_place: None,
            placed: None,
            open: None,
        }
    }

    /// From here on the job may read main memory in place ([`Mfc::view`]), which leaves `scratch`
    /// in local store without what a GET brings: [`Bench::check`] then doesn't look there. The
    /// PUTs, the rest of local store and the registers are checked as ever.
    pub fn in_place(&mut self, scratch: std::ops::Range<u32>) {
        self.in_place = Some(scratch);
    }

    /// Takes what the GETs bring from `placed`, this run's.
    pub fn from_placed(&mut self, placed: &'a Placed) {
        self.placed = Some(placed);
    }

    /// Where recorded transfer `i`'s bytes are.
    fn source(&self, i: usize) -> *const u8 {
        self.placed.map_or_else(
            || self.xfers[i].data.as_ptr(),
            |p| p.lines.as_ptr().cast::<u8>().wrapping_add(p.at[i]),
        )
    }

    fn fail(&mut self, m: String) {
        if self.err.is_none() {
            self.err = Some(m);
        }
    }

    /// The first recorded GET of those bytes not made yet.
    fn find(&mut self, ea: u32, size: u32) -> Option<usize> {
        while self.next_get < self.xfers.len()
            && (self.used[self.next_get] || self.xfers[self.next_get].put)
        {
            self.next_get += 1;
        }
        (self.next_get..self.xfers.len()).find(|&i| self.is_get(i, ea, size))
    }

    fn is_get(&self, i: usize, ea: u32, size: u32) -> bool {
        let x = &self.xfers[i];
        !self.used[i] && !x.put && x.ea == ea && x.data.len() == size as usize
    }

    /// The recorded GETs of `[ea, ea + size)`, made now, when their bytes lie one after another: a
    /// job brings more than a transfer's 16 KiB in several, one after another.
    fn take(&mut self, ea: u32, size: u32) -> Option<*const u8> {
        const MOST: u32 = 0x4000;
        let first = self.find(ea, size.min(MOST))?;
        let from = self.source(first);
        let pieces = size.div_ceil(MOST) as usize;
        let together = (1..pieces).all(|k| {
            let (i, at) = (first + k, k as u32 * MOST);
            i < self.xfers.len()
                && self.is_get(i, ea + at, (size - at).min(MOST))
                && self.source(i) == from.wrapping_add(at as usize)
        });
        if !together {
            return None;
        }
        self.used[first..first + pieces].fill(true);
        Some(from)
    }

    fn get(&mut self, lsa: u32, ea: u32, size: u32, lock_line: bool) {
        // The runtime moves nothing for an empty transfer, and tells no hook.
        if size == 0 || self.opened(false, lsa, ea, size) {
            return;
        }
        let Some(i) = self.find(ea, size) else {
            return self.fail(format!("GET {ea:08X}+{size} to {lsa:05X} not recorded"));
        };
        self.used[i] = true;
        let x = &self.xfers[i];
        let mask = LS_SIZE as u32 - 1;
        if x.lsa & mask != lsa & mask && lock_line {
            self.landed.push([lsa & mask, x.lsa & mask]);
        } else if x.lsa & mask != lsa & mask {
            let m = format!(
                "GET {ea:08X}+{size} to {lsa:05X}, recorded to {:05X}",
                x.lsa
            );
            self.fail(m);
        }
        let (from, len) = (self.source(i), self.xfers[i].data.len());
        let (a, n) = split(lsa, len);
        // SAFETY: both pieces lie inside the local store (`new`'s contract), which the
        // recording's bytes don't overlap.
        unsafe {
            std::ptr::copy_nonoverlapping(from, self.ls.add(a), n);
            std::ptr::copy_nonoverlapping(from.add(n), self.ls, len - n);
        }
    }

    fn put(&mut self, lsa: u32, ea: u32, size: u32) {
        if size == 0 || self.opened(true, lsa, ea, size) {
            return;
        }
        while self.next_put < self.xfers.len()
            && (self.used[self.next_put] || !self.xfers[self.next_put].put)
        {
            self.next_put += 1;
        }
        let Some(x) = self.xfers.get(self.next_put) else {
            return self.fail(format!("PUT {ea:08X}+{size} past the recorded ones"));
        };
        self.used[self.next_put] = true;
        let same = x.ea == ea && x.data.len() == size as usize && {
            let (a, n) = split(lsa, x.data.len());
            // SAFETY: both pieces lie inside the local store (`new`'s contract).
            let (head, tail) = unsafe {
                (
                    std::slice::from_raw_parts(self.ls.add(a), n),
                    std::slice::from_raw_parts(self.ls, x.data.len() - n),
                )
            };
            x.data[..n] == *head && x.data[n..] == *tail
        };
        if !same {
            let m = format!(
                "PUT #{} {ea:08X}+{size}, recorded {:08X}+{}{}",
                self.next_put,
                x.ea,
                x.data.len(),
                if x.ea == ea && x.data.len() == size as usize {
                    self.words_that_differ(lsa, &x.data)
                } else {
                    String::new()
                }
            );
            self.fail(m);
        }
    }

    /// The first words of `want` that the local store at `lsa` doesn't have, for [`Self::put`].
    fn words_that_differ(&self, lsa: u32, want: &[u8]) -> String {
        let mask = LS_SIZE - 1;
        let mut out = String::from(":");
        let words = want
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter_map(|(i, w)| {
                let want = u32::from_be_bytes(*w);
                let got = std::array::from_fn(|k| {
                    // SAFETY: masked, so inside the local store (`new`'s contract).
                    unsafe { *self.ls.add((lsa as usize + 4 * i + k) & mask) }
                });
                let got = u32::from_be_bytes(got);
                (got != want).then(|| format!(" +{:02X} is {got:08X}, not {want:08X};", 4 * i))
            });
        out.extend(words.take(6));
        out
    }

    /// The value the game read from `channel` at this point of the run, or None (kept in
    /// `err`) when the run read another channel there or no more.
    pub fn chan(&mut self, channel: u32) -> Option<u32> {
        if self.open.is_some() && channel == RD_ATOMIC_STAT {
            return Some(self.stat);
        }
        if let Some(o) = &mut self.open
            && channel == CLOCK
        {
            o.clock = o.clock.wrapping_sub(1000);
            return Some(o.clock);
        }
        match self.chans.get(self.next_chan) {
            Some(&(ch, v)) if ch == channel => {
                self.next_chan += 1;
                Some(v)
            }
            Some(&(ch, _)) => {
                let m = format!(
                    "read of channel {channel} where channel {ch} was read (#{})",
                    self.next_chan
                );
                self.fail(m);
                None
            }
            None => {
                self.fail(format!("read of channel {channel} past the recorded ones"));
                None
            }
        }
    }

    /// Transfers and channel reads the run recorded that the replay didn't make.
    pub fn unused(&self) -> usize {
        let reads = self.chans[self.next_chan..].iter();
        self.used.iter().filter(|u| !**u).count() + reads.filter(|c| c.0 != CLOCK).count()
    }
}

impl Mfc for ReplayMfc<'_> {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, _tag: u32, c: u32) {
        // The lock-line commands move their whole 128-byte line, as the runtime reports them.
        const LINE: u32 = 128;
        let (l, e) = (lsa & !(LINE - 1), eal & !(LINE - 1));
        match c {
            GETLLAR => {
                self.stat = 4;
                return self.get(l, e, LINE, true);
            }
            PUTLLC => {
                self.stat = 0;
                return self.put(l, e, LINE);
            }
            PUTLLUC | PUTQLLUC => return self.put(l, e, LINE),
            _ => {}
        }
        let list = c & 0x04 != 0;
        if c & 0x40 != 0 {
            if list {
                // List elements as the runtime runs them (and as its transfer hook reports
                // them): each starts a new quadword, and a stall-and-notify element ends it.
                for (to, ea, n) in crate::ffi::list_pieces(ls, lsa, eal, size) {
                    self.get(to, ea, n, false);
                }
            } else {
                self.get(lsa, eal, size, false);
            }
        } else if c & 0x20 != 0 {
            if list {
                // PUT lists (B9B580's update handler puts its transformed vertices with one),
                // element by element as the runtime runs them.
                for (from, ea, n) in crate::ffi::list_pieces(ls, lsa, eal, size) {
                    self.put(from, ea, n);
                }
            } else {
                self.put(lsa, eal, size);
            }
        } else {
            self.fail(format!("MFC command {c:#X} has no replay"));
        }
    }
    fn wait_all(&mut self, _mask: u32) {}
    fn view(&mut self, _ls: &Ls, ea: u32, size: u32) -> Option<View> {
        self.in_place.as_ref()?;
        let from = self.take(ea, size)?;
        // SAFETY: the recording's own bytes, or a copy, which outlive the replay.
        Some(unsafe { View::new(from, size) })
    }
}

impl LockMfc for ReplayMfc<'_> {
    fn atomic_stat(&mut self) -> u32 {
        self.chan(RD_ATOMIC_STAT).unwrap_or(self.stat)
    }
    fn clock(&mut self) -> u32 {
        self.chan(CLOCK).unwrap_or(0)
    }
}

/// The clock's channel (the decrementer).
const CLOCK: u32 = 8;

impl Lane for ReplayMfc<'_> {
    fn wait_for_line(&mut self) {
        self.chan(RD_EVENT_STAT);
    }
}

/// A local store to replay runs in, and the expected one to check them against.
pub struct Bench {
    /// The local store runs replay in: `_own`, or one outside ([`Bench::over`]).
    ls: *mut u8,
    _own: Option<Box<[u8; LS_SIZE]>>,
    expect: Box<[u8; LS_SIZE]>,
    /// Where `ls` may differ from this recording's base: the last run's entry and exit ranges.
    /// None: it may differ anywhere.
    dirty: Option<(Id, Vec<(u32, u32)>)>,
}

impl Default for Bench {
    fn default() -> Self {
        let mut own = zeroed_ls();
        Self {
            ls: own.as_mut_ptr(),
            _own: Some(own),
            expect: zeroed_ls(),
            dirty: None,
        }
    }
}

impl Bench {
    /// A bench over another local store (an SPU context's), so runs replay in place.
    ///
    /// # Safety
    /// `ls` is [`LS_SIZE`] bytes, used only through this bench (and the code it replays) on
    /// this thread while the bench lives.
    pub unsafe fn over(ls: *mut u8) -> Self {
        Self {
            ls,
            _own: None,
            expect: zeroed_ls(),
            dirty: None,
        }
    }

    /// The local store runs replay in.
    pub fn ls_ptr(&mut self) -> *mut u8 {
        self.ls
    }

    fn store(&mut self) -> &mut [u8; LS_SIZE] {
        // SAFETY: LS_SIZE bytes only this bench uses (the constructors' contract); no other
        // reference to them is live while this one is.
        unsafe { &mut *(self.ls as *mut [u8; LS_SIZE]) }
    }

    /// Puts the local store in the run's entry state and returns its entry registers.
    ///
    /// After a run that matched its recording, only the bytes that run could have changed (its
    /// entry and exit ranges) are put back from the base, not the whole store. That holds for
    /// a run that wasn't checked only if it would have matched: time runs after checking them.
    pub fn prepare(&mut self, rec: &Recording, run: &Run) -> Regs {
        let dirty = self.dirty.take();
        let ls = self.store();
        match dirty {
            Some((of, ranges)) if of == rec.id => {
                for (o, n) in ranges {
                    let r = o as usize..(o + n) as usize;
                    ls[r.clone()].copy_from_slice(&rec.base[r]);
                }
            }
            _ => ls.copy_from_slice(&rec.base[..]),
        }
        apply(ls, &run.entry);
        let ranges = run.entry.iter().chain(&run.exit);
        self.dirty = Some((
            rec.id,
            ranges.map(|r| (r.off, r.bytes.len() as u32)).collect(),
        ));
        run.entry_regs()
    }

    /// Puts the whole store back before the next run: this one may have written anywhere.
    pub fn forget(&mut self) {
        self.dirty = None;
    }

    /// The local store the recorded run left.
    pub fn expected(&mut self, rec: &Recording, run: &Run) -> &[u8; LS_SIZE] {
        self.expect.copy_from_slice(&rec.base[..]);
        apply(&mut self.expect, &run.entry);
        apply(&mut self.expect, &run.exit);
        &self.expect
    }

    /// Compares the replay's result with the recorded one: the whole local store, the
    /// kept registers, and that every recorded transfer was replayed.
    pub fn check(
        &mut self,
        rec: &Recording,
        run: &Run,
        regs: &Regs,
        mfc: &ReplayMfc,
    ) -> Result<(), String> {
        if let Some(e) = &mfc.err {
            self.dirty = None;
            return Err(e.clone());
        }
        let mut why = String::new();
        self.expected(rec, run);
        // SAFETY: as in `store`; read only.
        let ls = unsafe { &*(self.ls as *const [u8; LS_SIZE]) };
        let dead = rec.job.dead(&run.entry_regs());
        let own = mfc.in_place.clone().unwrap_or(0..0);
        let differs = |i: &usize| {
            ls[*i] != self.expect[*i] && !dead.contains(*i) && !own.contains(&(*i as u32))
        };
        if let Some(a) = (0..LS_SIZE).find(differs) {
            let n = (a..LS_SIZE).filter(differs).count();
            why += &format!(
                " ls@{a:05X} got {:02X} recorded {:02X} ({n} bytes);",
                ls[a], self.expect[a]
            );
        }
        // A lock line may land elsewhere than the lifted code has it, in what neither leaves for
        // anyone: its place on the original's stack comes from how deep the calls are there.
        let own = |a: u32| (a as usize..a as usize + 128).all(|i| dead.contains(i));
        if let Some([at, was]) = mfc.landed.iter().find(|l| !l.iter().all(|a| own(*a))) {
            why += &format!(" lock line to {at:05X}, recorded to {was:05X};");
        }
        let kept = rec.job.kept();
        if let Some(r) = (0..128).find(|&r| kept >> r & 1 != 0 && regs[r] != run.exit_reg(r)) {
            why += &format!(
                " r{r} got {:08X?} recorded {:08X?};",
                regs[r],
                run.exit_reg(r)
            );
        }
        if mfc.unused() != 0 {
            why += &format!(" {} recorded transfers not made;", mfc.unused());
        }
        if why.is_empty() {
            Ok(())
        } else {
            // A run that differs may have written outside its recorded ranges.
            self.dirty = None;
            Err(why)
        }
    }
}

/// The time of `iters` runs for criterion's `iter_custom`, measured over whole passes of the
/// first `n` runs so every sample covers the same runs: `run(i)` replays run `i` and returns
/// its timed part, and the total is scaled to `iters` runs.
pub fn per_run(
    iters: u64,
    n: usize,
    mut run: impl FnMut(usize) -> std::time::Duration,
) -> std::time::Duration {
    let done = iters.div_ceil(n as u64) * n as u64;
    let mut t = std::time::Duration::ZERO;
    for i in 0..done {
        t += run((i % n as u64) as usize);
    }
    t.mul_f64(iters as f64 / done as f64)
}

/// For a job that reads main memory in place: what it then leaves of local store as it happens to be.
pub fn scratch(job: Job) -> Option<std::ops::Range<u32>> {
    (job == Job::Vtx).then_some(vtx_job::SCRATCH)
}

/// Replays every run of `rec` through `f` once and checks each: the runs that differ, with why.
pub fn verify<'a>(
    rec: &'a Recording,
    mut f: impl FnMut(&mut Ls, &mut Regs, &mut ReplayMfc<'a>),
) -> Vec<(usize, String)> {
    let mut b = Bench::default();
    let mut bad = Vec::new();
    for run in &rec.runs {
        let mut regs = b.prepare(rec, run);
        let p = b.ls_ptr();
        // SAFETY: the bench's own local store, on this thread.
        let mut mfc = unsafe { ReplayMfc::new(p, run) };
        // SAFETY: as above.
        let mut ls = unsafe { Ls::from_ptr(p) };
        f(&mut ls, &mut regs, &mut mfc);
        if let Err(e) = b.check(rec, run, &regs, &mfc) {
            bad.push((run.index, e));
        }
    }
    bad
}

/// Runs `f` with the thread's float mode as the game's SPU threads have it (round toward
/// zero, flush to zero: the runtime's `SPU_FLOAT_RZ`, which the kernels' and the lifted
/// code's fast paths look for), then puts the old mode back.
pub fn with_spu_float_mode<T>(f: impl FnOnce() -> T) -> T {
    crate::jobs::simd::in_spu_mode(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use perihelion_runtime::spu::ls::cmd;

    /// A run's registers, held as the recording's bytes, read back as recorded.
    #[test]
    fn registers_round_trip() {
        let entry: Regs = std::array::from_fn(|r| {
            std::array::from_fn(|i| ((r * 4 + i) as u32).wrapping_mul(0x0101_0103))
        });
        let exit: Regs = std::array::from_fn(|r| [!(r as u32); 4]);
        let run = Run {
            index: 0,
            game_ns: 0,
            entry_regs: regs_bytes(&entry),
            entry: Vec::new(),
            xfers: Vec::new(),
            chans: Vec::new(),
            exit_regs: regs_bytes(&exit),
            exit: Vec::new(),
        };
        assert_eq!(run.entry_regs(), entry);
        for (r, q) in exit.iter().enumerate() {
            assert_eq!(run.exit_reg(r), *q, "r{r}");
        }
    }

    /// A bench puts the whole store back for another recording, wherever that one lies in memory.
    #[test]
    fn a_bench_tells_recordings_apart() {
        let mut rec = Recording {
            id: Id::new(),
            job: Job::Physics,
            base: zeroed_ls(),
            runs: vec![Run {
                index: 0,
                game_ns: 0,
                entry_regs: regs_bytes(&[[0; 4]; 128]),
                entry: Vec::new(),
                xfers: Vec::new(),
                chans: Vec::new(),
                exit_regs: regs_bytes(&[[0; 4]; 128]),
                exit: Vec::new(),
            }],
        };
        let mut b = Bench::default();
        b.prepare(&rec, &rec.runs[0]);
        // Another one where the first was.
        rec.base.fill(5);
        rec.id = Id::new();
        b.prepare(&rec, &rec.runs[0]);
        assert!(b.store().iter().all(|&x| x == 5));
    }

    #[test]
    fn a_run_round_trips_and_replays() {
        let base = zeroed_ls();
        let mut entry = zeroed_ls();
        entry[0x100..0x110].fill(7);
        let mut exit = entry.clone();
        exit[0x2000..0x2010].fill(9); // what the GET brought
        exit[0x3000] = 1;
        let regs = [[1u32; 4]; 128];
        let xfers = vec![
            Xfer {
                put: false,
                lsa: 0x2000,
                ea: 0x1000_0000,
                data: vec![9; 16].into(),
            },
            Xfer {
                put: true,
                lsa: 0x3000,
                ea: 0x2000_0000,
                data: exit[0x3000..0x3010].to_vec().into(),
            },
        ];
        let mut file = header(Job::Bounds);
        file.extend(encode(
            5,
            &base,
            &regs,
            &entry,
            &xfers,
            &[(27, 0)],
            &regs,
            &exit,
        ));
        let dir = std::env::temp_dir().join(format!("aph-replay-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = Job::Bounds.file(&dir);
        std::fs::write(&path, &file).unwrap();
        let rec = load(&path, None).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(rec.runs.len(), 1);
        assert_eq!(rec.runs[0].game_ns, 5);
        let good = |ls: &mut Ls, _: &mut Regs, m: &mut ReplayMfc| {
            m.dma(ls, 0x2000, 0x1000_0000, 16, 0, cmd::GET);
            ls.set_w(0x3000, ls.w(0x3000) | 0x0100_0000);
            m.dma(ls, 0x3000, 0x2000_0000, 16, 0, cmd::PUT);
            assert_eq!(m.chan(27), Some(0));
        };
        assert!(verify(&rec, good).is_empty());
        let wrong_put = |ls: &mut Ls, _: &mut Regs, m: &mut ReplayMfc| {
            m.dma(ls, 0x2000, 0x1000_0000, 16, 0, cmd::GET);
            m.dma(ls, 0x3000, 0x2000_0000, 16, 0, cmd::PUT);
        };
        assert_eq!(verify(&rec, wrong_put).len(), 1);
    }

    /// A replay by address starts with what was there before the run, also where the run wrote it and
    /// then read more: a list the job adds to would otherwise have the new link before the thing it
    /// leads to is in the list, and be followed for ever.
    #[test]
    fn an_open_replay_does_not_know_what_the_run_writes_later() {
        const EA: u32 = 0x5000_0008;
        let xfer = |put, data: Vec<u8>| Xfer {
            put,
            lsa: 0x1000,
            ea: EA,
            data: data.into(),
        };
        let run = Run {
            index: 0,
            game_ns: 0,
            entry_regs: Vec::new().into(),
            entry: Vec::new(),
            xfers: vec![
                xfer(false, vec![1; 16]),
                xfer(true, vec![2; 16]),
                xfer(false, [[2; 16], [3; 16]].concat()),
            ],
            chans: Vec::new(),
            exit_regs: Vec::new().into(),
            exit: Vec::new(),
        };
        let mut b = Bench::default();
        let p = b.ls_ptr();
        // SAFETY: the bench's own local store, on this thread.
        let (mut mfc, ls) = unsafe {
            (
                ReplayMfc::open(p, &run, Box::new(|_, _, _| ())),
                Ls::from_ptr(p),
            )
        };
        let get = |mfc: &mut ReplayMfc, size: usize| {
            mfc.dma(&ls, 0x2000, EA, size as u32, 0, 0x40);
            ls.snapshot()[0x2000..][..size].to_vec()
        };
        assert_eq!(get(&mut mfc, 16), [1; 16]);
        assert_eq!(get(&mut mfc, 32), [[1; 16], [3; 16]].concat());
        // 16 bytes the run wrote itself.
        get(&mut mfc, 16);
        mfc.dma(&ls, 0x2000, EA + 16, 16, 0, 0x20);
        assert_eq!(get(&mut mfc, 32), [1; 32]);
    }

    /// A lock line may land in another part of the job's own stack than recorded, but not outside
    /// it, not from another address, and nothing but a lock line may.
    #[test]
    fn only_a_lock_line_may_land_elsewhere_on_the_stack() {
        const LINE_AT: u32 = 0x3_E780;
        let mut entry: Regs = [[0; 4]; 128];
        entry[1][0] = 0x3_FD00;
        let run = |lsa| Run {
            index: 0,
            game_ns: 0,
            entry_regs: regs_bytes(&entry),
            entry: Vec::new(),
            xfers: vec![Xfer {
                put: false,
                lsa,
                ea: 0x5000_0000,
                data: vec![1; 128].into(),
            }],
            chans: Vec::new(),
            exit_regs: regs_bytes(&entry),
            exit: Vec::new(),
        };
        let mut b = Bench::default();
        let mut go = |recorded, lsa, ea, cmd| {
            let rec = Recording {
                id: Id::new(),
                job: Job::Particles,
                base: zeroed_ls(),
                runs: vec![run(recorded)],
            };
            let run = &rec.runs[0];
            let regs = b.prepare(&rec, run);
            let p = b.ls_ptr();
            // SAFETY: the bench's own local store, on this thread.
            let mut m = unsafe { ReplayMfc::new(p, run) };
            // SAFETY: as above.
            m.dma(&unsafe { Ls::from_ptr(p) }, lsa, ea, 128, 0, cmd);
            b.check(&rec, run, &regs, &m)
        };
        let line = 0x5000_0000;
        assert_eq!(go(LINE_AT, LINE_AT, line, GETLLAR), Ok(()));
        assert_eq!(go(LINE_AT, 0x3_EF80, line, GETLLAR), Ok(()));
        for (recorded, lsa, ea, cmd) in [
            (LINE_AT, 0x3_EF80, line, cmd::GET),
            (LINE_AT, 0x3_EF80, line + 128, GETLLAR),
            (LINE_AT, 0x1000, line, GETLLAR),
            (0x1000, LINE_AT, line, GETLLAR),
        ] {
            assert!(
                go(recorded, lsa, ea, cmd).is_err(),
                "{lsa:X} {ea:X} {cmd:X}"
            );
        }
    }

    #[test]
    fn a_list_get_lands_where_the_runtime_put_it() {
        // Two elements of 8 bytes, the second at an EA 4 bytes into a quadword, then one
        // after a stall: the runtime lands the second at 0x2014 (a new quadword, at its EA's
        // offset) and stops at the stall.
        let list = 0x1000;
        let mut store = zeroed_ls();
        let mut ls = Ls::new(&mut store);
        for (i, (word, ea)) in [
            (8, 0x5000_0000),
            (0x8000_0008, 0x5000_0104),
            (8, 0x5000_0200),
        ]
        .into_iter()
        .enumerate()
        {
            ls.set_w(list + 8 * i as u32, word);
            ls.set_w(list + 8 * i as u32 + 4, ea);
        }
        let get = |lsa, ea, n| Xfer {
            put: false,
            lsa,
            ea,
            data: vec![lsa as u8; n].into(),
        };
        let run = Run {
            index: 0,
            game_ns: 0,
            entry_regs: regs_bytes(&[[0; 4]; 128]),
            entry: Vec::new(),
            xfers: vec![get(0x2000, 0x5000_0000, 8), get(0x2014, 0x5000_0104, 8)],
            chans: Vec::new(),
            exit_regs: regs_bytes(&[[0; 4]; 128]),
            exit: Vec::new(),
        };
        let p = ls.as_ptr() as *mut u8;
        // SAFETY: the test's own local store, on this thread.
        let mut m = unsafe { ReplayMfc::new(p, &run) };
        m.dma(&ls, 0x2000, list, 24, 0, cmd::GETL);
        assert_eq!(m.err, None);
        assert_eq!(m.unused(), 0);
        assert_eq!(ls.bytes_at(0x2014, 8), [0x14; 8]);
    }
}
