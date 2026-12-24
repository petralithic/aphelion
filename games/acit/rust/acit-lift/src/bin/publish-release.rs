//! publish-release: the public 1.0 repositories, made locally from the private ones. It prints
//! the GitHub commands that would publish them and runs none of them.
//!
//! The private repositories' history can't go public, so each
//! goes out as a fresh repository with one squashed commit of a scanned snapshot:
//!
//! 1. The snapshot script (`--snapshot`, or `APH_SNAPSHOT_SCRIPT`; it lives outside the repo
//!    because it holds the personal-detail patterns) exports Perihelion and Aphelion at the
//!    given commits, leaves out the internal files and scans for game files, keys and personal
//!    details. Either scan failing stops here.
//! 2. Perihelion's snapshot becomes a new repository with one commit, "Perihelion 1.0".
//! 3. Aphelion's snapshot gets its Perihelion pins (perihelion.rev, the Cargo git
//!    dependencies and lock files) moved to that commit, and its Perihelion URLs to the public
//!    repository. Then it gets its own one commit, "Aphelion 1.0", and the tag
//!    `aphelion-v<version>`.
//!    Any other git dependency must be readable without signing in, or it stops here.
//!    meld (device-to-device save sync) goes the same way: one commit, "meld", of the commit
//!    Aphelion's lock file names.
//! 4. Prints the `gh` and `git push` commands that would create the public repositories, push
//!    them and draft the GitHub release with the release-artifacts archives and SHA256SUMS.
//!
//! Both commits and the tag are authored and committed as petralithic, with no other names.
//! The dry run is the only mode: nothing is created on GitHub and nothing is pushed.
//!
//! `publish-release APHELION_COMMIT PERIHELION_COMMIT [--snapshot SCRIPT] [--work DIR]
//!  [--aphelion-repo OWNER/NAME] [--perihelion-repo OWNER/NAME] [--meld-repo OWNER/NAME]
//!  [--artifacts DIR]
//!  [--notes FILE] [--version X.Y.Z]`

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use acit_lift::Result;
use acit_lift::package::{output, run, walk};
use regex::Regex;

const USAGE: &str = "usage: publish-release APHELION_COMMIT PERIHELION_COMMIT [--snapshot SCRIPT] \
[--work DIR] [--aphelion-repo OWNER/NAME] [--perihelion-repo OWNER/NAME] \
[--meld-repo OWNER/NAME] [--artifacts DIR] \
[--notes FILE] [--version X.Y.Z]";

/// The one identity the public history carries.
const NAME: &str = "petralithic";
const EMAIL: &str = "323906974+petralithic@users.noreply.github.com";

/// The private Perihelion repository's address, as the Aphelion tree names it.
const PRIVATE_PERIHELION: &str = "petralithic/perihelion";
/// The private Aphelion repository's.
const PRIVATE_APHELION: &str = "petralithic/aphelion-private";
/// The private meld repository's.
const PRIVATE_MELD: &str = "petralithic/meld";

struct Opts {
    aphelion: String,
    perihelion: String,
    snapshot: Option<PathBuf>,
    work: Option<PathBuf>,
    aphelion_repo: String,
    perihelion_repo: String,
    meld_repo: String,
    artifacts: Option<PathBuf>,
    notes: Option<PathBuf>,
    version: String,
}

fn parse() -> Result<Opts> {
    let mut o = Opts {
        aphelion: String::new(),
        perihelion: String::new(),
        snapshot: env::var_os("APH_SNAPSHOT_SCRIPT").map(PathBuf::from),
        work: None,
        aphelion_repo: "petralithic/aphelion".into(),
        perihelion_repo: "petralithic/perihelion".into(),
        meld_repo: "petralithic/meld".into(),
        artifacts: None,
        notes: None,
        version: "1.0.0".into(),
    };
    let mut it = env::args().skip(1);
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .ok_or_else(|| format!("{a} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--snapshot" => o.snapshot = Some(val()?.into()),
            "--work" => o.work = Some(val()?.into()),
            "--aphelion-repo" => o.aphelion_repo = val()?,
            "--perihelion-repo" => o.perihelion_repo = val()?,
            "--meld-repo" => o.meld_repo = val()?,
            "--artifacts" => o.artifacts = Some(val()?.into()),
            "--notes" => o.notes = Some(val()?.into()),
            "--version" => o.version = val()?,
            // The only mode; accepted so callers can say so.
            "--dry-run" => {}
            _ if a.starts_with('-') => return Err(USAGE.into()),
            _ if o.aphelion.is_empty() => o.aphelion = a,
            _ if o.perihelion.is_empty() => o.perihelion = a,
            _ => return Err(USAGE.into()),
        }
    }
    if o.perihelion.is_empty() {
        return Err(USAGE.into());
    }
    for r in [&o.aphelion_repo, &o.perihelion_repo, &o.meld_repo] {
        if !publishable(r) {
            return Err(format!("{r}: give OWNER/NAME, not a private repository"));
        }
    }
    let names =
        [&o.aphelion_repo, &o.perihelion_repo, &o.meld_repo].map(|r| r.to_ascii_lowercase());
    if BTreeSet::from(names).len() != 3 {
        return Err("the three projects need a repository each".into());
    }
    Ok(o)
}

/// Whether `repo` is a plain `OWNER/NAME` and neither private repository. The name goes into
/// commands to paste, so only GitHub's own characters pass, and no `.git` or trailing slash
/// that would hide a private one.
fn publishable(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let plain = |s: &str| {
        !s.is_empty()
            && !s.starts_with('-')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    plain(owner)
        && plain(name)
        && !name.to_ascii_lowercase().ends_with(".git")
        && ![PRIVATE_APHELION, PRIVATE_PERIHELION, PRIVATE_MELD]
            .iter()
            .any(|p| repo.eq_ignore_ascii_case(p))
}

/// Marks a work folder as this tool's own.
const MARKER: &str = ".publish-release";

/// Empties the snapshot folders in `work`, which is made if needed: a second run for the
/// same commit would otherwise commit on top of the first run's repository and publish its
/// leftover files. A folder with other things in it is refused before anything is removed:
/// `--work ~/Projects` would name the private repositories themselves.
fn fresh_work(work: &Path, snapshots: &[&Path]) -> Result<()> {
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(work).map_err(|e| at(work, e))?;
    let marker = work.join(MARKER);
    let empty = fs::read_dir(work)
        .map_err(|e| at(work, e))?
        .next()
        .is_none();
    if !empty && !marker.is_file() {
        return Err(format!(
            "{} has files this tool didn't put there: pass an empty or new folder as --work",
            work.display()
        ));
    }
    fs::write(&marker, "").map_err(|e| at(&marker, e))?;
    for d in snapshots {
        if d.exists() {
            fs::remove_dir_all(d).map_err(|e| at(d, e))?;
        }
    }
    Ok(())
}

fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| "HOME is not set".into())
}

/// `commit` resolved in `repo` (after fetching origin).
fn resolve(repo: &Path, commit: &str) -> Result<String> {
    run(Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["fetch", "-q", "origin"]))?;
    Ok(output(Command::new("git").arg("-C").arg(repo).args([
        "rev-parse",
        "--verify",
        &format!("{commit}^{{commit}}"),
    ]))?
    .trim()
    .to_string())
}

/// Runs the snapshot script for `name` at `commit` into `out`; Ok when its scan is clean.
fn snapshot(script: &Path, name: &str, commit: &str, out: &Path) -> Result<()> {
    println!("== snapshot {name} {commit}");
    let o = Command::new("zsh")
        .arg(script)
        .arg(name)
        .arg(commit)
        .arg(out)
        .output()
        .map_err(|e| format!("{}: {e}", script.display()))?;
    let text = String::from_utf8_lossy(&o.stdout);
    print!("{text}");
    eprint!("{}", String::from_utf8_lossy(&o.stderr));
    if o.status.success() && text.lines().any(|l| l.trim() == "SNAPSHOT CLEAN") {
        Ok(())
    } else {
        Err(format!(
            "the {name} snapshot has problems (above); nothing was committed"
        ))
    }
}

/// git in `dir`, as petralithic, with no hooks or templates from this machine.
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(["-c", "tag.gpgsign=false", "-c", "core.autocrlf=false"])
        .env("GIT_AUTHOR_NAME", NAME)
        .env("GIT_AUTHOR_EMAIL", EMAIL)
        .env("GIT_COMMITTER_NAME", NAME)
        .env("GIT_COMMITTER_EMAIL", EMAIL);
    c
}

/// A fresh repository in `dir` with everything in it as one commit; returns the commit.
fn squash(dir: &Path, message: &str) -> Result<String> {
    run(Command::new("git")
        .args(["init", "-q", "-b", "main", "--template="])
        .arg(dir))?;
    run(git(dir).args(["add", "-A"]))?;
    run(git(dir).args(["commit", "-q", "-m", message]))?;
    let who = output(git(dir).args(["log", "--format=%an <%ae>|%cn <%ce>|%(trailers)"]))?;
    let want = format!("{NAME} <{EMAIL}>|{NAME} <{EMAIL}>|");
    if who.trim() != want {
        return Err(format!(
            "{}: unexpected identity or trailers: {who}",
            dir.display()
        ));
    }
    Ok(output(git(dir).args(["rev-parse", "HEAD"]))?
        .trim()
        .to_string())
}

/// Moves the tree's pins of the `private` repository from `old` to `new` and its name to
/// `public`. Returns the files changed.
fn repin(tree: &Path, private: &str, old: &str, new: &str, public: &str) -> Result<Vec<String>> {
    // The repository's own name only, not names that start with it (perihelion-private-check).
    let url = Regex::new(&format!(
        r"\b{}(?P<git>\.git)?(?P<end>[^-\w]|$)",
        regex::escape(private)
    ))
    .map_err(|e| e.to_string())?;
    let to = format!("{public}${{git}}${{end}}");
    // A pin shortened to a prefix of `old` would keep naming the private commit.
    let short = Regex::new(&format!(
        r#"(?i)(?:rev\s*=\s*"?|#){}[0-9a-f]*"#,
        &old[..old.len().min(7)]
    ))
    .map_err(|e| e.to_string())?;
    let mut changed = Vec::new();
    for f in walk(tree)? {
        if !fs::symlink_metadata(&f).is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Ok(text) = fs::read_to_string(&f) else {
            continue; // binary
        };
        let mut t = text.replace(old, new);
        t = url.replace_all(&t, to.as_str()).into_owned();
        let name = f.file_name().unwrap_or_default().to_string_lossy();
        if (name.ends_with(".toml") || name.ends_with(".lock"))
            && let Some(m) = short.find(&t)
        {
            return Err(format!(
                "{}: `{}` pins the private {private} commit by a short name: write it in full",
                f.display(),
                m.as_str()
            ));
        }
        if t != text {
            fs::write(&f, &t).map_err(|e| format!("{}: {e}", f.display()))?;
            changed.push(f.strip_prefix(tree).unwrap_or(&f).display().to_string());
        }
    }
    changed.sort();
    Ok(changed)
}

/// Fails unless the tree's perihelion.rev names `new`.
fn check_rev(tree: &Path, new: &str) -> Result<()> {
    let rev = tree.join("games/acit/perihelion.rev");
    let pinned = fs::read_to_string(&rev).map_err(|e| format!("{}: {e}", rev.display()))?;
    if pinned.trim() == new {
        Ok(())
    } else {
        Err(format!(
            "{} holds {}, not {new}",
            rev.display(),
            pinned.trim()
        ))
    }
}

/// The one commit of `private` that the tree's lock files name, or `None` when none do.
fn locked_commit(tree: &Path, private: &str) -> Result<Option<String>> {
    let source = Regex::new(&format!(
        r#"(?m)^source = "git\+https://github\.com/{}(?:\.git)?(?:\?[^#"]*)?#([0-9a-f]{{40}})""#,
        regex::escape(private)
    ))
    .map_err(|e| e.to_string())?;
    let mut found = BTreeSet::new();
    for f in walk(tree)? {
        if f.file_name().is_some_and(|n| n == "Cargo.lock") {
            let text = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            found.extend(source.captures_iter(&text).map(|c| c[1].to_string()));
        }
    }
    if found.len() > 1 {
        return Err(format!(
            "the lock files name {} commits of {private}",
            found.len()
        ));
    }
    Ok(found.pop_first())
}

/// The git repositories the tree's lock files fetch besides `ours`: a build of the public source
/// needs every one of them to be public too.
fn other_git_sources(tree: &Path, ours: &[&str]) -> Result<BTreeSet<String>> {
    let source = Regex::new(r#"(?m)^source = "git\+([^?#"]+)"#).map_err(|e| e.to_string())?;
    let own: Vec<String> = ours
        .iter()
        .map(|r| format!("https://github.com/{r}"))
        .collect();
    let mut found = BTreeSet::new();
    for f in walk(tree)? {
        if f.file_name().is_some_and(|n| n == "Cargo.lock") {
            let text = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
            found.extend(source.captures_iter(&text).map(|c| c[1].to_string()));
        }
    }
    found.retain(|s| !own.iter().any(|o| s.trim_end_matches(".git") == o));
    Ok(found)
}

/// Whether `url` is an https one with no name or token in it.
fn plain_https(url: &str) -> bool {
    url.strip_prefix("https://")
        .is_some_and(|r| !r.split('/').next().unwrap_or_default().contains('@'))
}

/// `url` without the name or token in it.
fn redacted(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let end = rest.find('/').unwrap_or(rest.len());
    match (scheme, rest[..end].rfind('@')) {
        ("", _) | (_, None) => url.to_string(),
        (_, Some(at)) => format!("{scheme}://...{}", &rest[at..]),
    }
}

/// Whether someone with none of this machine's credentials can read the git repository `url`:
/// over https, with no name or token in it. SSH always needs a key.
fn is_public(url: &str) -> bool {
    plain_https(url) && reads(url, "https")
}

/// Whether git, held to the transport `protocol` and without this machine's credentials, can read
/// the repository `url`.
fn reads(url: &str, protocol: &str) -> bool {
    // An empty home: git's HTTP reads ~/.netrc.
    let home = env::temp_dir().join(format!("aphelion-no-home-{}", std::process::id()));
    if fs::create_dir_all(&home).is_err() {
        return false;
    }
    let mut c = Command::new("git");
    for (k, _) in env::vars_os() {
        if k.to_str()
            .is_some_and(|k| k.starts_with("GIT_CONFIG") || k.starts_with("GIT_SSH"))
        {
            c.env_remove(k);
        }
    }
    let public = c
        .args(["-c", "credential.helper=", "ls-remote", "-q", url, "HEAD"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", protocol)
        .env_remove("GIT_DIR")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("NETRC")
        .envs(["HOME", "USERPROFILE", "XDG_CONFIG_HOME"].map(|k| (k, &home)))
        .current_dir(&home) // no repository's own config either
        .output()
        .is_ok_and(|o| o.status.success());
    let _ = fs::remove_dir(&home);
    public
}

/// Fails unless anyone can read every one of `sources`.
fn all_public(sources: BTreeSet<String>) -> Result<()> {
    let hidden: Vec<String> = sources
        .iter()
        .filter(|s| !is_public(s))
        .map(|s| redacted(s))
        .collect();
    if hidden.is_empty() {
        return Ok(());
    }
    Err(format!(
        "nobody else could build this source: {} can't be read without signing in (or the \
         network is down). Publish it or drop the dependency",
        hidden.join(", ")
    ))
}

fn go(o: &Opts) -> Result<()> {
    let script = o.snapshot.clone().ok_or(
        "no snapshot script: pass --snapshot or set APH_SNAPSHOT_SCRIPT (it holds the \
         personal-detail patterns, so it isn't in the repo)",
    )?;
    let projects = home()?.join("Projects");
    let (aph_repo, peri_repo) = (projects.join("aphelion"), projects.join("perihelion"));
    let aph = resolve(&aph_repo, &o.aphelion)?;
    let peri = resolve(&peri_repo, &o.perihelion)?;
    let pinned = output(
        Command::new("git")
            .arg("-C")
            .arg(&aph_repo)
            .args(["show", &format!("{aph}:games/acit/perihelion.rev")]),
    )?;
    if pinned.trim() != peri {
        return Err(format!(
            "Aphelion {aph} pins Perihelion {}, not {peri}: publish the commit it pins",
            pinned.trim()
        ));
    }
    let work = o.work.clone().unwrap_or_else(|| {
        aph_repo
            .join("games/acit/out")
            .join(format!("publish-{}", &aph[..12]))
    });
    let (peri_dir, aph_dir) = (work.join("perihelion"), work.join("aphelion"));
    let meld_dir = work.join("meld");
    fresh_work(&work, &[&peri_dir, &aph_dir, &meld_dir])?;

    snapshot(&script, "perihelion", &peri, &peri_dir)?;
    snapshot(&script, "aphelion", &aph, &aph_dir)?;

    // A private one, even an optional dependency, makes every build of the source fail.
    // meld is repinned in Aphelion only, so Perihelion can't have it.
    let mut sources = other_git_sources(&peri_dir, &[PRIVATE_PERIHELION])?;
    sources.extend(other_git_sources(
        &aph_dir,
        &[PRIVATE_PERIHELION, PRIVATE_MELD],
    )?);
    all_public(sources)?;

    let v = &o.version;
    let short = v.strip_suffix(".0").unwrap_or(v);
    let peri_pub = squash(&peri_dir, &format!("Perihelion {short}"))?;
    println!("== Perihelion {short}: {peri_pub}");
    let changed = repin(
        &aph_dir,
        PRIVATE_PERIHELION,
        &peri,
        &peri_pub,
        &o.perihelion_repo,
    )?;
    check_rev(&aph_dir, &peri_pub)?;
    println!(
        "== Aphelion's Perihelion pins and URLs now name {} at {peri_pub} ({} files: {})",
        o.perihelion_repo,
        changed.len(),
        changed.join(", ")
    );
    let meld = locked_commit(&aph_dir, PRIVATE_MELD)?;
    if let Some(old) = &meld {
        resolve(&projects.join("meld"), old)?;
        snapshot(&script, "meld", old, &meld_dir)?;
        all_public(other_git_sources(&meld_dir, &[])?)?;
        let meld_pub = squash(&meld_dir, "meld")?;
        let changed = repin(&aph_dir, PRIVATE_MELD, old, &meld_pub, &o.meld_repo)?;
        println!(
            "== meld: {meld_pub}; Aphelion now names {} at it ({})",
            o.meld_repo,
            changed.join(", ")
        );
    }
    let aph_pub = squash(&aph_dir, &format!("Aphelion {short}"))?;
    let tag = format!("aphelion-v{v}");
    run(git(&aph_dir).args(["tag", "-a", &tag, "-m", &format!("Aphelion {short}")]))?;
    println!("== Aphelion {short}: {aph_pub}, tagged {tag}");

    let assets = match &o.artifacts {
        Some(d) => {
            let mut a: Vec<String> = fs::read_dir(d)
                .map_err(|e| format!("{}: {e}", d.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy();
                    n.ends_with(".zip") || n.ends_with(".tar.gz") || n == "SHA256SUMS"
                })
                .map(|p| format!("'{}'", p.display()))
                .collect();
            a.sort();
            if !a.iter().any(|x| x.ends_with("SHA256SUMS'")) {
                return Err(format!("{}: no SHA256SUMS (run release-artifacts)", d.display()));
            }
            a.join(" ")
        }
        None => "RELEASE_ARTIFACTS_DIR/*.zip RELEASE_ARTIFACTS_DIR/*.tar.gz RELEASE_ARTIFACTS_DIR/SHA256SUMS".into(),
    };
    let notes = o
        .notes
        .as_ref()
        .map_or_else(|| "NOTES.md".into(), |n| format!("'{}'", n.display()));
    let (p, a) = (&o.perihelion_repo, &o.aphelion_repo);
    let (pd, ad) = (peri_dir.display(), aph_dir.display());
    let meld_steps = meld.map_or_else(String::new, |_| {
        let (m, md) = (&o.meld_repo, meld_dir.display());
        format!(
            "gh repo create {m} --public --description 'Records that merge field by field, synced directly between devices'\n\
             git -C '{md}' remote add origin https://github.com/{m}.git\n\
             git -C '{md}' push -u origin main\n"
        )
    });
    println!(
        "\nDry run: nothing was created or pushed. To publish, once 1.0 is verified:\n\
         {meld_steps}\
         gh repo create {p} --public --description 'PS3 recompiler and runtime'\n\
         git -C '{pd}' remote add origin https://github.com/{p}.git\n\
         git -C '{pd}' push -u origin main\n\
         gh repo create {a} --public --description 'Ratchet & Clank: A Crack in Time on Mac, Windows, Linux, Android and iPhone, built from your own game'\n\
         git -C '{ad}' remote add origin https://github.com/{a}.git\n\
         git -C '{ad}' push -u origin main {tag}\n\
         gh release create {tag} -R {a} --draft --verify-tag --title 'Aphelion {short}' --notes-file {notes} {assets}\n\
         \nThe release stays a draft until the owner publishes it.\n{}",
        work.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    match parse().and_then(|o| go(&o)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("publish-release: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_repositories_are_refused() {
        for ok in ["petralithic/aphelion", "someone/perihelion-private"] {
            assert!(publishable(ok), "{ok}");
        }
        for bad in [
            "petralithic/aphelion-private",
            "Petralithic/Aphelion-Private",
            "petralithic/perihelion",
            "petralithic/meld",
            "petralithic/aphelion.git",
            "a/",
            "/b",
            "a",
            "a/b/c",
            "a/b; rm",
        ] {
            assert!(!publishable(bad), "{bad}");
        }
    }

    #[test]
    fn a_second_run_starts_from_an_empty_folder() {
        let w = env::temp_dir().join(format!("publish-again-{}", std::process::id()));
        let _ = fs::remove_dir_all(&w);
        let (p, a) = (w.join("perihelion"), w.join("aphelion"));
        for _ in 0..2 {
            fresh_work(&w, &[&p, &a]).unwrap();
            assert!(!p.exists());
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("file.txt"), "text").unwrap();
            squash(&p, "Test 1.0").unwrap(); // one commit each time
        }
        fs::remove_dir_all(&w).unwrap();
    }

    #[test]
    fn a_folder_with_other_things_in_it_is_not_emptied() {
        let w = env::temp_dir().join(format!("publish-other-{}", std::process::id()));
        let repo = w.join("aphelion");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("work.txt"), "mine").unwrap();
        assert!(fresh_work(&w, &[&w.join("perihelion"), &repo]).is_err());
        assert!(repo.join("work.txt").is_file());
        fs::remove_dir_all(&w).unwrap();
    }

    #[test]
    fn a_dependency_nobody_else_can_read_is_not_public() {
        let d = env::temp_dir().join(format!("publish-public-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.txt"), "a").unwrap();
        squash(&d, "Test 1.0").unwrap();
        let here = d.to_str().unwrap();
        assert!(reads(here, "file") && !reads(here, "https"));
        assert!(!reads(d.join("missing").to_str().unwrap(), "file"));
        // Whatever keys this machine has, and whatever it could read by itself.
        for url in [
            "ssh://git@github.com/rust-lang/rust",
            "ssh+git://git@github.com/rust-lang/rust",
            "git@github.com:rust-lang/rust",
            "github.com:rust-lang/rust",
            "https://token@github.com/rust-lang/rust",
            "http://github.com/rust-lang/rust",
            here,
        ] {
            assert!(!is_public(url), "{url}");
        }
        assert!(plain_https("https://github.com/a/b@c"));
        assert_eq!(
            redacted("https://me:token@github.com/a/b"),
            "https://...@github.com/a/b"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_locked_meld_moves_to_its_public_copy() {
        let d = env::temp_dir().join(format!("publish-meld-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let old = "935fc5852816aa7616cf6de08b034fb10b49f592";
        let new = "aaaabbbbccccddddeeeeffff0000111122223333";
        let lock =
            |url: &str, c: &str| format!("source = \"git+https://github.com/{url}?rev={c}#{c}\"\n");
        fs::write(d.join("Cargo.lock"), lock(PRIVATE_MELD, old)).unwrap();
        assert_eq!(
            locked_commit(&d, PRIVATE_MELD).unwrap().as_deref(),
            Some(old)
        );
        assert_eq!(locked_commit(&d, PRIVATE_PERIHELION).unwrap(), None);
        repin(&d, PRIVATE_MELD, old, new, "pub/meld").unwrap();
        assert_eq!(
            fs::read_to_string(d.join("Cargo.lock")).unwrap(),
            lock("pub/meld", new)
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_shortened_pin_stops_the_release() {
        let d = env::temp_dir().join(format!("publish-short-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("games/acit")).unwrap();
        let old = "19bd028cf198be6068d575f836045a5e2d9a564e";
        let new = "aaaabbbbccccddddeeeeffff0000111122223333";
        fs::write(d.join("games/acit/perihelion.rev"), old).unwrap();
        fs::write(d.join("Cargo.toml"), "p = { rev = \"19bd028\" }\n").unwrap();
        assert!(
            repin(&d, PRIVATE_PERIHELION, old, new, "pub/peri").is_err_and(|e| e.contains("short"))
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn pins_and_urls_move_to_the_public_perihelion() {
        let d = env::temp_dir().join(format!("publish-repin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("games/acit")).unwrap();
        let old = "19bd028cf198be6068d575f836045a5e2d9a564e";
        let new = "aaaabbbbccccddddeeeeffff0000111122223333";
        fs::write(d.join("games/acit/perihelion.rev"), format!("{old}\n")).unwrap();
        fs::write(
            d.join("Cargo.lock"),
            format!("source = \"git+https://github.com/petralithic/perihelion?rev={old}#{old}\"\n"),
        )
        .unwrap();
        fs::write(
            d.join("README.md"),
            "See https://github.com/petralithic/perihelion and \
             petralithic/perihelion.git, not petralithic/perihelion-private-check.\n",
        )
        .unwrap();
        let mut lock = fs::read_to_string(d.join("Cargo.lock")).unwrap();
        lock.push_str("source = \"git+https://github.com/owner/other?rev=1#1\"\n");
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(d.join("sub/Cargo.lock"), lock).unwrap();
        let changed = repin(&d, PRIVATE_PERIHELION, old, new, "pub/peri").unwrap();
        check_rev(&d, new).unwrap();
        assert_eq!(
            other_git_sources(&d, &["pub/peri"]).unwrap(),
            BTreeSet::from(["https://github.com/owner/other".to_string()])
        );
        assert_eq!(changed.len(), 4);
        assert_eq!(
            fs::read_to_string(d.join("Cargo.lock")).unwrap(),
            format!("source = \"git+https://github.com/pub/peri?rev={new}#{new}\"\n")
        );
        assert_eq!(
            fs::read_to_string(d.join("README.md")).unwrap(),
            "See https://github.com/pub/peri and pub/peri.git, not \
             petralithic/perihelion-private-check.\n"
        );
        fs::remove_dir_all(&d).unwrap();
    }
}
