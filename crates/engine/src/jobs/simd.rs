//! Four words in one vector register of the host, for the kernels written in vector ops: NEON
//! on aarch64, SSE (with FMA in the AVX2 build) on x86-64, and plain words elsewhere, where the
//! kernels run on the exact ops or are left to the lifted code.
//!
//! A register holds an SPU quadword: word 0 in lane 0, each word in host order.
//!
//! On x86-64 the crate is built for any processor, so an op past SSE2 only becomes an instruction
//! inside [`wide!`], whose features the game's start-up check asks for (`cpu_check`). Outside it
//! such an op is a call: right, but slow. That goes for a function or closure [`wide!`] runs, too,
//! wherever LLVM doesn't inline it: each op it can't inline there makes it look longer, so a long
//! one never is. Code for [`wide!`] is safe when all of it is inlined by attribute: functions
//! `#[inline(always)]`, no closure around the ops but [`wide!`]'s own, [`map!`]'s, [`inlined!`]'s or
//! one with the attribute, and [`map!`], `lanes::map3` or `lanes::map4` in place of `array::map`.
//! The `check-wide` tool lists what a build has left.

pub use host::*;

/// `$run`'s value, worked out with the instructions of the processors this build is for.
/// See the module's notes for what it may call.
#[cfg(target_arch = "x86_64")]
macro_rules! wide {
    ($run:expr) => {
        $crate::jobs::simd::wide_with(
            #[inline(always)]
            || $run,
        )
    };
}
#[cfg(not(target_arch = "x86_64"))]
macro_rules! wide {
    ($run:expr) => {
        $crate::jobs::simd::wide_with(|| $run)
    };
}
pub(crate) use wide;

/// `$of.map(|$x| $to)`, on x86-64 with the closure and the loop inlined whatever their length
/// (`array::map` leaves both to LLVM), for ops inside [`wide!`].
#[cfg(target_arch = "x86_64")]
macro_rules! map {
    ($of:expr, |$x:pat_param| $to:expr) => {
        $crate::jobs::simd::map_with(
            $of,
            #[inline(always)]
            |$x| $to,
        )
    };
}
#[cfg(not(target_arch = "x86_64"))]
macro_rules! map {
    ($of:expr, |$x:pat_param| $to:expr) => {
        $of.map(|$x| $to)
    };
}
pub(crate) use map;

/// The closure, on x86-64 one that is inlined wherever it is called, for ops inside [`wide!`].
#[cfg(target_arch = "x86_64")]
macro_rules! inlined {
    (|$($x:pat_param),*| $to:expr) => {
        core::convert::identity(
            #[inline(always)]
            |$($x),*| $to,
        )
    };
}
#[cfg(not(target_arch = "x86_64"))]
macro_rules! inlined {
    (|$($x:pat_param),*| $to:expr) => {
        |$($x),*| $to
    };
}
pub(crate) use inlined;

/// [`map!`]'s loop.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn map_with<T: Copy, U: Copy, const N: usize>(of: [T; N], mut f: impl FnMut(T) -> U) -> [U; N] {
    let mut to = [const { core::mem::MaybeUninit::uninit() }; N];
    let mut i = 0;
    while i < N {
        to[i].write(f(of[i]));
        i += 1;
    }
    // SAFETY: the loop wrote all `N`, and an array of `MaybeUninit` is laid out as the array.
    unsafe { (&raw const to).cast::<[U; N]>().read() }
}

/// `x`'s exponent-0 words made +0, as the SPU gives them.
#[inline(always)]
pub fn flush(x: V) -> V {
    flush_by(x, x)
}

/// `y`, 0 in the words where `x`'s exponent is 0.
#[inline(always)]
pub fn flush_by(x: V, y: V) -> V {
    andn(y, eq(and(x, dup(0x7F80_0000)), dup(0)))
}

/// Each byte's place in its word reversed, in an index or a control (0 for 3, 1 for 2).
#[inline(always)]
pub fn flip3(i: V) -> V {
    xor(i, dup(0x0303_0303))
}

/// shufb controls as [`lookup`] indices for registers in host order. Byte `i` of a register is
/// SPU byte `i ^ 3`, and so is the control's, so each index is the control's with its low two
/// bits flipped; a byte from 0x80 gives 0xFF, which looks up 0.
#[inline(always)]
pub fn plain_index(c: V) -> V {
    or(flip3(and(c, dup(0x1F1F_1F1F))), neg8(c))
}

/// The words of a lookup table, and their low three bytes as three tables (for NEON's lookups).
pub struct Table<const N: usize> {
    words: [u32; N],
    #[cfg_attr(not(target_arch = "aarch64"), allow(dead_code))]
    bytes: [[u8; N]; 3],
}

impl<const N: usize> Table<N> {
    /// `words`, each under 2^24.
    pub const fn new(words: [u32; N]) -> Self {
        let mut bytes = [[0; N]; 3];
        let mut i = 0;
        while i < N {
            assert!(words[i] >> 24 == 0);
            bytes[0][i] = words[i] as u8;
            bytes[1][i] = (words[i] >> 8) as u8;
            bytes[2][i] = (words[i] >> 16) as u8;
            i += 1;
        }
        Self { words, bytes }
    }

    /// The entries at the words of `i`, each reduced to the table (`N` a power of two).
    #[cfg_attr(target_arch = "aarch64", allow(dead_code))]
    #[inline(always)]
    fn pick(&self, i: V) -> V {
        const { assert!(N.is_power_of_two()) };
        v(w(i).map(|i| self.words[i as usize & (N - 1)]))
    }
}

/// Runs `f` with this thread's float mode as the runtime sets it on SPU threads (round toward
/// zero, flush to zero), then restores it. Without such a mode on this host, just runs it.
///
/// `f` is a call of its own: the compiler doesn't know that arithmetic depends on the mode, and could
/// move it out past the change. It also works out arithmetic on constants itself, rounding to nearest,
/// so a test hides its numbers with `black_box`.
pub fn in_spu_mode<T>(f: impl FnOnce() -> T) -> T {
    #[inline(never)]
    fn call<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
    struct Back(Mode);
    impl Drop for Back {
        fn drop(&mut self) {
            set_mode(self.0);
        }
    }
    let _back = Back(mode());
    set_mode(SPU_MODE);
    call(f)
}

#[cfg(target_arch = "aarch64")]
mod host {
    use core::arch::aarch64::*;
    use perihelion_runtime::spu::float;

    // SAFETY (every unsafe block here that doesn't say otherwise): NEON is part of the aarch64
    // baseline, and the intrinsics touch no memory.

    pub type V = uint32x4_t;
    /// [`lookup`]'s indices, ready to use.
    pub type Ix = uint8x16_t;
    /// Which lanes have stayed in range: all ones in those.
    #[derive(Clone, Copy)]
    pub struct Range(V);

    pub type Mode = u64;
    pub const SPU_MODE: Mode = float::FPCR_RZ_FZ;
    pub fn mode() -> Mode {
        let x;
        // SAFETY: reading FPCR has no side effects.
        unsafe { core::arch::asm!("mrs {}, fpcr", out(reg) x, options(nomem, nostack)) };
        x
    }
    pub fn set_mode(m: Mode) {
        // SAFETY: only this thread's float mode, and the callers put the old one back.
        unsafe { core::arch::asm!("msr fpcr, {}", in(reg) m, options(nomem, nostack)) };
    }

    /// Whether the host's float ops truncate and flush as the SPU's do on this thread.
    #[inline(always)]
    pub fn truncates() -> bool {
        float::host_truncates()
    }

    /// Runs `f`, compiled for the processors this build is for: [`super::wide!`]'s.
    #[inline(always)]
    pub fn wide_with<T>(f: impl FnOnce() -> T) -> T {
        f()
    }

    #[inline(always)]
    pub fn v(q: [u32; 4]) -> V {
        float::neon::v(q)
    }
    #[inline(always)]
    pub fn w(x: V) -> [u32; 4] {
        float::neon::q(x)
    }
    #[inline(always)]
    pub fn w0(x: V) -> u32 {
        unsafe { vgetq_lane_u32::<0>(x) }
    }
    #[inline(always)]
    pub fn dup(x: u32) -> V {
        unsafe { vdupq_n_u32(x) }
    }
    /// The 16 bytes at `p` as they are.
    ///
    /// # Safety
    /// They are readable.
    #[inline(always)]
    pub unsafe fn load(p: *const u8) -> V {
        // SAFETY: the caller's contract.
        unsafe { vreinterpretq_u32_u8(vld1q_u8(p)) }
    }
    /// # Safety
    /// The 16 bytes at `p` are writable.
    #[inline(always)]
    pub unsafe fn store(p: *mut u8, x: V) {
        // SAFETY: the caller's contract.
        unsafe { vst1q_u8(p, vreinterpretq_u8_u32(x)) }
    }
    /// Each word's bytes reversed: SPU order to host order and back.
    #[inline(always)]
    pub fn rev(x: V) -> V {
        unsafe { vreinterpretq_u32_u8(vrev32q_u8(vreinterpretq_u8_u32(x))) }
    }

    #[inline(always)]
    pub fn add(a: V, b: V) -> V {
        unsafe { vaddq_u32(a, b) }
    }
    #[inline(always)]
    pub fn sub(a: V, b: V) -> V {
        unsafe { vsubq_u32(a, b) }
    }
    /// `a - b`, or 0 below it.
    #[inline(always)]
    pub fn sub_sat(a: V, b: V) -> V {
        unsafe { vqsubq_u32(a, b) }
    }
    #[inline(always)]
    pub fn mul(a: V, b: V) -> V {
        unsafe { vmulq_u32(a, b) }
    }
    #[inline(always)]
    pub fn and(a: V, b: V) -> V {
        unsafe { vandq_u32(a, b) }
    }
    #[inline(always)]
    pub fn or(a: V, b: V) -> V {
        unsafe { vorrq_u32(a, b) }
    }
    #[inline(always)]
    pub fn xor(a: V, b: V) -> V {
        unsafe { veorq_u32(a, b) }
    }
    /// `a & !b`
    #[inline(always)]
    pub fn andn(a: V, b: V) -> V {
        unsafe { vbicq_u32(a, b) }
    }
    /// `a | !b`
    #[inline(always)]
    pub fn orn(a: V, b: V) -> V {
        unsafe { vornq_u32(a, b) }
    }
    /// Bitwise `m ? yes : no`.
    #[inline(always)]
    pub fn sel(m: V, yes: V, no: V) -> V {
        unsafe { vbslq_u32(m, yes, no) }
    }
    #[inline(always)]
    pub fn eq(a: V, b: V) -> V {
        unsafe { vceqq_u32(a, b) }
    }
    /// Unsigned `a > b`.
    #[inline(always)]
    pub fn gt_u(a: V, b: V) -> V {
        unsafe { vcgtq_u32(a, b) }
    }
    /// Signed `a > b`.
    #[inline(always)]
    pub fn gt_i(a: V, b: V) -> V {
        unsafe { vcgtq_s32(vreinterpretq_s32_u32(a), vreinterpretq_s32_u32(b)) }
    }
    /// 0xFF in the bytes where `a` and `b` agree.
    #[inline(always)]
    pub fn eq8(a: V, b: V) -> V {
        unsafe { vreinterpretq_u32_u8(vceqq_u8(vreinterpretq_u8_u32(a), vreinterpretq_u8_u32(b))) }
    }
    /// 0xFF in the bytes of 0x80 and up.
    #[inline(always)]
    pub fn neg8(a: V) -> V {
        unsafe { vreinterpretq_u32_u8(vcltzq_s8(vreinterpretq_s8_u32(a))) }
    }
    /// The larger of each unsigned byte.
    #[inline(always)]
    pub fn max8(a: V, b: V) -> V {
        unsafe { vreinterpretq_u32_u8(vmaxq_u8(vreinterpretq_u8_u32(a), vreinterpretq_u8_u32(b))) }
    }
    #[inline(always)]
    pub fn shl<const N: i32>(a: V) -> V {
        unsafe { vshlq_n_u32::<N>(a) }
    }
    #[inline(always)]
    pub fn shr<const N: i32>(a: V) -> V {
        unsafe { vshrq_n_u32::<N>(a) }
    }
    /// All ones in the words whose top bit is set.
    #[inline(always)]
    pub fn sign(a: V) -> V {
        unsafe { vreinterpretq_u32_s32(vshrq_n_s32::<31>(vreinterpretq_s32_u32(a))) }
    }
    /// Each word rotated left by `L`; `R` is 32 - `L`.
    #[inline(always)]
    pub fn rotl<const L: i32, const R: i32>(a: V) -> V {
        const { assert!(L + R == 32) };
        unsafe { vsriq_n_u32::<R>(vshlq_n_u32::<L>(a), a) }
    }
    /// Word `i` is `a`'s word `i + N`, around the end.
    #[inline(always)]
    pub fn turn<const N: i32>(a: V) -> V {
        unsafe { vextq_u32::<N>(a, a) }
    }
    /// `a`'s word 0 in every lane.
    #[inline(always)]
    pub fn splat(a: V) -> V {
        unsafe { vdupq_laneq_u32::<0>(a) }
    }
    /// Words 0 to 3 of four quadwords, a quadword's in each lane.
    #[inline(always)]
    pub fn transpose([a, b, c, d]: [V; 4]) -> [V; 4] {
        let d64 = |x| unsafe { vreinterpretq_u64_u32(x) };
        let lo = |x, y| unsafe { vreinterpretq_u32_u64(vzip1q_u64(d64(x), d64(y))) };
        let hi = |x, y| unsafe { vreinterpretq_u32_u64(vzip2q_u64(d64(x), d64(y))) };
        let (t0, t1) = unsafe { (vtrn1q_u32(a, b), vtrn2q_u32(a, b)) };
        let (t2, t3) = unsafe { (vtrn1q_u32(c, d), vtrn2q_u32(c, d)) };
        [lo(t0, t2), lo(t1, t3), hi(t0, t2), hi(t1, t3)]
    }

    /// Indices for [`lookup`]: each byte 0 to 31, or 0x80 and up for a 0.
    #[inline(always)]
    pub fn index(i: V) -> Ix {
        unsafe { vreinterpretq_u8_u32(i) }
    }
    /// The bytes of `a:b` at `i`.
    #[inline(always)]
    pub fn lookup(a: V, b: V, i: Ix) -> V {
        unsafe {
            let ab = uint8x16x2_t(vreinterpretq_u8_u32(a), vreinterpretq_u8_u32(b));
            vreinterpretq_u32_u8(vqtbl2q_u8(ab, i))
        }
    }
    /// `i`'s words in their low byte and 0xFF, which looks up 0, in the others.
    #[inline(always)]
    fn low_bytes(i: V) -> Ix {
        index(or(i, dup(0xFFFF_FF00)))
    }
    #[inline(always)]
    fn join(x: [Ix; 3]) -> V {
        let [a, b, c] = x.map(|x| unsafe { vreinterpretq_u32_u8(x) });
        or(or(a, shl::<8>(b)), shl::<16>(c))
    }
    impl super::Table<32> {
        /// The entries at the words of `i`, each under 32.
        #[inline(always)]
        pub fn at(&self, i: V) -> V {
            let i = low_bytes(i);
            // SAFETY: each load is of one 32-byte table.
            join([0, 1, 2].map(|k| unsafe { vqtbl2q_u8(vld1q_u8_x2(self.bytes[k].as_ptr()), i) }))
        }
    }
    impl super::Table<64> {
        /// The entries at the words of `i`, each under 64.
        #[inline(always)]
        pub fn at(&self, i: V) -> V {
            let i = low_bytes(i);
            // SAFETY: each load is of one 64-byte table.
            join([0, 1, 2].map(|k| unsafe { vqtbl4q_u8(vld1q_u8_x4(self.bytes[k].as_ptr()), i) }))
        }
    }

    #[inline(always)]
    fn f(x: V) -> float32x4_t {
        unsafe { vreinterpretq_f32_u32(x) }
    }
    #[inline(always)]
    fn u(x: float32x4_t) -> V {
        unsafe { vreinterpretq_u32_f32(x) }
    }
    #[inline(always)]
    pub fn fadd(a: V, b: V) -> V {
        u(unsafe { vaddq_f32(f(a), f(b)) })
    }
    #[inline(always)]
    pub fn fsub(a: V, b: V) -> V {
        u(unsafe { vsubq_f32(f(a), f(b)) })
    }
    #[inline(always)]
    pub fn fmul(a: V, b: V) -> V {
        u(unsafe { vmulq_f32(f(a), f(b)) })
    }
    /// `a*b + c`, rounded once.
    #[inline(always)]
    pub fn fmadd(a: V, b: V, c: V) -> V {
        u(unsafe { vfmaq_f32(f(c), f(a), f(b)) })
    }
    /// `c - a*b`, rounded once.
    #[inline(always)]
    pub fn fnmadd(a: V, b: V, c: V) -> V {
        u(unsafe { vfmsq_f32(f(c), f(a), f(b)) })
    }
    /// The host's `a > b`.
    #[inline(always)]
    pub fn fgt(a: V, b: V) -> V {
        unsafe { vcgtq_f32(f(a), f(b)) }
    }
    /// The words that are a zero to the host.
    #[inline(always)]
    pub fn fzero(x: V) -> V {
        unsafe { vceqzq_f32(f(x)) }
    }
    /// The unsigned words as floats, in the thread's rounding.
    #[inline(always)]
    pub fn from_u32(x: V) -> V {
        u(unsafe { vcvtq_f32_u32(x) })
    }
    /// The floats cut to signed words, for those that fit.
    #[inline(always)]
    pub fn to_i32(x: V) -> V {
        unsafe { vreinterpretq_u32_s32(vcvtq_s32_f32(f(x))) }
    }
    /// The signed words as floats, in the thread's rounding.
    #[inline(always)]
    pub fn from_i32(x: V) -> V {
        u(unsafe { vcvtq_f32_s32(vreinterpretq_s32_u32(x)) })
    }

    impl Range {
        #[inline(always)]
        pub fn new() -> Self {
            Self(dup(!0))
        }
        /// Notes whether each float of `x` is below the largest single (not NaN either).
        #[inline(always)]
        pub fn note(&mut self, x: V) {
            unsafe {
                let m = vcaltq_f32(f(x), vdupq_n_f32(f32::MAX));
                // The and is opaque so it stays where the result is made: a plain one LLVM
                // reassociates into one tree at the end, every mask kept until then, which in
                // the narrow job's 87-op block spilled them all to the stack.
                core::arch::asm!(
                    "and {ok:v}.16b, {ok:v}.16b, {m:v}.16b",
                    ok = inout(vreg) self.0,
                    m = in(vreg) m,
                    options(pure, nomem, nostack, preserves_flags),
                );
            }
        }
        /// The lanes `m` sets are out of range.
        #[inline(always)]
        pub fn fail(&mut self, m: V) {
            self.0 = andn(self.0, m);
        }
        /// Whether every lane `skip` doesn't set stayed in range.
        #[inline(always)]
        pub fn holds_but(&self, skip: V) -> bool {
            unsafe { vminvq_u32(vorrq_u32(self.0, skip)) == !0 }
        }
        #[inline(always)]
        pub fn holds(&self) -> bool {
            unsafe { vminvq_u32(self.0) == !0 }
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod host {
    use core::arch::x86_64::*;

    // SAFETY (every unsafe block here that doesn't say otherwise): the intrinsics touch no
    // memory, and the processor has what they need: the game's start-up check asks for it
    // (`cpu_check`), and so does the runtime's own code.

    pub type V = __m128i;
    /// [`lookup`]'s indices, ready to use: pshufb's for the first register and the second.
    pub type Ix = [__m128i; 2];
    /// The largest magnitude each lane has had, as its bits shifted up by one (no sign).
    #[derive(Clone, Copy)]
    pub struct Range(V);

    pub type Mode = u32;
    /// MXCSR with its exceptions masked, FTZ and DAZ set and rounding toward zero
    /// (`SPU_MXCSR_RZFZ` in the runtime's spu_helpers.h).
    pub const SPU_MODE: Mode = 0xFFC0;
    #[inline(always)]
    pub fn mode() -> Mode {
        let mut x = 0u32;
        // SAFETY: stores MXCSR to a local.
        unsafe {
            core::arch::asm!("stmxcsr [{}]", in(reg) &raw mut x, options(nostack, preserves_flags));
        }
        x
    }
    pub fn set_mode(m: Mode) {
        // SAFETY: only this thread's float mode, and the callers put the old one back.
        unsafe {
            core::arch::asm!("ldmxcsr [{}]", in(reg) &raw const m, options(nostack, readonly, preserves_flags));
        }
    }

    /// Whether the host's float ops truncate and flush as the SPU's do on this thread. The low
    /// six bits only record what has happened.
    #[inline(always)]
    pub fn truncates() -> bool {
        mode() & !0x3F == SPU_MODE
    }

    /// Runs `f` with the instructions of the processors this build is for, if `f` is inlined
    /// here. Only a closure with `#[inline(always)]` is sure to be, however few callers it has:
    /// use [`super::wide!`], which writes that.
    #[inline(always)]
    pub fn wide_with<T>(f: impl FnOnce() -> T) -> T {
        #[cfg_attr(feature = "avx2", target_feature(enable = "avx2,fma,bmi2"))]
        #[cfg_attr(not(feature = "avx2"), target_feature(enable = "sse4.2,popcnt"))]
        fn on<T>(f: impl FnOnce() -> T) -> T {
            f()
        }
        // SAFETY: as above.
        unsafe { on(f) }
    }

    #[inline(always)]
    pub fn v(q: [u32; 4]) -> V {
        // SAFETY: the same 16 bytes, any of them valid.
        unsafe { core::mem::transmute::<[u32; 4], V>(q) }
    }
    #[inline(always)]
    pub fn w(x: V) -> [u32; 4] {
        // SAFETY: as in `v`.
        unsafe { core::mem::transmute::<V, [u32; 4]>(x) }
    }
    #[inline(always)]
    pub fn w0(x: V) -> u32 {
        unsafe { _mm_cvtsi128_si32(x) as u32 }
    }
    #[inline(always)]
    pub fn dup(x: u32) -> V {
        unsafe { _mm_set1_epi32(x as i32) }
    }
    /// The 16 bytes at `p` as they are.
    ///
    /// # Safety
    /// They are readable.
    #[inline(always)]
    pub unsafe fn load(p: *const u8) -> V {
        // SAFETY: the caller's contract.
        unsafe { _mm_loadu_si128(p.cast()) }
    }
    /// # Safety
    /// The 16 bytes at `p` are writable.
    #[inline(always)]
    pub unsafe fn store(p: *mut u8, x: V) {
        // SAFETY: the caller's contract.
        unsafe { _mm_storeu_si128(p.cast(), x) }
    }
    /// Each word's bytes reversed: SPU order to host order and back.
    #[inline(always)]
    pub fn rev(x: V) -> V {
        unsafe {
            let i = v([0x0001_0203, 0x0405_0607, 0x0809_0A0B, 0x0C0D_0E0F]);
            _mm_shuffle_epi8(x, i)
        }
    }

    #[inline(always)]
    pub fn add(a: V, b: V) -> V {
        unsafe { _mm_add_epi32(a, b) }
    }
    #[inline(always)]
    pub fn sub(a: V, b: V) -> V {
        unsafe { _mm_sub_epi32(a, b) }
    }
    /// `a - b`, or 0 below it.
    #[inline(always)]
    pub fn sub_sat(a: V, b: V) -> V {
        unsafe { _mm_sub_epi32(_mm_max_epu32(a, b), b) }
    }
    #[inline(always)]
    pub fn mul(a: V, b: V) -> V {
        unsafe { _mm_mullo_epi32(a, b) }
    }
    #[inline(always)]
    pub fn and(a: V, b: V) -> V {
        unsafe { _mm_and_si128(a, b) }
    }
    #[inline(always)]
    pub fn or(a: V, b: V) -> V {
        unsafe { _mm_or_si128(a, b) }
    }
    #[inline(always)]
    pub fn xor(a: V, b: V) -> V {
        unsafe { _mm_xor_si128(a, b) }
    }
    /// `a & !b`
    #[inline(always)]
    pub fn andn(a: V, b: V) -> V {
        unsafe { _mm_andnot_si128(b, a) }
    }
    /// `a | !b`
    #[inline(always)]
    pub fn orn(a: V, b: V) -> V {
        or(a, xor(b, dup(!0)))
    }
    /// Bitwise `m ? yes : no`.
    #[inline(always)]
    pub fn sel(m: V, yes: V, no: V) -> V {
        or(and(m, yes), andn(no, m))
    }
    #[inline(always)]
    pub fn eq(a: V, b: V) -> V {
        unsafe { _mm_cmpeq_epi32(a, b) }
    }
    /// Unsigned `a > b`.
    #[inline(always)]
    pub fn gt_u(a: V, b: V) -> V {
        gt_i(xor(a, dup(1 << 31)), xor(b, dup(1 << 31)))
    }
    /// Signed `a > b`.
    #[inline(always)]
    pub fn gt_i(a: V, b: V) -> V {
        unsafe { _mm_cmpgt_epi32(a, b) }
    }
    /// 0xFF in the bytes where `a` and `b` agree.
    #[inline(always)]
    pub fn eq8(a: V, b: V) -> V {
        unsafe { _mm_cmpeq_epi8(a, b) }
    }
    /// 0xFF in the bytes of 0x80 and up.
    #[inline(always)]
    pub fn neg8(a: V) -> V {
        unsafe { _mm_cmpgt_epi8(_mm_setzero_si128(), a) }
    }
    /// The larger of each unsigned byte.
    #[inline(always)]
    pub fn max8(a: V, b: V) -> V {
        unsafe { _mm_max_epu8(a, b) }
    }
    #[inline(always)]
    pub fn shl<const N: i32>(a: V) -> V {
        unsafe { _mm_slli_epi32::<N>(a) }
    }
    #[inline(always)]
    pub fn shr<const N: i32>(a: V) -> V {
        unsafe { _mm_srli_epi32::<N>(a) }
    }
    /// All ones in the words whose top bit is set.
    #[inline(always)]
    pub fn sign(a: V) -> V {
        unsafe { _mm_srai_epi32::<31>(a) }
    }
    /// Each word rotated left by `L`; `R` is 32 - `L`.
    #[inline(always)]
    pub fn rotl<const L: i32, const R: i32>(a: V) -> V {
        const { assert!(L + R == 32) };
        or(shl::<L>(a), shr::<R>(a))
    }
    /// Word `i` is `a`'s word `i + N`, around the end.
    #[inline(always)]
    pub fn turn<const N: i32>(a: V) -> V {
        unsafe {
            match N {
                1 => _mm_shuffle_epi32::<0b00_11_10_01>(a),
                2 => _mm_shuffle_epi32::<0b01_00_11_10>(a),
                3 => _mm_shuffle_epi32::<0b10_01_00_11>(a),
                _ => a,
            }
        }
    }
    /// `a`'s word 0 in every lane.
    #[inline(always)]
    pub fn splat(a: V) -> V {
        unsafe { _mm_shuffle_epi32::<0>(a) }
    }
    /// Words 0 to 3 of four quadwords, a quadword's in each lane.
    #[inline(always)]
    pub fn transpose([a, b, c, d]: [V; 4]) -> [V; 4] {
        unsafe {
            let (t0, t1) = (_mm_unpacklo_epi32(a, b), _mm_unpackhi_epi32(a, b));
            let (t2, t3) = (_mm_unpacklo_epi32(c, d), _mm_unpackhi_epi32(c, d));
            [
                _mm_unpacklo_epi64(t0, t2),
                _mm_unpackhi_epi64(t0, t2),
                _mm_unpacklo_epi64(t1, t3),
                _mm_unpackhi_epi64(t1, t3),
            ]
        }
    }

    /// Indices for [`lookup`]: each byte 0 to 31, or 0xFF for a 0. pshufb takes the low four
    /// bits and gives 0 for a set top bit, so 0x70 more leaves the first register's indices and
    /// 16 less the second's.
    #[inline(always)]
    pub fn index(i: V) -> Ix {
        unsafe {
            [
                _mm_adds_epu8(i, _mm_set1_epi8(0x70)),
                _mm_sub_epi8(i, _mm_set1_epi8(16)),
            ]
        }
    }
    /// The bytes of `a:b` at `i`.
    #[inline(always)]
    pub fn lookup(a: V, b: V, [i, j]: Ix) -> V {
        unsafe { or(_mm_shuffle_epi8(a, i), _mm_shuffle_epi8(b, j)) }
    }
    impl<const N: usize> super::Table<N> {
        /// The entries at the words of `i`, each under `N`.
        #[inline(always)]
        pub fn at(&self, i: V) -> V {
            self.pick(i)
        }
    }

    #[inline(always)]
    fn f(x: V) -> __m128 {
        unsafe { _mm_castsi128_ps(x) }
    }
    #[inline(always)]
    fn u(x: __m128) -> V {
        unsafe { _mm_castps_si128(x) }
    }
    #[inline(always)]
    pub fn fadd(a: V, b: V) -> V {
        u(unsafe { _mm_add_ps(f(a), f(b)) })
    }
    #[inline(always)]
    pub fn fsub(a: V, b: V) -> V {
        u(unsafe { _mm_sub_ps(f(a), f(b)) })
    }
    #[inline(always)]
    pub fn fmul(a: V, b: V) -> V {
        u(unsafe { _mm_mul_ps(f(a), f(b)) })
    }
    /// `a*b + c`, rounded once.
    #[cfg(feature = "avx2")]
    #[inline(always)]
    pub fn fmadd(a: V, b: V, c: V) -> V {
        u(unsafe { _mm_fmadd_ps(f(a), f(b), f(c)) })
    }
    /// `a*b + c`, truncated once ([`SPU_MODE`]): the product of two singles is exact in
    /// double, the sum truncates to 53 bits and then to 24, which is the exact sum truncated.
    #[cfg(not(feature = "avx2"))]
    #[inline(always)]
    pub fn fmadd(a: V, b: V, c: V) -> V {
        unsafe {
            let half = |a, b, c| {
                let (a, b, c) = (_mm_cvtps_pd(a), _mm_cvtps_pd(b), _mm_cvtps_pd(c));
                _mm_cvtpd_ps(_mm_add_pd(_mm_mul_pd(a, b), c))
            };
            let up = |x| _mm_movehl_ps(x, x);
            let (a, b, c) = (f(a), f(b), f(c));
            u(_mm_movelh_ps(half(a, b, c), half(up(a), up(b), up(c))))
        }
    }
    /// `c - a*b`, rounded once.
    #[inline(always)]
    pub fn fnmadd(a: V, b: V, c: V) -> V {
        #[cfg(feature = "avx2")]
        {
            u(unsafe { _mm_fnmadd_ps(f(a), f(b), f(c)) })
        }
        #[cfg(not(feature = "avx2"))]
        {
            fmadd(xor(a, dup(1 << 31)), b, c)
        }
    }
    /// The host's `a > b`.
    #[inline(always)]
    pub fn fgt(a: V, b: V) -> V {
        u(unsafe { _mm_cmpgt_ps(f(a), f(b)) })
    }
    /// The words that are a zero to the host.
    #[inline(always)]
    pub fn fzero(x: V) -> V {
        u(unsafe { _mm_cmpeq_ps(f(x), _mm_setzero_ps()) })
    }
    /// The unsigned words as floats, in the thread's rounding: the halves convert and scale
    /// exactly, so only their sum rounds.
    #[inline(always)]
    pub fn from_u32(x: V) -> V {
        let (hi, lo) = (from_i32(shr::<16>(x)), from_i32(and(x, dup(0xFFFF))));
        fadd(fmul(hi, dup(65536f32.to_bits())), lo)
    }
    /// The floats cut to signed words, for those that fit.
    #[inline(always)]
    pub fn to_i32(x: V) -> V {
        unsafe { _mm_cvttps_epi32(f(x)) }
    }
    /// The signed words as floats, in the thread's rounding.
    #[inline(always)]
    pub fn from_i32(x: V) -> V {
        u(unsafe { _mm_cvtepi32_ps(x) })
    }

    impl Range {
        /// `f32::MAX`'s magnitude, shifted up by one.
        const MAX: u32 = f32::MAX.to_bits() << 1;

        #[inline(always)]
        pub fn new() -> Self {
            Self(dup(0))
        }
        /// Notes whether each float of `x` is below the largest single (not NaN either).
        #[inline(always)]
        pub fn note(&mut self, x: V) {
            self.0 = unsafe { _mm_max_epu32(self.0, _mm_add_epi32(x, x)) };
        }
        /// The lanes `m` sets are out of range.
        #[inline(always)]
        pub fn fail(&mut self, m: V) {
            self.0 = or(self.0, m);
        }
        /// Whether every lane `skip` doesn't set stayed in range.
        #[inline(always)]
        pub fn holds_but(&self, skip: V) -> bool {
            Self(andn(self.0, skip)).holds()
        }
        #[inline(always)]
        pub fn holds(&self) -> bool {
            unsafe {
                let past = _mm_cmpeq_epi32(_mm_max_epu32(self.0, dup(Self::MAX)), self.0);
                _mm_movemask_epi8(past) == 0
            }
        }
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
mod host {
    pub type V = [u32; 4];
    /// [`lookup`]'s indices.
    pub type Ix = V;
    /// Which lanes have stayed in range: all ones in those.
    #[derive(Clone, Copy)]
    pub struct Range(V);

    pub type Mode = ();
    pub const SPU_MODE: Mode = ();
    pub fn mode() -> Mode {}
    pub fn set_mode((): Mode) {}

    /// Never: the kernels take the exact ops, or the lifted code runs.
    pub fn truncates() -> bool {
        false
    }
    pub fn wide_with<T>(f: impl FnOnce() -> T) -> T {
        f()
    }

    fn zip(a: V, b: V, f: impl Fn(u32, u32) -> u32) -> V {
        std::array::from_fn(|i| f(a[i], b[i]))
    }
    const fn mask(x: bool) -> u32 {
        (x as u32).wrapping_neg()
    }
    fn bytes(x: V) -> [u8; 16] {
        std::array::from_fn(|i| x[i / 4].to_ne_bytes()[i % 4])
    }
    fn of_bytes(b: [u8; 16]) -> V {
        std::array::from_fn(|i| u32::from_ne_bytes([0, 1, 2, 3].map(|k| b[4 * i + k])))
    }
    fn zip8(a: V, b: V, f: impl Fn(u8, u8) -> u8) -> V {
        let (a, b) = (bytes(a), bytes(b));
        of_bytes(std::array::from_fn(|i| f(a[i], b[i])))
    }

    pub fn v(q: [u32; 4]) -> V {
        q
    }
    pub fn w(x: V) -> [u32; 4] {
        x
    }
    pub fn w0(x: V) -> u32 {
        x[0]
    }
    pub fn dup(x: u32) -> V {
        [x; 4]
    }
    /// The 16 bytes at `p` as they are.
    ///
    /// # Safety
    /// They are readable.
    pub unsafe fn load(p: *const u8) -> V {
        // SAFETY: the caller's contract.
        unsafe { p.cast::<V>().read_unaligned() }
    }
    /// # Safety
    /// The 16 bytes at `p` are writable.
    pub unsafe fn store(p: *mut u8, x: V) {
        // SAFETY: the caller's contract.
        unsafe { p.cast::<V>().write_unaligned(x) }
    }
    /// Each word's bytes reversed: SPU order to host order and back.
    pub fn rev(x: V) -> V {
        x.map(u32::swap_bytes)
    }
    pub fn add(a: V, b: V) -> V {
        zip(a, b, u32::wrapping_add)
    }
    pub fn sub(a: V, b: V) -> V {
        zip(a, b, u32::wrapping_sub)
    }
    /// `a - b`, or 0 below it.
    pub fn sub_sat(a: V, b: V) -> V {
        zip(a, b, u32::saturating_sub)
    }
    pub fn mul(a: V, b: V) -> V {
        zip(a, b, u32::wrapping_mul)
    }
    pub fn and(a: V, b: V) -> V {
        zip(a, b, |a, b| a & b)
    }
    pub fn or(a: V, b: V) -> V {
        zip(a, b, |a, b| a | b)
    }
    pub fn xor(a: V, b: V) -> V {
        zip(a, b, |a, b| a ^ b)
    }
    /// `a & !b`
    pub fn andn(a: V, b: V) -> V {
        zip(a, b, |a, b| a & !b)
    }
    /// `a | !b`
    pub fn orn(a: V, b: V) -> V {
        zip(a, b, |a, b| a | !b)
    }
    /// Bitwise `m ? yes : no`.
    pub fn sel(m: V, yes: V, no: V) -> V {
        or(and(m, yes), andn(no, m))
    }
    pub fn eq(a: V, b: V) -> V {
        zip(a, b, |a, b| mask(a == b))
    }
    /// Unsigned `a > b`.
    pub fn gt_u(a: V, b: V) -> V {
        zip(a, b, |a, b| mask(a > b))
    }
    /// Signed `a > b`.
    pub fn gt_i(a: V, b: V) -> V {
        zip(a, b, |a, b| mask(a as i32 > b as i32))
    }
    /// 0xFF in the bytes where `a` and `b` agree.
    pub fn eq8(a: V, b: V) -> V {
        zip8(a, b, |a, b| mask(a == b) as u8)
    }
    /// 0xFF in the bytes of 0x80 and up.
    pub fn neg8(a: V) -> V {
        zip8(a, a, |a, _| mask(a >= 0x80) as u8)
    }
    /// The larger of each unsigned byte.
    pub fn max8(a: V, b: V) -> V {
        zip8(a, b, u8::max)
    }
    pub fn shl<const N: i32>(a: V) -> V {
        a.map(|x| x << N)
    }
    pub fn shr<const N: i32>(a: V) -> V {
        a.map(|x| x >> N)
    }
    /// All ones in the words whose top bit is set.
    pub fn sign(a: V) -> V {
        a.map(|x| mask(x >> 31 != 0))
    }
    /// Each word rotated left by `L`; `R` is 32 - `L`.
    pub fn rotl<const L: i32, const R: i32>(a: V) -> V {
        const { assert!(L + R == 32) };
        a.map(|x| x.rotate_left(L as u32))
    }
    /// Word `i` is `a`'s word `i + N`, around the end.
    pub fn turn<const N: i32>(a: V) -> V {
        std::array::from_fn(|i| a[(i + N as usize) % 4])
    }
    /// `a`'s word 0 in every lane.
    pub fn splat(a: V) -> V {
        [a[0]; 4]
    }
    /// Words 0 to 3 of four quadwords, a quadword's in each lane.
    pub fn transpose(q: [V; 4]) -> [V; 4] {
        std::array::from_fn(|k| q.map(|w| w[k]))
    }
    pub fn index(i: V) -> Ix {
        i
    }
    /// The bytes of `a:b` at `i`, 0 past them.
    pub fn lookup(a: V, b: V, i: Ix) -> V {
        let (a, b) = (bytes(a), bytes(b));
        of_bytes(bytes(i).map(|i| {
            let i = i as usize;
            a.get(i).or_else(|| b.get(i - 16)).copied().unwrap_or(0)
        }))
    }
    impl<const N: usize> super::Table<N> {
        /// The entries at the words of `i`, each under `N`.
        pub fn at(&self, i: V) -> V {
            self.pick(i)
        }
    }

    fn float(a: V, b: V, f: impl Fn(f32, f32) -> f32) -> V {
        zip(a, b, |a, b| {
            f(f32::from_bits(a), f32::from_bits(b)).to_bits()
        })
    }
    pub fn fadd(a: V, b: V) -> V {
        float(a, b, |a, b| a + b)
    }
    pub fn fsub(a: V, b: V) -> V {
        float(a, b, |a, b| a - b)
    }
    pub fn fmul(a: V, b: V) -> V {
        float(a, b, |a, b| a * b)
    }
    /// `a*b + c`, rounded once.
    pub fn fmadd(a: V, b: V, c: V) -> V {
        let [a, b, c] = [a, b, c].map(|x| x.map(f32::from_bits));
        std::array::from_fn(|i| a[i].mul_add(b[i], c[i]).to_bits())
    }
    /// `c - a*b`, rounded once.
    pub fn fnmadd(a: V, b: V, c: V) -> V {
        fmadd(xor(a, dup(1 << 31)), b, c)
    }
    /// The host's `a > b`.
    pub fn fgt(a: V, b: V) -> V {
        zip(a, b, |a, b| mask(f32::from_bits(a) > f32::from_bits(b)))
    }
    /// The words that are a zero to the host.
    pub fn fzero(x: V) -> V {
        x.map(|x| mask(f32::from_bits(x) == 0.0))
    }
    /// The unsigned words as floats.
    pub fn from_u32(x: V) -> V {
        x.map(|x| (x as f32).to_bits())
    }
    /// The floats cut to signed words, for those that fit.
    pub fn to_i32(x: V) -> V {
        x.map(|x| f32::from_bits(x) as i32 as u32)
    }
    /// The signed words as floats.
    pub fn from_i32(x: V) -> V {
        x.map(|x| (x as i32 as f32).to_bits())
    }

    impl Range {
        pub fn new() -> Self {
            Self(dup(!0))
        }
        /// Notes whether each float of `x` is below the largest single (not NaN either).
        pub fn note(&mut self, x: V) {
            self.0 = and(self.0, x.map(|x| mask(f32::from_bits(x).abs() < f32::MAX)));
        }
        /// The lanes `m` sets are out of range.
        pub fn fail(&mut self, m: V) {
            self.0 = andn(self.0, m);
        }
        /// Whether every lane `skip` doesn't set stayed in range.
        pub fn holds_but(&self, skip: V) -> bool {
            or(self.0, skip) == dup(!0)
        }
        pub fn holds(&self) -> bool {
            self.0 == dup(!0)
        }
    }
}

/// In range so far, on whichever host.
impl Default for Range {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::spu_ops::Rng;

    fn each(a: [u32; 4], b: [u32; 4], f: impl Fn(u32, u32) -> u32) -> [u32; 4] {
        std::array::from_fn(|i| f(a[i], b[i]))
    }

    /// Every integer op is its word (or byte) by word form.
    #[test]
    fn the_integer_ops_are_the_words() {
        let mut g = Rng(0x51D0_57A7);
        let mask = |x: bool| u32::from(x).wrapping_neg();
        for k in 0..20_000 {
            let r = g.regs();
            let (a, mut b, c) = (r[0], r[1], r[2]);
            if k % 4 == 0 {
                b[k / 4 % 4] = a[k / 4 % 4];
            }
            let (x, y, z) = (v(a), v(b), v(c));
            let two = |f: fn(V, V) -> V| wide!(w(f(x, y)));
            assert_eq!(two(add), each(a, b, u32::wrapping_add));
            assert_eq!(two(sub), each(a, b, u32::wrapping_sub));
            assert_eq!(two(sub_sat), each(a, b, u32::saturating_sub));
            assert_eq!(two(mul), each(a, b, u32::wrapping_mul));
            assert_eq!(two(andn), each(a, b, |a, b| a & !b));
            assert_eq!(two(orn), each(a, b, |a, b| a | !b));
            assert_eq!(two(eq), each(a, b, |a, b| mask(a == b)));
            assert_eq!(two(gt_u), each(a, b, |a, b| mask(a > b)));
            assert_eq!(two(gt_i), each(a, b, |a, b| mask(a as i32 > b as i32)));
            let by = |f: fn(u8, u8) -> u8| {
                each(a, b, |a, b| {
                    let (a, b) = (a.to_ne_bytes(), b.to_ne_bytes());
                    u32::from_ne_bytes(std::array::from_fn(|i| f(a[i], b[i])))
                })
            };
            assert_eq!(two(eq8), by(|a, b| u8::from(a == b).wrapping_neg()));
            assert_eq!(two(max8), by(u8::max));
            assert_eq!(two(|a, _| neg8(a)), by(|a, _| (a >> 7).wrapping_neg()));
            let one = |f: fn(V) -> V| wide!(w(f(x)));
            assert_eq!(one(rev), a.map(u32::swap_bytes));
            assert_eq!(one(sign), a.map(|x| mask(x >> 31 != 0)));
            assert_eq!(one(rotl::<9, 23>), a.map(|x| x.rotate_left(9)));
            assert_eq!(one(splat), [a[0]; 4]);
            assert_eq!(one(turn::<1>), [a[1], a[2], a[3], a[0]]);
            assert_eq!(one(turn::<2>), [a[2], a[3], a[0], a[1]]);
            assert_eq!(one(turn::<3>), [a[3], a[0], a[1], a[2]]);
            assert_eq!(
                wide!(w(sel(z, x, y))),
                std::array::from_fn(|i| (a[i] & c[i]) | (b[i] & !c[i]))
            );
            let q = [a, b, c, r[3]];
            assert_eq!(
                wide!(transpose(q.map(v)).map(w)),
                std::array::from_fn(|k| q.map(|w| w[k]))
            );
        }
    }

    /// The conversions truncate under the SPU's mode, and the range notes what a float past it
    /// or a NaN is, in the lanes asked for.
    #[test]
    fn the_float_mode_is_the_spus() {
        if !in_spu_mode(truncates) {
            return;
        }
        assert!(!truncates(), "the mode is put back");
        in_spu_mode(|| {
            let mut g = Rng(0xC0_57A7);
            let cut = |x: u64| {
                let s = 40 - x.leading_zeros().min(40);
                ((x >> s << s) as f32).to_bits()
            };
            for k in 0..100_000u32 {
                let a = [g.next(), g.next() >> (k % 32), k, u32::MAX - k];
                let a = std::hint::black_box(a);
                assert_eq!(wide!(w(from_u32(v(a)))), a.map(|x| cut(x.into())), "{a:X?}");
                let want = a.map(|x| {
                    let x = x as i32;
                    cut(x.unsigned_abs().into()) | (u32::from(x < 0) << 31)
                });
                assert_eq!(wide!(w(from_i32(v(a)))), want, "{a:X?}");
            }
        });
        for (x, ok) in [
            (0, true),
            (0x7F7F_FFFE, true),
            (0xFF7F_FFFE, true),
            (0x7F7F_FFFF, false),
            (0xFF7F_FFFF, false),
            (0x7F80_0000, false),
            (0xFFC0_0001, false),
        ] {
            for k in 0..4 {
                let mut q = [1f32.to_bits(), 0, 0x8000_0000, 0xC000_0000];
                q[k] = x;
                let mut lane = [0; 4];
                lane[k] = !0;
                wide!({
                    let mut r = Range::new();
                    r.note(v(q));
                    r.note(dup(0));
                    assert_eq!(r.holds(), ok, "{x:X}");
                    assert!(r.holds_but(v(lane)));
                    r.fail(v(lane));
                    assert!(!r.holds() && r.holds_but(v(lane)));
                });
            }
        }
    }
}
