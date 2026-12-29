//! The C functions the iPhone and iPad app's Swift shell calls for update 1.20
//! (`games/acit/ios/shell/aphelion_ios.h`): put the one the app carries in place, or get it.
//!
//! One job for the process, on a thread of its own. It asks the app about the connection and the
//! free space, and tells it the progress and the ending, all from its threads. The app can ask for
//! the state at any time, also for a screen that was made again. No panic crosses either way.

use crate::job::{Io, Job, Network, Next, Pulse, State};
use crate::{End, Real, place};
use aphelion_files::ios_api::{path, put, status};
use aphelion_files::ios_game::picked;
use aphelion_files::{pick, update};
use game_prep::words;
use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::File;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The job's folder, in the app's own support folder.
const WORK: &str = "update-1.20.getting";

/// What the job asks and tells the app. `context` comes back with every call. The calls come from
/// the job's threads, some of them at the same time, until `ended` has returned.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct App {
    pub context: *mut c_void,
    /// The connection now: 0 none, 1 one that may cost money, 2 a free one. Asked often: it
    /// answers what the app already knows.
    pub network: Option<extern "C" fn(*mut c_void) -> c_int>,
    /// The bytes free for the app.
    pub free_bytes: Option<extern "C" fn(*mut c_void) -> u64>,
    /// The line for the screen, and how far along the whole is, 0 to 1.
    pub progress: Option<extern "C" fn(*mut c_void, *const c_char, f64)>,
    /// The last call: a state, its words, and for a wait until when, in seconds since 1970.
    pub ended: Option<extern "C" fn(*mut c_void, c_int, *const c_char, f64)>,
}

// SAFETY: the header asks the app for functions and a context that any thread can use.
unsafe impl Send for App {}
// SAFETY: as above.
unsafe impl Sync for App {}

/// A state as the header numbers them, its words, and its number: how far along, or until when.
fn told(state: &State) -> (c_int, &str, f64) {
    match state {
        State::Off => (0, "", 0.0),
        State::Going { line, part } => (1, line, *part),
        State::Waiting(until) => (2, "", seconds(*until)),
        State::Stopped => (3, words::STOPPED, 0.0),
        State::Failed(said) => (4, said, 0.0),
        State::ByHand(said) => (5, said, 0.0),
        State::Done => (6, "", 1.0),
    }
}

const fn seconds(ms: u64) -> f64 {
    Duration::from_millis(ms).as_secs_f64()
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn text(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

fn install(documents: &Path) -> PathBuf {
    documents.join("dev_hdd0").join(update::INSTALL_DIR)
}

/// The phone's side of the job.
struct Phone {
    app: App,
    work: PathBuf,
    install: PathBuf,
    pulse: Pulse,
    /// The connection when last looked at, and how often it went away or became another.
    had: AtomicU8,
    lost: AtomicU32,
}

impl Phone {
    fn new(app: App, work: PathBuf, install: PathBuf) -> Self {
        Self {
            app,
            work,
            install,
            pulse: Pulse::new(now()),
            had: AtomicU8::new(Network::Off as u8),
            lost: AtomicU32::new(0),
        }
    }

    fn end(&self, state: &State) {
        let (kind, said, number) = told(state);
        if let Some(ended) = self.app.ended {
            ended(self.app.context, kind, text(said).as_ptr(), number);
        }
    }
}

impl Io for Phone {
    fn run(&self, say: &mut dyn FnMut(&str, f64) -> bool) -> Result<PathBuf, End> {
        let free = self.app.free_bytes;
        let free = free.map_or(u64::MAX, |free| free(self.app.context));
        crate::run(&self.work, &self.install, free, &Real, say)
    }
    fn network(&self) -> Network {
        match self.app.network.map_or(2, |ask| ask(self.app.context)) {
            2 => Network::Free,
            1 => Network::Costly,
            _ => Network::Off,
        }
    }
    fn drops(&self) -> u32 {
        let has = self.network() as u8;
        let had = self.had.swap(has, Ordering::AcqRel);
        if had != has && had != Network::Off as u8 {
            self.lost.fetch_add(1, Ordering::AcqRel);
        }
        self.lost.load(Ordering::Acquire) + self.pulse.beat(now())
    }
    fn pause(&self, time: Duration) {
        thread::sleep(time);
    }
    fn now(&self) -> u64 {
        now()
    }
    fn needed(&self) -> bool {
        !update::is_ready(&self.install, place::UPDATE_120.program)
    }
    fn put(&self, ready: &Path) -> game_prep::Result<()> {
        place::place(ready, &self.install, place::UPDATE_120).map(drop)
    }
    fn told(&self, line: &str, part: f64) {
        if let Some(progress) = self.app.progress {
            progress(self.app.context, text(line).as_ptr(), part);
        }
    }
}

static JOB: OnceLock<Job> = OnceLock::new();

fn job(support: &Path) -> &'static Job {
    JOB.get_or_init(|| Job::new(support.join(WORK)))
}

/// Starts the job's thread. False when it is under way already, or can't be.
fn start(job: &'static Job, documents: &Path, any_network: bool, app: App) -> bool {
    if !job.begin() {
        return false;
    }
    let phone = Phone::new(app, job.work().to_owned(), install(documents));
    let to_the_end = move || {
        let over = AtomicBool::new(false);
        let end = thread::scope(|s| {
            let watch = thread::Builder::new().name("update-watch".into());
            // Without it, a lost connection is still noticed when a run ends.
            let watch = watch.spawn_scoped(s, || {
                while !over.load(Ordering::Acquire) {
                    phone.drops();
                    thread::park_timeout(Duration::from_secs(1));
                }
            });
            let end = job.go(any_network, &phone);
            over.store(true, Ordering::Release);
            if let Ok(watch) = watch {
                watch.thread().unpark();
            }
            end
        });
        phone.end(&end);
    };
    let thread = thread::Builder::new().name("get-update".into());
    let started = thread.spawn(to_the_end).is_ok();
    if !started {
        job.not_begun();
    }
    started
}

/// Whatever breaks in there stays there.
fn guarded<T>(otherwise: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(otherwise)
}

/// Puts the update 1.20 the app carries in place under `documents`, when one is needed.
///
/// `from` is the app's own `update` folder, which an app built without it doesn't have. For the app's
/// start, before `aph_files_prepare`. Returns 0, or 1 and what is wrong in `out`; when that doesn't fit in
/// `out_len` bytes, minus the bytes needed.
///
/// # Safety
/// `from` and `documents` are null or NUL-terminated; `out` is null or points to `out_len` writable
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_update_place(
    from: *const c_char,
    documents: *const c_char,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    // SAFETY: as the caller promised.
    let (from, documents) = unsafe { (path(from), path(documents)) };
    let wrong = guarded(Some(words::CANT_PREPARE.into()), || {
        let (Some(from), Some(documents)) = (from, documents) else {
            return Some("bad path".to_owned());
        };
        if !from.is_dir() {
            return None;
        }
        let placed = place::place(&from, &install(&documents), place::UPDATE_120);
        placed.err().map(|e| e.to_string())
    });
    // SAFETY: as the caller promised for `out`.
    wrong.map_or(0, |wrong| status(unsafe { put(out, out_len, &wrong) }, 1))
}

/// Sony's package in what the player picked (`aph_pick_look` said so): checked, and kept in `support` for the job, which then
/// downloads nothing.
///
/// Not for the main thread. Returns 0, or 1 and what is wrong in `out`; when that
/// doesn't fit in `out_len` bytes, minus the bytes needed.
///
/// # Safety
/// `paths` is null or points to `count` NUL-terminated strings; `documents` and `support` are null or
/// NUL-terminated; `out` is null or points to `out_len` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_update_give(
    paths: *const *const c_char,
    count: usize,
    documents: *const c_char,
    support: *const c_char,
    out: *mut c_char,
    out_len: usize,
) -> c_int {
    // SAFETY: as the caller promised.
    let (picked, documents, support) =
        unsafe { (picked(paths, count), path(documents), path(support)) };
    let given = guarded(Err(words::CANT_PREPARE.into()), || {
        let (Some(documents), Some(support)) = (documents, support) else {
            return Err("bad path".to_owned());
        };
        let found = pick::look(&picked, &documents).map_err(|e| e.to_string())?;
        let Some(pkg) = found.package else {
            return Err("The update's file isn't there any more. Choose it again.".into());
        };
        let name = pkg.file_name().unwrap_or_default().to_string_lossy();
        let mut file = File::open(&pkg).map_err(|_| format!("{name} couldn't be opened."))?;
        crate::give(&mut file, &name, &support.join(WORK))
    });
    // SAFETY: as the caller promised for `out`.
    given.map_or_else(
        |wrong| status(unsafe { put(out, out_len, &wrong) }, 1),
        |()| 0,
    )
}

/// The player's button: starts getting the update into `documents`, or carries on with it.
///
/// What is downloaded stays in `support` until then. `any_network`: also over a connection that may cost
/// money. Returns 1 when it started, 0 when it is under way already or can't be (see
/// `aph_update_state`); only after a 1 is `app` used.
///
/// # Safety
/// `documents` and `support` are null or NUL-terminated; `app` is null or points to an [`App`] whose
/// functions and context can be used from any thread until `ended` has returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_update_start(
    documents: *const c_char,
    support: *const c_char,
    any_network: bool,
    app: *const App,
) -> c_int {
    // SAFETY: as the caller promised.
    let (documents, support, app) = unsafe { (path(documents), path(support), app.as_ref()) };
    guarded(0, || match (documents, support, app) {
        (Some(d), Some(s), Some(app)) => start(job(&s), &d, any_network, *app).into(),
        _ => 0,
    })
}

/// For an app that was just opened or is on screen again: carries on with what was cut short.
///
/// That is by a closed app, a lost connection or GitHub's pause. Returns 0 when there is nothing to do, 1 when it
/// started, as `aph_update_start`, and 2 when GitHub's pause isn't over: then `until`, in seconds
/// since 1970, is when to call again.
///
/// # Safety
/// As `aph_update_start`; `until` is null or points to a writable double.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_update_carry_on(
    documents: *const c_char,
    support: *const c_char,
    app: *const App,
    until: *mut f64,
) -> c_int {
    // SAFETY: as the caller promised.
    let (documents, support, app) = unsafe { (path(documents), path(support), app.as_ref()) };
    guarded(0, || {
        let (Some(documents), Some(support), Some(app)) = (documents, support, app) else {
            return 0;
        };
        let job = job(&support);
        match job.next(now()) {
            Next::Nothing => 0,
            Next::CarryOn { any_network } => start(job, &documents, any_network, *app).into(),
            Next::Wait(time) => {
                if !until.is_null() {
                    // SAFETY: as the caller promised.
                    unsafe { until.write(seconds(time)) };
                }
                2
            }
        }
    })
}

/// The player's Stop. Under way, `ended` follows within a moment; of a pause, the state is changed
/// when this returns. What was downloaded is kept.
#[unsafe(no_mangle)]
pub extern "C" fn aph_update_cancel() {
    guarded((), || {
        if let Some(job) = JOB.get() {
            job.stop();
        }
    });
}

/// Returns the state (`APH_UPDATE_*`), its words in `line` and its number in `number`.
///
/// The number is how far along it is (0 to 1), or until when it waits (seconds since 1970). When the words don't fit in `line_len` bytes,
/// returns minus the bytes needed.
///
/// # Safety
/// `line` is null or points to `line_len` writable bytes; `number` is null or points to a writable
/// double.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_update_state(
    line: *mut c_char,
    line_len: usize,
    number: *mut f64,
) -> c_int {
    let state = guarded(State::Off, || JOB.get().map_or(State::Off, Job::state));
    let (kind, said, part) = told(&state);
    if !number.is_null() {
        // SAFETY: as the caller promised.
        unsafe { number.write(part) };
    }
    if line.is_null() {
        return kind;
    }
    // SAFETY: as the caller promised for `line`.
    status(unsafe { put(line, line_len, said) }, kind)
}

/// The update came another way: clears away what was downloaded, unless the job is under way.
///
/// # Safety
/// `support` is null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aph_update_tidy(support: *const c_char) {
    // SAFETY: as the caller promised.
    let support = unsafe { path(support) };
    guarded((), || {
        if let Some(support) = support {
            job(&support).tidy();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::sync::mpsc::{Sender, channel};

    type Told = (c_int, String, f64);

    extern "C" fn no_network(_: *mut c_void) -> c_int {
        0
    }
    extern "C" fn progress(context: *mut c_void, line: *const c_char, part: f64) {
        ended(context, -1, line, part);
    }
    extern "C" fn ended(context: *mut c_void, state: c_int, said: *const c_char, number: f64) {
        // SAFETY: the test gives a sender that outlives the job, and `said` is a C string.
        let (tell, said) = unsafe { (&*context.cast::<Sender<Told>>(), CStr::from_ptr(said)) };
        let said = said.to_str().unwrap().to_owned();
        tell.send((state, said, number)).unwrap();
    }

    /// The one test of the process's one job. It never has a connection, so nothing is asked of
    /// anybody.
    #[test]
    fn the_app_starts_asks_and_stops_the_job() {
        let dir = crate::tests::scratch("ios-api");
        let c = |p: &Path| text(p.to_str().unwrap());
        let (documents, support) = (c(&dir.join("Documents")), c(&dir.join("support")));
        let (tell, heard) = channel::<Told>();
        let app = App {
            context: (&raw const tell).cast_mut().cast(),
            network: Some(no_network),
            free_bytes: None,
            progress: Some(progress),
            ended: Some(ended),
        };
        let mut line = [0 as c_char; 256];
        let mut number = 9.0;
        // SAFETY: C strings, buffers of the sizes given, and an app that outlives the job.
        unsafe {
            let (d, s) = (documents.as_ptr(), support.as_ptr());
            // Only this test makes the job.
            assert_eq!(aph_update_state(line.as_mut_ptr(), 256, &raw mut number), 0);
            assert_eq!(
                aph_update_carry_on(d, s, &raw const app, &raw mut number),
                0
            );
            assert_eq!(
                aph_update_start(std::ptr::null(), s, false, &raw const app),
                0
            );
            assert_eq!(aph_update_start(d, s, false, &raw const app), 1);
            assert_eq!(aph_update_start(d, s, false, &raw const app), 0);
            let (_, said, _) = heard.recv_timeout(Duration::from_secs(20)).unwrap();
            assert!(said.starts_with("Waiting for a connection"), "{said}");
            assert_eq!(aph_update_state(line.as_mut_ptr(), 256, &raw mut number), 1);
            assert_eq!(CStr::from_ptr(line.as_ptr()).to_str().unwrap(), said);
            // Too short for the words: how much they need.
            assert!(aph_update_state(line.as_mut_ptr(), 4, std::ptr::null_mut()) < -4);
            let null = std::ptr::null_mut();
            assert_eq!(aph_update_state(null, 0, std::ptr::null_mut()), 1);
            aph_update_cancel();
            let end = std::iter::from_fn(|| heard.recv_timeout(Duration::from_secs(20)).ok())
                .find(|t| t.0 >= 0);
            assert_eq!(end, Some((3, words::STOPPED.into(), 0.0)));
            assert_eq!(aph_update_state(line.as_mut_ptr(), 256, &raw mut number), 3);
            assert_eq!(
                aph_update_carry_on(d, s, &raw const app, &raw mut number),
                0
            );
            aph_update_tidy(s);
            assert!(!dir.join("support").join(WORK).exists());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_apps_own_update_is_put_or_what_is_wrong_is_said() {
        let dir = crate::tests::scratch("ios-place");
        let from = dir.join("Aphelion.app/update");
        let c = |p: &Path| text(p.to_str().unwrap());
        let (update, documents) = (c(&from), c(&dir.join("Documents")));
        let mut out = [0 as c_char; 256];
        let mut place = |from: *const c_char| {
            // SAFETY: C strings, or null, and a buffer of the size given.
            unsafe { aph_update_place(from, documents.as_ptr(), out.as_mut_ptr(), out.len()) }
        };
        assert_eq!(place(update.as_ptr()), 0, "an app without the update");
        std::fs::create_dir_all(from.join("USRDIR")).unwrap();
        std::fs::write(from.join("USRDIR/EBOOT.ELF"), b"another").unwrap();
        assert_eq!(place(update.as_ptr()), 1);
        assert_eq!(place(std::ptr::null()), 1);
        assert!(!install(&dir.join("Documents")).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_package_that_isnt_the_update_is_refused_by_name() {
        let dir = crate::tests::scratch("ios-give");
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("other.pkg");
        std::fs::write(&pkg, b"\x7fPKG made up").unwrap();
        let c = |p: &Path| text(p.to_str().unwrap());
        let support = c(&dir.join("support"));
        let mut out = [0 as c_char; 512];
        let documents = c(&dir);
        let mut give = |pkg: &Path| {
            let pkg = c(pkg);
            let picked = [pkg.as_ptr()];
            // SAFETY: C strings and a buffer of the size given.
            let code = unsafe {
                aph_update_give(
                    picked.as_ptr(),
                    1,
                    documents.as_ptr(),
                    support.as_ptr(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            // SAFETY: written above.
            (
                code,
                unsafe { CStr::from_ptr(out.as_ptr()) }
                    .to_str()
                    .unwrap()
                    .to_owned(),
            )
        };
        let (code, said) = give(&pkg);
        assert!(
            code == 1 && said.starts_with("other.pkg isn't update 1.20"),
            "{said}"
        );
        assert_eq!(give(&dir.join("gone.pkg")).0, 1);
        assert_eq!(
            std::fs::read_dir(dir.join("support").join(WORK))
                .unwrap()
                .count(),
            0
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn another_connection_is_a_lost_one() {
        extern "C" fn network(context: *mut c_void) -> c_int {
            // SAFETY: the test's own.
            unsafe { &*context.cast::<AtomicU32>() }
                .load(Ordering::Relaxed)
                .cast_signed()
        }
        let now = AtomicU32::new(0);
        let app = App {
            context: (&raw const now).cast_mut().cast(),
            network: Some(network),
            free_bytes: None,
            progress: None,
            ended: None,
        };
        let phone = Phone::new(app, PathBuf::new(), PathBuf::new());
        for (has, drops) in [(0, 0), (2, 0), (2, 0), (1, 1), (0, 2), (1, 2)] {
            now.store(has, Ordering::Relaxed);
            assert_eq!(phone.drops(), drops, "{has}");
        }
    }
}
