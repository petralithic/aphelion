//! The Windows launch (was main.cpp's `windows_setup`): `ACIT.exe [path\to\EBOOT.elf]`.
//! Without an argument the game is found from settings.txt beside the exe (`GAME=<folder that
//! holds PS3_GAME>`, plus any `NAME=value` environment overrides), else from a PS3_GAME folder
//! beside the exe. Saves and installed data go to `dev_hdd0\` beside the exe; output goes to
//! log.txt there unless `APH_CONSOLE=1`.

pub mod settings;

#[cfg(all(windows, target_arch = "x86_64"))]
mod crash;
#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use super::settings;
    use std::ffi::{CString, c_char, c_int, c_uint, c_void};
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Globalization::{
        GetLocaleInfoEx, LOCALE_IDEFAULTANSICODEPAGE, LOCALE_NAME_SYSTEM_DEFAULT,
        LOCALE_RETURN_NUMBER, MultiByteToWideChar,
    };
    use windows_sys::Win32::System::Console::AllocConsole;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    /// The C runtime's `FILE`, only passed through.
    type CFile = c_void;
    unsafe extern "C" {
        fn _putenv_s(name: *const c_char, value: *const c_char) -> c_int;
        fn __acrt_iob_func(i: c_uint) -> *mut CFile;
        fn freopen(path: *const c_char, mode: *const c_char, f: *mut CFile) -> *mut CFile;
        fn setvbuf(f: *mut CFile, buf: *mut c_char, mode: c_int, size: usize) -> c_int;
        fn _fileno(f: *mut CFile) -> c_int;
        fn _dup2(from: c_int, to: c_int) -> c_int;
    }
    const IONBF: c_int = 4;

    /// The CRT's environment and the process's both: the C runtime reads its own copy, which
    /// `std::env::set_var` (the process's only) does not reach.
    pub fn put_env(k: &str, v: &str) {
        if let (Ok(k), Ok(v)) = (CString::new(k), CString::new(v)) {
            // SAFETY: NUL-terminated name and value; the launch runs before other threads.
            unsafe { _putenv_s(k.as_ptr(), v.as_ptr()) };
        }
    }

    fn env(k: &str) -> Option<String> {
        std::env::var(k).ok()
    }

    fn default_env(k: &str, v: &str) {
        if std::env::var_os(k).is_none() {
            put_env(k, v);
        }
    }

    pub fn message(text: &str) {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (t, c) = (wide(text), wide("Ratchet & Clank: A Crack in Time"));
        // SAFETY: NUL-terminated UTF-16 that outlives the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                t.as_ptr(),
                c.as_ptr(),
                MB_OK | MB_ICONERROR,
            )
        };
    }

    /// The exe's manifest makes the process code page UTF-8 and the launcher writes settings.txt
    /// as UTF-8. A settings.txt saved by hand in the system's old code page (Windows-1252 and the
    /// like) still works: a value that isn't valid UTF-8 is converted from that code page.
    fn to_utf8(v: &[u8]) -> String {
        if let Ok(s) = std::str::from_utf8(v) {
            return s.to_string();
        }
        let mut cp: u32 = 0;
        let n = i32::try_from(v.len()).unwrap_or(i32::MAX);
        // SAFETY: the locale query writes one number into `cp`; the conversion is sized first.
        let wide = unsafe {
            if GetLocaleInfoEx(
                LOCALE_NAME_SYSTEM_DEFAULT,
                LOCALE_IDEFAULTANSICODEPAGE | LOCALE_RETURN_NUMBER,
                (&raw mut cp).cast(),
                2,
            ) == 0
                || cp == 0
            {
                return String::from_utf8_lossy(v).into_owned();
            }
            let len = MultiByteToWideChar(cp, 0, v.as_ptr(), n, std::ptr::null_mut(), 0);
            let mut w = vec![0u16; usize::try_from(len).unwrap_or(0)];
            MultiByteToWideChar(cp, 0, v.as_ptr(), n, w.as_mut_ptr(), len);
            w
        };
        String::from_utf16_lossy(&wide)
    }

    /// settings.txt into the environment; the `GAME` line, if any.
    fn read_settings(path: &Path) -> Option<String> {
        // From the launcher, what it set (its paths, mod overrides) wins and the file only fills
        // in the rest, except a PS3_HDD0_ROOT set by hand, which keeps pointing at the player's
        // saves as in 1.0.1. Playing update 1.20 (PS3_HDD0_HOME_ROOT set) the launcher's own
        // dev_hdd0 holds the update, so only the saves (home) move there.
        let from_launcher = env("APH_LAUNCHER").is_some_and(|v| v == "1");
        let mut game = None;
        let text = std::fs::read(path).ok()?;
        for raw in text.split_inclusive(|&b| b == b'\n') {
            let Some((k, v)) = settings::line(raw) else {
                continue;
            };
            let (k, v) = (String::from_utf8_lossy(k).into_owned(), to_utf8(v));
            if k.eq_ignore_ascii_case("GAME") {
                game = Some(v);
            } else if from_launcher && k.eq_ignore_ascii_case("PS3_HDD0_ROOT") && !v.is_empty() {
                if env("PS3_HDD0_HOME_ROOT").is_some_and(|h| !h.is_empty()) {
                    put_env("PS3_HDD0_HOME_ROOT", &format!("{v}\\home"));
                } else {
                    put_env(&k, &v);
                }
            } else if !from_launcher || std::env::var_os(&k).is_none() {
                put_env(&k, &v);
            }
        }
        game.filter(|g| !g.is_empty())
    }

    /// One file, one shared offset: stdout reopened on log.txt and fd 2 duplicated onto it, so
    /// the two streams interleave instead of overwriting each other. `APH_CONSOLE`: a console.
    fn redirect(dir: &str) {
        // SAFETY: the CRT's stdio calls on its own streams, before other threads write.
        unsafe {
            let (out, err) = (__acrt_iob_func(1), __acrt_iob_func(2));
            if std::env::var_os("APH_CONSOLE").is_some() {
                AllocConsole();
                freopen(c"CONOUT$".as_ptr(), c"w".as_ptr(), out);
                freopen(c"CONOUT$".as_ptr(), c"w".as_ptr(), err);
                return;
            }
            let path = env("APH_LOG_FILE")
                .filter(|f| !f.is_empty())
                .unwrap_or_else(|| format!("{dir}\\log.txt"));
            let Ok(path) = CString::new(path) else { return };
            if freopen(path.as_ptr(), c"w".as_ptr(), out).is_null() {
                return;
            }
            setvbuf(out, std::ptr::null_mut(), IONBF, 0);
            // A GUI-subsystem process starts with stderr detached (no fd), and pointing fd 2 at
            // the file does not reattach the stream: every fprintf(stderr) was dropped on real
            // Windows. Give the stream an fd first, then aim that fd at log.txt.
            if _fileno(err) < 0 {
                freopen(c"NUL".as_ptr(), c"w".as_ptr(), err);
            }
            let fd = _fileno(err);
            _dup2(_fileno(out), if fd >= 0 { fd } else { 2 });
            _dup2(_fileno(out), 2);
            setvbuf(err, std::ptr::null_mut(), IONBF, 0);
        }
    }

    /// No IME or Text Services Framework for this process. SDL turns text input on for every
    /// window, which attaches TSF to the window's thread (the frame clock, busy for long stretches
    /// between event pumps), and TSF's CoreMessaging dispatcher fail-fasts there (0xE0464645
    /// minutes into play: the process vanishes with nothing in log.txt). Before any window.
    fn no_ime() {
        // SAFETY: imm32's two switches by name, each `BOOL f(DWORD)`.
        unsafe {
            let imm = LoadLibraryA(c"imm32.dll".as_ptr().cast());
            if imm.is_null() {
                return;
            }
            for name in [c"ImmDisableTextFrameService", c"ImmDisableIME"] {
                if let Some(f) = GetProcAddress(imm, name.as_ptr().cast()) {
                    let f: unsafe extern "system" fn(u32) -> i32 = std::mem::transmute(f);
                    f(u32::MAX);
                }
            }
        }
    }

    /// The launch: settings, the log, crash reports, defaults, and (`have_program` false) the
    /// game's program, which it returns.
    pub fn setup(have_program: bool) -> Option<PathBuf> {
        let exe = std::env::current_exe().unwrap_or_default();
        let dir = exe
            .parent()
            .map_or_else(String::new, |d| d.to_string_lossy().into_owned());
        // APH_SETTINGS_FILE (the launcher's data\settings.txt), else settings.txt beside the exe.
        let path = env("APH_SETTINGS_FILE")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{dir}\\settings.txt"));
        let game = read_settings(Path::new(&path));
        // The in-game Settings menu writes its choices back here.
        default_env("APH_SETTINGS_FILE", &path);
        redirect(&dir);
        #[cfg(target_arch = "x86_64")]
        super::crash::install();
        no_ime();

        if std::env::var_os("PS3_HDD0_ROOT").is_none() {
            let hdd = format!("{dir}\\dev_hdd0");
            let _ = std::fs::create_dir(&hdd);
            put_env("PS3_HDD0_ROOT", &hdd);
        }
        default_env("APH_HLE_SPURS", "1");
        default_env("PS3RECOMP_VK_GUEST_PROGRAMS", "1");
        default_env("PS3RECOMP_VK_WINDOW", "1");
        default_env("PS3_TITLE", "Ratchet & Clank: A Crack in Time");
        // Translated shaders and driver pipelines kept across runs (the first sight of new
        // scenery otherwise stalls the render thread for seconds); the pipelines seen so far,
        // rebuilt when a driver update made the cache useless; and what each pipeline's shader
        // text was made from, for the launcher's Prepare shaders after a translator change.
        for (k, f) in [
            ("RSX_SHADER_CACHE", "shadercache.bin"),
            ("RSX_PIPELINE_CACHE", "pipelinecache.bin"),
            ("RSX_PIPELINE_LIST", "pipelinelist.bin"),
            ("RSX_PROGRAM_LIST", "programlist.bin"),
        ] {
            default_env(k, &format!("{dir}\\{f}"));
        }

        // The shader prepare (APH_PREPARE=1) needs no game: no search, no box.
        if have_program || env("APH_PREPARE").is_some_and(|p| p.starts_with('1')) {
            return None;
        }
        for c in settings::candidates(game.as_deref(), &dir) {
            if std::fs::metadata(&c).is_ok_and(|m| m.is_file()) {
                // Normalised to <root>\PS3_GAME\USRDIR\EBOOT.elf for the VFS root.
                let full = std::path::absolute(&c).unwrap_or_else(|_| PathBuf::from(&c));
                crate::boot::sys::err(&format!(
                    "[windows] EBOOT: {}\n[windows] HDD: {}\n",
                    full.display(),
                    env("PS3_HDD0_ROOT").unwrap_or_default()
                ));
                return Some(full);
            }
        }
        message(&settings::not_found(game.as_deref()));
        std::process::exit(2);
    }

    /// C stdout unbuffered, so no line is lost when the game is killed.
    pub fn unbuffered_stdout() {
        // SAFETY: the CRT's own stream, before other threads write to it.
        unsafe { setvbuf(__acrt_iob_func(1), std::ptr::null_mut(), IONBF, 0) };
    }

    /// The `[acit]` lines: which build and processor, and the Windows build (`RtlGetVersion`:
    /// `GetVersionEx` answers 6.2 to an exe without a manifest entry). A player's log said
    /// neither, and hybrid CPUs schedule very differently on Windows 10 and 11.
    #[cfg(target_arch = "x86_64")]
    pub fn system_lines() -> String {
        use windows_sys::Win32::System::SystemInformation::{
            GetSystemInfo, OSVERSIONINFOW, SYSTEM_INFO,
        };
        let mut brand = [0u8; 48];
        for (i, chunk) in brand.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            let r = std::arch::x86_64::__cpuid(0x8000_0002 + i as u32);
            for (j, w) in [r.eax, r.ebx, r.ecx, r.edx].into_iter().enumerate() {
                chunk[j * 4..j * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
        }
        // SAFETY: GetSystemInfo fills the struct it is given.
        let cpus = unsafe {
            let mut si: SYSTEM_INFO = std::mem::zeroed();
            GetSystemInfo(&raw mut si);
            si.dwNumberOfProcessors
        };
        let mut text = super::super::start::cpu_line(&brand, cpus);
        // SAFETY: ntdll's RtlGetVersion by name, `NTSTATUS f(OSVERSIONINFOW*)`.
        unsafe {
            let nt = windows_sys::Win32::System::LibraryLoader::GetModuleHandleA(
                c"ntdll.dll".as_ptr().cast(),
            );
            if !nt.is_null()
                && let Some(f) = GetProcAddress(nt, c"RtlGetVersion".as_ptr().cast())
            {
                let f: unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32 =
                    std::mem::transmute(f);
                let mut vi: OSVERSIONINFOW = std::mem::zeroed();
                vi.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
                if f(&raw mut vi) == 0 {
                    text += &super::super::start::windows_line(
                        vi.dwMajorVersion,
                        vi.dwMinorVersion,
                        vi.dwBuildNumber,
                    );
                }
            }
        }
        text
    }
}
