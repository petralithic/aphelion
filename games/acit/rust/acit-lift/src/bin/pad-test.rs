//! Checks an Xbox Nano Controller (045e:0b4f, Bluetooth LE) end to end on Android, over adb.
//!
//!   pad-test sim   [--serial S]          a virtual Nano through `uinput`, every input driven
//!   pad-test watch [--serial S] [--secs N]  the real pad: press every input once within N s
//!
//! Both need the game running with `APH_PAD_TRACE=1` (the `settings/settings.txt` line, which
//! `pad-test` adds when it can), and read the game's `[cellPad]` lines from logcat: the attach
//! line (name, ids, GUID, SDL mapping) and one line per change of a button or axis. `sim` also
//! prints how Android sees the device (`dumpsys input`: key layout and axes), which is what the
//! launcher gets.
//!
//! The virtual pad sends the evdev codes Linux's hid-generic gives the Nano's HID report (the
//! Xbox BLE layout: buttons 1, 2, 4, 5, 7, 8, 11 to 15; X, Y, Z, Rz sticks; Brake and
//! Accelerator triggers; a hat), so it reaches Android as the real one does with no key layout
//! of its own. The Nano has no motors, so there is no rumble to check.

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

const VENDOR: u16 = 0x045e;
const PRODUCT: u16 = 0x0b4f;
const NAME: &str = "Xbox Wireless Controller";
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;

/// One input: its name on the pad, what it sends, and the trace that shows it arrived.
struct Input {
    pad: &'static str,
    kind: Kind,
    /// The `[cellPad] port 0:` change that shows SDL saw it.
    want: &'static str,
}

#[derive(Clone, Copy)]
enum Kind {
    /// An evdev key: pressed, then released.
    Key(u16),
    /// An absolute axis: moved to the value, then back to rest.
    Abs(u16, i32, i32),
}

const STICK_MAX: i32 = 65535;
const STICK_REST: i32 = 32768;
const TRIGGER_MAX: i32 = 1023;

const INPUTS: [Input; 23] = [
    Input {
        pad: "A",
        kind: Kind::Key(304),
        want: "+south",
    },
    Input {
        pad: "B",
        kind: Kind::Key(305),
        want: "+east",
    },
    Input {
        pad: "X",
        kind: Kind::Key(307),
        want: "+west",
    },
    Input {
        pad: "Y",
        kind: Kind::Key(308),
        want: "+north",
    },
    Input {
        pad: "LB",
        kind: Kind::Key(310),
        want: "+leftshoulder",
    },
    Input {
        pad: "RB",
        kind: Kind::Key(311),
        want: "+rightshoulder",
    },
    Input {
        pad: "View",
        kind: Kind::Key(314),
        want: "+back",
    },
    Input {
        pad: "Menu",
        kind: Kind::Key(315),
        want: "+start",
    },
    Input {
        pad: "Xbox",
        kind: Kind::Key(316),
        want: "+guide",
    },
    Input {
        pad: "left stick click",
        kind: Kind::Key(317),
        want: "+leftstick",
    },
    Input {
        pad: "right stick click",
        kind: Kind::Key(318),
        want: "+rightstick",
    },
    Input {
        pad: "d-pad up",
        kind: Kind::Abs(17, -1, 0),
        want: "+dpup",
    },
    Input {
        pad: "d-pad down",
        kind: Kind::Abs(17, 1, 0),
        want: "+dpdown",
    },
    Input {
        pad: "d-pad left",
        kind: Kind::Abs(16, -1, 0),
        want: "+dpleft",
    },
    Input {
        pad: "d-pad right",
        kind: Kind::Abs(16, 1, 0),
        want: "+dpright",
    },
    Input {
        pad: "LT",
        kind: Kind::Abs(10, TRIGGER_MAX, 0),
        want: "lefttrigger=8",
    },
    Input {
        pad: "RT",
        kind: Kind::Abs(9, TRIGGER_MAX, 0),
        want: "righttrigger=8",
    },
    Input {
        pad: "left stick left",
        kind: Kind::Abs(0, 0, STICK_REST),
        want: "leftx=-8",
    },
    Input {
        pad: "left stick right",
        kind: Kind::Abs(0, STICK_MAX, STICK_REST),
        want: "leftx=8",
    },
    Input {
        pad: "left stick up",
        kind: Kind::Abs(1, 0, STICK_REST),
        want: "lefty=-8",
    },
    Input {
        pad: "left stick down",
        kind: Kind::Abs(1, STICK_MAX, STICK_REST),
        want: "lefty=8",
    },
    Input {
        pad: "right stick left",
        kind: Kind::Abs(2, 0, STICK_REST),
        want: "rightx=-8",
    },
    Input {
        pad: "right stick up",
        kind: Kind::Abs(5, 0, STICK_REST),
        want: "righty=-8",
    },
];

/// The `uinput` register command for the virtual Nano.
fn register() -> String {
    let keys: Vec<String> = INPUTS
        .iter()
        .filter_map(|i| match i.kind {
            Kind::Key(c) => Some(c.to_string()),
            Kind::Abs(..) => None,
        })
        .collect();
    let abs = |code: u16, min: i32, max: i32, rest: i32| {
        format!(
            r#"{{"code":{code},"info":{{"value":{rest},"minimum":{min},"maximum":{max},"fuzz":0,"flat":0,"resolution":0}}}}"#
        )
    };
    let infos = [
        abs(0, 0, STICK_MAX, STICK_REST),
        abs(1, 0, STICK_MAX, STICK_REST),
        abs(2, 0, STICK_MAX, STICK_REST),
        abs(5, 0, STICK_MAX, STICK_REST),
        abs(9, 0, TRIGGER_MAX, 0),
        abs(10, 0, TRIGGER_MAX, 0),
        abs(16, -1, 1, 0),
        abs(17, -1, 1, 0),
    ];
    format!(
        r#"{{"id":1,"command":"register","name":"{NAME}","vid":{VENDOR},"pid":{PRODUCT},"bus":"bluetooth","configuration":[{{"type":"UI_SET_EVBIT","data":[{EV_KEY},{EV_ABS}]}},{{"type":"UI_SET_KEYBIT","data":[{}]}},{{"type":"UI_SET_ABSBIT","data":[0,1,2,5,9,10,16,17]}}],"abs_info":[{}]}}"#,
        keys.join(","),
        infos.join(",")
    )
}

fn inject(t: u16, code: u16, value: i32) -> String {
    format!(r#"{{"id":1,"command":"inject","events":[{t},{code},{value},{EV_SYN},0,0]}}"#)
}

fn delay(ms: u32) -> String {
    format!(r#"{{"id":1,"command":"delay","duration":{ms}}}"#)
}

/// The whole `uinput` script: register, settle (the game rescans for pads about once a second),
/// then each input held 1.2 s, long enough to survive a stalled poll while the game loads.
fn script() -> String {
    let mut s = register() + "\n" + &delay(8000) + "\n";
    for i in &INPUTS {
        let (t, code, on, off) = match i.kind {
            Kind::Key(c) => (EV_KEY, c, 1, 0),
            Kind::Abs(c, v, rest) => (EV_ABS, c, v, rest),
        };
        let _ = writeln!(
            s,
            "{}\n{}\n{}\n{}",
            inject(t, code, on),
            delay(1200),
            inject(t, code, off),
            delay(800)
        );
    }
    s + &delay(1500) + "\n"
}

/// Which inputs a log shows, by their trace; the attach line if any.
fn seen(log: &str) -> (Vec<bool>, Option<String>) {
    let mut got = vec![false; INPUTS.len()];
    let mut attach = None;
    for line in log.lines() {
        if let Some(p) = line.find("[cellPad] SDL controller \"") {
            attach = Some(line[p..].to_string());
        }
        let Some(p) = line.find("[cellPad] port 0: ") else {
            continue;
        };
        let changes: Vec<&str> = line[p + 18..].split_whitespace().collect();
        for (i, input) in INPUTS.iter().enumerate() {
            if changes.contains(&input.want) {
                got[i] = true;
            }
        }
    }
    (got, attach)
}

fn adb(serial: Option<&str>) -> Command {
    let mut c = Command::new("adb");
    if let Some(s) = serial {
        c.args(["-s", s]);
    }
    c
}

fn out(mut c: Command) -> String {
    c.output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The device's block in `dumpsys input` (key layout, sources, axes).
fn android_view(serial: Option<&str>) -> String {
    let mut c = adb(serial);
    c.args(["shell", "dumpsys", "input"]);
    let d = out(c);
    let mut lines = d
        .lines()
        .skip_while(|l| !(l.contains(NAME) && l.contains(':')))
        .peekable();
    let mut block = String::new();
    if let Some(first) = lines.next() {
        let indent = first.len() - first.trim_start().len();
        block.push_str(first.trim());
        for l in lines {
            if !l.trim().is_empty() && l.len() - l.trim_start().len() <= indent {
                break;
            }
            let t = l.trim();
            if [
                "Sources",
                "KeyLayoutFile",
                "KeyCharacterMapFile",
                "Identifier",
                "Vibrator",
                "AXIS_",
                "Motion Ranges",
                "  X:",
                "Generation",
            ]
            .iter()
            .any(|k| t.starts_with(k.trim()) || t.contains("AXIS_"))
            {
                block.push_str("\n  ");
                block.push_str(t);
            }
        }
    }
    block
}

/// Adds `APH_PAD_TRACE=1` to the game's settings (read at launch) unless it is there.
fn enable_trace(serial: Option<&str>) {
    let f = "/sdcard/Android/data/dev.aphelion/files/settings/settings.txt";
    let mut c = adb(serial);
    c.args([
        "shell",
        &format!("grep -q '^APH_PAD_TRACE=1' {f} 2>/dev/null || echo APH_PAD_TRACE=1 >> {f}"),
    ]);
    let _ = c.status();
}

fn report(got: &[bool], attach: Option<&str>) -> bool {
    match attach {
        Some(a) => println!("{a}"),
        None => println!(
            "no [cellPad] SDL controller line: the game did not open the pad (is it running?)"
        ),
    }
    let mut ok = attach.is_some_and(|a| a.contains(&format!("{VENDOR:04x}:{PRODUCT:04x}")));
    for (i, input) in INPUTS.iter().enumerate() {
        println!(
            "  {:<4} {:<18} -> {}",
            if got[i] { "ok" } else { "MISS" },
            input.pad,
            input.want
        );
        ok &= got[i];
    }
    println!(
        "{}",
        if ok {
            "every input arrived"
        } else {
            "some inputs did not arrive"
        }
    );
    ok
}

fn game_running(serial: Option<&str>) -> bool {
    let mut c = adb(serial);
    c.args(["shell", "pidof", "dev.aphelion:game"]);
    !out(c).trim().is_empty()
}

fn sim(serial: Option<&str>) -> Result<bool, String> {
    if !game_running(serial) {
        return Err(
            "the game is not running: start it (with APH_PAD_TRACE=1 in settings.txt) first".into(),
        );
    }
    let mut c = adb(serial);
    c.args(["logcat", "-c"]);
    let _ = c.status();
    let mut c = adb(serial);
    c.args(["shell", "uinput", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let mut child = c.spawn().map_err(|e| format!("adb: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    stdin
        .write_all(register().as_bytes())
        .and_then(|()| stdin.write_all(b"\n"))
        .map_err(|e| e.to_string())?;
    std::thread::sleep(Duration::from_millis(1500));
    println!(
        "Android's view of the virtual pad:\n{}\n",
        android_view(serial)
    );
    let rest = script();
    let rest = rest.split_once('\n').map_or("", |(_, r)| r);
    stdin
        .write_all(rest.as_bytes())
        .map_err(|e| e.to_string())?;
    drop(stdin);
    let _ = child.wait();
    let mut c = adb(serial);
    c.args(["logcat", "-d", "-s", "*:I"]);
    let log = out(c);
    let (got, attach) = seen(&log);
    Ok(report(&got, attach.as_deref()))
}

fn watch(serial: Option<&str>, secs: u64) -> bool {
    let mut c = adb(serial);
    c.args(["logcat", "-c"]);
    let _ = c.status();
    println!("Press each of these once, in any order, within {secs} s:");
    for i in &INPUTS {
        println!("  {}", i.pad);
    }
    let end = Instant::now() + Duration::from_secs(secs);
    let mut got = vec![false; INPUTS.len()];
    let mut attach = None;
    while Instant::now() < end && !got.iter().all(|&g| g) {
        std::thread::sleep(Duration::from_secs(2));
        let mut c = adb(serial);
        c.args(["logcat", "-d"]);
        let (g, a) = seen(&out(c));
        for (i, x) in g.into_iter().enumerate() {
            if x && !got[i] {
                println!("  got {}", INPUTS[i].pad);
                got[i] = true;
            }
        }
        attach = a.or(attach);
    }
    println!("\nAndroid's view of the pad:\n{}\n", android_view(serial));
    report(&got, attach.as_deref())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |n: &str| {
        args.iter()
            .position(|a| a == n)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    let serial = flag("--serial");
    let secs = flag("--secs").and_then(|s| s.parse().ok()).unwrap_or(120);
    if args.first().map(String::as_str) == Some("trace-on") {
        enable_trace(serial);
        return ExitCode::SUCCESS;
    }
    enable_trace(serial);
    let ok = match args.first().map(String::as_str) {
        Some("sim") => match sim(serial) {
            Ok(ok) => ok,
            Err(e) => {
                eprintln!("pad-test: {e}");
                return ExitCode::from(2);
            }
        },
        Some("watch") => watch(serial, secs),
        _ => {
            eprintln!("usage: pad-test sim|watch|trace-on [--serial S] [--secs N]");
            return ExitCode::from(2);
        }
    };
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_input_is_found_in_a_trace() {
        let mut log = String::from(
            "I aph: [cellPad] SDL controller \"Xbox\" 045e:0b4f, type 3, GUID x, mapping y\n",
        );
        for i in &INPUTS {
            let _ = writeln!(log, "W aph: [cellPad] port 0: {}", i.want);
        }
        let (got, attach) = seen(&log);
        assert!(got.iter().all(|&g| g));
        assert!(attach.unwrap().contains("045e:0b4f"));
        // The line logged when the pad goes away is not an attach line.
        log.push_str("I aph: [cellPad] SDL controller on port 0 disconnected (instance 3)\n");
        assert!(seen(&log).1.unwrap().contains("045e:0b4f"));
        // Port 1 and a release don't count; several changes on one line do.
        let (got, _) = seen(
            "[cellPad] port 1: +south\n[cellPad] port 0: -south\n[cellPad] port 0: +east lefttrigger=8\n",
        );
        assert_eq!(got.iter().filter(|&&g| g).count(), 2);
        assert!(got[1] && got[15]);
    }

    #[test]
    fn the_script_registers_the_nano_and_drives_every_input() {
        let s = script();
        assert!(s.starts_with(r#"{"id":1,"command":"register","name":"Xbox Wireless Controller","vid":1118,"pid":2895,"bus":"bluetooth""#));
        assert_eq!(s.matches(r#""command":"inject""#).count(), INPUTS.len() * 2);
        assert!(s.contains(r#""events":[3,10,1023,0,0,0]"#));
        assert!(s.contains(r#""events":[1,316,0,0,0,0]"#));
    }
}
