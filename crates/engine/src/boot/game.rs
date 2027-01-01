//! What the boot shares with the game it runs: its title, its memory layout and the points where
//! its own code comes in. A Crack in Time's is all its hooks (the `game-acit` feature). Another
//! game has none yet, and its constants come from its games/<game>/game.toml, through a C file the
//! build writes and links, so one library without `game-acit` serves them all.

#[cfg(feature = "game-acit")]
pub use acit::*;
#[cfg(not(feature = "game-acit"))]
pub use other::*;

#[cfg(feature = "game-acit")]
mod acit {
    use std::path::Path;
    use std::sync::atomic::Ordering;

    /// The window's title and the message boxes'.
    pub const TITLE: &str = "Ratchet & Clank: A Crack in Time";
    /// A Crack in Time maps its GCM IO memory at 0x20000000 and its command buffer starts
    /// there, so the runtime's default GCM window sat inside it: command writes clobbered
    /// put/get and the boot hung on a GCM wait at random. Above the PPU stacks instead.
    pub const GCM_WINDOW: Option<u32> = Some(0xE010_0000);
    /// The title's 256 MB heap (sys_mmapper_allocate_address) has always been given
    /// 0x20000000, which the write-watch ranges and the prompt scans expect; ps3recomp
    /// v0.19 starts mapper regions at 0x40000000.
    pub const MAPPER_BASE: Option<u32> = Some(0x2000_0000);
    /// No frame rate is too high for it, and it shows a frame on any vblank.
    pub const MAX_FPS: Option<u32> = None;
    pub const FRAME_VBLANKS: u32 = 1;

    /// First of all, before any guest thread runs.
    pub fn first() {
        crate::collrec::acit_collrec_install();
    }

    /// Before the program is loaded; false when the game can't run.
    pub fn before_load() -> bool {
        crate::menu_archive::init()
    }

    /// The VFS root is known: the menu archive's game data restored (before the game checks its
    /// data: GitHub #169), and a cache of another menu archive's pieces removed.
    pub fn files(root: &std::ffi::CStr) {
        // SAFETY: a NUL-terminated root.
        unsafe { crate::menu_archive::ffi::acit_menu_archive_restore_game_data(root.as_ptr()) };
        crate::boot::vfs::check_menu_cache(Path::new(&*root.to_string_lossy()));
    }

    /// The lifted functions are registered, the firmware's not yet.
    pub fn before_firmware() {
        crate::prompts::start(); // button prompts follow the controller layout
        crate::discord::acit_discord_start(); // optional Rich Presence; off without a client id
    }

    /// The firmware's functions are registered: those this game needs changed.
    pub fn after_firmware() {
        crate::acit::start::acit_register_language(); // APH_LANGUAGE over the system language
        crate::acit::start::acit_register_trophies(); // a higher bolt trophy brings the lower ones
    }

    /// The image is in memory and nothing has run yet.
    pub fn before_run() {
        crate::acit::mods::acit_mods_load();
    }

    /// The frame clock starts, before its renderer.
    pub fn before_renderer() {
        crate::shader_keys::aph_shader_keys_register();
        crate::savesync_menu::aph_savesync_register();
    }

    /// The view's shape, which the renderer starts with.
    pub fn view_start() {
        crate::aspect::aph_aspect_start();
    }

    /// Each pass of the frame clock.
    ///
    /// # Safety
    /// `vm` is the guest space, for the whole call.
    pub unsafe fn pass(vm: *mut u8) {
        // SAFETY: the caller's contract; each hook bounds its own reads.
        unsafe {
            // The trigger feel and the click and half-pull actions follow the equipped weapon as
            // soon as it changes, not only at its next sound; keyboard players need it too.
            crate::ds_weapons::acit_dsw_frame(vm);
            // The level for its placed lights (Remastered lighting; nothing without a light file).
            crate::placed_lights::aph_placed_lights_level(crate::discord::current_level());
            // Aim assist follows active input and live menu changes.
            crate::aim::aph_aim_frame(
                vm,
                i32::from(perihelion_runtime::libs::input::pad::keyboard_prompts()),
            );
        }
    }

    /// A guest frame was presented.
    pub fn presented() {
        crate::aspect::aph_aspect_fov(crate::acit::camera::aph_fov_percent());
        crate::aspect::aph_aspect_present();
    }

    /// The main thread's context, null while it isn't known.
    pub fn main_context() -> *mut std::ffi::c_void {
        crate::acit::waits::g_acit_main_ctx
            .load(Ordering::Acquire)
            .cast()
    }

    /// Whether the guest's main thread has a core of its own.
    #[cfg(target_os = "android")]
    pub fn main_core_own(own: bool) {
        crate::acit::waits::g_acit_main_core_own.store(i32::from(own), Ordering::Relaxed);
    }

    /// The game's part of a crash report: which code mods were in. Returns its length.
    ///
    /// # Safety
    /// `buf` holds `cap` writable bytes.
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub unsafe fn crash_note(buf: *mut u8, cap: i32) -> i32 {
        // SAFETY: the caller's contract.
        unsafe { crate::acit::mods::acit_mods_crash_note(buf, cap) }
    }

    /// The game's part of a stall's log.
    pub fn stalled(m: &crate::boot::stall::Mem) {
        crate::boot::sys::err(&crate::boot::stall::jobs_dump(m));
        crate::collrec::acit_collrec_stats();
    }
}

#[cfg(not(feature = "game-acit"))]
mod other {
    use super::Boot;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::sync::LazyLock;

    /// What acit-lift's `Game::boot_c` writes for the game: `VERSION` changes with the layout.
    #[repr(C)]
    struct BootFile {
        version: u32,
        gcm_window: u32,
        mapper_base: u32,
        max_fps: u32,
        frame_vblanks: u32,
        patch_count: u32,
        env_count: u32,
        unused: u32,
        title: *const c_char,
        patches: *const [u32; 3],
        env: *const [*const c_char; 2],
    }
    // SAFETY: constant data.
    unsafe impl Sync for BootFile {}
    const VERSION: u32 = 1;

    #[cfg(not(test))]
    unsafe extern "C" {
        #[link_name = "aph_game_boot"]
        safe static FILE: BootFile;
    }
    #[cfg(test)]
    static FILE: BootFile = BootFile {
        version: VERSION,
        gcm_window: 0x10,
        mapper_base: 0,
        max_fps: 60,
        frame_vblanks: 2,
        patch_count: 2,
        env_count: 1,
        unused: 0,
        title: c"T\u{e9}".as_ptr(),
        patches: [[4, 1, 2], [8, 3, 4]].as_ptr(),
        env: [[c"A".as_ptr(), c"0".as_ptr()]].as_ptr(),
    };

    fn text(s: *const c_char) -> &'static str {
        // SAFETY: the file's strings are NUL-terminated constants.
        unsafe { CStr::from_ptr(s) }.to_str().unwrap_or_default()
    }

    /// `n` rows of one of the file's tables; null when it has none.
    fn rows<T>(first: *const T, n: u32) -> &'static [T] {
        if first.is_null() {
            return &[];
        }
        // SAFETY: the file counts its own rows, and they are constants.
        unsafe { std::slice::from_raw_parts(first, n as usize) }
    }

    /// 0 is a value the game doesn't give.
    fn given(v: u32) -> Option<u32> {
        (v != 0).then_some(v)
    }

    /// The game's values, read once.
    pub static BOOT: LazyLock<Boot> = LazyLock::new(|| {
        assert_eq!(FILE.version, VERSION, "the game's boot file and the engine");
        Boot {
            title: text(FILE.title),
            gcm_window: given(FILE.gcm_window),
            mapper_base: given(FILE.mapper_base),
            max_fps: given(FILE.max_fps),
            frame_vblanks: FILE.frame_vblanks,
        }
    });
    fn env() -> impl Iterator<Item = (&'static str, &'static str)> {
        rows(FILE.env, FILE.env_count)
            .iter()
            .map(|&[name, value]| (text(name), text(value)))
    }
    fn patches() -> Vec<(u32, u32, u32)> {
        rows(FILE.patches, FILE.patch_count)
            .iter()
            .map(|&[address, from, to]| (address, from, to))
            .collect()
    }

    /// Another version's boot file stops the game here.
    pub fn first() {
        LazyLock::force(&BOOT);
        // The collision records Into the Nexus shares with A Crack in Time; in a game without
        // those jobs the hooks find nothing.
        crate::collrec::acit_collrec_install();
        crate::long_job::install();
    }
    /// The runtime's switches the game needs, where the player's settings don't set them.
    pub fn before_load() -> bool {
        for (name, value) in env() {
            if std::env::var_os(name).is_none() {
                crate::boot::sys::put_env(name, value);
            }
        }
        true
    }
    pub const fn files(_: &std::ffi::CStr) {}
    pub const fn before_firmware() {}
    pub const fn after_firmware() {}
    /// The game's data patches (game.toml's [[boot.patch]]).
    pub fn before_run() {
        crate::boot::patch::start(&patches());
        crate::menu_rows::install();
    }
    pub const fn before_renderer() {}
    pub const fn view_start() {}
    /// # Safety
    /// None needed: it only looks at the SPU lanes.
    pub unsafe fn pass(_: *mut u8) {
        crate::long_job::pass();
    }
    pub const fn presented() {}
    pub const fn main_context() -> *mut c_void {
        std::ptr::null_mut()
    }
    #[cfg(target_os = "android")]
    pub const fn main_core_own(_: bool) {}
    /// # Safety
    /// None needed: it writes nothing.
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub const unsafe fn crash_note(_: *mut u8, _: i32) -> i32 {
        0
    }
    pub fn stalled(_: &crate::boot::stall::Mem) {
        crate::collrec::acit_collrec_stats();
    }

    // What the runtime calls in every game. The look and the menu archive are A Crack in Time's.

    /// F4 in the host menu: no other look to flip to.
    #[unsafe(no_mangle)]
    pub const extern "C" fn aph_look_key() {}

    /// The look: Classic.
    #[unsafe(no_mangle)]
    pub const extern "C" fn aph_remaster_look() -> i32 {
        0
    }

    /// Every file is opened where it is.
    #[unsafe(no_mangle)]
    pub const extern "C" fn aph_menu_archive_path(_: *mut c_char, _: usize, _: c_int) {}

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_boot_file_is_read() {
            use super::*;
            first();
            assert_eq!(BOOT.title, "T\u{e9}");
            assert_eq!((BOOT.gcm_window, BOOT.mapper_base), (Some(0x10), None));
            assert_eq!((BOOT.max_fps, BOOT.frame_vblanks), (Some(60), 2));
            assert_eq!(patches(), [(4, 1, 2), (8, 3, 4)]);
            assert_eq!(env().collect::<Vec<_>>(), [("A", "0")]);
        }
    }
}

/// What the shared boot asks of a game, whichever it is.
pub struct Boot {
    pub title: &'static str,
    pub gcm_window: Option<u32>,
    pub mapper_base: Option<u32>,
    pub max_fps: Option<u32>,
    pub frame_vblanks: u32,
}

/// A Crack in Time's. A constant, so its library is compiled as if each were written in place.
#[cfg(feature = "game-acit")]
pub const BOOT: Boot = Boot {
    title: TITLE,
    gcm_window: GCM_WINDOW,
    mapper_base: MAPPER_BASE,
    max_fps: MAX_FPS,
    frame_vblanks: FRAME_VBLANKS,
};
