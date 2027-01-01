//! The window: winit for the window and input, softbuffer to show the frames the app draws
//! on the CPU, gilrs for controllers. A frame is drawn only when something on it changed. In
//! between, the loop sleeps until the next event, or looks in now and then: often while
//! something moves or a controller is connected, a few times a second otherwise.

use crate::app::{App, Key, PadFamily, WinReq};
use gilrs::{Axis, Button, EventType, Gilrs};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Fullscreen, Icon, Window, WindowId};

/// How often to look in: while something glides or scrolls, and for a controller in hand.
const LIVELY: Duration = Duration::from_millis(16);
/// While a job runs on screen.
const WORKING: Duration = Duration::from_millis(100);
/// Otherwise: the game ending, a controller plugged in, an answer about updates.
const IDLE: Duration = Duration::from_millis(400);

struct Pad {
    gilrs: Gilrs,
    active: Option<gilrs::GamepadId>,
    dir: Option<Key>,
    next: Instant,
}

struct Win {
    app: App,
    /// The screen reader's side ([`App::access_tree`]), and how it reaches this loop.
    access: Option<accesskit_winit::Adapter>,
    proxy: EventLoopProxy<accesskit_winit::Event>,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    pad: Option<Pad>,
    mouse: (f32, f32),
    /// Window points to a point of the design ([`crate::app::zoom`]).
    zoom: f32,
    wheel_px: f64,
    next_tick: Instant,
    dirty: bool,
    /// The first frame is on screen.
    drawn: bool,
    frames: u64,
}

/// Sony, Nintendo, then everything else as Xbox-style, as the controller's vendor says.
const fn family(vendor: Option<u16>) -> PadFamily {
    match vendor {
        Some(0x054C) => PadFamily::PlayStation,
        Some(0x057E) => PadFamily::Switch,
        _ => PadFamily::Xbox,
    }
}

/// gilrs's buttons by position, named as SDL names them (and as the game reads `APH_PAD`_).
const fn sdl_button(b: Button) -> Option<&'static str> {
    Some(match b {
        Button::South => "a",
        Button::East => "b",
        Button::West => "x",
        Button::North => "y",
        Button::Select => "back",
        Button::Start => "start",
        Button::Mode => "guide",
        Button::LeftTrigger => "leftshoulder",
        Button::RightTrigger => "rightshoulder",
        Button::LeftTrigger2 => "lefttrigger",
        Button::RightTrigger2 => "righttrigger",
        Button::LeftThumb => "leftstick",
        Button::RightThumb => "rightstick",
        Button::DPadUp => "dpup",
        Button::DPadDown => "dpdown",
        Button::DPadLeft => "dpleft",
        Button::DPadRight => "dpright",
        _ => return None,
    })
}

const fn nav_key(code: KeyCode) -> Option<Key> {
    Some(match code {
        KeyCode::ArrowUp => Key::Up,
        KeyCode::ArrowDown => Key::Down,
        KeyCode::ArrowLeft => Key::Left,
        KeyCode::ArrowRight => Key::Right,
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Key::Enter,
        KeyCode::Escape | KeyCode::Backspace => Key::Esc,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Tab => Key::Tab,
        _ => return None,
    })
}

fn icon() -> Option<Icon> {
    let png = include_bytes!("../../../games/acit/launcher/assets/emblem_256.png");
    let p = tiny_skia::Pixmap::decode_png(png).ok()?;
    let rgba: Vec<u8> = p
        .pixels()
        .iter()
        .flat_map(|c| {
            let d = c.demultiply();
            [d.red(), d.green(), d.blue(), d.alpha()]
        })
        .collect();
    Icon::from_rgba(rgba, p.width(), p.height()).ok()
}

/// In front, and over the whole screen in Steam's Big Picture, which has no desktop to go back to.
fn show(w: &Window) {
    if std::env::var_os("SteamTenfoot").is_some_and(|v| v == "1") {
        w.set_fullscreen(Some(Fullscreen::Borderless(None)));
    }
    w.set_visible(true);
}

/// Whether this is an app like any other, with a Dock icon and a menu, or one out of sight, which
/// it is while `--play` has nothing to show. A test's window stays behind.
#[cfg(target_os = "macos")]
fn in_dock(on: bool) {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy as Policy};
    if std::env::var_os("APH_LAUNCHER_SCRIPT").is_some() {
        return;
    }
    if let Some(main) = objc2_foundation::MainThreadMarker::new() {
        NSApplication::sharedApplication(main).setActivationPolicy(if on {
            Policy::Regular
        } else {
            Policy::Accessory
        });
    }
}

impl Win {
    fn open_pad(&mut self) {
        if self.pad.is_some() {
            return;
        }
        let Ok(gilrs) = Gilrs::new() else { return };
        let active = gilrs.gamepads().next().map(|(id, _)| id);
        self.app.pad = active.map(|id| family(gilrs.gamepad(id).vendor_id()));
        self.pad = Some(Pad {
            gilrs,
            active,
            dir: None,
            next: Instant::now(),
        });
    }

    fn poll_pad(&mut self) {
        let Some(pad) = self.pad.as_mut() else { return };
        let mut pressed = Vec::new();
        while let Some(ev) = pad.gilrs.next_event() {
            match ev.event {
                EventType::Connected if pad.active.is_none() => {
                    pad.active = Some(ev.id);
                    self.app.pad = Some(family(pad.gilrs.gamepad(ev.id).vendor_id()));
                }
                EventType::Disconnected if pad.active == Some(ev.id) => {
                    pad.active = pad
                        .gilrs
                        .gamepads()
                        .map(|(id, _)| id)
                        .find(|&id| id != ev.id);
                    self.app.pad = pad
                        .active
                        .map(|id| family(pad.gilrs.gamepad(id).vendor_id()));
                    pad.dir = None;
                }
                EventType::ButtonPressed(b, _) if Some(ev.id) == pad.active => {
                    if let Some(n) = sdl_button(b) {
                        pressed.push(n);
                    }
                }
                _ => {}
            }
        }
        // The left stick steps like the d-pad, repeating while held.
        let dir = pad.active.and_then(|id| {
            let g = pad.gilrs.gamepad(id);
            let (x, y) = (g.value(Axis::LeftStickX), g.value(Axis::LeftStickY));
            if y > 0.61 {
                Some(Key::Up)
            } else if y < -0.61 {
                Some(Key::Down)
            } else if x < -0.61 {
                Some(Key::Left)
            } else if x > 0.61 {
                Some(Key::Right)
            } else {
                None
            }
        });
        let now = Instant::now();
        let mut step = None;
        if dir != pad.dir {
            pad.dir = dir;
            if dir.is_some() {
                step = dir;
                pad.next = now + Duration::from_millis(380);
            }
        } else if dir.is_some() && now >= pad.next {
            step = dir;
            pad.next = now + Duration::from_millis(120);
        }
        for n in pressed {
            self.app.pad_button(n);
            self.dirty = true;
        }
        if let Some(k) = step
            && self.app.focused
        {
            self.app.key(k);
            self.dirty = true;
        }
    }

    fn draw(&mut self) {
        let (Some(w), Some(surface)) = (self.window.as_ref(), self.surface.as_mut()) else {
            return;
        };
        // Also when nothing can be drawn: a minimised window on Windows is 0 x 0, and asking again at
        // once kept a core busy for as long as the game ran. Its return is a resize, which draws.
        self.dirty = false;
        let size = w.inner_size();
        let (Some(pw), Some(ph)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return;
        };
        let scale = w.scale_factor() as f32;
        let (w1, h1) = (size.width as f32 / scale, size.height as f32 / scale);
        self.zoom = crate::app::zoom(w1, h1, crate::app::text_size(&self.app));
        self.app
            .g
            .resize(w1 / self.zoom, h1 / self.zoom, scale * self.zoom);
        if surface.resize(pw, ph).is_err() {
            return;
        }
        self.app.frame();
        if let Some(a) = &mut self.access {
            let app = &self.app;
            a.update_if_active(|| app.access_tree());
        }
        if let Ok(mut buf) = surface.buffer_mut() {
            if self.app.g.pix.width() == size.width && self.app.g.pix.height() == size.height {
                self.app.g.copy_to(&mut buf);
            }
            let _ = buf.present();
        }
        if !self.drawn {
            self.drawn = true;
            if std::env::var_os("APH_LAUNCHER_TIMES").is_some() {
                eprintln!("first frame: {} ms", self.app.t0.elapsed().as_millis());
            }
        }
        self.frames += 1;
        // An input may have set something moving: don't sleep through it.
        if self.app.moving() || self.app.task.is_some() {
            self.next_tick = self.next_tick.min(Instant::now() + LIVELY);
        }
    }

    fn window_requests(&mut self, el: &ActiveEventLoop) {
        for r in std::mem::take(&mut self.app.win) {
            let w = self.window.as_ref();
            match r {
                WinReq::Quit => {
                    if self.app.close_requested() {
                        el.exit();
                    }
                }
                WinReq::Minimize => {
                    if let Some(w) = w {
                        w.set_minimized(true);
                    }
                }
                WinReq::Hide => {
                    #[cfg(target_os = "macos")]
                    if crate::app::direct::hidden(&self.app) {
                        in_dock(false);
                    }
                    if let Some(w) = w {
                        w.set_visible(false);
                        // Wayland has no hidden windows.
                        if w.is_visible().is_none() {
                            w.set_minimized(true);
                        }
                    }
                }
                WinReq::Restore => {
                    // Before the window comes: only then does it get the keyboard.
                    #[cfg(target_os = "macos")]
                    in_dock(true);
                    if let Some(w) = w {
                        show(w);
                        w.set_minimized(false);
                        w.focus_window();
                    }
                    self.dirty = true;
                }
            }
        }
    }
}

impl ApplicationHandler<accesskit_winit::Event> for Win {
    fn user_event(&mut self, _el: &ActiveEventLoop, ev: accesskit_winit::Event) {
        use accesskit_winit::WindowEvent as Reader;
        match ev.window_event {
            // The next frame sends the tree.
            Reader::InitialTreeRequested => {}
            Reader::ActionRequested(r) => self.app.access_action(&r),
            Reader::AccessibilityDeactivated => return,
        }
        self.dirty = true;
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        // No bigger than the screen it opens on.
        let mut size = LogicalSize::new(1280.0_f64, 720.0_f64);
        if let Some(m) = el.primary_monitor() {
            let s = m.size().to_logical::<f64>(m.scale_factor());
            size.width = size.width.min(s.width);
            size.height = size.height.min(s.height - 60.0);
        }
        let attrs = Window::default_attributes()
            .with_title("Aphelion")
            .with_inner_size(size)
            .with_min_inner_size(LogicalSize::new(960.0, 600.0))
            .with_window_icon(icon())
            // Shown once the screen reader's side is in place, as that requires.
            .with_visible(false);
        let Ok(w) = el.create_window(attrs) else {
            rfd::MessageDialog::new()
                .set_title("Aphelion")
                .set_description("The launcher could not open its window.")
                .show();
            el.exit();
            return;
        };
        self.access = Some(accesskit_winit::Adapter::with_event_loop_proxy(
            el,
            &w,
            self.proxy.clone(),
        ));
        let hidden = crate::app::direct::hidden(&self.app);
        if !hidden {
            show(&w);
        }
        let w = Rc::new(w);
        let ctx = softbuffer::Context::new(w.clone()).ok();
        self.surface = ctx.and_then(|c| softbuffer::Surface::new(&c, w.clone()).ok());
        // Not when a test script drives it: it would take the focus from whoever is working.
        if !hidden && std::env::var_os("APH_LAUNCHER_SCRIPT").is_none() {
            w.focus_window();
        }
        self.window = Some(w);
        self.dirty = true;
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        if let (Some(a), Some(w)) = (&mut self.access, &self.window) {
            a.process_event(w, &ev);
        }
        let app = &mut self.app;
        match ev {
            WindowEvent::CloseRequested => {
                if app.close_requested() {
                    el.exit();
                }
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.dirty = true,
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Focused(f) => {
                app.focused = f;
                self.dirty = true;
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                app.pad_used = false;
                if app.capture.is_some() {
                    if !event.repeat
                        && let Some(n) = crate::keys::name_of(code)
                    {
                        app.captured(&n, false);
                    }
                } else if let Some(k) = nav_key(code)
                    // Holding Enter must not press what comes up next.
                    && !(event.repeat && matches!(k, Key::Enter | Key::Esc))
                {
                    app.key(k);
                }
                self.dirty = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let s =
                    self.window.as_ref().map_or(1.0, |w| w.scale_factor()) * f64::from(self.zoom);
                let p: PhysicalPosition<f64> = position;
                self.mouse = ((p.x / s) as f32, (p.y / s) as f32);
                app.pad_used = false;
                let before = (app.focus, app.ov.focus);
                app.mouse_move(self.mouse.0, self.mouse.1);
                // The pointer alone changes nothing on screen.
                self.dirty |= before != (app.focus, app.ov.focus);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // The release is what counts, for a binding as for a click, so a press that
                // opened the wait isn't taken as its answer.
                if state == ElementState::Released && app.capture.is_some() {
                    // SDL's numbering: 1 left, 2 middle, 3 right, 4 / 5 the side buttons.
                    let n = match button {
                        MouseButton::Left => "Mouse1",
                        MouseButton::Middle => "Mouse2",
                        MouseButton::Right => "Mouse3",
                        MouseButton::Back => "Mouse4",
                        MouseButton::Forward => "Mouse5",
                        MouseButton::Other(_) => return,
                    };
                    app.captured(n, false);
                } else if state == ElementState::Released {
                    match button {
                        MouseButton::Left => app.left_click(self.mouse.0, self.mouse.1),
                        MouseButton::Right => app.right_click(),
                        _ => {}
                    }
                }
                self.dirty = true;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let notches = match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                    MouseScrollDelta::PixelDelta(p) => {
                        // A trackpad: pixels, as the list scrolls 90 points a notch.
                        self.wheel_px += p.y;
                        let n = (self.wheel_px / 30.0).trunc();
                        self.wheel_px -= n * 30.0;
                        n / 3.0
                    }
                };
                if notches != 0.0 {
                    let turn = if notches > 0.0 {
                        "WheelUp"
                    } else {
                        "WheelDown"
                    };
                    if !app.captured(turn, false) {
                        app.wheel(notches as f32);
                    }
                    self.dirty = true;
                }
            }
            WindowEvent::DroppedFile(p) => app.drop_file(p),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        if now >= self.next_tick {
            // The controller is the game's while it runs.
            if self.app.game.is_some() {
                self.pad = None;
            } else if self.drawn {
                // After the first frame: finding controllers takes a moment.
                self.open_pad();
                self.poll_pad();
            }
            let lively = self.app.tick();
            if lively {
                self.dirty = true;
            }
            let hidden = crate::app::direct::hidden(&self.app);
            let pad = self.app.focused && self.pad.as_ref().is_some_and(|p| p.active.is_some());
            self.next_tick = now
                + if hidden && self.app.task.is_none() {
                    IDLE
                } else if self.app.moving() || pad || !self.drawn {
                    LIVELY
                } else if self.app.task.is_some() {
                    WORKING
                } else {
                    IDLE
                };
        }
        self.window_requests(el);
        if self.dirty
            && !crate::app::direct::hidden(&self.app)
            && let Some(w) = &self.window
        {
            w.request_redraw();
        }
        el.set_control_flow(ControlFlow::WaitUntil(self.next_tick));
    }
}

/// What winit loads for X11, which a Wayland-only system may not have.
#[cfg(target_os = "linux")]
const X11_LIBRARIES: [&std::ffi::CStr; 5] = [
    c"libX11.so.6",
    c"libX11-xcb.so.1",
    c"libXcursor.so.1",
    c"libXi.so.6",
    c"libxkbcommon-x11.so.0",
];

/// The X11 libraries this system does not have.
#[cfg(target_os = "linux")]
fn x11_missing() -> Vec<String> {
    X11_LIBRARIES
        .iter()
        // SAFETY: a NUL-terminated name; the library stays loaded for winit.
        .filter(|l| unsafe { libc::dlopen(l.as_ptr(), libc::RTLD_LAZY) }.is_null())
        .map(|l| l.to_string_lossy().into_owned())
        .collect()
}

/// What a window that ended with `error` says. Without X11 the launcher ran on Wayland, where the
/// error can be the desktop's own ("Broken pipe" when the compositor of WSL dies): X11 avoids it.
#[cfg(any(target_os = "linux", test))]
fn window_ended(error: &str, missing: &[String]) -> String {
    if missing.is_empty() {
        return error.to_owned();
    }
    format!(
        "The launcher window closed: {error}\n\nThe connection to the Wayland desktop may have broken. The launcher can use X11 instead when this is installed: {}\nOn Debian and Ubuntu: sudo apt install libx11-6 libx11-xcb1 libxcursor1 libxi6 libxkbcommon-x11-0",
        missing.join(", ")
    )
}

/// Linux: X11 (`XWayland` on a Wayland desktop) can be used. It is preferred because winit's
/// Wayland windows take no dropped files and can't come back by themselves when the game ends.
/// Checked first, as winit makes only one event loop per process and can't try again.
#[cfg(target_os = "linux")]
fn x11_answers() -> bool {
    // ":0" or ":1.0"; a display on another machine is left to winit.
    let Some(n) = std::env::var("DISPLAY")
        .ok()
        .and_then(|d| Some(d.strip_prefix(':')?.split('.').next()?.to_owned()))
    else {
        return false;
    };
    x11_missing().is_empty()
        && std::os::unix::net::UnixStream::connect(format!("/tmp/.X11-unix/X{n}")).is_ok()
}

/// Runs the window until it closes. True: a new launcher is in place, start it.
pub fn run(app: App) -> Result<bool, String> {
    // A test's window stays behind whatever the person at this Mac is doing. Asked out here: the
    // app can't go into `catch_unwind`.
    #[cfg(target_os = "macos")]
    let behind =
        std::env::var_os("APH_LAUNCHER_SCRIPT").is_some() || crate::app::direct::hidden(&app);
    // On Linux winit loads libxkbcommon (and libxkbcommon-x11 under X11) at run time and
    // panics when it is missing: say what to install instead.
    let el = std::panic::catch_unwind(|| {
        let mut b = EventLoop::with_user_event();
        #[cfg(target_os = "macos")]
        if behind {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            b.with_activation_policy(ActivationPolicy::Accessory)
                .with_activate_ignoring_other_apps(false);
        }
        #[cfg(target_os = "linux")]
        if x11_answers() {
            winit::platform::x11::EventLoopBuilderExtX11::with_x11(&mut b);
        }
        b.build()
    })
        .map_err(|p| {
            let what = p
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| p.downcast_ref::<&str>().copied())
                .unwrap_or("unknown error");
            format!(
                "The launcher window could not start: {what}\n\nOn Linux, install your distribution's libxkbcommon and libxkbcommon-x11 packages (for example libxkbcommon-x11-0 on Debian and Ubuntu)."
            )
        })?
        .map_err(|e| e.to_string())?;
    let mut w = Win {
        app,
        access: None,
        proxy: el.create_proxy(),
        window: None,
        surface: None,
        pad: None,
        mouse: (0.0, 0.0),
        zoom: 1.0,
        wheel_px: 0.0,
        next_tick: Instant::now(),
        dirty: true,
        drawn: false,
        frames: 0,
    };
    #[cfg(target_os = "linux")]
    el.run_app(&mut w)
        .map_err(|e| window_ended(&e.to_string(), &x11_missing()))?;
    #[cfg(not(target_os = "linux"))]
    el.run_app(&mut w).map_err(|e| e.to_string())?;
    if std::env::var_os("APH_LAUNCHER_TIMES").is_some() {
        eprintln!("frames drawn: {}", w.frames);
    }
    Ok(w.app.up.restart)
}

#[cfg(test)]
mod tests {
    use super::window_ended;

    #[test]
    fn a_broken_wayland_window_names_what_x11_needs() {
        let e = "Exit Failure: 1";
        assert_eq!(window_ended(e, &[]), e);
        let m = window_ended(e, &["libxkbcommon-x11.so.0".to_owned()]);
        assert!(m.contains(e) && m.contains("libxkbcommon-x11.so.0"));
    }
}
