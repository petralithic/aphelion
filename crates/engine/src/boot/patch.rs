//! A game's data patches: 32-bit words of its loaded data, given by its profile's
//! `[[boot.patch]]` and changed before any of its code runs. `APH_GAME_PATCHES=0` leaves them
//! all out.

use super::sys::elog;

/// Writes each patch (address, the word there, its new value) to the guest space at `vm`. All of
/// them or, when one's word isn't what the profile says, none.
///
/// # Safety
/// `vm` holds every patch's address, and nothing else uses that memory during the call.
unsafe fn apply(vm: *mut u8, patches: &[(u32, u32, u32)]) -> Result<(), String> {
    for &(address, from, _) in patches {
        // SAFETY: the caller's contract.
        let is = u32::from_be_bytes(unsafe { vm.add(address as usize).cast::<[u8; 4]>().read() });
        if is != from {
            return Err(format!(
                "0x{address:08X} holds 0x{is:08X}, not 0x{from:08X}"
            ));
        }
    }
    for &(address, _, to) in patches {
        // SAFETY: as above.
        unsafe {
            (vm.add(address as usize).cast::<[u8; 4]>()).write(to.to_be_bytes());
        }
    }
    Ok(())
}

/// The boot's step: the program is loaded and nothing of it has run.
pub fn start(patches: &[(u32, u32, u32)]) {
    if patches.is_empty() {
        return;
    }
    if std::env::var("APH_GAME_PATCHES").is_ok_and(|v| v == "0") {
        elog!("[patch] none: APH_GAME_PATCHES=0");
        return;
    }
    // SAFETY: the whole guest space is there, and no guest thread runs yet.
    match unsafe { apply(super::guest_vm::base(), patches) } {
        Ok(()) => {
            for (address, from, to) in patches {
                elog!("[patch] 0x{address:08X}: 0x{from:08X} -> 0x{to:08X}");
            }
        }
        Err(e) => elog!("[patch] none applied: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::apply;

    #[test]
    fn all_or_none() {
        let mut vm = [0, 0, 0, 1, 0, 0, 0, 2];
        // SAFETY: both addresses are inside it.
        let e = unsafe { apply(vm.as_mut_ptr(), &[(0, 1, 9), (4, 3, 9)]) }.unwrap_err();
        assert_eq!(e, "0x00000004 holds 0x00000002, not 0x00000003");
        assert_eq!(vm, [0, 0, 0, 1, 0, 0, 0, 2]);
        // SAFETY: as above.
        unsafe { apply(vm.as_mut_ptr(), &[(0, 1, 0x0102_0304), (4, 2, 9)]) }.unwrap();
        assert_eq!(vm, [1, 2, 3, 4, 0, 0, 0, 9]);
    }
}
