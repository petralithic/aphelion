//! The list screens: mods, saves, backups, updates, logs, help and shaders. Home and Set up are
//! in `setup_ui.rs`, Settings in `settings_ui.rs`, building the game in `build_step.rs`.

use super::settings_ui::settings_screen;
use super::setup_ui::home;
use super::{App, button, header, option, pill, text};
use crate::gfx::{Font, col};
use crate::profile::{ACIT, LAUNCHER_VERSION};
use crate::store::{ReleaseInfo, ShaderStatus, compare_versions};
use crate::sys::{pick_folder, pick_open_file, pick_save_file, shell_open};
use crate::util::{file_date, format_size, name_of, stamp_now, stem_of, u8p};
use std::path::{Path, PathBuf};
use std::rc::Rc;

// ---- bringing over an earlier launcher ----------------------------------------------------

/// An earlier launcher's folder (`Store::migrate_from_launcher`).
pub fn bring_over_launcher(a: &mut App, old: PathBuf) {
    let name = name_of(&old);
    a.confirm(
        "Bring your saves over?",
        format!(
            "This copies the saves, settings and backups from {name}. A save in the same slot here is replaced, and the ones here are backed up first. {name} isn't changed."
        ),
        "Bring over",
        move |a| {
            let old = old.clone();
            a.run_task(
                format!("Bringing over {}", name_of(&old)),
                move |s, p| s.migrate_from_launcher(&old, p),
                |a, r| {
                    let ok = r.is_ok();
                    let linked = crate::shortcut::place(a.s().prof).is_some_and(|p| p.exists());
                    let r = r.map(|text| {
                        if linked {
                            text + "\n\nYour shortcut to the game still starts the earlier Aphelion. \"Make a shortcut\" changes that."
                        } else {
                            text
                        }
                    });
                    a.done_or_error("Done", r);
                    if ok {
                        a.go(home);
                    }
                },
            );
        },
    );
}

// ---- mods ---------------------------------------------------------------------------------

/// Turning on a mod that runs code asks first: it is a program like any other, with the
/// game's rights.
fn mod_turn(a: &mut App, m: &crate::store::ModInfo, on: bool) {
    let Some(code) = m.code.as_ref().filter(|_| on) else {
        a.sm().set_mod_enabled(&m.id, on);
        a.refresh();
        return;
    };
    let id = m.id.clone();
    let who = if m.author.is_empty() {
        "whoever made it".to_string()
    } else {
        m.author.clone()
    };
    a.confirm(
        format!("Turn on {}", m.name),
        format!(
            "This mod turns on code built into the game ({code}), which runs with the game's access to your PC. Only turn it on if you trust {who}.\n\nIf the game stops starting, \"Safe mode\" on the Mods page plays without code mods."
        ),
        "Turn on",
        move |a| {
            a.sm().set_mod_enabled(&id, true);
            a.refresh();
        },
    );
}

fn mod_detail(a: &mut App, id: &str) {
    let Some(m) = a.s().mods().into_iter().find(|x| x.id == id) else {
        a.go(mods_screen);
        return;
    };
    let en = a.s().enabled_mods();
    let pos = en.iter().position(|x| x == id);
    let on = pos.is_some();
    // Its removal takes the build out too, so Play never starts one that has no entry.
    let build = crate::build_step::stands_for_local(a.s(), &m.dir);
    let back: super::Act = Rc::new(|a: &mut App| a.go(mods_screen));
    a.scr = super::Screen {
        title: m.name.clone(),
        back: Some(back),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.info_c(
        "State",
        pos.map_or_else(
            || "Off".to_string(),
            |p| format!("On, number {} of {}", p + 1, en.len()),
        ),
        col::CREAM,
    );
    if !m.version.is_empty() {
        scr.info("Version", m.version.clone());
    }
    if !m.author.is_empty() {
        scr.info("Author", m.author.clone());
    }
    if !m.description.is_empty() {
        scr.info("About", m.description.clone());
    }
    if let Some(code) = &m.code {
        scr.info_c(
            "Code",
            format!("Turns on code built into the game ({code}). Only turn it on if you trust where it came from."),
            col::CREAM,
        );
    }
    if !m.problem.is_empty() {
        scr.info_c("Problem", m.problem.clone(), col::CORAL);
    }
    scr.info_c("Folder", u8p(&m.dir), col::MIST);
    let mm = m.clone();
    scr.push(
        button(
            if on { "Turn off" } else { "Turn on" },
            if on {
                ""
            } else {
                "It goes first: it wins over mods already on"
            },
            move |a| mod_turn(a, &mm, !on),
        )
        .enabled(m.problem.is_empty() || on),
    );
    let (i1, i2) = (id.to_string(), id.to_string());
    scr.push(
        button("Higher priority", "Wins over the mod above it", move |a| {
            a.sm().move_mod(&i1, -1);
            a.refresh();
        })
        .enabled(on && pos != Some(0)),
    );
    scr.push(
        button("Lower priority", "", move |a| {
            a.sm().move_mod(&i2, 1);
            a.refresh();
        })
        .enabled(on && pos.is_some_and(|p| p + 1 != en.len())),
    );
    let dir = m.dir.clone();
    scr.push(button("Open its folder", "", move |_| shell_open(&dir)));
    let (rid, rname, rdir) = (id.to_string(), m.name.clone(), m.dir);
    if build {
        scr.push(button(
            "Remove",
            "Goes back to the version before",
            crate::build_step::go_back,
        ));
        return;
    }
    scr.push(button("Remove", "Deletes its folder", move |a| {
        let rid = rid.clone();
        a.confirm(
            format!("Remove {rname}"),
            format!("Deletes {}.", u8p(&rdir)),
            "Remove",
            move |a| {
                if let Err(r) = a.sm().remove_mod(&rid) {
                    a.message("Mods", r);
                }
                a.go(mods_screen);
            },
        );
    }));
}

pub fn mods_screen(a: &mut App) {
    let all = a.s().mods();
    let en = a.s().enabled_mods();
    let safe = a.s().settings.get("APH_CODE_MODS_OFF") == "1";
    let dir = a.s().mods_dir();
    a.scr = super::Screen {
        title: "Mods".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        "Mods change the game's files or turn on extras. Each can be turned off again.",
        Font::BODY,
        col::CREAM,
    ));
    scr.push(
        pill("Modding guide", |_| {
            shell_open(Path::new(
                "https://github.com/petralithic/aphelion/blob/main/games/acit/docs/MODDING.md",
            ));
        })
        .gap(4.0),
    );
    scr.push(header(if all.is_empty() {
        "No mods yet"
    } else {
        "Installed"
    }));
    let mut ordered: Vec<_> = en
        .iter()
        .filter_map(|id| all.iter().find(|m| &m.id == id).cloned())
        .collect();
    ordered.extend(all.iter().filter(|m| !en.contains(&m.id)).cloned());
    for m in ordered {
        let pos = en.iter().position(|x| *x == m.id);
        let on = pos.is_some();
        let mut sub = if !m.problem.is_empty() && !on {
            "Problem".to_string()
        } else {
            pos.map_or_else(|| "Off".to_string(), |p| format!("On ({})", p + 1))
        };
        if m.code.is_some() {
            sub += if safe {
                ", runs code (off in safe mode)"
            } else {
                ", runs code"
            };
        }
        let label = if m.version.is_empty() {
            m.name.clone()
        } else {
            format!("{}  v{}", m.name, m.version)
        };
        let ok = m.problem.is_empty();
        let id = m.id.clone();
        let mut it = option(label, sub, move |a, _| {
            if ok || on {
                mod_turn(a, &m, !on);
            }
        });
        it.act = Some(Rc::new(move |a: &mut App| {
            let id = id.clone();
            a.set_screen(Rc::new(move |a: &mut App| mod_detail(a, &id)));
        }));
        scr.push(it);
    }
    scr.push(header("Add"));
    scr.push(button("Install a mod", "From a .zip", |a| {
        let Some(z) = pick_open_file("Pick a mod (.zip)", "Mod (.zip)", &["zip"]) else {
            return;
        };
        a.run_task(
            "Installing the mod",
            move |s, _| s.install_mod_zip(&z).map(installed),
            |a, r| a.done_or_error("Mods", r),
        );
    }));
    scr.push(button(
        "Install a mod folder",
        "One you unpacked yourself",
        |a| {
            let Some(d) = pick_folder("Pick the mod's folder (it holds mod.json and files)") else {
                return;
            };
            a.run_task(
                "Installing the mod",
                move |s, _| s.install_mod_folder(&d).map(installed),
                |a, r| a.done_or_error("Mods", r),
            );
        },
    ));
    scr.push(button("Open the mods folder", "", move |_| {
        shell_open(&dir);
    }));
    scr.push(option(
        "Safe mode: play without code mods",
        if safe { "On" } else { "Off" },
        move |a, _| {
            let s = a.sm();
            if safe {
                s.settings.remove("APH_CODE_MODS_OFF");
            } else {
                s.settings.put("APH_CODE_MODS_OFF", "1");
            }
            s.settings.save();
            a.refresh();
        },
    ));
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "mapped over install_mod_*'s Ok(String)"
)]
fn installed(id: String) -> String {
    format!("Installed \"{id}\". Turn it on in the list.")
}

// ---- saves --------------------------------------------------------------------------------

pub fn backups_screen(a: &mut App) {
    let bk = a.s().backup_list();
    a.scr = super::Screen {
        title: "Backups".into(),
        back: Some(Rc::new(|a: &mut App| a.go(saves_screen))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        "Restoring puts a backup's saves back. The ones you have now are backed up first, so it can be undone.",
        Font::BODY,
        col::CREAM,
    ));
    if bk.is_empty() {
        scr.push(header("No backups yet"));
    }
    for z in bk.into_iter().rev() {
        let what = if z.is_dir() {
            "folder".to_string()
        } else {
            format_size(std::fs::metadata(&z).map_or(0, |m| m.len()))
        };
        let sub = format!("{}, {what}", file_date(&z));
        scr.push(button(stem_of(&z), sub, move |a| {
            let z = z.clone();
            a.confirm(
                "Restore this backup?",
                format!("{}\n\nYour current saves are backed up first.", name_of(&z)),
                "Restore",
                move |a| {
                    let z = z.clone();
                    a.run_task(
                        "Restoring",
                        move |s, _| {
                            s.restore_backup(&z)
                                .map(|()| "The backup was restored.".into())
                        },
                        |a, r| a.done_or_error("Saves", r),
                    );
                },
            );
        }));
    }
}

pub fn saves_screen(a: &mut App) {
    let s = a.s().clone();
    let id = s.prof.game.id;
    let slots = s.save_slots();
    let bk = s.backup_list();
    let saves = s.saves();
    let synced = crate::helper::standing(a.r()).is_some();
    let undo = s.replaced_saves().len();
    a.scr = super::Screen {
        title: "Saves".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    if slots.is_empty() {
        scr.push(text("No saves yet.", Font::BODY, col::CREAM));
    }
    for sl in &slots {
        let name = name_of(sl);
        let slot = name.rsplit('_').next().unwrap_or(&name);
        scr.push(text(
            format!("Slot {slot}, saved {}", file_date(&s.saved_file(sl))),
            Font::BODY,
            col::CREAM,
        ));
    }
    scr.push(
        text(
            bk.last().map_or_else(
                || "They are backed up each time you press Play.".to_string(),
                |l| {
                    format!(
                        "They are backed up each time you press Play. Newest backup: {}.",
                        file_date(l)
                    )
                },
            ),
            Font::NOTE,
            col::MIST,
        )
        .gap(4.0),
    );
    scr.push(
        button("Export saves", "To a .zip you choose", move |a| {
            let Some(z) = pick_save_file(
                "Export saves",
                &format!("{id}-saves-{}.zip", stamp_now()),
                "zip",
            ) else {
                return;
            };
            a.run_task(
                "Exporting saves",
                move |s, _| s.export_saves(&z).map(|()| format!("Saved to {}", u8p(&z))),
                |a, r| a.done_or_error("Saves", r),
            );
        })
        .enabled(!slots.is_empty()),
    );
    scr.push(button("Import saves", "From a .zip (your saves are backed up first)", |a| {
        let Some(z) = pick_open_file("Import saves", "Zip", &["zip"]) else {
            return;
        };
        a.confirm(
            "Import saves?",
            format!("Slots in {} replace the slots with the same name.\n\nYour current saves are backed up first.", name_of(&z)),
            "Import",
            move |a| {
                let z = z.clone();
                a.run_task("Importing saves", move |s, _| s.import_saves(&z).map(|()| "Imported.".into()), |a, r| {
                    a.done_or_error("Saves", r);
                });
            },
        );
    }));
    scr.push(
        button("Back up now", "", |a| {
            a.run_task(
                "Backing up",
                |s, _| {
                    s.backup_saves("manual").map(|made| {
                        made.map_or_else(
                            || "No saves to back up.".to_string(),
                            |m| format!("Backed up to {}", name_of(&m)),
                        )
                    })
                },
                |a, r| a.done_or_error("Saves", r),
            );
        })
        .enabled(!slots.is_empty()),
    );
    scr.push(
        button(
            "Delete saves",
            "Choose which; a copy is kept",
            super::delete_ui::open,
        )
        .enabled(!slots.is_empty()),
    );
    if undo > 0 {
        scr.push(button(
            "Undo a sync",
            "Go back to a save that was replaced or deleted",
            |a| a.go(super::delete_ui::undo_screen),
        ));
    }
    let n = bk.len();
    scr.push(
        button(
            "Restore a backup",
            if n == 0 {
                "None yet".to_string()
            } else {
                format!("{n} to choose from")
            },
            |a| a.go(backups_screen),
        )
        .enabled(n > 0),
    );
    scr.push(button(
        "Save sync",
        if synced {
            "On: the same saves on all your devices"
        } else {
            "The same saves on all your devices"
        },
        |a| a.go(super::sync_screen),
    ));
    scr.push(button(
        "Bring saves over from another folder",
        "An earlier Aphelion, or RACiT: its saves and settings",
        move |a| {
            let Some(p) = pick_folder("Choose the folder of an earlier Aphelion, or of RACiT")
            else {
                return;
            };
            // A launcher's folder has data/; an older release keeps settings.txt at its top.
            if p.join("data").join("settings.txt").exists() {
                bring_over_launcher(a, p);
                return;
            }
            a.run_task(
                format!("Bringing over {}", name_of(&p)),
                move |s, pr| s.migrate_from(&p, pr),
                |a, r| a.done_or_error("Saves", r),
            );
        },
    ));
    scr.push(button("Open the saves folder", "", move |_| {
        let _ = std::fs::create_dir_all(&saves);
        shell_open(&saves);
    }));
}

// ---- updates ------------------------------------------------------------------------------
// The newest release on GitHub: what is installed against what is there, its notes, the
// download, then a confirmation, then the install. The quiet check when the launcher opens
// only offers it; it never installs anything by itself.

fn top_build(dir: &Path, exes: &[&str], update120: bool) -> u32 {
    let mut top = 0;
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = name_of(&e.path());
        let Some(rest) = n.strip_prefix('v') else {
            continue;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() || !e.path().is_dir() {
            continue;
        }
        let tail = &rest[digits.len()..];
        if !(tail.is_empty() && !update120 || tail == "-u120" && update120) {
            continue;
        }
        if exes.iter().any(|x| e.path().join(x).exists()) {
            top = top.max(digits.parse().unwrap_or(0));
        }
    }
    top
}

/// macOS releases ship A Crack in Time's update 1.20 build too; a launcher whose installer
/// dropped that folder is offered the same release once more.
fn u120_behind(a: &App) -> bool {
    let exes: Vec<&str> = ACIT.discs.iter().map(|d| d.exe).collect();
    let dir = a.r().builds_dir();
    cfg!(target_os = "macos")
        && top_build(&dir, &exes, false) > 0
        && top_build(&dir, &exes, true) == 0
}

pub fn release_newer(a: &App, tag: &str) -> bool {
    let c = compare_versions(tag, &a.r().installed_release(LAUNCHER_VERSION));
    c.is_gt() || (c.is_eq() && u120_behind(a))
}

fn check_for_updates(a: &mut App) {
    a.run_task_on(
        0,
        "Checking for updates",
        |_, _| crate::store::fetch_latest_release(),
        |a, r| {
            match r {
                Ok(rel) => a.remember_release(rel),
                Err(e) => {
                    a.up.status = e;
                    a.up.bad = true;
                }
            }
            a.refresh();
        },
    );
}

fn install_update(a: &mut App, rel: ReleaseInfo) {
    let tag = rel.tag.clone();
    a.run_task_on(
        0,
        format!("Installing {tag}"),
        move |s, p| s.install_release(&rel, p),
        |a, r| {
            match r {
                Err(e) if e == "cancelled" => {}
                Err(e) => a.message("Could not finish", e),
                Ok((sum, again)) => {
                    a.up.ready = false;
                    a.up.bad = false;
                    a.up.status = "You have the newest release.".into();
                    if again {
                        a.message(
                            "Updated",
                            format!("{sum}\n\nThe launcher starts again with its new version."),
                        );
                        a.ov.on_yes = Some(Rc::new(|a: &mut App| {
                            a.up.restart = true;
                            a.win.push(super::WinReq::Quit);
                        }));
                    } else {
                        a.message("Updated", sum);
                    }
                }
            }
            a.refresh();
        },
    );
}

pub fn download_update(a: &mut App, rel: ReleaseInfo) {
    if a.playing() {
        a.message("Updates", "Close the game first.");
        return;
    }
    let r2 = rel.clone();
    a.run_task_on(
        0,
        format!("Downloading {}", rel.tag),
        move |s, p| s.download_release(&r2, p).map(|_| String::new()),
        move |a, r| match r {
            Err(e) if e == "cancelled" => a.refresh(),
            Err(e) => {
                a.message("Could not finish", e);
                a.refresh();
            }
            Ok(_) => {
                let rel = rel;
                a.confirm(
                    format!("Install {}?", rel.tag),
                    "The download is complete and checked. Installing backs up your saves, then puts in the new launcher and its tools. Your saves, settings, shader caches, mods you added and your game stay as they are.",
                    "Install",
                    move |a| install_update(a, rel.clone()),
                );
            }
        },
    );
}

pub fn updates_screen(a: &mut App) {
    let mut inst = a.r().installed_release(LAUNCHER_VERSION);
    if inst.starts_with(['v', 'V']) {
        inst.remove(0);
    }
    let rel = a.up.rel.clone();
    let can = rel.is_some() && a.up.ready;
    let running = a.playing();
    let on = a.r().ini.get_or("check_updates", "1") != "0";
    let (status, bad) = (a.up.status.clone(), a.up.bad);
    a.scr = super::Screen {
        title: "Updates".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        format!("You have Aphelion {inst}."),
        Font::BODY,
        col::CREAM,
    ));
    if !status.is_empty() {
        scr.push(text(
            status,
            Font::BODY,
            if bad { col::CORAL } else { col::MIST },
        ));
    }
    if let (true, Some(r)) = (can, &rel) {
        let size = if r.size > 0 {
            format!(", a {} download", format_size(r.size))
        } else {
            String::new()
        };
        scr.info_c("Available", format!("{}{size}", r.name), col::CREAM);
        if r.url.is_empty() {
            scr.info_c(
                "Not from here",
                "This release can't be installed from the launcher. Download it from its page.",
                col::CORAL,
            );
        }
        if running {
            scr.info_c(
                "The game is running",
                "Close it to install the update.",
                col::CORAL,
            );
        }
        if !r.notes.is_empty() {
            scr.info("What's new", r.notes.clone());
        }
        if !r.url.is_empty() {
            let rr = r.clone();
            scr.push(
                button(
                    format!("Download {}", r.tag),
                    "You confirm before anything is installed",
                    move |a| download_update(a, rr.clone()),
                )
                .enabled(!running)
                .accent(),
            );
        }
    }
    scr.push(button(
        if rel.is_some() {
            "Check again"
        } else {
            "Check for updates"
        },
        "",
        check_for_updates,
    ));
    if let Some(r) = rel.as_ref().filter(|r| !r.page.is_empty()) {
        let page = PathBuf::from(&r.page);
        scr.push(button(
            "Open the release's page",
            "The full notes, on GitHub",
            move |_| shell_open(&page),
        ));
    }
    scr.push(option(
        "Look when the launcher opens",
        if on { "On" } else { "Off" },
        move |a, _| {
            let r = a.rm();
            r.ini.put("check_updates", if on { "0" } else { "1" });
            r.ini.save();
            a.refresh();
        },
    ));
}

pub fn open_updates(a: &mut App) {
    a.go(updates_screen);
    if a.up.rel.is_none() {
        check_for_updates(a);
    }
}

// ---- logs and help ------------------------------------------------------------------------

pub fn logs_screen(a: &mut App) {
    let s = a.s();
    let (log, logs) = (s.log(), s.logs());
    let has = log.exists();
    let old = s.old_logs();
    a.scr = super::Screen {
        title: "Logs".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        "After a problem, send the last log with your report. It has no game files or keys in it. The game can save it too: Settings, Advanced, Save the log.",
        Font::BODY,
        col::CREAM,
    ));
    scr.push(text(
        if has {
            format!(
                "The last log is from {} ({}). {} earlier ones are kept.",
                file_date(&log),
                format_size(std::fs::metadata(&log).map_or(0, |m| m.len())),
                old.len()
            )
        } else {
            "The game hasn't written a log yet.".into()
        },
        Font::NOTE,
        col::MIST,
    ));
    let l1 = log.clone();
    scr.push(button("Open the last log", "", move |_| shell_open(&l1)).enabled(has));
    scr.push(
        button("Copy the last log to the Desktop", "", move |a| {
            let Some(desk) = crate::sys::desktop_dir() else {
                return;
            };
            let to = desk.join(format!("acit-log-{}.txt", stamp_now()));
            match std::fs::copy(&log, &to) {
                Ok(_) => a.message("Logs", format!("Copied to {}", u8p(&to))),
                Err(e) => a.message("Logs", format!("Copy failed: {e}")),
            }
        })
        .enabled(has),
    );
    let built = crate::build_step::build_log(a.s());
    let scr = &mut a.scr;
    let has_build = built.exists();
    scr.push(button("Open the build's log", "", move |_| shell_open(&built)).enabled(has_build));
    scr.push(button("Open the logs folder", "", move |_| {
        shell_open(&logs);
    }));
}

pub fn help_screen(a: &mut App) {
    let running = a.playing();
    let acit = a.s().prof.is_acit();
    let ready = a.s().game().ok;
    let built = a.s().current_build().version != 0;
    let update = a.up.ready;
    a.scr = super::Screen {
        title: "Help".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    let when = |on: bool, sub: &'static str| {
        if on {
            "Not while the game is running"
        } else {
            sub
        }
    };
    scr.push(header("Something is wrong"));
    scr.push(button(
        "The picture is on the wrong screen, or black",
        "Change the monitor or the window mode in Settings",
        |a| a.go(settings_screen),
    ));
    scr.push(button(
        "The game stutters in a new place",
        "It prepares each area's graphics the first time you go there. The second time is smooth",
        |a| {
            a.message(
                "Stutter in a new place",
                "The game prepares each area's graphics the first time it draws them, and keeps them. If it still stutters the next time, send the log with a report.",
            );
        },
    ));
    scr.push(button(
        "Logs, for a report",
        "What the game wrote the last time it ran",
        |a| a.go(logs_screen),
    ));
    scr.push(header("Your game"));
    scr.push(button(
        "Your files",
        if acit {
            "The game, the update and the rest: what is there, and replacing it"
        } else {
            "The game: what is there, and replacing it"
        },
        |a| a.go(super::setup_screen),
    ));
    if ready && built {
        scr.push(
            button(
                "Build the game again",
                when(
                    running,
                    "After a new version of Aphelion, or if the game won't start",
                ),
                crate::build_step::start,
            )
            .enabled(!running),
        );
        scr.push(
            button(
                "Benchmark",
                when(running, "Two minutes from your latest save, then the frame rate. Your saves don't change"),
                |a| {
                    a.go(home);
                    a.start_game(true);
                },
            )
            .enabled(!running),
        );
    }
    // The mods are A Crack in Time's own.
    if acit {
        scr.push(header("Extras"));
        scr.push(button(
            "Mods",
            "Turn them on or off, and add your own",
            |a| {
                a.go(mods_screen);
            },
        ));
    }
    scr.push(header("Aphelion"));
    scr.push(button(
        "Updates",
        if update {
            "A new version is out"
        } else {
            "Look for a new version"
        },
        open_updates,
    ));
    scr.push(button(
        format!("About Aphelion {LAUNCHER_VERSION}"),
        "Who made it, and what it is built on",
        |a| {
            a.message(
                format!("Aphelion {LAUNCHER_VERSION}"),
                "Free software under the GNU GPL, version 3 or later. It is built on RACiT by HighDrexler and the projects listed in CREDITS.md, at github.com/petralithic/aphelion.\n\nAphelion is not made or endorsed by Sony or Insomniac Games. You play your own copy of the game.",
            );
        },
    ));
}

// ---- preparing the graphics (Windows) -----------------------------------------------------
// The game builds each Vulkan pipeline in the background the first time it is needed. The
// prepare starts the game without a window and builds every pipeline recorded in
// data\cache\pipelinelist.bin on all cores, then exits.

/// Home offers the prepare while there is something to build.
pub fn shaders_offer(a: &App) -> bool {
    shaders_here(a)
        && matches!(
            a.s().shader_status(),
            ShaderStatus::Never | ShaderStatus::Driver | ShaderStatus::Build
        )
}

fn shaders_here(a: &App) -> bool {
    cfg!(windows) && a.s().prof.is_acit()
}

fn prepare_shaders(a: &mut App) {
    if a.task.is_some() || a.playing() {
        return;
    }
    let child = match a.sm().launch(true, false) {
        Err(r) => {
            a.message("Preparing the graphics", r);
            return;
        }
        Ok(c) => c,
    };
    a.run_task(
        "Preparing the graphics",
        move |s, p| {
            let mut child = child;
            p.set_unit(crate::util::Unit::Count);
            p.set_line("Starting...");
            let code = loop {
                if p.cancelled() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(
                        "Stopped. What was done is kept; prepare again to finish.".into(),
                    );
                }
                let done = child.try_wait().ok().flatten();
                if let Some(pr) = s.shader_progress() {
                    let (d, t) = (
                        u64::try_from(pr[1]).unwrap_or(0),
                        u64::try_from(pr[2]).unwrap_or(0),
                    );
                    match pr[0] {
                        5 => {
                            p.set_line("Bringing them up to date");
                            p.set(d, t);
                        }
                        2 | 3 => {
                            p.set_line("Using every processor core");
                            p.set(d, t);
                        }
                        _ => {
                            p.set_line("Starting");
                            p.set(0, 0);
                        }
                    }
                }
                if let Some(st) = done {
                    break super::exit_code(st);
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            };
            match code {
                0 => Ok(String::new()),
                2 => Err(
                    "The graphics driver could not start. Update your graphics driver, then try again."
                        .into(),
                ),
                1 => {
                    Err("Some could not be prepared. The game prepares those while you play.".into())
                }
                c => Err(format!(
                    "It ended early (0x{c:08X}). The game prepares its graphics while you play instead."
                )),
            }
        },
        |a, r| {
            if let Err(e) = r {
                a.message("Preparing the graphics", e);
            } else {
                a.message("The graphics are ready", "New places now load without a stutter.");
            }
            a.refresh();
        },
    );
}

pub fn shaders_screen(a: &mut App) {
    let st = a.s().shader_status();
    let running = a.playing();
    a.scr = super::Screen {
        title: "Prepare the graphics".into(),
        back: Some(Rc::new(|a: &mut App| a.go(home))),
        ..Default::default()
    };
    let scr = &mut a.scr;
    scr.push(text(
        match st {
            ShaderStatus::Ready => "The graphics are ready for this build and this graphics driver.",
            ShaderStatus::None => "There is nothing to prepare yet. Play for a while first.",
            ShaderStatus::Driver => {
                "The graphics driver changed, so the game's graphics have to be prepared again."
            }
            ShaderStatus::Never | ShaderStatus::Build => {
                "The game prepares its graphics as you reach each place, which can stutter. This does it now instead, in seconds to a few minutes."
            }
        },
        Font::BODY,
        col::CREAM,
    ));
    if st != ShaderStatus::None {
        let ready = st == ShaderStatus::Ready;
        scr.push(
            pill(
                if ready { "Prepare again" } else { "Prepare" },
                prepare_shaders,
            )
            .enabled(!running)
            .accent_if(!ready),
        );
    }
}
