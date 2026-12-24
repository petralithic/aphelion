//! Key bindings and controller buttons. The game's own menu takes these over; when it has them,
//! this file goes, with `keys.rs`, `OvType::Capture`, `App::capture`, `App::bind_by_key`, their
//! uses in window.rs, and the two rows in `settings_ui.rs`.

use super::settings_ui::settings_screen;
use super::{App, OvType, Overlay, PadFamily, Screen, button, header, option};
use crate::util::{lower, trim};
use std::rc::Rc;
use std::time::{Duration, Instant};

type OnInput = Rc<dyn Fn(&mut App, &str)>;

/// Waiting for one key, mouse button, wheel turn or controller button.
pub struct Capture {
    on: OnInput,
    until: Instant,
    /// A controller button, not a key.
    pub pad: bool,
}

impl App {
    fn wait_for(&mut self, title: &str, text: String, pad: bool, on: OnInput) {
        self.ov = Overlay {
            ty: OvType::Capture,
            title: title.into(),
            text,
            ..Overlay::default()
        };
        self.capture = Some(Capture {
            on,
            until: Instant::now() + Duration::from_secs(6),
            pad,
        });
    }

    /// The next key, mouse button or wheel turn, named as the game's bindings spell it (SDL key
    /// names, Mouse1-5, WheelUp/WheelDown), goes to `f`. A controller's Circle / B, or 6
    /// seconds, cancels: every key can be a binding.
    fn capture_input(
        &mut self,
        title: impl AsRef<str>,
        text: impl Into<String>,
        f: impl Fn(&mut Self, &str) + 'static,
    ) {
        self.wait_for(title.as_ref(), text.into(), false, Rc::new(f));
    }

    /// The same for a controller button or trigger: its SDL name, by position ("a" is the
    /// bottom face button), as the game reads `APH_PAD_<BUTTON>`.
    fn capture_pad(
        &mut self,
        title: impl AsRef<str>,
        text: impl Into<String>,
        f: impl Fn(&mut Self, &str) + 'static,
    ) {
        self.wait_for(title.as_ref(), text.into(), true, Rc::new(f));
    }

    pub fn end_capture(&mut self) {
        self.capture = None;
        self.ov = Overlay::default();
    }

    /// An input while one is waited for; `pad`: from the controller. True when it was taken.
    pub fn captured(&mut self, name: &str, pad: bool) -> bool {
        let Some(c) = &self.capture else {
            return false;
        };
        if c.pad == pad {
            let on = c.on.clone();
            self.end_capture();
            on(self, name);
        } else if (pad && name == "b") || (!pad && name == "Escape") {
            // The other device's way back cancels.
            self.end_capture();
        }
        true
    }

    /// Seconds left to wait, for the dialog.
    pub fn capture_left(&self) -> u128 {
        self.capture.as_ref().map_or(0, |c| {
            c.until
                .saturating_duration_since(Instant::now())
                .as_millis()
                .div_ceil(1000)
        })
    }

    pub fn capture_over(&self) -> bool {
        self.capture
            .as_ref()
            .is_some_and(|c| Instant::now() > c.until)
    }
}

// ---- key bindings -----------------------------------------------------------------------------
// The game's keyboard and mouse bindings (the same names and defaults as the game):
// APH_BIND_<BUTTON>=<keys> in settings.txt, up to 4 keys a button, "none" for none. A key on
// several buttons presses them all. The quick select keys act only while the ring is open.

pub struct Bind {
    name: &'static str,
    group: &'static str,
    label: &'static str,
    def: &'static str,
}

const fn b(
    name: &'static str,
    group: &'static str,
    label: &'static str,
    def: &'static str,
) -> Bind {
    Bind {
        name,
        group,
        label,
        def,
    }
}

const CAM: &str = "Camera keys (right stick; the mouse turns it too)";
const QS: &str = "Quick select keys (only while the ring is open)";
const MOVE: &str = "Move (left stick)";

pub static BINDS: [Bind; 37] = [
    b("CROSS", "Buttons", "Cross (A): jump", "Space,Return"),
    b("CIRCLE", "Buttons", "Circle (B)", "E,Backspace"),
    b("SQUARE", "Buttons", "Square (X): melee", "F"),
    b("TRIANGLE", "Buttons", "Triangle (Y): quick select", "Q"),
    b("L1", "Buttons", "L1 (LB)", "Left Ctrl"),
    b("R1", "Buttons", "R1 (RB): fire", "Mouse1"),
    b("L2", "Buttons", "L2 (LT): strafe", "Mouse3"),
    b("R2", "Buttons", "R2 (RT)", "Right Shift"),
    b(
        "L3",
        "Buttons",
        "L3 (left stick click): sprint",
        "Left Shift,V",
    ),
    b("R3", "Buttons", "R3 (right stick click)", "Mouse2,B"),
    b("START", "Buttons", "Start: pause", "Escape,P"),
    b("SELECT", "Buttons", "Select (Back): map", "Tab,M"),
    b("UP", "D-pad", "D-pad up", "Up,1"),
    b("DOWN", "D-pad", "D-pad down", "Down,3"),
    b("LEFT", "D-pad", "D-pad left", "Left,4"),
    b("RIGHT", "D-pad", "D-pad right", "Right,2"),
    b("LS_UP", MOVE, "Forward", "W"),
    b("LS_DOWN", MOVE, "Back", "S"),
    b("LS_LEFT", MOVE, "Left", "A"),
    b("LS_RIGHT", MOVE, "Right", "D"),
    b("WALK", MOVE, "Walk (hold: half speed)", "Left Alt"),
    b("RS_UP", CAM, "Camera up", "I"),
    b("RS_DOWN", CAM, "Camera down", "K"),
    b("RS_LEFT", CAM, "Camera left", "J"),
    b("RS_RIGHT", CAM, "Camera right", "L"),
    b("QS_1", QS, "Slot 1 (top)", "1"),
    b("QS_2", QS, "Slot 2 (then clockwise)", "2"),
    b("QS_3", QS, "Slot 3", "3"),
    b("QS_4", QS, "Slot 4", "4"),
    b("QS_5", QS, "Slot 5", "5"),
    b("QS_6", QS, "Slot 6", "6"),
    b("QS_7", QS, "Slot 7", "7"),
    b("QS_8", QS, "Slot 8", "8"),
    b("QS_PREV", QS, "Previous slot", "Z"),
    b("QS_NEXT", QS, "Next slot", "X"),
    b("QS_PREV_RING", QS, "Previous ring (L1)", "R"),
    b("QS_NEXT_RING", QS, "Next ring (R1)", "T"),
];
const MAX_KEYS: usize = 4;

/// A key list: settings saved before "Comma" have the comma key as itself (a "," that starts
/// an entry and is followed by another "," or the end).
pub fn split_keys(v: &str) -> Vec<String> {
    let b = v.as_bytes();
    let mut out = Vec::new();
    let mut a = 0;
    loop {
        let old_comma = a < b.len() && b[a] == b',' && (a + 1 == b.len() || b[a + 1] == b',');
        let from = if old_comma { a + 1 } else { a };
        let c = v[from.min(v.len())..].find(',').map(|i| i + from);
        let mut t = trim(&v[a.min(v.len())..c.unwrap_or(v.len())]).to_string();
        if t == "," {
            t = "Comma".into();
        }
        if !t.is_empty() && lower(&t) != "none" {
            out.push(t);
        }
        match c {
            None => break,
            Some(c) => a = c + 1,
        }
    }
    out
}

fn bind_keys(a: &App, b: &Bind) -> Vec<String> {
    let v = a.s().settings.get(&format!("APH_BIND_{}", b.name));
    split_keys(if v.is_empty() { b.def } else { &v }) // the game: empty = the default
}

fn put_list(a: &mut App, key: &str, def: &str, k: &[String]) {
    let v = k.join(",");
    let s = a.sm();
    if lower(&v) == lower(def) {
        s.settings.remove(key);
    } else {
        s.settings.put(key, if v.is_empty() { "none" } else { &v });
    }
    s.settings.save();
}

fn set_bind_keys(a: &mut App, b: &Bind, k: &[String]) {
    put_list(a, &format!("APH_BIND_{}", b.name), b.def, k);
}

const fn same_input(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub fn input_label(k: &str) -> String {
    match lower(k).as_str() {
        "mouse1" => "Left click",
        "mouse2" => "Middle click",
        "mouse3" => "Right click",
        "mouse4" => "Mouse back",
        "mouse5" => "Mouse forward",
        "wheelup" => "Wheel up",
        "wheeldown" => "Wheel down",
        "comma" => ",",
        _ => k,
    }
    .to_string()
}

fn keys_label(k: &[String]) -> String {
    if k.is_empty() {
        return "Nothing".into();
    }
    k.iter()
        .map(|x| input_label(x))
        .collect::<Vec<_>>()
        .join(", ")
}

fn key_detail(a: &mut App, key: &str) {
    a.scr = Screen {
        title: input_label(key),
        back: Some(Rc::new(|a: &mut App| a.go(bindings_screen))),
        ..Default::default()
    };
    a.scr.info(
        "This key presses",
        format!("Every button turned on here, all at once. A button holds up to {MAX_KEYS} keys. Changes apply the next time the game starts."),
    );
    let mut group = "";
    let mut items = Vec::new();
    for b in &BINDS {
        if group != b.group {
            group = b.group;
            items.push(header(group));
        }
        let on = bind_keys(a, b).iter().any(|x| same_input(x, key));
        let k = key.to_string();
        items.push(option(
            b.label,
            if on { "On" } else { "Off" },
            move |a, _| {
                let mut ks = bind_keys(a, b);
                if let Some(at) = ks.iter().position(|x| same_input(x, &k)) {
                    ks.remove(at);
                } else if ks.len() >= MAX_KEYS {
                    a.message(
                        "Full",
                        format!(
                            "{} already has {MAX_KEYS} keys ({}). Take one off first.",
                            b.label,
                            keys_label(&ks)
                        ),
                    );
                    return;
                } else {
                    ks.push(k.clone());
                }
                set_bind_keys(a, b, &ks);
                a.refresh();
            },
        ));
    }
    a.scr.items.extend(items);
    a.scr.push(header("This key"));
    let k = key.to_string();
    a.scr.push(button("Take it off every button", "", move |a| {
        for b in &BINDS {
            let mut ks = bind_keys(a, b);
            let n = ks.len();
            ks.retain(|x| !same_input(x, &k));
            if ks.len() != n {
                set_bind_keys(a, b, &ks);
            }
        }
        a.go(bindings_screen);
    }));
}

fn open_key(a: &mut App, k: String) {
    a.set_screen(Rc::new(move |a: &mut App| key_detail(a, &k)));
}

pub fn bindings_screen(a: &mut App) {
    let by_key = a.bind_by_key;
    a.scr = Screen {
        title: "Key bindings".into(),
        back: Some(Rc::new(|a: &mut App| a.go(settings_screen))),
        ..Default::default()
    };
    if by_key {
        a.scr.info(
            "By key",
            "Each key and what it presses. Pick one to change its buttons, or add a key: one key can press several buttons at once (say H for D-pad right and R2).",
        );
    } else {
        a.scr.info(
            "Rebinding",
            "Pick a button, then press the key or mouse button (or turn the wheel) for it; it replaces that button's keys. To put one key on several buttons, or more keys on one, use By key.",
        );
    }
    a.scr.info(
        "When",
        "Changes apply the next time the game starts. Moving the mouse turns the camera (speed and invert in Settings). Keyboard and mouse work alongside a controller.",
    );
    a.scr.push(option(
        "View",
        if by_key { "By key" } else { "By button" },
        |a, _| {
            a.bind_by_key = !a.bind_by_key;
            a.go(bindings_screen);
        },
    ));
    let mut items = Vec::new();
    if by_key {
        items.push(button(
            "Add a key",
            "Press it, then pick its buttons",
            |a| {
                a.capture_input(
                    "Add a key",
                    "Press the key or mouse button to set up.",
                    |a, k| open_key(a, k.to_string()),
                );
            },
        ));
        items.push(header("Keys in use"));
        let mut keys: Vec<String> = Vec::new(); // in the order the buttons list them
        for b in &BINDS {
            for k in bind_keys(a, b) {
                if !keys.iter().any(|x| same_input(x, &k)) {
                    keys.push(k);
                }
            }
        }
        for k in keys {
            let what = BINDS
                .iter()
                .filter(|b| bind_keys(a, b).iter().any(|x| same_input(x, &k)))
                .map(|b| b.label)
                .collect::<Vec<_>>()
                .join(", ");
            let kk = k.clone();
            items.push(button(input_label(&k), what, move |a| {
                open_key(a, kk.clone());
            }));
        }
    } else {
        let mut group = "";
        for b in &BINDS {
            if group != b.group {
                group = b.group;
                items.push(header(group));
            }
            items.push(button(b.label, keys_label(&bind_keys(a, b)), move |a| {
                let now = keys_label(&bind_keys(a, b));
                a.capture_input(
                    b.label,
                    format!(
                        "Press the key or mouse button for {} (now: {now}).",
                        b.label
                    ),
                    move |a, k| {
                        set_bind_keys(a, b, &[k.to_string()]);
                        a.refresh();
                    },
                );
            }));
        }
    }
    a.scr.items.extend(items);
    a.scr.push(header("Start over"));
    a.scr.push(button("Reset all to the defaults", "", |a| {
        a.confirm(
            "Reset the key bindings?",
            "Every button goes back to its default keys.",
            "Reset",
            |a| {
                let s = a.sm();
                for b in &BINDS {
                    s.settings.remove(&format!("APH_BIND_{}", b.name));
                }
                s.settings.save();
                a.refresh();
            },
        );
    }));
}

// ---- controller buttons -------------------------------------------------------------------------
// The game's buttons on the controller: APH_PAD_<BUTTON>=<inputs> in settings.txt, SDL's names
// by position ("a" is the bottom face button on every controller), several separated by
// commas, "none" for none.

pub struct PadBind {
    name: &'static str,
    label: &'static str,
    def: &'static str,
}

const fn pb(name: &'static str, label: &'static str, def: &'static str) -> PadBind {
    PadBind { name, label, def }
}

pub static PAD_BINDS: [PadBind; 16] = [
    pb("CROSS", "Cross: jump", "a"),
    pb("CIRCLE", "Circle", "b"),
    pb("SQUARE", "Square: melee", "x"),
    pb("TRIANGLE", "Triangle: quick select", "y"),
    pb("L1", "L1", "leftshoulder"),
    pb("R1", "R1: fire", "rightshoulder"),
    pb("L2", "L2: strafe", "lefttrigger"),
    pb("R2", "R2", "righttrigger"),
    pb("L3", "L3 (left stick click)", "leftstick"),
    pb("R3", "R3 (right stick click)", "rightstick"),
    pb("START", "Start: pause", "start"),
    pb("SELECT", "Select: map", "back"),
    pb("UP", "D-pad up", "dpup"),
    pb("DOWN", "D-pad down", "dpdown"),
    pb("LEFT", "D-pad left", "dpleft"),
    pb("RIGHT", "D-pad right", "dpright"),
];

/// An input's name on the controller on hand.
pub fn pad_input_label(fam: Option<PadFamily>, input: &str) -> String {
    const M: [(&str, &str, &str, &str); 23] = [
        ("a", "Cross", "A", "B"),
        ("b", "Circle", "B", "A"),
        ("x", "Square", "X", "Y"),
        ("y", "Triangle", "Y", "X"),
        ("back", "Select", "View", "-"),
        ("start", "Start", "Menu", "+"),
        ("guide", "PS button", "Xbox button", "Home"),
        ("leftshoulder", "L1", "LB", "L"),
        ("rightshoulder", "R1", "RB", "R"),
        ("lefttrigger", "L2", "LT", "ZL"),
        ("righttrigger", "R2", "RT", "ZR"),
        ("leftstick", "L3", "Left stick click", "Left stick click"),
        ("rightstick", "R3", "Right stick click", "Right stick click"),
        ("dpup", "D-pad up", "D-pad up", "D-pad up"),
        ("dpdown", "D-pad down", "D-pad down", "D-pad down"),
        ("dpleft", "D-pad left", "D-pad left", "D-pad left"),
        ("dpright", "D-pad right", "D-pad right", "D-pad right"),
        ("misc1", "Mute", "Share", "Capture"),
        ("touchpad", "Touchpad", "Touchpad", "Touchpad"),
        ("paddle1", "Paddle 1", "P1", "Paddle 1"),
        ("paddle2", "Paddle 2", "P2", "Paddle 2"),
        ("paddle3", "Paddle 3", "P3", "Paddle 3"),
        ("paddle4", "Paddle 4", "P4", "Paddle 4"),
    ];
    let low = lower(input);
    M.iter().find(|e| e.0 == low).map_or_else(
        || input.to_string(),
        |e| {
            match fam {
                Some(PadFamily::Switch) => e.3,
                Some(PadFamily::Xbox) => e.2,
                _ => e.1,
            }
            .to_string()
        },
    )
}

fn pad_bind_inputs(a: &App, b: &PadBind) -> Vec<String> {
    let v = a.s().settings.get(&format!("APH_PAD_{}", b.name));
    split_keys(if v.is_empty() { b.def } else { &v })
}

fn pad_inputs_label(fam: Option<PadFamily>, k: &[String]) -> String {
    if k.is_empty() {
        return "Nothing".into();
    }
    k.iter()
        .map(|x| pad_input_label(fam, x))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn pad_bindings_screen(a: &mut App) {
    let fam = a.pad;
    a.scr = Screen {
        title: "Controller buttons".into(),
        back: Some(Rc::new(|a: &mut App| a.go(settings_screen))),
        ..Default::default()
    };
    a.scr.info(
        "Remapping",
        "Pick one of the game's buttons, then press the controller button (or pull the trigger) that should do it. It replaces what was there, and if that controller button did something else, it moves here. Escape cancels.",
    );
    a.scr.info(
        "When",
        "Changes apply the next time the game starts. Bumpers and triggers and Fire button (Settings) still apply on top, and the button prompts in the game name what you set here.",
    );
    let mut items = Vec::new();
    for b in &PAD_BINDS {
        items.push(button(
            b.label,
            pad_inputs_label(fam, &pad_bind_inputs(a, b)),
            move |a| {
                if a.pad.is_none() {
                    a.message(
                        "No controller",
                        "Connect a controller first, then pick the button again.",
                    );
                    return;
                }
                let now = pad_inputs_label(a.pad, &pad_bind_inputs(a, b));
                a.capture_pad(
                    b.label,
                    format!("Press the controller button for {} (now: {now}).", b.label),
                    move |a, k| {
                        // One game button for each input: take it off the others.
                        for o in &PAD_BINDS {
                            if std::ptr::eq(o, b) {
                                continue;
                            }
                            let mut ins = pad_bind_inputs(a, o);
                            let n = ins.len();
                            ins.retain(|x| lower(x) != lower(k));
                            if ins.len() != n {
                                put_list(a, &format!("APH_PAD_{}", o.name), o.def, &ins);
                            }
                        }
                        put_list(a, &format!("APH_PAD_{}", b.name), b.def, &[k.to_string()]);
                        a.refresh();
                    },
                );
            },
        ));
    }
    a.scr.items.extend(items);
    a.scr.push(header("Start over"));
    a.scr.push(button("Reset all to the defaults", "", |a| {
        a.confirm(
            "Reset the controller buttons?",
            "Every button goes back to the PS3 layout.",
            "Reset",
            |a| {
                let s = a.sm();
                for b in &PAD_BINDS {
                    s.settings.remove(&format!("APH_PAD_{}", b.name));
                }
                s.settings.save();
                a.refresh();
            },
        );
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_split_with_the_old_comma() {
        assert_eq!(split_keys("Space,Return"), ["Space", "Return"]);
        assert_eq!(split_keys(",,M"), ["Comma", "M"]);
        assert_eq!(split_keys("M,,"), ["M", "Comma"]);
        assert_eq!(split_keys("none"), Vec::<String>::new());
        assert_eq!(split_keys(""), Vec::<String>::new());
        assert_eq!(split_keys(" Left Shift , V "), ["Left Shift", "V"]);
    }

    #[test]
    fn labels_follow_the_controller() {
        assert_eq!(pad_input_label(Some(PadFamily::Switch), "a"), "B");
        assert_eq!(pad_input_label(None, "lefttrigger"), "L2");
        assert_eq!(pad_input_label(Some(PadFamily::Xbox), "back"), "View");
        assert_eq!(input_label("MOUSE4"), "Mouse back");
    }
}
