//! Starting the game: checks, a save backup (unless off), the shader caches, and the game's
//! environment: every settings.txt value, enabled mods' settings over them, and what the
//! launcher sets itself (paths, log, mods, update 1.20).

use super::launcher_owned_key;
use crate::profile::LAUNCHER_VERSION;
use crate::settings_file::{line_key, same_key};
use crate::store::Store;
use crate::util::{lower, stamp_now, trim, u8p};
use aphelion_files::level_check;
use game_prep::upscalers;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Whether a game program has a feature: crates/engine/src/benchmark.rs keeps a marker text in it.
fn program_has(exe: &Path, marker: &[u8]) -> bool {
    let Ok(mut f) = File::open(exe) else {
        return false;
    };
    let mut buf = vec![0u8; 1 << 20];
    let mut chunk: Vec<u8> = Vec::new();
    loop {
        let n = match f.read(&mut buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => n,
        };
        chunk.extend_from_slice(&buf[..n]);
        if chunk.windows(marker.len()).any(|w| w == marker) {
            return true;
        }
        let keep = marker.len().saturating_sub(1).min(chunk.len());
        chunk.drain(..chunk.len() - keep);
    }
}

fn fwd(p: &Path) -> String {
    u8p(p).replace('\\', "/")
}

/// Sets `k` in the environment, replacing any name that differs only in case.
fn set_ci(set: &mut BTreeMap<String, String>, k: &str, v: String) {
    set.retain(|x, _| !same_key(x, k));
    set.insert(k.to_string(), v);
}

/// Whether Play takes the older-processor program that a Windows release's build has beside the
/// standard one. `setting`: `APH_GAME_BUILD`, lower case. A build made here has one program,
/// made for this processor; the game's own check still stops one copied from another computer.
fn older_program(made_here: bool, setting: &str, avx2: bool) -> bool {
    !made_here && (setting == "compat" || (setting != "standard" && !avx2))
}

/// Whether Linux refuses a release's build, all of which need AVX2. One made here starts.
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code, reason = "only Linux x86-64 checks the CPU here")
)]
const fn too_old(made_here: bool, avx2: bool, skip: bool) -> bool {
    !made_here && !avx2 && !skip
}

/// The game's rule for `APH_SKIP_CPU_CHECK` (`crates/engine` `cpu_check.rs`): set and not empty.
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    allow(dead_code, reason = "only Linux x86-64 checks the CPU here")
)]
fn skip_cpu_check(set: &BTreeMap<String, String>) -> bool {
    set.iter()
        .find(|(k, _)| same_key(k, "APH_SKIP_CPU_CHECK"))
        .map_or_else(
            || std::env::var_os("APH_SKIP_CPU_CHECK").is_some_and(|v| !v.is_empty()),
            |(_, v)| !v.is_empty(),
        )
}

fn has_ci(set: &BTreeMap<String, String>, k: &str) -> bool {
    set.keys().any(|x| same_key(x, k))
}

/// Save sync for the game's Saves page (`crates/engine` `savesync_menu.rs`), as `aphelion play`
/// sets it: without these folders the page can't pair or sync. A name already in `set`
/// (settings.txt) stays.
fn sync_folders(set: &mut BTreeMap<String, String>, saves: &Path, data: &Path) {
    for (k, folder) in [
        ("APH_SAVESYNC_SAVEDATA", saves.to_path_buf()),
        ("APH_SAVESYNC_HOME", data.join("sync")),
        ("APH_SAVESYNC_BACKUPS", data.join("save-backups")),
    ] {
        if !has_ci(set, k) {
            set.insert(k.into(), u8p(&folder));
        }
    }
}

const NO_BENCHMARK: &str = "has no benchmark mode, and would play from your own saves. Install the latest release to run the benchmark.";

impl Store {
    /// The game, ready to start (or, `prepare`, the shader prepare: no window, no game, every pipeline
    /// in data/cache/pipelinelist.bin built on all cores, then it exits; Windows only).
    pub(crate) fn command(&mut self, prepare: bool, benchmark: bool) -> Result<Command, String> {
        self.reload();
        let g = self.game();
        if !g.ok {
            return Err(format!("The game is not ready: {}", g.status));
        }
        let u120 = self.plays_update_for(&g.title_id);
        let b = self.build_for_id(u120, &g.title_id);
        if b.version == 0 {
            return Err("The game isn't built yet. Set up builds it.".into());
        }
        let _ = fs::create_dir_all(self.hdd());
        let _ = fs::create_dir_all(self.cache());
        let _ = fs::create_dir_all(self.logs()); // the checks below write there
        if !prepare && g.title_id == aphelion_games::ACIT.title_id() {
            self.check_levels(&g.root)?;
        }
        if u120 {
            self.prepare_update_hdd()
                .map_err(|r| format!("Could not set up update 1.20: {r}"))?;
        }
        let eboot = if u120 {
            self.update_elf()
        } else {
            self.elf_for(&g.root)
        };
        self.seed_caches(&b); // a prepare too: a new build's shipped pipelines are built as well
        // A benchmark plays from a copy of the saves: nothing to back up.
        if !prepare && !benchmark && self.ini.get_or("backup_on_play", "1") != "0" {
            // A backup that can't be made must not keep the game from starting (GitHub #5);
            // the reason goes to logs/backup_failed.txt.
            if let Err(r) = self.backup_saves("play")
                && let Ok(mut f) = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.logs().join("backup_failed.txt"))
            {
                let _ = write!(f, "{}  backup on Play failed: {r}\r\n", stamp_now());
            }
        }
        if !prepare {
            self.rotate_log();
        }

        // settings.txt as environment (the game's own reading of it does the same).
        let mut set: BTreeMap<String, String> = BTreeMap::new();
        for l in &self.settings.lines {
            if let Some((k, v, false)) = line_key(l)
                && !same_key(&k, "GAME")
                && !launcher_owned_key(&k)
            {
                set.insert(k, v);
            }
        }
        // Enabled mods' "settings", over settings.txt; the first in the list wins.
        let all = self.mods();
        let enabled = self.enabled_mods();
        let on = || {
            enabled
                .iter()
                .filter_map(|id| all.iter().find(|m| &m.id == id && m.problem.is_empty()))
        };
        for m in on().collect::<Vec<_>>().into_iter().rev() {
            for (k, v) in &m.settings {
                set_ci(&mut set, k, v.clone());
            }
        }
        if !has_ci(&set, "APH_BIND_R2") {
            set.insert("APH_BIND_R2".into(), "Right Shift".into());
        }
        if !has_ci(&set, "APH_BIND_L3") {
            set.insert("APH_BIND_L3".into(), "Left Shift,V".into());
        }
        let cache = self.cache();
        let own = [
            ("APH_SETTINGS_FILE", u8p(&self.settings.path)),
            ("PS3_VFS_ROOT", u8p(&g.root)),
            (
                "PS3_HDD0_ROOT",
                u8p(&if u120 { self.hdd_update() } else { self.hdd() }),
            ),
            (
                "PS3_HDD0_HOME_ROOT",
                if u120 {
                    u8p(&self.hdd().join("home"))
                } else {
                    String::new()
                },
            ),
            (
                "PS3_UPDATE_PARAM_SFO",
                if u120 {
                    u8p(&self.hdd_update().join(format!(
                        "{}/PARAM.SFO",
                        aphelion_games::ACIT_UPDATE.install_dir
                    )))
                } else {
                    String::new()
                },
            ),
            ("RSX_SHADER_CACHE", u8p(&cache.join("shadercache.bin"))),
            ("RSX_PIPELINE_CACHE", u8p(&cache.join("pipelinecache.bin"))),
            ("RSX_PIPELINE_LIST", u8p(&cache.join("pipelinelist.bin"))),
            (
                "APH_LOG_FILE",
                u8p(&if prepare {
                    self.prepare_log()
                } else {
                    self.log()
                }),
            ),
        ];
        for (k, v) in own {
            set.insert(k.into(), v);
        }
        // Without this the cache is in the game's folder, which may be the player's.
        let hdd1 = self.cache_disk(&g.root);
        if hdd1 != g.root && !has_ci(&set, "PS3_HDD1_ROOT") {
            let _ = fs::create_dir_all(&hdd1);
            set.insert("PS3_HDD1_ROOT".into(), u8p(&hdd1));
        }
        if prepare {
            set.insert("APH_PREPARE".into(), "1".into());
            set.insert("APH_PREPARE_TAG".into(), b.shader_tag());
            let _ = fs::remove_file(cache.join("shaders.progress"));
        }
        set.insert("APH_LAUNCHER".into(), "1".into());
        // Neither a prepare nor a benchmark (which plays from a copy) syncs the player's saves.
        // The launcher syncs the other games' (save_sync.rs).
        if !prepare && !benchmark && self.prof.syncs_itself() {
            sync_folders(&mut set, &self.saves(), &self.data());
        }
        if benchmark {
            // Each run its own result file, so a second game window never overwrites the one
            // this launch shows.
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            self.bench_result = self.data().join(format!("benchmark-{nanos}.txt"));
            set.insert("APH_BENCHMARK".into(), "1".into());
            set.insert("APH_BENCHMARK_RESULT".into(), u8p(&self.bench_result));
        }
        set.insert("APH_GAME_VERSION".into(), LAUNCHER_VERSION.into()); // code mods' game_version
        let files: Vec<String> = on()
            .filter(|m| m.has_files)
            .map(|m| fwd(&m.dir.join("files")))
            .collect();
        if !files.is_empty() {
            set.insert("APH_MODS".into(), files.join(";"));
        }
        // Code mods, highest priority first: id|code|folder;... (the game starts them the other
        // way round, so the first one's hooks wrap the rest). APH_CODE_MODS_OFF=1 is safe mode.
        let code: Vec<String> = on()
            .filter_map(|m| {
                m.code
                    .as_ref()
                    .map(|c| format!("{}|{c}|{}", m.id, fwd(&m.dir)))
            })
            .collect();
        if !code.is_empty() {
            set.insert("APH_CODE_MODS".into(), code.join(";"));
        }

        if prepare && !cfg!(windows) {
            return Err("Preparing shaders is not available on this system yet.".into());
        }
        let exe = if cfg!(windows) {
            // APH_GAME_BUILD (Settings > Performance > Game build): "standard", "compat", or
            // unset = by this processor. The older-processor program sits beside the standard
            // one in the same folder.
            let gb = lower(trim(&self.settings.get("APH_GAME_BUILD")));
            let compat = older_program(b.made_here(), &gb, crate::sys::cpu_has_avx2());
            let prog = self.prof.program(&g.title_id, compat);
            let exe = b.dir.join(prog);
            if !exe.exists() {
                return Err(if !compat {
                    format!(
                        "Build v{} has no program for this disc ({}: {prog}).",
                        b.version, g.title_id
                    )
                } else if gb == "compat" {
                    format!(
                        "Build v{} has no older-processor version ({prog}), which settings.txt asks for. Use Settings > Reset game settings, or build the game again.",
                        b.version
                    )
                } else {
                    format!(
                        "This PC's processor has no AVX2, and build v{} has no version for older processors ({prog}). Install a release that includes one.",
                        b.version
                    )
                });
            }
            exe
        } else {
            // A release's Linux x86_64 build needs AVX2 and has no older-processor version (it
            // would stop at its own start-up check).
            // APH_SKIP_CPU_CHECK (set and not empty, in settings.txt or the launcher's own
            // environment, both of which the game gets) skips it as the game's own check does:
            // translators such as Rosetta run AVX2 without reporting it.
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            if too_old(
                b.made_here(),
                crate::sys::cpu_has_avx2(),
                skip_cpu_check(&set),
            ) {
                return Err("This PC's processor has no AVX2, FMA and BMI2 (Intel Haswell from 2013 or newer, AMD Ryzen or newer), which the game needs on Linux. To try anyway (for example under a translator that runs AVX2 without reporting it), set APH_SKIP_CPU_CHECK=1 in settings.txt.".into());
            }
            // The macOS and Linux builds: the Vulkan loader and MoltenVK beside the build
            // (builds/vNN/lib), unless settings.txt names others.
            let lib = b.dir.join("lib");
            if !has_ci(&set, "PS3RECOMP_VULKAN_LIBRARY") && lib.join("libvulkan.1.dylib").exists() {
                set.insert(
                    "PS3RECOMP_VULKAN_LIBRARY".into(),
                    u8p(&lib.join("libvulkan.1.dylib")),
                );
            }
            if !has_ci(&set, "VK_DRIVER_FILES") && lib.join("MoltenVK_icd.json").exists() {
                set.insert(
                    "VK_DRIVER_FILES".into(),
                    u8p(&lib.join("MoltenVK_icd.json")),
                );
            }
            b.dir.join(self.prof.discs[0].exe)
        };
        // The maker's upscaler the player chose. The files are given by the launcher alone, never by a mod.
        for k in ["PH_UPSCALER", "PH_DLSS", "PH_XESS", "PH_FSR"] {
            set.retain(|s, _| !same_key(s, k));
        }
        let wanted = aphelion_settings::release_value(
            upscalers::KEY,
            set.get(upscalers::KEY).map(String::as_str),
        );
        if !prepare
            && let Some(told) = wanted
                .and_then(upscalers::of)
                .and_then(|u| u.told(&b.dir, &self.data()))
        {
            set.extend(told.map(|(k, v)| (k.to_string(), u8p(&v))));
        }
        if benchmark {
            if !program_has(&exe, b"APH-FEATURE:benchmark-2") {
                return Err(format!("Build v{} {NO_BENCHMARK}", b.version));
            }
            // A result from an earlier run is never shown as this one.
            let _ = fs::remove_file(&self.bench_result);
        }
        // An older build writes log.txt beside itself: clear the last one so a stale file is
        // never taken for this session's.
        if !prepare {
            let _ = fs::remove_file(b.dir.join("log.txt"));
            self.launched_dir.clone_from(&b.dir);
        }
        crate::sys::clear_quarantine(&b.dir);

        let mut c = Command::new(&exe);
        c.arg(&eboot).current_dir(&b.dir).stdin(Stdio::null());
        for (k, _) in std::env::vars_os() {
            if set.keys().any(|s| same_key(s, &k.to_string_lossy())) {
                c.env_remove(&k);
            }
        }
        c.envs(&set);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // The prepare uses every core: below normal, so the PC stays usable while it runs.
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
            if prepare {
                c.creation_flags(BELOW_NORMAL_PRIORITY_CLASS);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // The game writes its output to stdout: into data/log.txt. Its own process group,
            // so stopping it takes everything it started.
            let log = File::create(self.log()).map_err(|e| {
                format!("Could not start {} (cannot write the log: {e}).", u8p(&exe))
            })?;
            let err = log
                .try_clone()
                .map_err(|e| format!("Could not start {} ({e}).", u8p(&exe)))?;
            c.stdout(log).stderr(err).process_group(0);
        }
        Ok(c)
    }

    /// Starts what [`Self::command`] made ready.
    pub fn launch(&mut self, prepare: bool, benchmark: bool) -> Result<Child, String> {
        let mut c = self.command(prepare, benchmark)?;
        // The game keeps this open, so a launcher opened later knows it still runs. Without it
        // (a folder that can't be written) the game starts all the same.
        let _held = (!prepare).then(|| crate::playing::hold(&self.playing_lock(), &mut c).ok());
        // After that: another launcher that is open sends what is due as long as no game runs.
        if !prepare && !benchmark {
            crate::save_sync::game_starts(self);
        }
        c.spawn()
            .map_err(|e| format!("Could not start {} ({e}).", u8p(Path::new(c.get_program()))))
    }

    /// After the game ends: a build that wrote log.txt beside its program (v65 and older) has
    /// it moved to data/log.txt.
    pub fn collect_log(&mut self) {
        if self.launched_dir.as_os_str().is_empty() {
            return;
        }
        let old = self.launched_dir.join("log.txt");
        if fs::metadata(&old).is_ok_and(|m| m.len() > 0) {
            let _ = fs::remove_file(self.log());
            if fs::rename(&old, self.log()).is_err() {
                let _ = fs::copy(&old, self.log());
            }
        }
        self.launched_dir.clear();
    }
}

impl Store {
    /// Every level's `level_cached.psarc` checked before Play, a damaged one rebuilt from the
    /// imported image (`aphelion_files::level_check`, the same check as `aphelion play` and
    /// Android). A damaged archive used to boot and then hang at that level's load (a `RACiT`
    /// player's Vela Sector, err -139). What it did goes to logs/levels.txt.
    /// Its first run on a game reads all of the archives, 2.8 GB, so the import and the build do it
    /// beside the window; Play then only looks at their headers.
    /// A folder of the player's is only read: nothing is rebuilt there, and what was checked is
    /// noted in data/.
    pub fn check_levels(&self, root: &Path) -> Result<(), String> {
        let mut lines = Vec::new();
        let own = root.join(level_check::STAMPS);
        let (record, mut source) = if self.in_place(root) {
            let record = self.level_record();
            // Earlier versions noted it in the folder: that saves reading 2.8 GB again.
            if !record.exists()
                && let Ok(d) = fs::read(&own)
            {
                let _ = fs::write(&record, d);
            }
            (record, None)
        } else {
            (own, level_check::recorded(root))
        };
        let result = level_check::check_levels_with(
            root,
            &record,
            &self.cache_disk(root),
            self.prof.game.levels,
            source
                .as_mut()
                .map(|s| s as &mut dyn level_check::RepairSource),
            &mut |l| lines.push(l.to_owned()),
        );
        if let Ok(r) = &result {
            lines.extend(r.warnings.iter().map(|w| {
                format!("[levels] {w}: not the disc's copy; import your disc image again if this level misbehaves")
            }));
        }
        if !lines.is_empty()
            && let Ok(mut f) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.logs().join("levels.txt"))
        {
            for l in &lines {
                let _ = write!(f, "{}  {l}\r\n", stamp_now());
            }
        }
        result.map(|_| ()).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_skip_the_cpu_check_only_when_set_and_not_empty() {
        let mut set = BTreeMap::new();
        set.insert("aph_skip_cpu_check".to_string(), "1".to_string());
        assert!(skip_cpu_check(&set));
        set.insert("aph_skip_cpu_check".to_string(), String::new());
        assert!(!skip_cpu_check(&set));
    }

    #[test]
    fn the_game_gets_the_folders_its_saves_page_needs() {
        let mut set = BTreeMap::new();
        set.insert("aph_savesync_home".to_string(), "mine".to_string());
        let data = Path::new("data");
        sync_folders(&mut set, Path::new("saves"), data);
        assert_eq!(set["APH_SAVESYNC_SAVEDATA"], "saves");
        assert_eq!(set["APH_SAVESYNC_BACKUPS"], u8p(&data.join("save-backups")));
        // The player's own choice stays, whatever its case.
        assert_eq!(set["aph_savesync_home"], "mine");
        assert!(!set.contains_key("APH_SAVESYNC_HOME"));
    }

    #[test]
    fn windows_starts_the_one_program_of_a_build_made_here() {
        // Without AVX2, and with an old release's setting left in settings.txt.
        assert!(!older_program(true, "", false));
        assert!(!older_program(true, "compat", true));
        // A release's build keeps its two programs.
        assert!(older_program(false, "", false));
        assert!(older_program(false, "compat", true));
        assert!(!older_program(false, "standard", false));
        assert!(!older_program(false, "", true));
    }

    #[test]
    fn linux_starts_a_build_made_here_without_avx2() {
        assert!(!too_old(true, false, false));
        assert!(too_old(false, false, false));
        assert!(!too_old(false, false, true), "the player skips the check");
        assert!(!too_old(false, true, false));
    }

    #[test]
    fn a_build_made_here_is_known_by_its_number() {
        let b = |version| crate::store::BuildInfo {
            version,
            ..Default::default()
        };
        assert!(b(200).made_here() && b(201).made_here());
        assert!(!b(65).made_here() && !b(0).made_here());
    }

    #[test]
    fn finds_a_marker_across_reads() {
        let p = std::env::temp_dir().join(format!("aph-marker-{}", std::process::id()));
        let mut d = vec![0u8; (1 << 20) - 5];
        d.extend_from_slice(b"APH-FEATURE:benchmark-2");
        fs::write(&p, &d).unwrap();
        assert!(program_has(&p, b"APH-FEATURE:benchmark-2"));
        assert!(!program_has(&p, b"APH-FEATURE:benchmark-3"));
        fs::remove_file(&p).unwrap();
    }
}
