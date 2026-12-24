//! `NAME=value` files the player may also edit by hand: the game's `data/settings.txt` and the
//! launcher's own `launcher.ini`. Lines, comments and order are kept; the last value of a key
//! wins, as in the game.

use crate::util::{read_text, trim, write_text_atomic};
use std::path::PathBuf;

#[derive(Clone, Default, Debug)]
pub struct SettingsFile {
    pub path: PathBuf,
    pub lines: Vec<String>,
}

/// A `KEY=value` line (or `#KEY=value`): (key, value, commented). Keys saved before the APH_
/// rename (`RACACIT_...`) read as `APH_...`; `put` rewrites the line under the new name.
pub fn line_key(line: &str) -> Option<(String, String, bool)> {
    let mut l = trim(line);
    let commented = l.starts_with('#');
    if commented {
        l = &l[1..];
    }
    let eq = l.find('=')?;
    if eq == 0 {
        return None;
    }
    let k = trim(&l[..eq]);
    if k.is_empty() || !k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return None;
    }
    let key = k
        .strip_prefix("RACACIT_")
        .map_or_else(|| k.to_string(), |rest| format!("APH_{rest}"));
    let mut v = trim(&l[eq + 1..]);
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        v = &v[1..v.len() - 1];
    }
    Some((key, v.to_string(), commented))
}

pub const fn same_key(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

const SET_HEAD: &str = "# --- Set from the launcher ---";

impl SettingsFile {
    pub const fn new(path: PathBuf) -> Self {
        Self {
            path,
            lines: Vec::new(),
        }
    }

    /// False when there is no file.
    pub fn load(&mut self) -> bool {
        self.lines.clear();
        if !self.path.exists() {
            return false;
        }
        let t = read_text(&self.path, 16 << 20);
        let mut rest = t.as_str();
        while !rest.is_empty() {
            let (line, next) = rest.split_once('\n').unwrap_or((rest, ""));
            self.lines
                .push(line.strip_suffix('\r').unwrap_or(line).to_string());
            rest = next;
        }
        true
    }

    pub fn save(&self) -> bool {
        let mut t = String::new();
        for l in &self.lines {
            t.push_str(l);
            t.push_str("\r\n");
        }
        write_text_atomic(&self.path, &t)
    }

    fn values(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.lines
            .iter()
            .filter_map(|l| line_key(l))
            .filter(|(_, _, c)| !c)
            .map(|(k, v, _)| (k, v))
    }

    /// `APH_AIM_ASSIST` reads (and `put` migrates) the legacy `APH_TOUCH_AIM_ASSIST` line only
    /// when the file has no `APH_AIM_ASSIST` line of its own: the new key wins.
    fn resolve(&self, key: &str) -> String {
        if !same_key(key, "APH_AIM_ASSIST") || self.values().any(|(k, _)| same_key(&k, key)) {
            key.to_string()
        } else {
            "APH_TOUCH_AIM_ASSIST".to_string()
        }
    }

    pub fn get(&self, key: &str) -> String {
        self.get_or(key, "")
    }

    pub fn get_or(&self, key: &str, def: &str) -> String {
        let key = self.resolve(key);
        self.values()
            .filter(|(k, _)| same_key(k, &key))
            .last()
            .map_or_else(|| def.to_string(), |(_, v)| v)
    }

    /// The key's value lines, or its `#KEY=` template line, or a new line at the end.
    pub fn put(&mut self, key: &str, value: &str) {
        let matched = self.resolve(key);
        let mut done = false;
        for l in &mut self.lines {
            if let Some((k, _, false)) = line_key(l)
                && same_key(&k, &matched)
            {
                *l = format!("{key}={value}");
                done = true;
            }
        }
        if done {
            return;
        }
        for l in &mut self.lines {
            if let Some((k, _, true)) = line_key(l)
                && same_key(&k, key)
                && trim(l).starts_with(&format!("#{k}"))
            {
                *l = format!("{key}={value}");
                return;
            }
        }
        if !self.lines.iter().any(|l| l == SET_HEAD) {
            if self.lines.last().is_some_and(|l| !trim(l).is_empty()) {
                self.lines.push(String::new());
            }
            self.lines.push(SET_HEAD.to_string());
        }
        self.lines.push(format!("{key}={value}"));
    }

    /// The key's value lines become comments.
    pub fn remove(&mut self, key: &str) {
        let key = self.resolve(key);
        for l in &mut self.lines {
            if let Some((k, _, false)) = line_key(l)
                && same_key(&k, &key)
            {
                *l = format!("#{l}");
            }
        }
    }

    /// Every uncommented `KEY=value`, in file order.
    pub fn pairs(&self) -> Vec<(String, String)> {
        self.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(lines: &[&str]) -> SettingsFile {
        SettingsFile {
            path: PathBuf::new(),
            lines: lines.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn last_value_wins_and_comments_do_not_count() {
        let f = file(&["# head", "A=1", "#A=9", "a = \"2\"", "RACACIT_X=3"]);
        assert_eq!(f.get("A"), "2");
        assert_eq!(f.get("APH_X"), "3");
        assert_eq!(f.get_or("B", "d"), "d");
    }

    #[test]
    fn put_replaces_then_uses_the_template_then_appends() {
        let mut f = file(&["A=1", "#B=", "x"]);
        f.put("A", "5");
        f.put("B", "6");
        f.put("C", "7");
        assert_eq!(
            f.lines,
            [
                "A=5",
                "B=6",
                "x",
                "",
                "# --- Set from the launcher ---",
                "C=7"
            ]
        );
        f.remove("A");
        assert_eq!(f.lines[0], "#A=5");
        assert_eq!(f.get("A"), "");
    }

    #[test]
    fn aim_assist_reads_the_legacy_key_until_it_has_its_own() {
        let mut f = file(&["APH_TOUCH_AIM_ASSIST=2"]);
        assert_eq!(f.get("APH_AIM_ASSIST"), "2");
        f.put("APH_AIM_ASSIST", "3");
        assert_eq!(f.lines, ["APH_AIM_ASSIST=3"]);
    }
}
