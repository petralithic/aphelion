//! Linux: settings.txt (was main.cpp's `linux_load_settings`). `APH_SETTINGS_FILE`, else
//! `$XDG_CONFIG_HOME/acit/settings.txt` (`~/.config` when that is unset or relative), the folder
//! made and an older `racit` folder renamed to it (before #280). Its `APH_` lines go into the
//! environment, then its `RACACIT_` ones (saved before the rename) as `APH_`; nothing already
//! set is overwritten, so the environment wins, then `APH_` lines, then legacy ones.
//!
//! Changed from main.cpp: a file that is not UTF-8 is read lossily rather than byte for byte
//! (only values could hold such bytes, and the game reads them as text).

/// The `NAME=value` pairs in the order they are applied.
pub fn entries(text: &str) -> Vec<(String, String)> {
    let mut now = Vec::new();
    let mut legacy = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if let Some(rest) = k.strip_prefix("RACACIT_") {
            legacy.push((format!("APH_{rest}"), v.to_string()));
        } else if k.starts_with("APH_") {
            now.push((k.to_string(), v.to_string()));
        }
    }
    now.extend(legacy);
    now
}

#[cfg(target_os = "linux")]
pub fn load() {
    use std::path::PathBuf;
    let path = match std::env::var_os("APH_SETTINGS_FILE") {
        Some(f) if f.is_empty() => return,
        Some(f) => PathBuf::from(f),
        None => {
            let mut dir = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            if !dir.is_absolute() {
                match std::env::var_os("HOME") {
                    Some(h) if !h.is_empty() => dir = PathBuf::from(h).join(".config"),
                    _ => return,
                }
            }
            let (acit, racit) = (dir.join("acit"), dir.join("racit"));
            if !acit.exists() && racit.exists() {
                let _ = std::fs::rename(&racit, &acit);
            }
            if std::fs::create_dir_all(&acit).is_err() {
                return;
            }
            let path = acit.join("settings.txt");
            super::sys::put_env("APH_SETTINGS_FILE", &path.to_string_lossy());
            path
        }
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    for (k, v) in entries(&String::from_utf8_lossy(&bytes)) {
        if std::env::var_os(&k).is_none() {
            super::sys::put_env(&k, &v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::entries;

    #[test]
    fn aph_first_then_legacy() {
        let text =
            "RACACIT_FOV=90\r\nAPH_FOV=100\nGAME=/x\nAPH_KBM\nAPH_EMPTY=\nAPH_A=b=c\nRACACIT_OLD=1";
        let got = entries(text);
        let want = [
            ("APH_FOV", "100"),
            ("APH_EMPTY", ""),
            ("APH_A", "b=c"),
            ("APH_FOV", "90"),
            ("APH_OLD", "1"),
        ];
        assert_eq!(got.len(), want.len());
        for ((k, v), (wk, wv)) in got.iter().zip(want) {
            assert_eq!((k.as_str(), v.as_str()), (wk, wv));
        }
    }
}
