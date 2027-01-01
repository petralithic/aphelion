//! What differs between systems: where the launcher is, opening files and folders, the file
//! pickers, free space, which programs are running, and (Windows) monitor names.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn exe_path() -> PathBuf {
    std::env::current_exe()
        .and_then(|p| crate::util::canonical(&p))
        .unwrap_or_default()
}

/// The launcher's `.app` bundle on macOS (its original place when Gatekeeper runs it
/// translocated), else the program itself.
pub fn app_bundle_path() -> PathBuf {
    let exe = exe_path();
    #[cfg(target_os = "macos")]
    {
        // .../Aphelion.app/Contents/MacOS/Aphelion
        let macos = exe.parent();
        if macos
            .and_then(Path::file_name)
            .is_some_and(|n| n == "MacOS")
            && let Some(app) = macos.and_then(Path::parent).and_then(Path::parent)
            && app
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            return mac::untranslocated(app);
        }
    }
    exe
}

/// The folder that holds data, game, builds, mods and backups: the one the launcher sits in.
pub fn launcher_root() -> PathBuf {
    app_bundle_path().parent().map_or_default(Path::to_path_buf)
}

/// A folder in the file manager, a file in its app, an https:// address in the browser.
pub fn shell_open(p: &Path) {
    if headless() {
        eprintln!("open: {}", p.display());
        return;
    }
    let mut c = if cfg!(target_os = "macos") {
        let mut c = Command::new("/usr/bin/open");
        c.arg(p);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("explorer");
        c.arg(p);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(p);
        c
    };
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

pub fn desktop_dir() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(PathBuf::from(home).join("Desktop"))
}

// ---- pickers ----------------------------------------------------------------------------------
// A path queued by the test script (APH_LAUNCHER_SCRIPT `pick`) answers the next picker
// instead of asking.
static QUEUED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// `--headless`: nothing may appear on screen, so a picker with no queued answer is cancelled
/// and nothing opens. Set once before the app starts, so Relaxed is enough.
static HEADLESS: AtomicBool = AtomicBool::new(false);

pub fn set_headless() {
    HEADLESS.store(true, Ordering::Relaxed);
}

pub fn headless() -> bool {
    HEADLESS.load(Ordering::Relaxed)
}

pub fn queue_pick(p: PathBuf) {
    if let Ok(mut q) = QUEUED.lock() {
        q.push(p);
    }
}

/// No program here can show a file window (some small Linux desktops): the next one asked for
/// says so. Only the window's thread touches it, so Relaxed is enough.
static NO_DIALOGS: AtomicBool = AtomicBool::new(false);

/// True once after a file window could not be shown.
pub fn dialogs_missing() -> bool {
    NO_DIALOGS.swap(false, Ordering::Relaxed)
}

/// rfd asks the desktop's portal, then zenity. With neither it answers as if the player had
/// pressed Cancel.
fn has_dialogs() -> bool {
    !cfg!(target_os = "linux")
        || [
            "/usr/share/dbus-1/services/org.freedesktop.portal.Desktop.service",
            "/run/current-system/sw/share/dbus-1/services/org.freedesktop.portal.Desktop.service",
        ]
        .iter()
        .any(|p| Path::new(p).is_file())
        || std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("zenity").is_file()))
}

/// The queued answer, or what the player picks in the dialog `ask` opens.
fn picked(ask: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    if let Ok(mut q) = QUEUED.lock()
        && !q.is_empty()
    {
        return Some(q.remove(0));
    }
    if headless() {
        return None;
    }
    if !has_dialogs() {
        NO_DIALOGS.store(true, Ordering::Relaxed);
        return None;
    }
    ask()
}

fn title(t: &str) -> String {
    crate::profile::ui_text(t).into_owned()
}

pub fn pick_folder(t: &str) -> Option<PathBuf> {
    picked(|| rfd::FileDialog::new().set_title(title(t)).pick_folder())
}

/// `exts`: the extensions offered, without dots (matched without case); empty = anything.
pub fn pick_open_file(t: &str, filter: &str, exts: &[&str]) -> Option<PathBuf> {
    picked(|| {
        let mut d = rfd::FileDialog::new().set_title(title(t));
        if !exts.is_empty() {
            let mut all: Vec<String> = Vec::new();
            for e in exts {
                all.push(e.to_ascii_lowercase());
                all.push(e.to_ascii_uppercase());
            }
            d = d.add_filter(filter, &all);
        }
        d.pick_file()
    })
}

pub fn pick_save_file(t: &str, default_name: &str, ext: &str) -> Option<PathBuf> {
    picked(|| {
        rfd::FileDialog::new()
            .set_title(title(t))
            .set_file_name(default_name)
            .add_filter(ext, &[ext])
            .save_file()
    })
    .map(|p| {
        if p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
            p
        } else {
            let mut s = p.into_os_string();
            s.push(".");
            s.push(ext);
            PathBuf::from(s)
        }
    })
}

/// What a build needs that isn't in the download: Apple's tools on macOS, SDL2's development
/// files on Linux (as `CMake` looks for them), nothing on Windows.
pub fn system_tools() -> bool {
    if cfg!(target_os = "macos") {
        return apple_tools();
    }
    if cfg!(windows) {
        return true;
    }
    let mut libs: Vec<PathBuf> = Vec::new();
    for prefix in ["/usr", "/usr/local"] {
        for lib in ["lib", "lib64"] {
            let lib = Path::new(prefix).join(lib);
            // Debian keeps them one folder further in (lib/x86_64-linux-gnu).
            if let Ok(rd) = std::fs::read_dir(&lib) {
                libs.extend(
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| p.to_string_lossy().ends_with("-linux-gnu")),
                );
            }
            libs.push(lib);
        }
    }
    libs.iter().any(|l| {
        ["SDL2Config.cmake", "sdl2-config.cmake"]
            .iter()
            .any(|f| l.join("cmake/SDL2").join(f).is_file())
    })
}

/// Apple's Command Line Tools (or Xcode): the compiler and the macOS SDK. Asked without the
/// `xcrun` and `clang` stubs, which pop up Apple's installer when the tools are missing.
fn apple_tools() -> bool {
    let Ok(out) = Command::new("/usr/bin/xcode-select").arg("-p").output() else {
        return false;
    };
    let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    out.status.success()
        && [
            "SDKs/MacOSX.sdk",
            "Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk",
        ]
        .iter()
        .any(|s| dir.join(s).is_dir())
}

/// Opens Apple's own installer for them.
pub fn install_apple_tools() {
    if headless() {
        eprintln!("xcode-select --install");
        return;
    }
    let _ = Command::new("/usr/bin/xcode-select")
        .arg("--install")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Files and folders in one dialog where the system has one (macOS), else files.
pub fn pick_anything(t: &str) -> Vec<PathBuf> {
    if let Some(p) = picked(|| None) {
        return vec![p];
    }
    if headless() {
        return Vec::new();
    }
    if !has_dialogs() {
        NO_DIALOGS.store(true, Ordering::Relaxed);
        return Vec::new();
    }
    let d = rfd::FileDialog::new().set_title(title(t));
    #[cfg(target_os = "macos")]
    let r = d.pick_files_or_folders();
    #[cfg(not(target_os = "macos"))]
    let r = d.pick_files();
    r.unwrap_or_default()
}

// ---- disks and processes ---------------------------------------------------------------------
/// Free bytes on the drive holding `dir`; 0 when unknown.
pub fn free_space(dir: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
            return 0;
        };
        // SAFETY: statvfs reads the NUL-terminated path and writes only into `s`.
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &raw mut s) } != 0 {
            return 0;
        }
        #[allow(clippy::useless_conversion)]
        return u64::from(s.f_bavail) * u64::from(s.f_frsize);
    }
    #[cfg(windows)]
    {
        win::free_space(dir)
    }
}

/// A running program whose file is somewhere under `dir`.
pub fn process_running_under(dir: &Path) -> bool {
    !processes_under(dir).is_empty()
}

/// Ends every program whose file is somewhere under `dir`, at once.
pub fn stop_programs_under(dir: &Path) {
    let me = std::process::id();
    for pid in processes_under(dir).into_iter().filter(|p| *p != me) {
        #[cfg(unix)]
        if let Ok(pid) = i32::try_from(pid) {
            // SAFETY: signals one process by its id, just listed.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        #[cfg(windows)]
        win::stop(pid);
    }
}

fn processes_under(dir: &Path) -> Vec<u32> {
    let base = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut base = base.to_string_lossy().to_ascii_lowercase();
    let sep = if cfg!(windows) { '\\' } else { '/' };
    if let Some(stripped) = base.strip_prefix(r"\\?\") {
        base = stripped.to_string();
    }
    if !base.ends_with(sep) {
        base.push(sep);
    }
    running_programs()
        .into_iter()
        .filter(|(_, p)| p.to_ascii_lowercase().starts_with(&base))
        .map(|(pid, _)| pid)
        .collect()
}

/// Every running program this user can see: its process id and its file.
#[cfg(target_os = "macos")]
fn running_programs() -> Vec<(u32, String)> {
    let mut pids = vec![0i32; 4096];
    let size = i32::try_from(pids.len() * size_of::<i32>()).unwrap_or(i32::MAX);
    // SAFETY: proc_listpids writes at most `size` bytes of pids into the buffer.
    let bytes = unsafe { libc::proc_listpids(1, 0, pids.as_mut_ptr().cast(), size) };
    let Ok(bytes) = usize::try_from(bytes) else {
        return Vec::new();
    };
    pids.truncate(bytes / size_of::<i32>());
    let mut out = Vec::new();
    let mut buf = vec![0u8; 4096];
    for pid in pids.into_iter().filter(|p| *p > 0) {
        // SAFETY: proc_pidpath writes at most buf.len() bytes of the program's path.
        let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if let Ok(n) = usize::try_from(n)
            && n > 0
        {
            out.push((
                pid.cast_unsigned(),
                String::from_utf8_lossy(&buf[..n]).into_owned(),
            ));
        }
    }
    out
}

#[cfg(all(unix, not(target_os = "macos")))]
fn running_programs() -> Vec<(u32, String)> {
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            let exe = std::fs::read_link(e.path().join("exe")).ok()?;
            Some((pid, exe.to_string_lossy().into_owned()))
        })
        .collect()
}

#[cfg(windows)]
fn running_programs() -> Vec<(u32, String)> {
    win::running_programs()
}

/// The quarantine flag (a downloaded release) off everything under `dir`, so a game build and
/// its libraries start once the player has opened the launcher with "Open anyway".
#[cfg(target_os = "macos")]
pub fn clear_quarantine(dir: &Path) {
    use std::os::unix::ffi::OsStrExt;
    fn clear(p: &Path) {
        if let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) {
            // SAFETY: both strings are NUL-terminated; removexattr only reads them.
            unsafe {
                libc::removexattr(
                    c.as_ptr(),
                    c"com.apple.quarantine".as_ptr(),
                    libc::XATTR_NOFOLLOW,
                );
            }
        }
    }
    clear(dir);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            clear(&e.path());
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(e.path());
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub const fn clear_quarantine(_dir: &Path) {}

/// AVX2, FMA, BMI2 and what came with them, with the system saving the vector state: what the standard
/// Windows game build needs (the engine's `cpu_check.rs`). Without them Play starts the older-processor build. Not an x86 processor:
/// there is no older-processor build to pick.
#[cfg_attr(
    not(target_arch = "x86_64"),
    allow(clippy::missing_const_for_fn, reason = "not const on x86-64")
)]
pub fn cpu_has_avx2() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("bmi2")
            && std::arch::is_x86_feature_detected!("bmi1")
            && std::arch::is_x86_feature_detected!("lzcnt")
            && std::arch::is_x86_feature_detected!("movbe")
            && std::arch::is_x86_feature_detected!("f16c")
            && std::env::var_os("APH_TEST_NO_AVX2").is_none()
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CStr, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    type CFUrl = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: *const c_void,
            buf: *const u8,
            len: isize,
            is_dir: u8,
        ) -> CFUrl;
        fn CFURLGetFileSystemRepresentation(
            url: CFUrl,
            resolve: u8,
            buf: *mut u8,
            len: isize,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    /// Gatekeeper runs a downloaded app that wasn't moved from elsewhere ("App
    /// Translocation") from a read-only copy; the player's folder is where the original is.
    pub fn untranslocated(app: &Path) -> PathBuf {
        type IsFn = unsafe extern "C" fn(CFUrl, *mut bool, *mut c_void) -> u8;
        type OrigFn = unsafe extern "C" fn(CFUrl, *mut c_void) -> CFUrl;
        if !app.to_string_lossy().contains("/AppTranslocation/") {
            return app.to_path_buf();
        }
        let lib = c"/System/Library/Frameworks/Security.framework/Security";
        // SAFETY: dlopen/dlsym with NUL-terminated names; the symbols, when found, have the
        // signatures above (Security.framework's SecTranslocate API). Every CF object made
        // here is released.
        unsafe {
            let sec = libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY);
            if sec.is_null() {
                return app.to_path_buf();
            }
            let is_t = libc::dlsym(sec, c"SecTranslocateIsTranslocatedURL".as_ptr());
            let orig = libc::dlsym(sec, c"SecTranslocateCreateOriginalPathForURL".as_ptr());
            if is_t.is_null() || orig.is_null() {
                return app.to_path_buf();
            }
            let is_t: IsFn = std::mem::transmute(is_t);
            let orig: OrigFn = std::mem::transmute(orig);
            let bytes = app.as_os_str().as_bytes();
            let url = CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                1,
            );
            if url.is_null() {
                return app.to_path_buf();
            }
            let mut result = app.to_path_buf();
            let mut translocated = false;
            if is_t(url, &raw mut translocated, std::ptr::null_mut()) != 0 && translocated {
                let o = orig(url, std::ptr::null_mut());
                if !o.is_null() {
                    let mut buf = [0u8; 4096];
                    if CFURLGetFileSystemRepresentation(o, 1, buf.as_mut_ptr(), buf.len() as isize)
                        != 0
                        && let Ok(s) = CStr::from_bytes_until_nul(&buf)
                    {
                        result = PathBuf::from(std::ffi::OsStr::from_bytes(s.to_bytes()));
                    }
                    CFRelease(o);
                }
            }
            CFRelease(url);
            result
        }
    }
}

#[cfg(windows)]
pub mod win {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        QueryFullProcessImageNameW, TerminateProcess,
    };

    pub fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn from_wide(w: &[u16]) -> String {
        let n = w.iter().position(|c| *c == 0).unwrap_or(w.len());
        std::ffi::OsString::from_wide(&w[..n])
            .to_string_lossy()
            .into_owned()
    }

    pub fn free_space(dir: &Path) -> u64 {
        let w = wide(dir.as_os_str());
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path; the call writes one u64.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                w.as_ptr(),
                &raw mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 { free } else { 0 }
    }

    pub fn stop(pid: u32) {
        // SAFETY: the handle is checked, used once and closed.
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                TerminateProcess(h, 1);
                CloseHandle(h);
            }
        }
    }

    pub fn running_programs() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        // SAFETY: the snapshot handle is closed below; PROCESSENTRY32W is plain data with its
        // size set as the API requires; each process handle is closed after its query.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut pe: PROCESSENTRY32W = std::mem::zeroed();
            pe.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &raw mut pe);
            while ok != 0 {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pe.th32ProcessID);
                if !h.is_null() {
                    let mut buf = [0u16; 1024];
                    let mut n = buf.len() as u32;
                    if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &raw mut n) != 0 {
                        out.push((pe.th32ProcessID, from_wide(&buf[..n as usize])));
                    }
                    CloseHandle(h);
                }
                ok = Process32NextW(snap, &raw mut pe);
            }
            CloseHandle(snap);
        }
        out
    }
}
