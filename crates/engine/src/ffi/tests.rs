use super::*;

struct Nop(u32);

impl Mfc for Nop {
    fn dma(&mut self, _: &Ls, _: u32, _: u32, _: u32, _: u32, _: u32) {
        self.0 += 1;
    }
    fn wait_all(&mut self, _: u32) {}
}

impl LockMfc for Nop {
    fn clock(&mut self) -> u32 {
        0
    }
    fn atomic_stat(&mut self) -> u32 {
        1
    }
}

static PROBE: Kernel = Kernel::new("probe", "APH_TEST_PROBE", KEPT, |ls, gpr, mfc| {
    let [ea, size, c, _] = gpr[3];
    mfc.dma(ls, 0, ea, size, 0, c);
});

fn run(ea: u32, size: u32, c: u32) -> (bool, u32) {
    let mut store = vec![0u8; LS_SIZE].into_boxed_slice();
    let store: &mut [u8; LS_SIZE] = (&mut *store).try_into().unwrap();
    let mut ls = Ls::new(store);
    // GET window 0x1000..=0x1FFF, PUT window 0x8000..=0x8FFF.
    for (i, w) in [0x1000u32, 0x1FFF, 0x8000, 0x8FFF].into_iter().enumerate() {
        ls.set_w(GUARD + 4 * i as u32, w);
    }
    let mut regs = [[0u32; 4]; 128];
    regs[3] = [ea, size, c, 0];
    let mut mfc = Nop(0);
    let ok = run_guarded(&PROBE, &mut ls, &mut regs, &mut mfc);
    (ok, mfc.0)
}

#[test]
fn the_guard_stops_overlapping_gets_and_puts_only() {
    assert_eq!(run(0x0F00, 0x100, cmd::GET), (false, 0)); // ends on the window's start
    assert_eq!(run(0x0E00, 0x100, cmd::GET), (true, 1)); // ends just before
    assert_eq!(run(0x2000, 0x10, cmd::GET), (true, 1)); // starts after
    assert_eq!(run(0x1800, 0x10, cmd::PUT), (true, 1)); // GET window, but a PUT
    assert_eq!(run(0x8800, 0x10, cmd::PUT), (false, 0));
    assert_eq!(run(0x1800, 0x10, cmd::GETL), (true, 1)); // lists aren't guarded
}

#[test]
fn an_unset_switch_runs_the_kernels_default() {
    // Locals, not statics: a static here can be merged (AArch64 global merging) with a
    // PPU kernel's static, which then pulls in PPU code that needs the runtime to link.
    let on = Kernel::new("on", "APH_TEST_UNSET_ON", KEPT, |_, _, _| {});
    let off = Kernel::new("off", "APH_TEST_UNSET_OFF", KEPT, |_, _, _| {}).off_by_default();
    assert!(on.mode() == Mode::Native);
    assert!(off.mode() == Mode::Lifted);
}

#[test]
fn lifted_when_overrides_the_default() {
    static FORCED: Kernel =
        Kernel::new("forced", "APH_TEST_FORCED", KEPT, |_, _, _| {}).lifted_when(|| true);
    assert!(FORCED.mode() == Mode::Lifted);
}

#[test]
fn list_elements_start_new_quadwords_and_stop_at_a_stall() {
    let mut store = vec![0u8; LS_SIZE].into_boxed_slice();
    let store: &mut [u8; LS_SIZE] = (&mut *store).try_into().unwrap();
    let mut ls = Ls::new(store);
    let els = [
        (20, 0x1000),
        (0, 0x2000),
        (16, 0x3004),
        (0x8000_0008, 0x4000),
        (8, 0x5000),
    ];
    for (i, (size, ea)) in els.into_iter().enumerate() {
        ls.set_w(0x100 + 8 * i as u32, size);
        ls.set_w(0x104 + 8 * i as u32, ea);
    }
    assert_eq!(
        list_pieces(&ls, 0x800, 0x100, 40).collect::<Vec<_>>(),
        [(0x800, 0x1000, 20), (0x824, 0x3004, 16), (0x830, 0x4000, 8)]
    );
}

/// Guest memory for the inline runner: GETs, list GETs and PUTs on a byte vector.
struct Guest(Vec<u8>);

impl Mfc for Guest {
    fn dma(&mut self, ls: &Ls, lsa: u32, eal: u32, size: u32, _: u32, c: u32) {
        let p = ls.as_ptr() as *mut u8;
        let get = |g: &Guest, lsa: u32, ea: u32, n: u32| {
            for i in 0..n {
                // SAFETY: masked into the test's local store.
                unsafe { *p.add((lsa + i) as usize & (LS_SIZE - 1)) = g.0[(ea + i) as usize] };
            }
        };
        match c {
            cmd::GET => get(self, lsa, eal, size),
            cmd::GETL => {
                let mut to = lsa;
                for e in (0..size).step_by(8) {
                    let n = ls.w(eal + e) & 0x7FFF;
                    get(self, to, ls.w(eal + e + 4), n);
                    to += n;
                }
            }
            _ => {
                let b = ls.bytes_at(lsa, size as usize);
                self.0[eal as usize..(eal + size) as usize].copy_from_slice(&b);
            }
        }
    }
    fn wait_all(&mut self, _: u32) {}
}

#[test]
fn inline_run_writes_the_block_and_the_check_sees_it() {
    let mut g = Guest(vec![0; 0x4000]);
    // One descriptor: two records, indices 1 and 0, output at 0x3000.
    let words = [2u32, 0x1100, 0x1200, 0x3000];
    for (i, w) in words.iter().enumerate() {
        g.0[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&w.to_be_bytes());
    }
    g.0[0x1100..0x1104].copy_from_slice(&[0, 1, 0, 0]);
    for b in 0..96 {
        g.0[0x1200 + b] = b as u8 + 1;
    }
    assert!(run_inline(0x1000, 1, None, &mut g));
    let w = |a: usize| u32::from_be_bytes(g.0[a..a + 4].try_into().unwrap());
    assert_eq!((w(0x3000), w(0x3004)), (0x0034_1EFC, 32));
    assert_eq!(g.0[0x3008], 49); // record 1's first byte
    assert_eq!((w(0x3038), w(0x303C)), (0x0034_1EFC, 35));
    assert_eq!(g.0[0x3040], 1); // record 0's first byte

    // The same run held back: nothing differs from what it wrote, then one byte does.
    let mut puts = Vec::new();
    run_inline(
        0x1000,
        1,
        None,
        &mut Held {
            inner: &mut g,
            puts: &mut puts,
        },
    );
    let read = |m: &[u8]| {
        let m = m.to_vec();
        move |ea: u32, buf: &mut [u8]| buf.copy_from_slice(&m[ea as usize..][..buf.len()])
    };
    assert_eq!(inline_compare(&puts, read(&g.0)), None);
    g.0[0x3041] ^= 1;
    assert!(inline_compare(&puts, read(&g.0)).is_some());
}

#[test]
fn a_get_past_the_end_of_local_store_wraps_in_two_reads() {
    let mut store = vec![0u8; LS_SIZE].into_boxed_slice();
    let store: &mut [u8; LS_SIZE] = (&mut *store).try_into().unwrap();
    let ls = Ls::new(store);
    let mut reads = Vec::new();
    get_into(&ls, LS_SIZE as u32 - 4, 0x100, 10, |ea, dst, k| {
        reads.push((ea, k));
        for i in 0..k {
            // SAFETY: get_into gives room for k bytes.
            unsafe { *dst.add(i as usize) = (ea + i) as u8 };
        }
    });
    assert_eq!(reads, [(0x100, 4), (0x104, 6)]);
    // bytes_at stops at the end of local store: the two pieces separately.
    assert_eq!(ls.bytes_at(LS_SIZE as u32 - 4, 4), [0, 1, 2, 3]);
    assert_eq!(ls.bytes_at(0, 6), (4..10).collect::<Vec<u8>>());
}

/// One descriptor with one record whose output goes to 0x6000, inside the PUT window of
/// [`TRIP_GUARD`].
fn trip_guest() -> Guest {
    let mut g = Guest(vec![0; 0x8000]);
    let words = [1u32, 0x1100, 0x1200, 0x6000];
    for (i, w) in words.iter().enumerate() {
        g.0[0x1000 + 4 * i..0x1004 + 4 * i].copy_from_slice(&w.to_be_bytes());
    }
    g
}

/// GET window 0x7000..=0x7FFF, PUT window 0x6000..=0x6FFF.
const TRIP_GUARD: [u32; 4] = [0x7000, 0x7FFF, 0x6000, 0x6FFF];

#[test]
fn the_inline_run_stops_at_the_lanes_dma_guard() {
    let mut g = trip_guest();
    assert!(!run_inline(0x1000, 1, Some(TRIP_GUARD), &mut g));
    assert!(g.0[0x6000..0x7000].iter().all(|&b| b == 0));
    // The same job with no guard writes its block there.
    assert!(run_inline(0x1000, 1, None, &mut g));
    assert!(g.0[0x6000..0x7000].iter().any(|&b| b != 0));
}

/// `APH_INLINE_XFORM=1` stops the game on a guard trip rather than carry on with a
/// half-written block: run in a child test process, which must abort with the message.
#[test]
fn a_guard_trip_in_on_mode_stops_the_game() {
    const CHILD: &str = "APH_TEST_INLINE_TRIP_CHILD";
    if std::env::var_os(CHILD).is_some() {
        run_inline_or_stop(0x1000, 1, Some(TRIP_GUARD), &mut trip_guest());
        return; // not reached
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ffi::tests::a_guard_trip_in_on_mode_stops_the_game",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(!out.status.success());
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(out.status.signal(), Some(6), "SIGABRT");
    }
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("the transform job stops at its DMA guard (1 descriptors at 00001000)"),
        "{err}"
    );
}

#[test]
fn the_inline_run_takes_windows_every_seen_job_agrees_on() {
    let w = [1, 2, 3, 4];
    assert_eq!(agreed([None, None]), Ok(None));
    assert_eq!(agreed([None, Some(w), Some(w)]), Ok(Some(w)));
    assert_eq!(
        agreed([Some(w), Some([1, 2, 3, 5])]),
        Err((w, [1, 2, 3, 5]))
    );
}

#[test]
fn a_guard_slot_notes_the_lanes_windows_and_says_when_they_change() {
    let slot = GuardSlot::new();
    assert_eq!(slot.get(), None);
    let mut store = vec![0u8; LS_SIZE].into_boxed_slice();
    let store: &mut [u8; LS_SIZE] = (&mut *store).try_into().unwrap();
    let mut ls = Ls::new(store);
    for (i, v) in TRIP_GUARD.into_iter().enumerate() {
        ls.set_w(GUARD + 4 * i as u32, v);
    }
    assert!(slot.note(&ls));
    assert!(!slot.note(&ls));
    assert_eq!(slot.get(), Some(TRIP_GUARD));
    ls.set_w(GUARD, 0x7100);
    assert!(slot.note(&ls));
    assert_eq!(slot.get(), Some([0x7100, 0x7FFF, 0x6000, 0x6FFF]));
}

#[test]
fn a_long_list_keeps_every_element_in_order() {
    let mut b = crate::replay::zeroed_ls();
    let mut ls = Ls::new(&mut b);
    for i in 0..100u32 {
        ls.set_w(0x100 + 8 * i, 16);
        ls.set_w(0x104 + 8 * i, 0x1_0000 + 32 * i);
    }
    let got: Vec<_> = list_pieces(&ls, 0x2000, 0x100, 800).collect();
    let want: Vec<_> = (0..100u32)
        .map(|i| (0x2000 + 16 * i, 0x1_0000 + 32 * i, 16))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn display_ffi_resolves_labels_cycles_and_picks_best_mode() {
    use std::ffi::{CStr, c_char};

    let main_name = c"Built-in Retina Display";
    let ext_name = c"XGIMI HORIZON Ultra";
    let displays = [
        ui::AphDisplayInfo {
            name: main_name.as_ptr(),
            x: 0,
            y: 0,
            width: 3024,
            height: 1964,
            refresh_hz: 120,
        },
        ui::AphDisplayInfo {
            name: ext_name.as_ptr(),
            x: 3024,
            y: 0,
            width: 3840,
            height: 2160,
            refresh_hz: 60,
        },
    ];

    let mut fell_back = -1;
    // SAFETY: valid C strings and array pointer matching `displays.len()`.
    let idx = unsafe {
        ui::aph_display_resolve(
            c"XGIMI HORIZON Ultra".as_ptr(),
            displays.as_ptr(),
            displays.len(),
            &raw mut fell_back,
        )
    };
    assert_eq!((idx, fell_back), (1, 0));

    // SAFETY: missing display falls back to index 0 with `fell_back == 1`.
    let idx = unsafe {
        ui::aph_display_resolve(
            c"Missing Monitor".as_ptr(),
            displays.as_ptr(),
            displays.len(),
            &raw mut fell_back,
        )
    };
    assert_eq!((idx, fell_back), (0, 1));

    let mut buf: [c_char; 128] = [0; 128];
    // SAFETY: valid pointers and buffer capacity.
    unsafe {
        ui::aph_display_monitor_label(
            c"XGIMI HORIZON Ultra".as_ptr(),
            displays.as_ptr(),
            displays.len(),
            buf.as_mut_ptr(),
            buf.len(),
        );
    }
    // SAFETY: `aph_display_monitor_label` NUL-terminates `buf`.
    assert_eq!(
        unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap(),
        "XGIMI HORIZON Ultra (3840x2160)"
    );

    // SAFETY: valid pointers and buffer capacity.
    unsafe {
        ui::aph_display_monitor_next(
            c"".as_ptr(),
            -1,
            displays.as_ptr(),
            displays.len(),
            buf.as_mut_ptr(),
            buf.len(),
        );
    }
    // SAFETY: `aph_display_monitor_next` NUL-terminates `buf`.
    assert_eq!(
        unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap(),
        "XGIMI HORIZON Ultra"
    );

    let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
    // SAFETY: valid pointers.
    unsafe {
        ui::aph_display_window_rect(
            c"borderless".as_ptr(),
            c"1280x720".as_ptr(),
            &raw const displays[1],
            &raw mut x,
            &raw mut y,
            &raw mut w,
            &raw mut h,
        );
    }
    assert_eq!((x, y, w, h), (3024, 0, 3840, 2160));

    let modes = [
        ui::AphDisplayMode {
            width: 1920,
            height: 1080,
            refresh_millihz: 60_000,
        },
        ui::AphDisplayMode {
            width: 3840,
            height: 2160,
            refresh_millihz: 120_000,
        },
    ];
    let cur = modes[0];
    let mut best = ui::AphDisplayMode {
        width: 0,
        height: 0,
        refresh_millihz: 0,
    };
    // SAFETY: valid pointers and mode array count.
    let found = unsafe {
        ui::aph_display_pick_best_mode(modes.as_ptr(), modes.len(), &raw const cur, &raw mut best)
    };
    assert_eq!(found, 1);
    assert_eq!(best, modes[1]);
    // SAFETY: valid C string literals.
    assert_eq!(
        unsafe { ui::aph_display_best_mode_enabled(c"1".as_ptr()) },
        1
    );
    // SAFETY: valid C string literals.
    assert_eq!(
        unsafe { ui::aph_display_best_mode_enabled(c"0".as_ptr()) },
        0
    );
}
