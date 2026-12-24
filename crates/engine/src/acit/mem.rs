//! Guest memory for the hooks, through the runtime's accessors (big-endian, with the
//! runtime's coherency and memory-mapped I/O handling), and the arena for plain byte reads.

unsafe extern "C" {
    fn vm_read8(a: u64) -> u8;
    fn vm_read32(a: u64) -> u32;
    fn vm_read64(a: u64) -> u64;
    fn vm_write8(a: u64, v: u8);
    fn vm_write32(a: u64, v: u32);
    fn vm_write64(a: u64, v: u64);
    static vm_base: *mut u8;
}

pub fn r8(ea: u32) -> u8 {
    // SAFETY: the runtime's accessor takes any guest address.
    unsafe { vm_read8(u64::from(ea)) }
}
pub fn r32(ea: u32) -> u32 {
    // SAFETY: as above.
    unsafe { vm_read32(u64::from(ea)) }
}
pub fn r64(ea: u32) -> u64 {
    // SAFETY: as above.
    unsafe { vm_read64(u64::from(ea)) }
}
pub fn w8(ea: u32, v: u8) {
    // SAFETY: as above.
    unsafe { vm_write8(u64::from(ea), v) }
}
pub fn w32(ea: u32, v: u32) {
    // SAFETY: as above.
    unsafe { vm_write32(u64::from(ea), v) }
}
pub fn w64(ea: u32, v: u64) {
    // SAFETY: as above.
    unsafe { vm_write64(u64::from(ea), v) }
}
pub fn rf(ea: u32) -> f32 {
    f32::from_bits(r32(ea))
}
pub fn wf(ea: u32, v: f32) {
    w32(ea, v.to_bits());
}
/// A big-endian 64-bit value read as two words.
pub fn rd64(ea: u32) -> u64 {
    (u64::from(r32(ea)) << 32) | u64::from(r32(ea + 4))
}
/// And written as two.
#[allow(clippy::cast_possible_truncation)]
pub fn wr64(ea: u32, v: u64) {
    w32(ea, (v >> 32) as u32);
    w32(ea + 4, v as u32);
}

/// The guest arena.
pub fn arena() -> *mut u8 {
    // SAFETY: set once at start, before any hook runs.
    unsafe { vm_base }
}

/// A byte straight from the arena.
pub fn byte(ea: u32) -> u8 {
    // SAFETY: guest addresses are inside the 4 GiB arena.
    unsafe { arena().add(ea as usize).read() }
}

/// A byte straight into the arena.
pub fn set_byte(ea: u32, v: u8) {
    // SAFETY: as above.
    unsafe { arena().add(ea as usize).write(v) }
}

/// Bytes straight into the arena.
pub fn put(ea: u32, b: &[u8]) {
    // SAFETY: as above; the hooks only write below the guest stack pointer or into game data.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), arena().add(ea as usize), b.len()) }
}

/// The C string at `ea` from the arena, at most `max` bytes, lossily as UTF-8.
pub fn cstr(ea: u32, max: usize) -> String {
    let mut v = Vec::new();
    if ea == 0 {
        return String::new();
    }
    for i in 0..max {
        let c = byte(ea.wrapping_add(u32::try_from(i).unwrap_or(u32::MAX)));
        if c == 0 {
            break;
        }
        v.push(c);
    }
    String::from_utf8_lossy(&v).into_owned()
}

/// The C string at `ea` through the accessors, at most `max` bytes.
pub fn cstr_vm(ea: u32, max: usize) -> String {
    let mut v = Vec::new();
    if ea == 0 {
        return String::new();
    }
    for i in 0..max {
        let c = r8(ea.wrapping_add(u32::try_from(i).unwrap_or(u32::MAX)));
        if c == 0 {
            break;
        }
        v.push(c);
    }
    String::from_utf8_lossy(&v).into_owned()
}

/// `n` bytes of a Lua string body at `ea`, lossily.
pub fn bytes_str(ea: u32, n: u32) -> String {
    let v: Vec<u8> = (0..n).map(|j| byte(ea.wrapping_add(j))).collect();
    String::from_utf8_lossy(&v).into_owned()
}
