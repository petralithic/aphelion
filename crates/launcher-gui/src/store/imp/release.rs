//! Updates: the newest release on GitHub, downloaded beside everything (.update/), checked,
//! unpacked and only then swapped in. data/, game/, backups/ and launcher.ini are never
//! touched; the saves are backed up first.

use super::read_bytes;
use crate::profile::{GAME_EXE, LAUNCHER_FILE, OLD_NEXUS_EXE};
use crate::store::{ReleaseInfo, Store};
use crate::util::{
    Progress, delete_tree, format_size, lower, name_of, read_text, sha256_file, trim, u8p,
    write_text_atomic,
};
use crate::{net, sys, zipio};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

// The release LIST (newest first), not /latest: Android releases (tag "android-v...", an .apk)
// share the repository, and the newest of those must not hide this system's newest release.
const RELEASES_API: &str = "https://api.github.com/repos/petralithic/aphelion/releases?per_page=30";
const RELEASE_PAGES: &str = "https://github.com/petralithic/aphelion/releases/";
const RELEASE_DOWNLOADS: &str = "https://github.com/petralithic/aphelion/releases/download/";

/// The command that builds and plays the game, beside the launcher.
const APHELION: &str = if cfg!(windows) {
    "aphelion.exe"
} else {
    "aphelion"
};

/// The macOS launcher bundle's program.
const APP_PROGRAM: &str = "Contents/MacOS/Aphelion";

/// `APH_UPDATE_TEST_API`, for the launcher's tests, stands in for GitHub, and only on this
/// computer: http://127.0.0.1:port/...
fn test_api() -> String {
    std::env::var("APH_UPDATE_TEST_API")
        .ok()
        .filter(|e| e.starts_with("http://127.0.0.1:"))
        .unwrap_or_default()
}

fn under(url: &str, base: &str) -> bool {
    url.starts_with(base) && !url.contains("..") && !url.contains('\\') && !url.contains('@')
}

fn release_download_ok(url: &str) -> bool {
    let t = test_api();
    if t.is_empty() {
        return under(url, RELEASE_DOWNLOADS);
    }
    let host_end = t[7..].find('/').map_or(t.len(), |i| i + 8);
    under(url, &t[..host_end.min(t.len())])
}

/// Which file of a release this launcher updates from (`low`: the name in lower case), as
/// acit-lift's `package-macos` and `package-pc` name them. A release without it has none here.
pub fn release_asset_for(low: &str, os: &str) -> bool {
    low.starts_with("aphelion-")
        && low.ends_with(match os {
            "macos" => "-macos.zip",
            "windows" => "-windows.zip",
            _ => "-linux.tar.gz",
        })
}

/// This system's release file.
pub fn release_asset_here(low: &str) -> bool {
    release_asset_for(low, std::env::consts::OS)
}

/// A Windows program starts "MZ".
pub fn looks_like_windows_program(h: &[u8]) -> bool {
    h.starts_with(b"MZ")
}

/// A Mach-O program (64-bit, either byte order) or a universal ("fat") one.
pub fn looks_like_macos_program(h: &[u8]) -> bool {
    let Some(m) = h.get(..4) else { return false };
    matches!(
        u32::from_be_bytes([m[0], m[1], m[2], m[3]]),
        0xFEED_FACF | 0xCFFA_EDFE | 0xCAFE_BABE | 0xCAFE_BABF
    )
}

/// What this system's game and launcher programs start with. An update checks this before it
/// trusts a release's build or launcher.
pub fn looks_like_program_head(h: &[u8]) -> bool {
    if cfg!(target_os = "macos") {
        looks_like_macos_program(h)
    } else if cfg!(windows) {
        looks_like_windows_program(h)
    } else {
        h.starts_with(b"\x7FELF")
    }
}

fn looks_like_program(p: &Path) -> bool {
    looks_like_program_head(&read_bytes(p, 4))
}

/// `[text](address)` as `text`: the update window can't open links.
fn drop_link_targets(l: &mut String) {
    let mut from = 0;
    while let Some(mid) = l[from..].find("](").map(|k| from + k) {
        let (open, close) = (l[from..mid].rfind('['), l[mid..].find(')'));
        if let (Some(open), Some(close)) = (open, close) {
            l.replace_range(mid..=mid + close, "");
            l.remove(from + open);
            from = mid - 1;
        } else {
            from = mid + 2;
        }
    }
}

/// The release's text as plain text: no Markdown marks, not too long for the screen (the rest
/// is on the release's page).
pub fn plain_notes(md: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < md.len() && out.len() < 900 {
        let j = md[i..].find('\n').map_or(md.len(), |x| i + x);
        let line = &md[i..j];
        let mut l = line.strip_suffix('\r').unwrap_or(line).to_string();
        i = j + 1;
        let hashes = l.bytes().take_while(|&c| c == b'#').count();
        if hashes > 0 {
            l = trim(&l[hashes..]).to_string();
        }
        drop_link_targets(&mut l);
        for mark in ["**", "__", "`"] {
            while let Some(k) = l.find(mark) {
                l.replace_range(k..k + mark.len(), "");
            }
        }
        if !(l.is_empty() && (out.is_empty() || out.ends_with("\n\n"))) {
            out += &l;
            out.push('\n');
        }
    }
    let cut = if out.len() > 900 {
        let mut end = 901.min(out.len());
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        let mut k = out[..end].rfind(' ').unwrap_or(900);
        while !out.is_char_boundary(k) {
            k -= 1;
        }
        out.truncate(k);
        true
    } else {
        i < md.len()
    };
    let out = trim(&out).to_string();
    if cut { out + " ..." } else { out }
}

fn jstr(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The newest published release for this system on GitHub (no sign-in; GitHub allows 60 asks
/// an hour per connection). Touches nothing on disk: fine off the window's thread.
pub fn fetch_latest_release() -> Result<ReleaseInfo, String> {
    let test = test_api();
    let body = net::get_text(
        if test.is_empty() { RELEASES_API } else { &test },
        &[
            "Accept: application/vnd.github+json",
            "X-GitHub-Api-Version: 2022-11-28",
        ],
    )
    .map_err(|f| match f.status {
        0 => "Could not reach GitHub. Check your internet connection and try again.".to_string(),
        403 | 429 => {
            "GitHub is limiting how often this connection can ask (60 times an hour). Try again later.".into()
        }
        404 => "There is no release on GitHub yet.".into(),
        s => format!("GitHub answered {s}. Try again later."),
    })?;
    let all: Value = serde_json::from_str(&body)
        .ok()
        .filter(|v: &Value| v.is_object() || v.is_array())
        .ok_or("GitHub's answer could not be read. Try again later.")?;
    // Not a draft or pre-release, not tagged for Android, and with this system's .zip among its
    // files. (The test server may answer with one object.)
    let pick = if all.is_object() {
        Some(&all)
    } else {
        all.as_array().into_iter().flatten().find(|r| {
            r.is_object()
                && !r["draft"].as_bool().unwrap_or(false)
                && !r["prerelease"].as_bool().unwrap_or(false)
                && !lower(&jstr(r, "tag_name")).starts_with("android")
                && r["assets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|a| release_asset_here(&lower(&jstr(a, "name"))))
        })
    };
    let Some(j) = pick else {
        return Err(format!(
            "There is no {} release on GitHub yet.",
            if cfg!(target_os = "macos") {
                "macOS"
            } else if cfg!(windows) {
                "Windows"
            } else {
                "Linux"
            }
        ));
    };
    let mut out = ReleaseInfo {
        tag: trim(&jstr(j, "tag_name")).to_string(),
        ..ReleaseInfo::default()
    };
    if out.tag.is_empty() {
        return Err("GitHub's answer has no release in it. Try again later.".into());
    }
    out.name = trim(&jstr(j, "name")).to_string();
    if out.name.is_empty() {
        out.name.clone_from(&out.tag);
    }
    out.notes = plain_notes(&jstr(j, "body"));
    let page = jstr(j, "html_url");
    if under(&page, RELEASE_PAGES) || !test.is_empty() {
        out.page = page;
    }
    // The asset: this system's .zip. Anything else is listed for the message only.
    for a in j["assets"].as_array().into_iter().flatten() {
        let n = jstr(a, "name");
        let url = jstr(a, "browser_download_url");
        if out.asset.is_empty() && release_asset_here(&lower(&n)) && release_download_ok(&url) {
            out.asset = n;
            out.url = url;
            out.size = a["size"].as_u64().unwrap_or(0);
            let d = lower(&jstr(a, "digest"));
            if let Some(h) = d.strip_prefix("sha256:") {
                out.sha256 = h.to_string();
            }
        } else if !n.is_empty() {
            if !out.other_assets.is_empty() {
                out.other_assets += ", ";
            }
            out.other_assets += &n;
        }
    }
    Ok(out)
}

#[allow(clippy::many_single_char_names)] // a byte scanner, as in the C++
fn version_parts(s: &str) -> Vec<u64> {
    let b = s.as_bytes();
    let mut v = Vec::new();
    let mut i = usize::from(matches!(b.first(), Some(b'v' | b'V')));
    while i < b.len() && b[i].is_ascii_digit() {
        let mut n = 0u64;
        while i < b.len() && b[i].is_ascii_digit() && n < 100_000_000 {
            n = n * 10 + u64::from(b[i] - b'0');
            i += 1;
        }
        v.push(n);
        if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    v
}

/// v0.10 > 0.9.1 > v0.9 = 0.9.0. A tag that is no version is never newer.
#[allow(clippy::many_single_char_names)]
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (x, y) = (version_parts(a), version_parts(b));
    if x.is_empty() || y.is_empty() {
        return (!x.is_empty()).cmp(&!y.is_empty());
    }
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (
            x.get(i).copied().unwrap_or(0),
            y.get(i).copied().unwrap_or(0),
        );
        if p != q {
            return p.cmp(&q);
        }
    }
    Ordering::Equal
}

/// Which part of a release an entry is, under the folder it is packed in: the launcher, the
/// aphelion command, kit/, README.txt, mods/<id>/..., builds/vNN/... and Into the Nexus's nexus/builds/vNN/...
/// Everything else (a data/, game/, backups/ or launcher.ini by mistake) is never unpacked.
fn build_folder_part(n: &str, at: usize) -> bool {
    let b = n.as_bytes();
    if b.len() <= at || b[at] != b'v' {
        return false;
    }
    let Some(e) = n[at + 1..].find('/').map(|x| x + at + 1) else {
        return false;
    };
    let digits_end = n[at + 1..]
        .find(|c: char| !c.is_ascii_digit())
        .map_or(n.len(), |x| x + at + 1);
    // builds/vNN/ or (A Crack in Time's update 1.20) builds/vNN-u120/
    digits_end > at + 1
        && (digits_end == e || (digits_end + 5 == e && &n[digits_end..e] == "-u120"))
}

#[allow(clippy::case_sensitive_file_extension_comparisons)] // `n` is lower case
pub fn release_part(rel_name: &str) -> bool {
    let n = lower(rel_name);
    // The aphelion command and the kit it builds the game with go together.
    if n == "readme.txt" || n == lower(APHELION) || n.starts_with("kit/") {
        return true;
    }
    // The macOS launcher is a bundle: everything under Aphelion.app/.
    if cfg!(target_os = "macos") && n.starts_with(&format!("{}/", lower(LAUNCHER_FILE))) {
        return true;
    }
    if !n.contains('/') {
        return if cfg!(windows) {
            n.ends_with(".exe") && n.len() > 4 && n.contains("launcher")
        } else {
            n == lower(LAUNCHER_FILE) && !cfg!(target_os = "macos")
        };
    }
    if let Some(rest) = n.strip_prefix("mods/") {
        return rest.contains('/');
    }
    if n.starts_with("builds/") {
        return build_folder_part(&n, 7);
    }
    if n.starts_with("nexus/builds/") {
        return build_folder_part(&n, 13);
    }
    false
}

/// What `install_release` set aside on macOS: the old .app bundle, holding the launcher program.
fn is_old_launcher_app(app: &Path) -> bool {
    app.is_dir() && app.join(APP_PROGRAM).is_file()
}

fn with_old(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// Runs `program --self-test` in `dir`; its exit code (-1: it could not start or was
/// stopped).
fn self_test(program: &Path, dir: &Path, p: &Progress) -> i32 {
    let mut c = std::process::Command::new(program);
    c.arg("--self-test")
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::sys_hidden(&mut c);
    let Ok(mut child) = c.spawn() else { return -1 };
    loop {
        if p.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return -1;
        }
        match child.try_wait() {
            Ok(Some(st)) => return st.code().unwrap_or(-1),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return -1,
        }
    }
}

/// Each piece renamed in, its old copy kept until all are in, put back on failure.
struct Swap {
    aside: PathBuf,
    nth: usize,
    moved: Vec<(PathBuf, Option<PathBuf>)>,
}

impl Swap {
    fn put(&mut self, from: &Path, dst: &Path, old: Option<PathBuf>) -> bool {
        let had = dst.exists();
        let old = old.unwrap_or_else(|| {
            self.nth += 1;
            self.aside.join((self.nth - 1).to_string())
        });
        if had && fs::rename(dst, &old).is_err() {
            return false;
        }
        if let Some(par) = dst.parent() {
            let _ = fs::create_dir_all(par);
        }
        if fs::rename(from, dst).is_err() {
            if had {
                let _ = fs::rename(&old, dst);
            }
            return false;
        }
        self.moved.push((dst.to_path_buf(), had.then_some(old)));
        true
    }

    fn undo(&self) {
        for (dst, old) in self.moved.iter().rev() {
            delete_tree(dst);
            if let Some(o) = old {
                let _ = fs::rename(o, dst);
            }
        }
    }
}

fn version_dirs(dir: &Path) -> Vec<(u32, PathBuf)> {
    super::entries(dir)
        .into_iter()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let v = n.get(1..).map_or(0, super::atoi);
            (v > 0).then(|| (v, e.path()))
        })
        .collect()
}

impl Store {
    /// The higher of the launcher's own version and the last release installed through it.
    pub fn installed_release(&self, launcher_version: &str) -> String {
        let done = trim(&read_text(&self.builds_dir().join("release.txt"), 64)).to_string();
        if compare_versions(&done, launcher_version) == Ordering::Greater {
            done
        } else {
            launcher_version.to_string()
        }
    }

    /// Another launcher is putting an update in place, a matter of a moment: its files are whole
    /// when this returns.
    pub fn wait_for_install(&self) {
        let aside = self.root.join(".update").join("old");
        let fresh = || {
            let made = fs::metadata(&aside).and_then(|m| m.modified());
            made.is_ok_and(|t| t.elapsed().is_ok_and(|e| e < Duration::from_mins(1)))
        };
        for _ in 0..100 {
            if !fresh() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn clean_update_leftovers(&self) {
        delete_tree(&self.root.join(".update"));
        // The launcher this one replaced: it may still be on its way out.
        if cfg!(windows) {
            let old = with_old(&sys::exe_path());
            if !old.exists() {
                return;
            }
            std::thread::spawn(move || {
                for _ in 0..40 {
                    match fs::remove_file(&old) {
                        Ok(()) => return,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                        Err(_) => std::thread::sleep(Duration::from_millis(250)),
                    }
                }
            });
        } else {
            // install_release sets the whole .app aside as <app>.old beside it: only that, when
            // it still holds the launcher program, goes as a folder; anything else of that name
            // only if it's a file.
            if cfg!(target_os = "macos") {
                let old_app = with_old(&sys::app_bundle_path());
                if is_old_launcher_app(&old_app) {
                    let _ = fs::remove_dir_all(&old_app);
                } else {
                    let _ = fs::remove_file(&old_app);
                }
            }
            let _ = fs::remove_file(with_old(&sys::exe_path()));
        }
    }

    /// The release's file (a .zip, or Linux's .tar.gz) into .update/release.zip, its size and checksum checked.
    pub fn download_release(&self, rel: &ReleaseInfo, p: &Progress) -> Result<PathBuf, String> {
        if rel.url.is_empty() || !release_download_ok(&rel.url) {
            return Err("This release has nothing for this system.".into());
        }
        let dir = self.root.join(".update");
        delete_tree(&dir);
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not write to this folder ({}): {e}", u8p(&self.root)))?;
        let stop = |m: String| -> Result<PathBuf, String> {
            delete_tree(&dir);
            Err(m)
        };
        let room = sys::free_space(&self.root);
        if rel.size != 0 && room != 0 && room < rel.size * 4 {
            return stop(format!(
                "Not enough free space: the update needs about {} on this drive, and {} is free.",
                format_size(rel.size * 4),
                format_size(room)
            ));
        }
        let part = dir.join("release.zip.part");
        let zip = dir.join("release.zip");
        p.set_line(format!("Downloading {}", rel.asset));
        if let Err(f) = net::download(&rel.url, &part, rel.size, p) {
            if f.why == "cancelled" {
                return stop(f.why);
            }
            return stop(if f.status == 0 || f.why == "the download broke off" {
                "The download did not finish. Check your internet connection and try again. Nothing was changed.".into()
            } else {
                format!("The download failed: {}. Nothing was changed.", f.why)
            });
        }
        let got = fs::metadata(&part).map_or(0, |m| m.len());
        if rel.size != 0 && got != rel.size {
            return stop(format!(
                "The download did not finish or is the wrong size ({}, should be {}). Try again. Nothing was changed.",
                format_size(got),
                format_size(rel.size)
            ));
        }
        if rel.sha256.len() == 64 {
            p.set_line("Checking the download");
            p.set(0, got);
            let have = sha256_file(&part, Some(p));
            if p.cancelled() {
                return stop("cancelled".into());
            }
            if have != rel.sha256 {
                return stop(
                    "The download does not match GitHub's checksum. Nothing was changed.".into(),
                );
            }
        }
        if let Err(e) = fs::rename(&part, &zip) {
            return stop(format!("Could not keep the download: {e}"));
        }
        Ok(zip)
    }

    /// The release's parts into `fresh`, from a .zip or (Linux) a .tar.gz.
    fn unpack_release(&self, zip: &Path, fresh: &Path, p: &Progress) -> Result<(), String> {
        if read_bytes(zip, 2) == [0x1f, 0x8b] {
            return zipio::untar(zip, fresh, release_part, p);
        }
        let mut a = zipio::open(zip)?;
        let all = zipio::list(&mut a)?;
        let is_main = |s: &str| {
            let n = lower(s);
            if n.starts_with("builds/") || n.starts_with("nexus/builds/") {
                return true;
            }
            if cfg!(target_os = "macos") && n.starts_with(&format!("{}/", lower(LAUNCHER_FILE))) {
                return true;
            }
            !s.contains('/') && release_part(s) && n != "readme.txt" && n != lower(APHELION)
        };
        let mut base = String::new(); // the folder everything is packed in, if any
        for e in &all {
            if is_main(&e.name) {
                base.clear();
                break;
            }
            if let Some(s) = e.name.find('/')
                && is_main(&e.name[s + 1..])
            {
                base = e.name[..=s].to_string();
                break;
            }
        }
        let take: Vec<(&zipio::Entry, String)> = all
            .iter()
            .filter(|e| !e.is_dir && e.name.starts_with(&base))
            .map(|e| (e, e.name[base.len()..].to_string()))
            .filter(|(_, n)| release_part(n))
            .collect();
        let need: u64 = take.iter().map(|(e, _)| e.size).sum();
        let room = sys::free_space(&self.root);
        if room != 0 && room < need + (64 << 20) {
            return Err(format!(
                "it needs {} free on this drive, and {} is free",
                format_size(need),
                format_size(room)
            ));
        }
        p.set(0, need);
        for (e, n) in &take {
            p.set_line(format!("Unpacking {n}"));
            zipio::unpack_entry(&mut a, e, fresh, n, Some(p))?;
        }
        Ok(())
    }

    /// Unpacks the downloaded release, checks it, backs up the saves, then swaps the new builds,
    /// mods and launcher in. Ok((summary, restart)): restart = a new launcher is in place;
    /// start it and leave.
    pub fn install_release(
        &self,
        rel: &ReleaseInfo,
        p: &Progress,
    ) -> Result<(String, bool), String> {
        let dir = self.root.join(".update");
        let zip = dir.join("release.zip");
        let fresh = dir.join("new");
        let aside = dir.join("old");
        let stop = |m: String| -> Result<(String, bool), String> {
            delete_tree(&dir);
            Err(m)
        };
        let nexus_builds = self.root.join("nexus").join("builds");
        let running = || {
            sys::process_running_under(&self.builds_dir())
                || sys::process_running_under(&nexus_builds)
        };
        // The build tools are replaced too, and a build started from a terminal uses them.
        let building = || sys::process_running_under(&self.root.join("kit"));
        let being_built =
            "The game is being built. Let it finish or stop it, then install the update.";
        if running() {
            return stop("The game is running. Close it, then install the update.".into());
        }
        if building() {
            return stop(being_built.into());
        }

        // 1. Unpack beside everything.
        p.set_line("Unpacking the release");
        if let Err(r) = self.unpack_release(&zip, &fresh, p) {
            return stop(if r == "cancelled" {
                r
            } else {
                format!("The release could not be unpacked: {r}. Nothing was changed.")
            });
        }

        // 2. What came out: a build, a launcher, or it is not a release.
        p.set(0, 0);
        p.set_line("Checking the release");
        let new_builds = version_dirs(&fresh.join("builds"));
        let top_build = new_builds.iter().map(|b| b.0).max().unwrap_or(0);
        for (_, b) in &new_builds {
            if !looks_like_program(&b.join(GAME_EXE))
                && !looks_like_program(&b.join("ACIT_BCES00511.exe"))
            {
                return stop(format!(
                    "The release's build {} has no game program. Nothing was changed.",
                    name_of(b)
                ));
            }
        }
        let new_nexus = version_dirs(&fresh.join("nexus").join("builds"));
        let top_nexus = new_nexus.iter().map(|b| b.0).max().unwrap_or(0);
        for (_, b) in &new_nexus {
            if !looks_like_program(&b.join(OLD_NEXUS_EXE)) {
                return stop(format!(
                    "The release's Into the Nexus build {} has no game program. Nothing was changed.",
                    name_of(b)
                ));
            }
        }
        let mut new_launcher: Option<PathBuf> = None;
        if cfg!(target_os = "macos") {
            let app = fresh.join(LAUNCHER_FILE);
            if app.is_dir() {
                new_launcher = Some(app);
            }
        } else if cfg!(windows) {
            if let Ok(rd) = fs::read_dir(&fresh) {
                for f in rd.flatten() {
                    let path = f.path();
                    if f.file_type().is_ok_and(|t| t.is_file())
                        && !f.file_name().eq_ignore_ascii_case(APHELION)
                        && path
                            .extension()
                            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
                    {
                        new_launcher = Some(path);
                    }
                }
            }
        } else if fresh.join(LAUNCHER_FILE).is_file() {
            new_launcher = Some(fresh.join(LAUNCHER_FILE));
        }
        // The build tools: both or neither, and the command must be a program.
        let (new_command, new_kit) = (fresh.join(APHELION), fresh.join("kit"));
        let has_kit = new_kit.is_dir();
        if has_kit != new_command.is_file() || (has_kit && !looks_like_program(&new_command)) {
            return stop("The release's build tools aren't whole. Nothing was changed.".into());
        }
        if new_builds.is_empty() && new_nexus.is_empty() && new_launcher.is_none() && !has_kit {
            return stop(
                "That release holds no game build and no launcher. Nothing was changed.".into(),
            );
        }
        let bundle = sys::app_bundle_path();
        let me = if bundle.parent() == Some(self.root.as_path()) {
            bundle
        } else {
            self.root.join(LAUNCHER_FILE)
        };
        // The same launcher as this one: nothing to replace.
        if !cfg!(target_os = "macos")
            && let Some(nl) = &new_launcher
            && sha256_file(nl, None) == sha256_file(&me, None)
        {
            new_launcher = None;
        }
        if let Some(nl) = &new_launcher {
            let program = if cfg!(target_os = "macos") {
                nl.join(APP_PROGRAM)
            } else {
                nl.clone()
            };
            if !looks_like_program(&program) {
                return stop(
                    "The release's launcher is not a program. Nothing was changed.".into(),
                );
            }
            // The launcher in the zip must at least start here before it replaces this one.
            let code = self_test(&program, &fresh, p);
            if p.cancelled() {
                return stop("cancelled".into());
            }
            if code != 0 {
                return stop(format!(
                    "The release's new launcher did not start on this PC ({code}). Nothing was changed."
                ));
            }
        }

        // 3. The saves, first. No backup, no update.
        if p.cancelled() {
            return stop("cancelled".into());
        }
        if running() {
            return stop("The game is running. Close it, then install the update.".into());
        }
        if building() {
            return stop(being_built.into());
        }
        p.set_line("Backing up your saves");
        let made = match self.backup_saves("before-update") {
            Ok(m) => m,
            Err(r) => {
                return stop(format!(
                    "Backing up your saves failed, so nothing was installed: {r}"
                ));
            }
        };

        // 4. The swap. Past here Cancel does nothing.
        p.set_line("Installing");
        let _ = fs::create_dir_all(&aside);
        let mut sw = Swap {
            aside,
            nth: 0,
            moved: Vec::new(),
        };
        let mut ok = true;
        for (_, b) in &new_builds {
            ok = ok && sw.put(b, &self.builds_dir().join(name_of(b)), None);
        }
        for (_, b) in &new_nexus {
            ok = ok && sw.put(b, &nexus_builds.join(name_of(b)), None);
        }
        if let Ok(rd) = fs::read_dir(fresh.join("mods")) {
            for m in rd.flatten() {
                ok = ok && sw.put(&m.path(), &self.mods_dir().join(m.file_name()), None);
            }
        }
        if has_kit {
            ok = ok
                && sw.put(&new_kit, &self.root.join("kit"), None)
                && sw.put(&new_command, &self.root.join(APHELION), None);
        }
        if fresh.join("README.txt").exists() {
            ok = ok
                && sw.put(
                    &fresh.join("README.txt"),
                    &self.root.join("README.txt"),
                    None,
                );
        }
        let me_old = with_old(&me);
        if ok && let Some(nl) = &new_launcher {
            // A running program can be renamed but not deleted: this one goes aside beside
            // itself, and the next start deletes it. Only what an earlier update set aside.
            if cfg!(target_os = "macos") && is_old_launcher_app(&me_old) {
                let _ = fs::remove_dir_all(&me_old);
            } else {
                let _ = fs::remove_file(&me_old);
            }
            ok = sw.put(nl, &me, Some(me_old));
        }
        if !ok {
            sw.undo();
            return stop("A file could not be replaced (is something using this folder?), so your install was put back as it was.".into());
        }

        // 5. Keep the new build, the previous build, and the latest build for each disc and
        // game version.
        if top_build != 0 {
            self.set_current(top_build);
            let installed = self.builds();
            let before = installed
                .iter()
                .map(|b| b.version)
                .filter(|&v| v < top_build)
                .max()
                .unwrap_or(0);
            let mut has_newest = BTreeSet::new();
            for b in &installed {
                let mut keep = b.version == top_build
                    || b.version == before
                    || crate::build_step::local(b).is_some();
                for disc in self.prof.discs {
                    if b.dir.join(disc.exe).exists() && has_newest.insert((disc.id, b.update120)) {
                        keep = true;
                    }
                }
                if !keep {
                    delete_tree(&b.dir);
                }
            }
        }
        if top_nexus != 0 {
            // Into the Nexus: Play starts its newest build; the one before stays.
            let nb: Vec<_> = version_dirs(&nexus_builds)
                .into_iter()
                .filter(|(_, d)| name_of(d).starts_with('v') && d.join(OLD_NEXUS_EXE).exists())
                .collect();
            let before = nb
                .iter()
                .map(|b| b.0)
                .filter(|&v| v < top_nexus)
                .max()
                .unwrap_or(0);
            for (v, d) in &nb {
                if *v != top_nexus && *v != before {
                    delete_tree(d);
                }
            }
        }
        write_text_atomic(
            &self.builds_dir().join("release.txt"),
            &format!("{}\r\n", rel.tag),
        );
        let mut s = format!("{} is installed.", rel.name);
        if top_build != 0 {
            let _ = write!(s, " Play starts build v{top_build}.");
        }
        if top_nexus != 0 {
            let _ = write!(s, " Into the Nexus starts build v{top_nexus}.");
        }
        s += " Your saves, settings, shader caches and game were left as they were";
        s += &made.map_or_else(
            || ".".to_string(),
            |m| format!("; a save backup was made first ({}).", name_of(&m)),
        );
        delete_tree(&dir);
        Ok((s, new_launcher.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(compare_versions("v0.10", "0.9.1"), Ordering::Greater);
        assert_eq!(compare_versions("0.9.1", "v0.9"), Ordering::Greater);
        assert_eq!(compare_versions("v0.9", "0.9.0"), Ordering::Equal);
        assert_eq!(compare_versions("1.2", "v1.10"), Ordering::Less);
        assert_eq!(compare_versions("nightly", "0.1"), Ordering::Less);
        assert_eq!(compare_versions("0.1", "nightly"), Ordering::Greater);
        assert_eq!(compare_versions("", "x"), Ordering::Equal);
    }

    #[test]
    fn each_system_takes_its_own_release_file() {
        // The names package-macos and package-pc give them.
        for (file, os) in [
            ("aphelion-1.0.1-macos.zip", "macos"),
            ("aphelion-1.0.1-windows.zip", "windows"),
            ("aphelion-1.0.1-linux.tar.gz", "linux"),
        ] {
            for other in ["macos", "windows", "linux"] {
                assert_eq!(
                    release_asset_for(file, other),
                    os == other,
                    "{file} on {other}"
                );
            }
        }
        assert!(!release_asset_for("aphelion-1.0.1.apk", "linux"));
        assert!(!release_asset_for("sha256sums", "linux"));
    }

    #[test]
    fn program_magic() {
        assert!(looks_like_windows_program(b"MZ\x90\0"));
        assert!(!looks_like_windows_program(b"M"));
        assert!(looks_like_macos_program(&[0xCF, 0xFA, 0xED, 0xFE]));
        assert!(looks_like_macos_program(&[0xCA, 0xFE, 0xBA, 0xBE]));
        assert!(!looks_like_macos_program(b"\x7FELF"));
        assert!(!looks_like_macos_program(&[0xCF, 0xFA]));
    }

    #[test]
    fn release_parts() {
        assert!(release_part("README.txt"));
        assert!(release_part(APHELION));
        assert!(release_part("kit/bin/pipeline"));
        assert!(release_part("builds/v65/ACIT.exe"));
        assert!(release_part("builds/v65-u120/ACIT.exe"));
        assert!(release_part("nexus/builds/v3/RaCNexus.exe"));
        assert!(release_part("mods/dualsense_plus/mod.json"));
        assert!(!release_part("mods/loose.txt"));
        assert!(!release_part("builds/v65-u121/ACIT.exe"));
        assert!(!release_part("builds/vx/ACIT.exe"));
        assert!(!release_part("data/settings.txt"));
        assert!(!release_part("launcher.ini"));
        if cfg!(windows) {
            assert!(release_part("Aphelion Launcher.exe"));
        }
        if cfg!(target_os = "macos") {
            assert!(release_part("Aphelion.app/Contents/MacOS/Aphelion"));
            assert!(!release_part("Aphelion Launcher.exe"));
        }
    }

    #[test]
    fn notes_lose_markdown_and_length() {
        assert_eq!(
            plain_notes("## What's new\r\n\r\n\r\n- **Faster** `loads`\n"),
            "What's new\n\n- Faster loads"
        );
        let long = "word ".repeat(400);
        let n = plain_notes(&long);
        assert!(n.ends_with(" ...") && n.len() <= 905);
        assert_eq!(plain_notes(""), "");
        assert_eq!(
            plain_notes("The [install guide](https://a.b/c.md) and [**é**](x) f(a)[0] [x]("),
            "The install guide and é f(a)[0] [x]("
        );
    }
}
