//! release: one command from a commit to the public release page, for every platform.
//!
//! ```text
//! release X.Y.Z                       check, build and put the files on the private draft
//! release X.Y.Z --only windows,linux  the same for some platforms, on the computer that makes them
//! release X.Y.Z --test                try this computer's file as a new player, up to playing
//! release X.Y.Z --tested macos="..."  what was tried with exactly those files, and passed
//! release X.Y.Z --status              what is there and what is missing
//! release X.Y.Z --publish             the source, the page and a signed-out download of it all
//! ```
//!
//! Every step can be run again: a platform already built from the commit is not built twice, a file
//! already on the draft is not sent twice. Only `--publish` makes anything public, and it refuses
//! while a platform is missing, was built from another commit, was not tested, or changed since.
//!
//! The commit is the tip of `release/X.Y.Z` on GitHub (`--commit` names another). Builds are
//! `release-artifacts`' and the public source `publish-release`'s. Each platform leaves a record
//! (commit, checksums, what was tested) beside its files on the draft, so several computers can each
//! make their part; publishing takes the records off again.
//!
//! Files, logs and records are under `~/Library/Caches/aphelion-release/X.Y.Z/` (elsewhere
//! `~/.cache/aphelion-release/X.Y.Z/`; `APH_RELEASE_DIR` names another folder for all versions).
//! The snapshot script and the personal-detail patterns are `snapshot.sh` and `patterns.txt` in
//! `~/.config/aphelion-release/`, outside the repository.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use acit_lift::Result;
use acit_lift::package::{output, run};
use acit_lift::release::{
    PLATFORMS, VERSION_FILES, files_of, left_out, sha256, wrong_notes, wrong_version,
};
use serde::{Deserialize, Serialize};

const USAGE: &str = "usage: release X.Y.Z [--commit REV] [--only LIST] | [--test] | \
[--tested PLATFORM=TEXT]... | [--status] | [--publish]";

const PRIVATE: &str = "petralithic/aphelion-private";
const PUBLIC: &str = "petralithic/aphelion";
/// The branch finished work is merged into.
const MERGED: &str = "origin/main";
/// Kept free on the disk, and what a build of every platform takes, in GiB.
const FREE: u64 = 100 + 12;
/// The same where the kept build folder is there already: 1.1.0's took 4 more.
const FREE_AGAIN: u64 = 100 + 5;

/// One platform's files: what they were built from and what was tried with them.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
struct Record {
    commit: String,
    /// The SHA-256 of each file.
    files: BTreeMap<String, String>,
    /// What was tried with exactly these files, and passed.
    tested: Option<String>,
}

enum Do {
    Build,
    Test,
    Tested(Vec<(String, String)>),
    Status,
    Publish,
}

struct Opts {
    version: String,
    commit: Option<String>,
    only: Vec<String>,
    what: Do,
}

fn parse(args: impl Iterator<Item = String>) -> Result<Opts> {
    let mut o = Opts {
        version: String::new(),
        commit: None,
        only: PLATFORMS.iter().map(ToString::to_string).collect(),
        what: Do::Build,
    };
    let mut tested = Vec::new();
    let known = |p: &str| {
        PLATFORMS
            .contains(&p)
            .then(|| p.to_string())
            .ok_or_else(|| format!("unknown platform {p} (one of {})", PLATFORMS.join(", ")))
    };
    let mut it = args;
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .ok_or_else(|| format!("{a} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--commit" => o.commit = Some(val()?),
            "--only" => {
                o.only = val()?
                    .split(',')
                    .map(|p| known(p.trim()))
                    .collect::<Result<_>>()?
            }
            "--tested" => {
                let v = val()?;
                let (p, t) = v.split_once('=').ok_or("--tested takes PLATFORM=TEXT")?;
                if t.trim().is_empty() {
                    return Err("--tested: say what was tried".into());
                }
                tested.push((known(p)?, t.trim().to_string()));
            }
            "--test" => o.what = Do::Test,
            "--status" => o.what = Do::Status,
            "--publish" => o.what = Do::Publish,
            _ if a.starts_with('-') || !o.version.is_empty() => return Err(USAGE.into()),
            _ => o.version = a,
        }
    }
    let numbers: Vec<&str> = o.version.split('.').collect();
    if numbers.len() != 3 || numbers.iter().any(|n| n.parse::<u32>().is_err()) {
        return Err(USAGE.into());
    }
    if !tested.is_empty() {
        if !matches!(o.what, Do::Build) {
            return Err("--tested is a step of its own".into());
        }
        o.what = Do::Tested(tested);
    }
    Ok(o)
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| "no home folder".into())
}

fn write(p: &Path, text: &str) -> Result<()> {
    fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))
}

/// Runs `c` with its output in `log`; a failure names the log and shows its end.
fn logged(log: &Path, c: &mut Command) -> Result<()> {
    let at = |e: io::Error| format!("{}: {e}", log.display());
    let f = File::create(log).map_err(at)?;
    let status = c
        .stdout(f.try_clone().map_err(at)?)
        .stderr(f)
        .status()
        .map_err(|e| format!("{}: {e}", c.get_program().display()))?;
    if status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&fs::read(log).unwrap_or_default()).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    Err(format!(
        "{status}. The log is {}, and ends:\n{}",
        log.display(),
        lines[lines.len().saturating_sub(8)..].join("\n")
    ))
}

/// What is on GitHub under this version's tag, a draft included.
struct Page {
    id: u64,
    draft: bool,
    /// Each file's name, id and SHA-256.
    assets: BTreeMap<String, (u64, String)>,
}

fn page(tag: &str) -> Result<Option<Page>> {
    let text =
        output(Command::new("gh").args(["api", &format!("repos/{PUBLIC}/releases?per_page=100")]))?;
    pages(&text, tag)
}

fn pages(text: &str, tag: &str) -> Result<Option<Page>> {
    let all: Vec<serde_json::Value> = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let mut mine = all.iter().filter(|r| r["tag_name"] == tag);
    let Some(r) = mine.next() else {
        return Ok(None);
    };
    if mine.next().is_some() {
        return Err(format!(
            "GitHub has more than one page for {tag}: delete the wrong draft first"
        ));
    }
    let assets = r["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let sum = a["digest"].as_str()?.strip_prefix("sha256:")?;
            Some((
                a["name"].as_str()?.to_string(),
                (a["id"].as_u64()?, sum.to_string()),
            ))
        });
    Ok(Some(Page {
        id: r["id"].as_u64().ok_or("a release without an id")?,
        draft: r["draft"] == true,
        assets: assets.collect(),
    }))
}

/// Why this can't be published yet: each platform's record against the files on the draft.
fn blockers(
    records: &BTreeMap<String, Record>,
    page: &BTreeMap<String, (u64, String)>,
    commit: &str,
    v: &str,
) -> Vec<String> {
    let mut bad = Vec::new();
    for p in PLATFORMS {
        let Some(r) = records.get(*p) else {
            bad.push(format!(
                "{p}: not built (every platform is released together)"
            ));
            continue;
        };
        if r.commit != commit {
            bad.push(format!(
                "{p}: built from {}, not {}",
                short(&r.commit),
                short(commit)
            ));
        }
        if r.tested.is_none() {
            bad.push(format!("{p}: not tested"));
        }
        for f in files_of(p, v) {
            match (page.get(&f), r.files.get(&f)) {
                (Some((_, there)), Some(built)) if there == built => {}
                (Some(_), _) => bad.push(format!(
                    "{f}: the draft's file is not the one that was built"
                )),
                (None, _) => bad.push(format!("{f}: not on the draft")),
            }
        }
    }
    bad
}

fn short(c: &str) -> &str {
    &c[..12.min(c.len())]
}

fn record_name(platform: &str) -> String {
    format!("record-{platform}.json")
}

struct Release {
    v: String,
    tag: String,
    commit: String,
    repo: PathBuf,
    /// Files, logs and records.
    dir: PathBuf,
}

impl Release {
    fn new(o: &Opts) -> Result<Self> {
        run(Command::new("gh")
            .args(["auth", "status"])
            .stdout(std::process::Stdio::null()))
        .map_err(|_| "gh is not signed in to GitHub: run gh auth login")?;
        for r in [PRIVATE, PUBLIC] {
            let q = [
                "repo",
                "view",
                r,
                "--json",
                "viewerPermission",
                "-q",
                ".viewerPermission",
            ];
            let may = output(Command::new("gh").args(q))?;
            if !["ADMIN", "MAINTAIN", "WRITE"].contains(&may.trim()) {
                return Err(format!("this GitHub account can't write to {r}"));
            }
        }
        let repo: PathBuf = output(Command::new("git").args(["rev-parse", "--show-toplevel"]))?
            .trim()
            .into();
        let v = o.version.clone();
        let mut this = Self {
            tag: format!("v{v}"),
            commit: String::new(),
            dir: match std::env::var_os("APH_RELEASE_DIR") {
                Some(d) => PathBuf::from(d),
                None if cfg!(target_os = "macos") => {
                    home()?.join("Library/Caches/aphelion-release")
                }
                None => home()?.join(".cache/aphelion-release"),
            }
            .join(&v),
            repo,
            v,
        };
        run(this.git().args(["fetch", "-q", "origin"]))?;
        let rev = o
            .commit
            .clone()
            .unwrap_or_else(|| format!("origin/release/{}", this.v));
        this.commit =
            output(
                this.git()
                    .args(["rev-parse", "--verify", &format!("{rev}^{{commit}}")]),
            )
            .map_err(|_| {
                format!("no commit {rev}: push the release branch, or name one with --commit")
            })?
            .trim()
            .into();
        for d in ["files", "logs", "records"] {
            fs::create_dir_all(this.dir.join(d)).map_err(|e| e.to_string())?;
        }
        Ok(this)
    }

    fn git(&self) -> Command {
        let mut c = Command::new("git");
        c.arg("-C").arg(&self.repo);
        c
    }

    fn show(&self, file: &str) -> Result<String> {
        output(
            self.git()
                .args(["show", &format!("{}:{file}", self.commit)]),
        )
    }

    fn notes(&self) -> String {
        format!("docs/RELEASE-NOTES-{}.md", self.v)
    }

    /// A tool of this package, from the same build as this one.
    fn tool(name: &str) -> Result<Command> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let p = me.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if p.is_file() {
            return Ok(Command::new(p));
        }
        Err(format!(
            "{} is missing: build every bin of acit-lift (cargo build --release --bins)",
            p.display()
        ))
    }

    fn private_file(name: &str) -> Result<PathBuf> {
        let p = home()?.join(".config/aphelion-release").join(name);
        if p.is_file() {
            Ok(p)
        } else {
            Err(format!("{} is missing", p.display()))
        }
    }

    /// The disc's files and update 1.20, which the Android app's program is made from.
    fn game_data() -> Result<PathBuf> {
        Self::private_file("game-data/update/EBOOT.ELF")?;
        Ok(home()?.join(".config/aphelion-release/game-data"))
    }

    /// Everything that can be known to be wrong before an hour of building.
    fn check(&self) -> Result<()> {
        let mut bad = Vec::new();
        for (file, key) in VERSION_FILES {
            bad.extend(wrong_version(file, key, &self.show(file)?, &self.v));
        }
        match self.show(&self.notes()) {
            Ok(n) => bad.extend(wrong_notes(&n, &self.v)),
            Err(_) => bad.push(format!("{} is missing", self.notes())),
        }
        if bad.is_empty() {
            Ok(())
        } else {
            Err(bad.join("\n"))
        }
    }

    /// What is merged and not in this release, so nothing the notes promise is forgotten.
    fn print_left_out(&self) -> Result<()> {
        let base = output(self.git().args(["merge-base", MERGED, &self.commit]))?;
        let log = |to: &str, format: &str| {
            output(
                self.git()
                    .args(["log", format, &format!("{}..{to}", base.trim())]),
            )
        };
        let (merged, ours) = (
            log(MERGED, "--format=%s")?,
            log(&self.commit, "--format=%B")?,
        );
        let out = left_out(&merged, &ours);
        if !out.is_empty() {
            println!("merged, but not in {} ({}):", self.v, out.len());
            out.iter().for_each(|l| println!("  {l}"));
        }
        Ok(())
    }

    fn enough_space(&self) -> Result<()> {
        if cfg!(windows) {
            return Ok(());
        }
        let df = output(Command::new("df").arg("-Pk").arg(&self.dir))?;
        let free = df
            .lines()
            .nth(1)
            .and_then(|l| l.split_whitespace().nth(3))
            .and_then(|k| k.parse::<u64>().ok())
            .ok_or("df says nothing about the free space")?
            >> 20;
        // In the main checkout, whichever worktree this runs in.
        let git =
            output(
                self.git()
                    .args(["rev-parse", "--path-format=absolute", "--git-common-dir"]),
            )?;
        let kept = Path::new(git.trim()).with_file_name(".worktrees/release/target");
        let need = if kept.is_dir() { FREE_AGAIN } else { FREE };
        if free < need {
            return Err(format!(
                "{free} GiB free, and a release needs {need}: clean up first"
            ));
        }
        Ok(())
    }

    fn record_path(&self, p: &str) -> PathBuf {
        self.dir.join("records").join(record_name(p))
    }

    fn local_record(&self, p: &str) -> Option<Record> {
        serde_json::from_slice(&fs::read(self.record_path(p)).ok()?).ok()
    }

    fn save(&self, p: &str, r: &Record) -> Result<()> {
        write(
            &self.record_path(p),
            &serde_json::to_string_pretty(r).map_err(|e| e.to_string())?,
        )
    }

    /// The files in this computer's folder are the ones `r` was written for.
    fn unchanged(&self, r: &Record) -> bool {
        r.files
            .iter()
            .all(|(f, sum)| sha256(&self.dir.join("files").join(f)).is_ok_and(|s| s == *sum))
    }

    fn build(&self, only: &[String]) -> Result<()> {
        self.check()?;
        self.print_left_out()?;
        let need: Vec<&str> = only
            .iter()
            .map(String::as_str)
            .filter(|p| {
                self.local_record(p)
                    .is_none_or(|r| r.commit != self.commit || !self.unchanged(&r))
            })
            .collect();
        if need.is_empty() {
            println!("built already: {}", only.join(", "));
        } else {
            self.enough_space()?;
            println!("building {} from {}", need.join(", "), short(&self.commit));
            // One at a time, each with its record, so a failed one costs the others nothing. Windows
            // and Linux take their Android part from the Mac's.
            for p in PLATFORMS.iter().filter(|p| need.contains(p)) {
                let mut build = Self::tool("release-artifacts")?;
                if *p == "android" {
                    build.arg("--game-data").arg(Self::game_data()?);
                }
                logged(
                    &self.dir.join(format!("logs/build-{p}.log")),
                    build
                        .arg(&self.commit)
                        .args(["--only", p])
                        .arg("--out")
                        .arg(self.dir.join("files"))
                        .arg("--patterns")
                        .arg(Self::private_file("patterns.txt")?)
                        .current_dir(&self.repo),
                )?;
                let mut files = BTreeMap::new();
                for f in files_of(p, &self.v) {
                    let sum = sha256(&self.dir.join("files").join(&f))?;
                    println!("  {f}  {}", short(&sum));
                    files.insert(f, sum);
                }
                self.save(
                    p,
                    &Record {
                        commit: self.commit.clone(),
                        files,
                        tested: None,
                    },
                )?;
            }
        }
        self.upload(only)
    }

    /// The page, made as a draft when there is none.
    fn draft(&self) -> Result<Page> {
        if let Some(p) = page(&self.tag)? {
            return if p.draft {
                Ok(p)
            } else {
                Err(format!("{} is published already", self.v))
            };
        }
        let notes = self.dir.join("notes.md");
        write(&notes, &self.show(&self.notes())?)?;
        run(Command::new("gh")
            .args([
                "release", "create", &self.tag, "-R", PUBLIC, "--draft", "--title",
            ])
            .arg(format!("Aphelion {}", self.v))
            .arg("--notes-file")
            .arg(&notes))?;
        // The list is a little behind what was just made.
        for _ in 0..10 {
            if let Some(p) = page(&self.tag)? {
                return Ok(p);
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
        Err("the draft was made, but GitHub doesn't list it: run this again".into())
    }

    /// The files and records of `only` onto the draft, and a look at what arrived.
    fn upload(&self, only: &[String]) -> Result<()> {
        let there = self.draft()?.assets;
        let mut want = BTreeMap::new();
        for p in only {
            let r = self
                .local_record(p)
                .ok_or_else(|| format!("{p} was not built here"))?;
            want.insert(self.record_path(p), sha256(&self.record_path(p))?);
            want.extend(
                r.files
                    .iter()
                    .map(|(f, s)| (self.dir.join("files").join(f), s.clone())),
            );
        }
        let name = |p: &Path| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        want.retain(|p, sum| there.get(&name(p)).is_none_or(|(_, s)| s != sum));
        if want.is_empty() {
            println!("on the draft already");
            return Ok(());
        }
        for p in want.keys() {
            println!("sending {}", name(p));
            run(Command::new("gh")
                .args(["release", "upload", &self.tag, "-R", PUBLIC, "--clobber"])
                .arg(p))?;
        }
        let there = self.draft()?.assets;
        match want
            .iter()
            .find(|(p, sum)| there.get(&name(p)).is_none_or(|(_, s)| s != *sum))
        {
            Some((p, _)) => Err(format!("{} arrived damaged: run this again", name(p))),
            None => Ok(()),
        }
    }

    /// This computer's own file, unpacked, set up, built and played by `play-release`. A phone's is
    /// tried by hand, and `--tested` says so.
    fn test(&self) -> Result<()> {
        let os = std::env::consts::OS;
        let file = files_of(os, &self.v)
            .pop()
            .ok_or_else(|| format!("no file is made for {os}"))?;
        let file = self.dir.join("files").join(file);
        let play = Self::tool("play-release")?;
        let work = self.dir.join("play");
        let queued = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("agentq").is_file()));
        let mut c = if queued {
            let mut c = Command::new("agentq");
            c.args([
                "run",
                "--label",
                "release-play",
                "--no-retry",
                "--no-stall-stop",
            ])
            .args([
                "--resource",
                "aphelion-game",
                "--mem",
                "6",
                "--timeout",
                "28800",
                "--project",
            ])
            .arg(&self.repo)
            .arg("--")
            .arg(play.get_program());
            c
        } else {
            play
        };
        let log = self.dir.join("logs/play.log");
        println!("playing {} (the log is {})", file.display(), log.display());
        logged(&log, c.arg(&file).arg("--work").arg(&work))?;
        fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        self.tested(&[(
            os.into(),
            "set up, built, played and stopped by play-release".into(),
        )])
    }

    fn tested(&self, all: &[(String, String)]) -> Result<()> {
        for (p, text) in all {
            let mut r = self
                .local_record(p)
                .ok_or_else(|| format!("{p} was not built on this computer"))?;
            if r.commit != self.commit || !self.unchanged(&r) {
                return Err(format!(
                    "{p}: the files are not from {}: build again",
                    short(&self.commit)
                ));
            }
            r.tested = Some(text.clone());
            self.save(p, &r)?;
        }
        self.upload(&all.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>())
    }

    /// Every platform's record on the draft, whichever computer made it.
    fn records(page: &Page) -> Result<BTreeMap<String, Record>> {
        let mut all = BTreeMap::new();
        for p in PLATFORMS {
            if let Some((id, _)) = page.assets.get(&record_name(p)) {
                let text = output(Command::new("gh").args([
                    "api",
                    "-H",
                    "Accept: application/octet-stream",
                    &format!("repos/{PUBLIC}/releases/assets/{id}"),
                ]))?;
                let r =
                    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", record_name(p)))?;
                all.insert((*p).to_string(), r);
            }
        }
        Ok(all)
    }

    fn status(&self) -> Result<()> {
        println!("{} from {}", self.v, short(&self.commit));
        let page = page(&self.tag)?;
        if page.as_ref().is_some_and(|p| !p.draft) {
            println!("published");
            return Ok(());
        }
        if let Err(e) = self.check() {
            println!("{e}");
        }
        self.print_left_out()?;
        let Some(page) = page else {
            println!("no page on GitHub yet");
            return Ok(());
        };
        let records = Self::records(&page)?;
        for (p, r) in &records {
            println!(
                "{p}: {}, {}",
                short(&r.commit),
                r.tested.as_deref().unwrap_or("not tested")
            );
        }
        let bad = blockers(&records, &page.assets, &self.commit, &self.v);
        if bad.is_empty() {
            println!("ready for --publish");
        } else {
            println!("before --publish:\n  {}", bad.join("\n  "));
        }
        Ok(())
    }

    fn publish(&self) -> Result<()> {
        self.check()?;
        let page = page(&self.tag)?.ok_or("no draft: build first")?;
        if page.draft {
            let records = Self::records(&page)?;
            let bad = blockers(&records, &page.assets, &self.commit, &self.v);
            if !bad.is_empty() {
                return Err(format!("not ready:\n  {}", bad.join("\n  ")));
            }
            let body = self.source()?;
            let sums = self.dir.join("files/SHA256SUMS");
            write(&sums, &sums_of(&records))?;
            run(Command::new("gh")
                .args(["release", "upload", &self.tag, "-R", PUBLIC, "--clobber"])
                .arg(&sums))?;
            for p in PLATFORMS {
                if let Some((id, _)) = page.assets.get(&record_name(p)) {
                    let asset = format!("repos/{PUBLIC}/releases/assets/{id}");
                    run(Command::new("gh").args(["api", "-X", "DELETE", &asset]))?;
                }
            }
            run(Command::new("gh")
                .args(["release", "edit", &self.tag, "-R", PUBLIC, "--verify-tag"])
                .args(["--draft=false", "--latest", "--title"])
                .arg(format!("Aphelion {}", self.v))
                .arg("--notes-file")
                .arg(body))?;
            println!("published page {}", page.id);
        }
        self.signed_out()?;
        println!("https://github.com/{PUBLIC}/releases/tag/{}", self.tag);
        Ok(())
    }

    /// The matching source into the public repositories, and the tag. The page's text, with links
    /// that work there.
    fn source(&self) -> Result<PathBuf> {
        let (kept, done) = (
            self.dir.join("release-body.md"),
            self.dir.join("source-from"),
        );
        let url = format!("https://github.com/{PUBLIC}.git");
        // The tag goes up last, so with it there an earlier run did all of this.
        let refs = output(Command::new("git").args([
            "ls-remote",
            &url,
            &format!("refs/tags/{}", self.tag),
        ]))?;
        if !refs.trim().is_empty() {
            return if fs::read_to_string(&done).is_ok_and(|c| c == self.commit) {
                println!("the source is public already");
                Ok(kept)
            } else {
                Err(format!(
                    "{} is tagged already, and not from this commit by this computer",
                    self.tag
                ))
            };
        }
        let work = self.dir.join("source");
        if work.exists() {
            fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        }
        fs::create_dir_all(&work).map_err(|e| e.to_string())?;
        let notes = self.dir.join("notes.md");
        write(&notes, &self.show(&self.notes())?)?;
        println!("preparing and scanning the public source");
        logged(
            &self.dir.join("logs/source.log"),
            Self::tool("publish-release")?
                .args([&self.commit, self.show("games/acit/perihelion.rev")?.trim()])
                .arg("--snapshot")
                .arg(Self::private_file("snapshot.sh")?)
                .arg("--work")
                .arg(&work)
                .arg("--notes")
                .arg(&notes)
                .args(["--version", &self.v])
                .args(["--aphelion-repo", PUBLIC])
                .args(["--perihelion-repo", "petralithic/perihelion"])
                .args(["--meld-repo", "petralithic/meld"]),
        )?;
        // Aphelion last: it names the other two's commits.
        for (name, title) in [
            ("meld", "meld"),
            ("perihelion", "Perihelion"),
            ("aphelion", "Aphelion"),
        ] {
            if work.join(name).is_dir() {
                push(
                    &work.join(name),
                    &format!("petralithic/{name}"),
                    &format!("{title} {}", self.v),
                )?;
            }
        }
        let body = work.join("release-body.md");
        fs::copy(&body, &kept).map_err(|e| format!("{}: {e}", body.display()))?;
        write(&done, &self.commit)?;
        run(Command::new("git")
            .arg("-C")
            .arg(work.join("aphelion"))
            .args(["push", "-q", &url, &self.tag]))?;
        Ok(kept)
    }

    /// Every file as a player gets it: no sign-in, and the checksums the page itself gives.
    fn signed_out(&self) -> Result<()> {
        let dir = self.dir.join("download");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let get = |f: &str| {
            let to = dir.join(f);
            run(Command::new("curl")
                .args(["-q", "-sSfL", "--retry", "3", "-m", "900", "-o"])
                .arg(&to)
                .arg(format!(
                    "https://github.com/{PUBLIC}/releases/download/{}/{f}",
                    self.tag
                )))?;
            Ok::<_, String>(to)
        };
        let sums = fs::read_to_string(get("SHA256SUMS")?).map_err(|e| e.to_string())?;
        let want: Vec<String> = PLATFORMS
            .iter()
            .flat_map(|p| files_of(p, &self.v))
            .collect();
        for f in &want {
            let sum = sha256(&get(f)?)?;
            if !sums.lines().any(|l| l == format!("{sum}  {f}")) {
                return Err(format!("{f}: the public download is not the released file"));
            }
        }
        println!("{} files download signed out, and match", want.len());
        fs::remove_dir_all(&dir).map_err(|e| e.to_string())
    }
}

/// The checksums file, in `sha256sum`'s own form.
fn sums_of(records: &BTreeMap<String, Record>) -> String {
    records
        .values()
        .flat_map(|r| &r.files)
        .fold(String::new(), |mut s, (f, sum)| {
            let _ = writeln!(s, "{sum}  {f}");
            s
        })
}

/// `dir`'s commit onto the public `repo`'s main by a pull request that is merged, not squashed: the
/// tag and Aphelion's pins name the commit. Nothing to do when it is there already.
fn push(dir: &Path, repo: &str, title: &str) -> Result<()> {
    let git = || {
        let mut c = Command::new("git");
        c.arg("-C").arg(dir);
        c
    };
    let url = format!("https://github.com/{repo}.git");
    let there = || {
        run(git().args(["fetch", "-q", &url, "main"]))?;
        Ok::<_, String>(
            run(git().args(["merge-base", "--is-ancestor", "HEAD", "FETCH_HEAD"])).is_ok(),
        )
    };
    if there()? {
        println!("{repo} has this source already");
        return Ok(());
    }
    run(git().args(["push", "-q", "--force", &url, "HEAD:refs/heads/release"]))?;
    let open = [
        "pr", "list", "-R", repo, "--head", "release", "--json", "number", "-q", "length",
    ];
    if output(Command::new("gh").args(open))?.trim() == "0" {
        run(Command::new("gh")
            .args([
                "pr", "create", "-R", repo, "--base", "main", "--head", "release",
            ])
            .args(["--title", title, "--body", "The source of the release."]))?;
    }
    run(Command::new("gh").args([
        "pr",
        "merge",
        "release",
        "-R",
        repo,
        "--merge",
        "--delete-branch",
    ]))?;
    if there()? {
        Ok(())
    } else {
        Err(format!("{repo}: main doesn't have the release's commit"))
    }
}

fn go() -> Result<()> {
    let o = parse(std::env::args().skip(1))?;
    let r = Release::new(&o)?;
    match &o.what {
        Do::Build => r.build(&o.only),
        Do::Test => r.test(),
        Do::Tested(all) => r.tested(all),
        Do::Status => r.status(),
        Do::Publish => r.publish(),
    }
}

fn main() -> ExitCode {
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("release: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Assets = BTreeMap<String, (u64, String)>;

    fn ready() -> (BTreeMap<String, Record>, Assets) {
        let mut records = BTreeMap::new();
        let mut assets = Assets::new();
        for p in PLATFORMS {
            let files: BTreeMap<_, _> = files_of(p, "1.1.0")
                .into_iter()
                .map(|f| (f.clone(), format!("sum of {f}")))
                .collect();
            assets.extend(files.iter().map(|(f, s)| (f.clone(), (1, s.clone()))));
            let tested = Some("played".into());
            records.insert(
                (*p).to_string(),
                Record {
                    commit: "abc".into(),
                    files,
                    tested,
                },
            );
        }
        (records, assets)
    }

    #[test]
    fn a_whole_tested_release_is_ready() {
        let (r, a) = ready();
        assert!(blockers(&r, &a, "abc", "1.1.0").is_empty());
        assert_eq!(sums_of(&r).lines().count(), 4);
    }

    #[test]
    fn a_missing_platform_stops_it() {
        let (mut r, a) = ready();
        r.remove("linux");
        assert_eq!(
            blockers(&r, &a, "abc", "1.1.0"),
            ["linux: not built (every platform is released together)"]
        );
    }

    #[test]
    fn another_commit_no_test_and_another_file_each_stop_it() {
        let (mut r, mut a) = ready();
        r.get_mut("macos").unwrap().commit = "def".into();
        r.get_mut("windows").unwrap().tested = None;
        a.get_mut("Aphelion-1.1.0-linux.tar.gz").unwrap().1 = "other".into();
        a.remove("Aphelion-1.1.0-android.apk");
        assert_eq!(
            blockers(&r, &a, "abc", "1.1.0"),
            [
                "macos: built from def, not abc",
                "Aphelion-1.1.0-android.apk: not on the draft",
                "windows: not tested",
                "Aphelion-1.1.0-linux.tar.gz: the draft's file is not the one that was built",
            ]
        );
    }

    #[test]
    fn the_page_is_found_by_its_tag() {
        let json = r#"[{"id":7,"draft":true,"tag_name":"v1.1.0","assets":[
            {"id":3,"name":"a.zip","digest":"sha256:00ff"},{"id":4,"name":"half","digest":null}]},
            {"id":6,"draft":false,"tag_name":"v1.0.4","assets":[]}]"#;
        let p = pages(json, "v1.1.0").unwrap().unwrap();
        assert!(p.draft && p.id == 7);
        assert_eq!(p.assets.len(), 1, "a file still arriving has no checksum");
        assert_eq!(p.assets["a.zip"], (3, "00ff".into()));
        assert!(!pages(json, "v1.0.4").unwrap().unwrap().draft);
        assert!(pages(json, "v2.0.0").unwrap().is_none());
        let twice = json.replace("v1.0.4", "v1.1.0");
        assert!(pages(&twice, "v1.1.0").is_err());
    }

    #[test]
    fn the_command_line() {
        let p = |a: &[&str]| parse(a.iter().map(ToString::to_string));
        assert!(matches!(p(&["1.1.0"]).unwrap().what, Do::Build));
        assert_eq!(
            p(&["1.1.0", "--only", "windows,linux"]).unwrap().only,
            ["windows", "linux"]
        );
        assert!(matches!(
            p(&["1.1.0", "--publish"]).unwrap().what,
            Do::Publish
        ));
        for bad in [
            &["1.1"][..],
            &[],
            &["1.1.0", "--only", "ios"],
            &["1.1.0", "--tested", "macos="],
            &["1.1.0", "--publish", "--tested", "macos=x"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }
}
