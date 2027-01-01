//! The pause menu's page for the makers' upscalers, as the launcher's (`crates/launcher-gui`, `upscaler_ui.rs`): the
//! player chooses one, and when its file isn't here yet a question comes up with the maker's terms, the download for
//! who agrees to them, and Back. The launcher hands the files to the
//! game when it starts, and a restart does too ([`tell`]), so a change shows then.
//!
//! Windows only: the makers' files are for it.

use aphelion_settings::menu::Choice;
use game_prep::upscalers::{self, ALL, KEY, Upscaler};
use perihelion_runtime::host_ui::items::{self, Act, Answer, Ask, Item, Next, Page, Sub};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

const PAGE: &str = "Upscaler";
const OFF: &str = "off";
/// Each one's row, by the place in [`ALL`].
const ROW: [&str; ALL.len()] = ["upscaler-dlss", "upscaler-xess", "upscaler-fsr"];

/// Leaked: a row's texts live as long as the menu, which is made once.
fn kept(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

/// Where the launcher looks for the files too: beside the settings.
fn dir() -> Option<PathBuf> {
    let settings = std::env::var_os("APH_SETTINGS_FILE").filter(|p| !p.is_empty())?;
    Path::new(&settings).parent().map(upscalers::dir)
}

/// `env` for a restarted game: the files of the upscaler chosen there, as the launcher hands them over
/// (`store/imp/launch.rs`). Without the launcher the player's own stay.
pub fn tell(env: &mut Vec<(OsString, OsString)>, program: &Path) {
    let get = |key: &str| -> Option<&OsStr> {
        let found = env.iter().find(|(k, _)| k.eq_ignore_ascii_case(key));
        found.map(|(_, v)| v.as_os_str())
    };
    if get("APH_LAUNCHER").is_none() {
        return;
    }
    let data = get("APH_SETTINGS_FILE").and_then(|s| Path::new(s).parent());
    let wanted = aphelion_settings::release_value(KEY, get(KEY).and_then(OsStr::to_str));
    let told = wanted
        .and_then(upscalers::of)
        .zip(data)
        .and_then(|(u, data)| u.told(program, data));
    env.retain(|(k, _)| {
        !k.eq_ignore_ascii_case("PH_UPSCALER")
            && !ALL.iter().any(|u| k.eq_ignore_ascii_case(u.told))
    });
    env.extend(
        told.into_iter()
            .flatten()
            .map(|(k, v)| (k.into(), v.into())),
    );
}

/// What choosing it asks first: nothing when its file is here.
fn ask<const N: usize>() -> Option<Ask> {
    (!dir().is_some_and(|d| ALL[N].is_in(&d))).then(|| question(ALL[N], terms::<N>, get::<N>))
}

fn question(u: &Upscaler, terms: fn() -> Next, get: fn() -> Next) -> Ask {
    let Upscaler { name, maker, .. } = u;
    let answer = |label, run| Answer { label, run };
    Ask {
        title: format!("Get {name}?"),
        text: format!(
            "{name} is {maker}'s and isn't part of Aphelion. To use it, you agree to {maker}'s terms. It is a \
             download of {} from {maker}'s page on GitHub.",
            u.megabytes()
        ),
        answers: vec![
            answer(format!("Read {maker}'s terms"), terms),
            answer("Agree and download".into(), get),
        ],
    }
}

fn terms<const N: usize>() -> Next {
    // As the launcher opens an address (`sys::shell_open`).
    let opened = std::process::Command::new("explorer")
        .arg(ALL[N].terms)
        .spawn();
    Next::Stay(if opened.is_ok() {
        "Opened in your browser".into()
    } else {
        ALL[N].terms.into()
    })
}

fn get<const N: usize>() -> Next {
    static BUSY: AtomicBool = AtomicBool::new(false);
    let (u, row) = (ALL[N], ROW[N]);
    let Some(dir) = dir() else {
        return Next::Stay("Start the game from its launcher first".into());
    };
    if BUSY.swap(true, Relaxed) {
        return Next::Stay("Another download is running".into());
    }
    let before = items::picked(KEY);
    let run = move || {
        let mut percent = None;
        let got = upscalers::get(u, &dir, &mut |done, total| {
            let now = done * 100 / total.max(1);
            if percent.replace(now) != Some(now) {
                items::say(row, format!("Downloading, {now}%"));
            }
            true
        });
        match got {
            Ok(_) => {
                items::say(row, String::new());
                // Another one chosen meanwhile stays.
                if items::picked(KEY) == before {
                    items::choose(KEY, u.key);
                }
            }
            Err(why) => items::say(row, upscalers::ended(u, &why)),
        }
        BUSY.store(false, Relaxed);
    };
    if std::thread::Builder::new()
        .name("upscaler".into())
        .spawn(run)
        .is_err()
    {
        BUSY.store(false, Relaxed);
        return Next::Stay("Couldn't start the download".into());
    }
    items::say(row, "Downloading".into());
    Next::Leave
}

const ASK: [fn() -> Option<Ask>; ALL.len()] = [ask::<0>, ask::<1>, ask::<2>];

/// The page's rows, where the build in `program` has our part of an upscaler.
fn rows_for(program: &Path) -> Vec<Item> {
    let offered: Vec<usize> = (0..ALL.len())
        .filter(|&i| program.join(ALL[i].ours).is_file())
        .collect();
    if offered.is_empty() {
        return Vec::new();
    }
    let choices: Vec<Choice> = std::iter::once((OFF, "Off"))
        .chain(offered.iter().map(|&i| (ALL[i].key, ALL[i].name)))
        .collect();
    let pick = |key, value, label, help, ask| Item {
        sub: PAGE,
        help,
        act: Act::Pick {
            of: KEY,
            value,
            ask,
        },
        ..Item::setting(Page::Graphics, key, label)
    };
    let mut rows = vec![
        Item {
            help: "Draws fewer pixels than your screen has and fills in the rest from the last few frames.",
            act: Act::Open(Sub::Rows(PAGE)),
            default: OFF,
            choices: Vec::leak(choices),
            restart: true,
            ..Item::setting(Page::Graphics, KEY, PAGE)
        },
        pick(
            "upscaler-off",
            OFF,
            "Off",
            "Draws every pixel the resolution setting asks for.",
            || None,
        ),
    ];
    rows.extend(offered.into_iter().map(|i| {
        let u = ALL[i];
        let help = kept(format!("{}. Changes after a restart.", u.cards));
        pick(ROW[i], u.key, u.name, help, ASK[i])
    }));
    rows
}

/// None while the setting is hidden, or without the launcher, which hands the game the files.
pub fn rows() -> Vec<Item> {
    if aphelion_settings::hidden(KEY) || std::env::var_os("APH_LAUNCHER").is_none() {
        return Vec::new();
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(rows_for))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_forgets_the_last_one_and_takes_the_chosen() {
        let t = std::env::temp_dir().join(format!("aph-upscaler-tell-{}", std::process::id()));
        let (fsr, dir) = (ALL[2], upscalers::dir(&t));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(t.join(fsr.ours), b"").unwrap();
        let whole = std::fs::File::create(dir.join(fsr.file.name)).unwrap();
        whole.set_len(fsr.file.size).unwrap();
        let settings = t.join("settings.txt").into_os_string();
        let env = |more: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
            let own = [
                ("PH_UPSCALER".into(), "old".into()),
                ("ph_xess".into(), "old".into()),
                ("APH_SETTINGS_FILE".into(), settings.clone()),
            ];
            let more = more.iter().map(|(k, v)| (k.into(), v.into()));
            own.into_iter().chain(more).collect()
        };
        let told = |e: &[(OsString, OsString)]| -> Vec<String> {
            let ph = e
                .iter()
                .filter(|(k, _)| k.to_ascii_uppercase().to_string_lossy().starts_with("PH_"));
            ph.map(|(k, _)| k.to_string_lossy().into_owned()).collect()
        };
        // Started by hand: what the player set stays.
        let mut e = env(&[(KEY, "fsr")]);
        tell(&mut e, &t);
        assert_eq!(told(&e), ["PH_UPSCALER", "ph_xess"]);
        for value in ["off", "xess", "fsr"] {
            let mut e = env(&[(KEY, value), ("APH_LAUNCHER", "1")]);
            tell(&mut e, &t);
            if value == "fsr" && !aphelion_settings::hidden(KEY) {
                assert_eq!(told(&e), ["PH_UPSCALER", "PH_FSR"]);
            } else {
                assert!(told(&e).is_empty(), "{value}");
            }
        }
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn only_what_the_build_can_use_is_offered() {
        let t = std::env::temp_dir().join(format!("aph-upscaler-rows-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        assert!(rows_for(&t).is_empty());
        for u in [ALL[1], ALL[2]] {
            std::fs::write(t.join(u.ours), b"").unwrap();
        }
        let rows = rows_for(&t);
        let keys: Vec<_> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, [KEY, "upscaler-off", "upscaler-xess", "upscaler-fsr"]);
        let values: Vec<_> = rows[0].choices.iter().map(|c| c.0).collect();
        assert_eq!(values, ["off", "xess", "fsr"]);
        for r in &rows {
            // Two lines, as in the settings' table.
            let more = if r.restart { 25 } else { 0 };
            assert!(
                r.help.chars().count() + more <= 125,
                "{}: {}",
                r.key,
                r.help
            );
        }
        let picked = rows.iter().filter_map(|r| match r.act {
            Act::Pick { of, value, .. } => Some((of, value)),
            _ => None,
        });
        assert_eq!(
            picked.collect::<Vec<_>>(),
            [(KEY, "off"), (KEY, "xess"), (KEY, "fsr")]
        );
        for (u, row) in ALL.iter().zip(ROW) {
            assert_eq!(row, format!("upscaler-{}", u.key));
        }
        assert!(aphelion_settings::hidden(KEY) == self::rows().is_empty());
        std::fs::remove_dir_all(&t).unwrap();
    }

    /// The download is only behind the button that says so, and the terms come before it.
    #[test]
    fn choosing_one_that_isnt_here_asks_with_its_terms_first() {
        for (u, ask) in ALL.iter().zip(ASK) {
            let q = ask().unwrap();
            assert_eq!(q.title, format!("Get {}?", u.name));
            assert!(q.text.contains(u.maker) && q.text.contains(&u.megabytes()));
            let labels: Vec<_> = q.answers.iter().map(|a| a.label.as_str()).collect();
            assert_eq!(
                labels,
                [
                    format!("Read {}'s terms", u.maker).as_str(),
                    "Agree and download"
                ]
            );
        }
    }
}
