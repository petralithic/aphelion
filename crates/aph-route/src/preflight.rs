//! `aph-route preflight COMMAND ARGS...`: checks a command's arguments in about a second,
//! without the idle gate or a game, so a bad binary path or spec fails before the job waits
//! hours in agentq's exclusive queue (twice on 2026-12-02 a zsh `$B:u120` turned into an
//! upper-cased path that only failed once the run reached the slot).

use std::path::Path;

/// A run name is one plain path component: letters, digits, `-`, `_` and `.`, not `.`/`..`.
pub fn is_plain(n: &str) -> bool {
    !n.is_empty()
        && n != "."
        && n != ".."
        && n.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// What's wrong with `command rest...`, given the stack folder and a test for a binary
/// that exists; empty when it would start. Covers the run commands (`route`, `ab`,
/// `train`, `check`, `mbcheck`, `rescheck`, `gate`); anything else is a problem.
pub fn problems(
    command: &str,
    rest: &[String],
    stack: &Path,
    is_binary: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let mut out = Vec::new();
    let bin = |name: &str, out: &mut Vec<String>| {
        let p = stack.join("bin").join(name);
        if !is_plain(name) {
            out.push(format!(
                "binary name {name:?} must be a plain file name in STACK/bin"
            ));
        } else if !is_binary(&p) {
            out.push(format!("no binary at {}", p.display()));
        }
    };
    let tag = |t: &str, out: &mut Vec<String>| {
        if t != "u120" && t != "d100" {
            out.push(format!("TAG {t:?} must be u120 or d100"));
        }
    };
    let count = |v: Option<&String>, what: &str, out: &mut Vec<String>| {
        if let Some(v) = v
            && v.parse::<u32>().map_or(true, |n| n == 0)
        {
            out.push(format!("{what} {v:?} must be a whole number of at least 1"));
        }
    };
    match (command, rest.len()) {
        ("route", 1..=4) => {
            for spec in rest {
                let mut parts = spec.splitn(3, ':');
                let name = parts.next().unwrap_or("");
                let Some(path) = parts.next() else {
                    out.push(format!("{spec:?} must be NAME:BINARY[:u120]"));
                    continue;
                };
                if !is_plain(name) {
                    out.push(format!(
                        "run name {name:?} must be one plain path component"
                    ));
                }
                if !is_binary(Path::new(path)) {
                    out.push(format!("no binary at {path}"));
                }
                if let Some(v) = parts.next().filter(|v| *v != "u120") {
                    out.push(format!("{spec:?}: version {v:?} must be u120 or left out"));
                }
            }
        }
        ("route", _) => out.push("route takes 1 to 4 NAME:BINARY[:u120] runs".into()),
        ("ab", n) if n >= 3 => {
            tag(&rest[0], &mut out);
            let sides = match crate::ab_stats::ab_args(&rest[1..]) {
                Ok((sides, _)) => sides,
                Err(e) => {
                    out.push(e);
                    Vec::new()
                }
            };
            for side in sides {
                let (name, env) = side.split_once('%').unwrap_or((side, ""));
                bin(name, &mut out);
                for kv in env.split(',').filter(|kv| !kv.is_empty()) {
                    let ok = kv.split_once('=').is_some_and(|(k, _)| {
                        !k.is_empty()
                            && k.bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    });
                    if !ok {
                        out.push(format!("{side:?}: game env {kv:?} must be NAME=value"));
                    }
                }
            }
        }
        ("train", 2..=3) => {
            tag(&rest[0], &mut out);
            bin(&rest[1], &mut out);
            count(rest.get(2), "RUNS", &mut out);
        }
        ("check" | "mbcheck" | "rescheck", 1) => bin(&format!("{}-120", rest[0]), &mut out),
        ("gate" | "playcheck", 0) => {}
        _ => out.push(format!(
            "unknown command or wrong argument count: {command} {}",
            rest.join(" ")
        )),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn check(cmd: &str, rest: &[&str]) -> Vec<String> {
        let have = [
            PathBuf::from("/s/bin/base-120"),
            PathBuf::from("/s/bin/var-120"),
            PathBuf::from("/s/bin/br4-100"),
            PathBuf::from("/s/bin/br4-120"),
        ];
        problems(cmd, &args(rest), Path::new("/s"), |p| {
            have.iter().any(|h| h == p)
        })
    }

    #[test]
    fn good_commands_pass() {
        assert!(check("ab", &["u120", "base-120", "var-120%APH_X=1,Y_2=a", "2"]).is_empty());
        assert!(check("route", &["mc1:/s/bin/br4-120:u120", "mc2:/s/bin/br4-100"]).is_empty());
        assert!(check("check", &["br4"]).is_empty());
        assert!(check("rescheck", &["br4"]).is_empty());
        assert!(check("train", &["u120", "base-120"]).is_empty());
        assert!(check("gate", &[]).is_empty());
    }

    #[test]
    fn zsh_upper_cased_path_fails() {
        // zsh's `mc1:$B:u120` upper-cases $B and swallows `:u`.
        let p = check("route", &["mc1:/S/BIN/BR4-120120"]);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("no binary at /S/BIN/BR4-120120"), "{p:?}");
        assert!(check("route", &["mc1"])[0].contains("must be NAME:BINARY"));
        let p = check("route", &["mc1:/S/BIN/BR4-120120:u120"]);
        assert!(p[0].contains("no binary at /S/BIN/BR4-120120"), "{p:?}");
    }

    /// The path as this system writes it.
    fn no_binary(name: &str) -> String {
        let at = Path::new("/s").join("bin").join(name);
        format!("no binary at {}", at.display())
    }

    #[test]
    fn bad_specs_are_named() {
        let p = check("ab", &["u12", "base-120", "nope-120%lower=1", "0"]);
        let all = p.join("\n");
        for want in ["TAG \"u12\"", "ROUNDS must be at least 1"] {
            assert!(all.contains(want), "{want} not in {all}");
        }
        let p = check("ab", &["u120", "base-120", "nope-120%lower=1"]).join("\n");
        assert!(
            p.contains(&no_binary("nope-120")) && p.contains("\"lower=1\""),
            "{p}"
        );
        assert!(check("ab", &["u120", "../base-120", "var-120"])[0].contains("plain file name"));
        // Several variants in one job: each is checked; more than four is refused.
        assert!(
            check(
                "ab",
                &[
                    "u120",
                    "base-120",
                    "var-120",
                    "var-120%A=1",
                    "base-120%B=2",
                    "3"
                ]
            )
            .is_empty()
        );
        let p = check("ab", &["u120", "base-120", "var-120", "gone-120", "3"]);
        assert_eq!(p, vec![no_binary("gone-120")]);
        let five = [
            "u120", "base-120", "var-120", "var-120", "var-120", "var-120", "var-120",
        ];
        assert!(check("ab", &five)[0].contains("1 to 4 variants"));
        assert!(check("route", &["a/b:/s/bin/br4-120"])[0].contains("plain path component"));
        assert!(check("route", &["x:/s/bin/br4-120:d100"])[0].contains("version"));
        assert!(check("mbcheck", &["br5"]).len() == 1);
        assert!(check("bogus", &[])[0].contains("unknown command"));
        assert!(check("route", &[])[0].contains("1 to 4"));
    }
}
