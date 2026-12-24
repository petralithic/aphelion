//! Mods (mods/<id>: mod.json, files/, a code library), saves and their backups, and logs.

use super::launcher_owned_key;
use crate::settings_file::same_key;
use crate::store::{ModInfo, Store};
use crate::util::{
    Progress, copy_tree, delete_tree, lower, name_of, read_text, stamp_now, stem_of, trim,
};
use crate::zipio;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

/// A mod id as a folder name: letters, digits, '.', '_' and '-'; anything else '_'.
pub fn sanitize_id(s: &str) -> String {
    // Byte by byte, as the C++ launcher did: a non-ASCII letter becomes one _ per byte.
    let o: String = s
        .bytes()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-') {
                char::from(c)
            } else {
                '_'
            }
        })
        .collect();
    if o.is_empty() { "mod".into() } else { o }
}

fn parse_json(p: &Path) -> Result<Value, String> {
    serde_json::from_str(&read_text(p, 1 << 16))
        .map_err(|e| format!("mod.json is not valid JSON ({e})."))
}

fn jstr_or(v: &Value, k: &str, def: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .map_or_else(|| def.to_string(), ToString::to_string)
}

fn subdirs(d: &Path) -> Vec<PathBuf> {
    super::entries(d)
        .into_iter()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect()
}

impl Store {
    pub(crate) fn is_save_folder(&self, name: &str) -> bool {
        self.prof.is_save_folder(name)
    }

    // ---- mods -------------------------------------------------------------------------------
    /// Every mod folder, by name.
    pub fn mods(&self) -> Vec<ModInfo> {
        let mut out = Vec::new();
        for dir in subdirs(&self.mods_dir()) {
            let n = name_of(&dir);
            if n.is_empty() || n.starts_with('.') {
                continue;
            }
            // A Crack in Time has DualSense Plus in its own Settings menu: no second switch here,
            // which would win over that one at every start.
            if self.prof.folder.is_empty() && same_key(&n, "dualsense_plus") {
                continue;
            }
            let mut m = ModInfo {
                id: n.clone(),
                name: n.clone(),
                ..ModInfo::default()
            };
            // Settings this release hides (aphelion_settings::hidden): a mod can't turn them on.
            let mut hidden_only = false;
            let j = dir.join("mod.json");
            if j.exists() {
                match parse_json(&j) {
                    Ok(js) => {
                        m.name = jstr_or(&js, "name", &n);
                        m.version = jstr_or(&js, "version", "");
                        m.author = jstr_or(&js, "author", "");
                        m.description = jstr_or(&js, "description", "");
                        // "code": a code mod built into the game (docs/MODDING.md); the
                        // game says in its log when this build doesn't have it.
                        let code = jstr_or(&js, "code", "");
                        if !code.is_empty() {
                            if code
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                            {
                                m.code = Some(code);
                            } else {
                                m.problem = "mod.json \"code\" must name a code mod built into the game (letters, digits, '_' and '-').".into();
                            }
                        }
                        // "settings": game settings while the mod is on. Not the ones the
                        // launcher sets itself (paths, log).
                        if let Some(obj) = js.get("settings").and_then(Value::as_object) {
                            for (k, v) in obj {
                                let val = match v {
                                    Value::String(s) => s.clone(),
                                    Value::Bool(b) => if *b { "1" } else { "0" }.to_string(),
                                    Value::Number(x) => x.as_i64().map_or_else(
                                        || format!("{}", x.as_f64().unwrap_or(0.0) as i64),
                                        |i| i.to_string(),
                                    ),
                                    _ => String::new(),
                                };
                                if aphelion_settings::hidden(&k.to_ascii_uppercase()) {
                                    hidden_only = true;
                                } else if !k.is_empty()
                                    && !launcher_owned_key(k)
                                    && !same_key(k, "GAME")
                                {
                                    m.settings.push((k.clone(), val));
                                }
                            }
                        }
                    }
                    Err(e) => m.problem = e,
                }
            }
            m.has_files = dir.join("files").is_dir();
            // A mod that only switches settings this release hides does nothing. It stays listed,
            // so the player can see why and turn it off or remove it.
            if hidden_only
                && m.problem.is_empty()
                && !m.has_files
                && m.settings.is_empty()
                && m.code.is_none()
            {
                m.problem =
                    "It only changes settings this release hides, so it does nothing.".into();
            }
            if m.problem.is_empty() && !m.has_files && m.settings.is_empty() && m.code.is_none() {
                m.problem = "No files\\ folder, code or settings: nothing to change.".into();
            }
            m.dir = dir;
            out.push(m);
        }
        out.sort_by_key(|m| lower(&m.name));
        out
    }

    /// The mods turned on, in priority order: the first wins.
    pub fn enabled_mods(&self) -> Vec<String> {
        self.settings
            .get("APH_MODS_ENABLED")
            .split(',')
            .map(|s| trim(s).to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub fn set_enabled_mods(&mut self, ids: &[String]) {
        self.settings.put("APH_MODS_ENABLED", &ids.join(","));
        self.settings.save();
    }

    pub fn set_mod_enabled(&mut self, id: &str, on: bool) {
        let mut l = self.enabled_mods();
        l.retain(|x| x != id);
        if on {
            l.insert(0, id.to_string()); // the newest turned on wins (as on Android)
        }
        self.set_enabled_mods(&l);
    }

    /// Up (-1) or down (+1) in the priority order.
    pub fn move_mod(&mut self, id: &str, dir: i32) {
        let mut l = self.enabled_mods();
        let Some(i) = l.iter().position(|x| x == id) else {
            return;
        };
        let j = i as i64 + i64::from(dir);
        if j < 0 || j >= l.len() as i64 {
            return;
        }
        l.swap(i, j as usize);
        self.set_enabled_mods(&l);
    }

    /// A mod folder copied in; its id.
    pub fn install_mod_folder(&self, dir: &Path) -> Result<String, String> {
        let mut id = name_of(dir);
        if dir.join("mod.json").exists() {
            id = jstr_or(&parse_json(&dir.join("mod.json"))?, "id", &id);
        }
        let id = sanitize_id(&id);
        let dst = self.mods_dir().join(&id);
        if dst.exists() && crate::util::same_file(&dst, dir) {
            return Ok(id);
        }
        delete_tree(&dst);
        copy_tree(dir, &dst, &Progress::default())?;
        Ok(id)
    }

    /// A mod .zip unpacked in (its files at the top, or in one folder); its id.
    pub fn install_mod_zip(&self, zip: &Path) -> Result<String, String> {
        let tmp = self.mods_dir().join(".incoming");
        delete_tree(&tmp);
        let fail = |e: String| {
            delete_tree(&tmp);
            e
        };
        zipio::extract(zip, &tmp).map_err(fail)?;
        let mut src = tmp.clone();
        if !src.join("mod.json").exists() && !src.join("files").is_dir() {
            let kids: Vec<PathBuf> = super::entries(&tmp).into_iter().map(|e| e.path()).collect();
            if kids.len() == 1 && kids[0].is_dir() {
                src.clone_from(&kids[0]);
            }
        }
        let mut id = if src == tmp {
            sanitize_id(&stem_of(zip))
        } else {
            name_of(&src)
        };
        if src.join("mod.json").exists() {
            id = jstr_or(&parse_json(&src.join("mod.json")).map_err(fail)?, "id", &id);
        }
        let id = sanitize_id(&id);
        let dst = self.mods_dir().join(&id);
        delete_tree(&dst);
        if fs::rename(&src, &dst).is_err() {
            copy_tree(&src, &dst, &Progress::default()).map_err(fail)?;
        }
        delete_tree(&tmp);
        Ok(id)
    }

    pub fn remove_mod(&mut self, id: &str) -> Result<(), String> {
        self.set_mod_enabled(id, false);
        if delete_tree(&self.mods_dir().join(id)) {
            Ok(())
        } else {
            Err("Could not delete the mod's folder.".into())
        }
    }

    // ---- saves ------------------------------------------------------------------------------
    pub fn save_slots(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = subdirs(&self.saves())
            .into_iter()
            .filter(|d| self.is_save_folder(&name_of(d)))
            .collect();
        out.sort();
        out
    }

    /// Save backups (zips, or folders where a zip could not be made), oldest first.
    pub fn backup_list(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = super::entries(self.backups())
            .into_iter()
            .filter(|f| {
                let n = f.file_name().to_string_lossy().into_owned();
                let t = f.file_type();
                n.starts_with("saves-")
                    && (t.as_ref().is_ok_and(fs::FileType::is_dir)
                        || (t.is_ok_and(|t| t.is_file())
                            && f.path().extension().is_some_and(|e| e == "zip")))
            })
            .map(|f| f.path())
            .collect();
        out.sort();
        out
    }

    /// A backup of the saves in backups/ (the oldest beyond `keep_backups` removed). `Ok(None)`:
    /// there are no saves yet.
    pub fn backup_saves(&self, why: &str) -> Result<Option<PathBuf>, String> {
        if self.save_slots().is_empty() {
            return Ok(None);
        }
        let stem = format!("saves-{}-{why}", stamp_now());
        let mut got = self.backups().join(format!("{stem}.zip"));
        if let Err(r) = zipio::create(&self.saves(), &got) {
            // A zip that can't be made must not stop the game from starting (GitHub #5): the
            // save folders copied as they are instead, listed, restored and pruned like a zip.
            let _ = fs::remove_file(&got);
            got = self.backups().join(&stem);
            if let Err(r2) = copy_tree(&self.saves(), &got, &Progress::default()) {
                delete_tree(&got);
                return Err(format!("{r}; a plain copy failed too: {r2}"));
            }
        }
        let keep = (super::atoi(&self.ini.get_or("keep_backups", "8")) as usize).max(1);
        let all = self.backup_list();
        for old in all.iter().take(all.len().saturating_sub(keep)) {
            delete_tree(old);
        }
        Ok(Some(got))
    }

    pub fn export_saves(&self, zip: &Path) -> Result<(), String> {
        if self.save_slots().is_empty() {
            return Err("There are no saves yet.".into());
        }
        zipio::create(&self.saves(), zip)
    }

    /// Save folders of this game in `dir`, up to three folders down. A whole RPCS3 folder has the
    /// game's update under the same name: A Crack in Time's saves have a `GAME.SAV`.
    fn find_slots(&self, dir: &Path) -> Vec<PathBuf> {
        let acit = std::ptr::eq(self.prof, &raw const crate::profile::ACIT);
        let mut out = Vec::new();
        let mut stack = vec![(dir.to_path_buf(), 0)];
        while let Some((d, depth)) = stack.pop() {
            for s in subdirs(&d) {
                if self.is_save_folder(&name_of(&s)) {
                    if !acit || s.join("GAME.SAV").is_file() {
                        out.push(s);
                    }
                } else if depth < 3 {
                    stack.push((s, depth + 1));
                }
            }
        }
        out.sort();
        out
    }

    /// Refuses saves copied off a PS3, which locks them: the game couldn't open one, and it would
    /// have taken a good save's place. The game's own begin with `IGSD` (docs/save-format.md).
    fn readable(&self, slots: &[PathBuf]) -> Result<(), String> {
        if !std::ptr::eq(self.prof, &raw const crate::profile::ACIT) {
            return Ok(());
        }
        for s in slots {
            let mut magic = [0; 4];
            let read = fs::File::open(s.join("GAME.SAV"))
                .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic));
            if read.is_err() {
                return Err(format!(
                    "{} is damaged or not all there: its GAME.SAV can't be read.\n\nNothing was changed.",
                    name_of(s)
                ));
            }
            if magic != *b"IGSD" {
                return Err(format!(
                    "{} is still locked, as a PS3 stores its saves. Aphelion can't open those yet. Saves from RPCS3 and RACiT work as they are.\n\nNothing was changed.",
                    name_of(s)
                ));
            }
        }
        Ok(())
    }

    /// Saves from a zip or a folder backup: the current ones backed up first, then each save
    /// folder in it replaced.
    pub fn import_saves(&self, zip: &Path) -> Result<(), String> {
        if zip.is_dir() {
            let slots = self.find_slots(zip);
            if slots.is_empty() {
                return Err(format!("No {} saves in that backup.", self.prof.name));
            }
            self.readable(&slots)?;
            self.backup_saves("before-import")
                .map_err(|r| format!("Backing up the current saves failed: {r}"))?;
            let _ = fs::create_dir_all(self.saves());
            for s in slots {
                let dst = self.saves().join(name_of(&s));
                delete_tree(&dst);
                copy_tree(&s, &dst, &Progress::default())?;
            }
            return Ok(());
        }
        let tmp = self.data().join(".save-import");
        delete_tree(&tmp);
        let fail = |e: String| {
            delete_tree(&tmp);
            e
        };
        zipio::extract(zip, &tmp).map_err(fail)?;
        let slots = self.find_slots(&tmp);
        if slots.is_empty() {
            return Err(fail(format!("No {} saves in that zip.", self.prof.name)));
        }
        self.readable(&slots).map_err(fail)?;
        self.backup_saves("before-import")
            .map_err(|r| fail(format!("Backing up the current saves failed: {r}")))?;
        let _ = fs::create_dir_all(self.saves());
        for s in slots {
            let dst = self.saves().join(name_of(&s));
            delete_tree(&dst);
            if fs::rename(&s, &dst).is_err() {
                copy_tree(&s, &dst, &Progress::default()).map_err(fail)?;
            }
        }
        delete_tree(&tmp);
        Ok(())
    }

    pub fn restore_backup(&self, zip: &Path) -> Result<(), String> {
        self.import_saves(zip)
    }

    // ---- logs -------------------------------------------------------------------------------
    /// data/log.txt -> data/logs/log-<stamp>.txt (the newest `keep_logs` kept).
    pub fn rotate_log(&self) {
        if fs::metadata(self.log()).map_or(0, |m| m.len()) == 0 {
            return;
        }
        let _ = fs::create_dir_all(self.logs());
        let _ = fs::rename(
            self.log(),
            self.logs().join(format!("log-{}.txt", stamp_now())),
        );
        let keep = (super::atoi(&self.ini.get_or("keep_logs", "10")) as usize).max(1);
        for old in self.old_logs().iter().skip(keep) {
            let _ = fs::remove_file(old);
        }
    }

    /// Earlier sessions' logs, newest first.
    pub fn old_logs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = super::entries(self.logs())
            .into_iter()
            .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|e| e == "txt"))
            .collect();
        out.sort_by(|a, b| b.cmp(a));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_id;
    use crate::store::Store;

    #[test]
    fn a_save_a_ps3_locked_replaces_nothing() {
        let t = std::env::temp_dir().join(format!("aph-ps3-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let s = Store::new(t.join("aphelion"), &crate::profile::ACIT);
        let slot = "BCUS98124_SAVE_2";
        let put = |dir: std::path::PathBuf, data: &[u8]| {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("GAME.SAV"), data).unwrap();
        };
        put(s.saves().join(slot), b"IGSD mine");
        put(t.join("ps3").join(slot), b"\x8f\x01\xc2\x77 locked");
        put(t.join("cut").join(slot), b"");
        put(t.join("short").join(slot), b"IGS");
        put(t.join("rpcs3").join(slot), b"IGSD theirs");
        let mine = || std::fs::read(s.saves().join(slot).join("GAME.SAV")).unwrap();
        let e = s.import_saves(&t.join("ps3")).unwrap_err();
        assert!(e.contains(slot) && e.contains("locked"), "{e}");
        assert_eq!(mine(), b"IGSD mine");
        for cut in ["cut", "short"] {
            let e = s.import_saves(&t.join(cut)).unwrap_err();
            assert!(e.contains(slot) && e.contains("damaged"), "{e}");
            assert_eq!(mine(), b"IGSD mine");
        }
        std::fs::create_dir_all(t.join("rpcs3/game/BCUS98124/USRDIR")).unwrap();
        s.import_saves(&t.join("rpcs3")).unwrap();
        assert!(
            !s.saves().join("BCUS98124").exists(),
            "the update is no save"
        );
        assert_eq!(mine(), b"IGSD theirs");
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn a_players_mod_of_hidden_settings_stays_listed_with_a_problem() {
        let t = std::env::temp_dir().join(format!("aph-mods-hidden-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let s = Store::new(t.clone(), &crate::profile::ACIT);
        let mine = s.mods_dir().join("hdr_on");
        std::fs::create_dir_all(&mine).unwrap();
        std::fs::write(
            mine.join("mod.json"),
            r#"{"id": "hdr_on", "name": "HDR on", "settings": {"APH_HDR": "on"}}"#,
        )
        .unwrap();
        // The game's own menu has this one.
        let plus = s.mods_dir().join("dualsense_plus");
        std::fs::create_dir_all(&plus).unwrap();
        std::fs::write(plus.join("mod.json"), super::super::DS_PLUS_MOD_JSON).unwrap();
        let mods = s.mods();
        assert!(mods.iter().all(|m| m.id != "dualsense_plus"));
        let m = mods.iter().find(|m| m.id == "hdr_on");
        if aphelion_settings::hidden("APH_HDR") {
            assert!(m.is_some_and(|m| !m.problem.is_empty()));
        }
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn mod_ids_become_folder_names() {
        assert_eq!(sanitize_id("dualsense_plus"), "dualsense_plus");
        assert_eq!(sanitize_id("My Mod/../x"), "My_Mod_.._x");
        assert_eq!(sanitize_id("v1.2-beta"), "v1.2-beta");
        assert_eq!(sanitize_id(""), "mod");
        assert_eq!(sanitize_id("é"), "__");
    }
}
