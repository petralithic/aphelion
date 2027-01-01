//! The build refuses a lift that lacks a hook, and the hook lists cover every hook.
//!
//! Twice a player build shipped without hooks (no mouse follow camera, no menu keycaps)
//! because its lift was patched before they were added. check-lift-hooks, run by
//! game/CMakeLists.txt, re-patches a stale lift and stops the build if a hook in
//! versions/<profile>-hook-symbols.txt is missing. No game files.

mod common;

use common::{Scratch, camera_function, cameras, later_steps, read, root, stdout, text, write};
use regex::Regex;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::LazyLock;

const PROFILES: [&str; 3] = ["BCUS98124-1.00", "BCUS98124-1.20", "BCES00511-1.00"];
static HOOK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b((?:acit|aph)_[a-z0-9_]+)\(").unwrap());
const MENU: &str = "acit_publish_menu_keyboard";

/// A profile's hook list: each hook with its call count, in file order, and its @function lines.
struct Hooks {
    hooks: Vec<(String, usize)>,
    functions: Vec<String>,
}

impl Hooks {
    fn of(profile: &str) -> Self {
        let mut hooks = Vec::new();
        let mut functions = Vec::new();
        let list = read(&root().join(format!("versions/{profile}-hook-symbols.txt")));
        for line in list.lines() {
            let line = line.split('#').next().unwrap().trim();
            if let Some(f) = line.strip_prefix("@function ") {
                functions.push(f.split_whitespace().next().unwrap().to_owned());
            } else if !line.is_empty() {
                let mut w = line.split_whitespace();
                let (name, count) = (w.next().unwrap(), w.next().unwrap());
                hooks.push((name.to_owned(), count.parse().unwrap()));
            }
        }
        Self { hooks, functions }
    }

    fn count(&self, name: &str) -> usize {
        self.hooks.iter().find(|(n, _)| n == name).unwrap().1
    }

    fn names(&self) -> BTreeSet<String> {
        self.hooks.iter().map(|(n, _)| n.clone()).collect()
    }
}

fn patcher() -> String {
    // A Windows checkout has CRLF line ends.
    read(&root().join("rust/acit-lift/src/bin/patch-lift.rs")).replace("\r\n", "\n")
}

/// Hook calls patch-lift writes into lifted functions: string literals that call an acit_
/// or aph_ function with the guest context or guest registers.
fn inserted_by_patch_lift() -> BTreeSet<String> {
    let literal = Regex::new(r#""((?:\\.|[^"\\\n])*)""#).unwrap();
    let source = patcher();
    let mut names = BTreeSet::new();
    for c in literal.captures_iter(&source) {
        let t = &c[1];
        if t.contains("extern") || t.contains("void acit") || t.contains("int acit") {
            continue;
        }
        if t.contains("ctx") {
            names.extend(HOOK.captures_iter(t).map(|h| h[1].to_owned()));
        }
    }
    names
}

/// Hooks patch-lift puts in only on the USA disc (c.uses_usa(): steps 24 to 29).
fn usa_only_hooks() -> BTreeSet<String> {
    let source = patcher();
    let start = source
        .find("    // 24. Update 1.20's hero part masks")
        .unwrap();
    let end = start
        + source[start..]
            .find("    if (c.has(\"acit_jb_push(\")")
            .unwrap();
    let steps = &source[start..end];
    let frame60 = &source[source.find("fn frame60(").unwrap()..];
    let frame60 = &frame60[..frame60.find("\n}\n").unwrap()];
    [steps, frame60]
        .iter()
        .flat_map(|b| HOOK.captures_iter(b).map(|h| h[1].to_owned()))
        .collect()
}

fn inserted_by_update120_recipe() -> BTreeSet<String> {
    let recipe: serde_json::Value =
        serde_json::from_str(&read(&root().join("versions/BCUS98124-1.20-hooks.json"))).unwrap();
    let mut names = BTreeSet::new();
    for row in recipe["hooks"].as_array().unwrap() {
        for edit in row["edits"].as_array().into_iter().flatten() {
            let t = edit[2].as_str().unwrap();
            names.extend(HOOK.captures_iter(t).map(|h| h[1].to_owned()));
        }
    }
    names
}

#[test]
fn disc_list_has_every_patch_lift_hook() {
    let mut hooks = Hooks::of("BCUS98124-1.00").names();
    // Not checked: the PPU recorder (update 1.20 only, a bench aid) and the aim assist hook's
    // old name, which patch-lift only replaces.
    hooks.extend(["aph_ppu_record".to_owned(), "aph_touch_autoaim".to_owned()]);
    let missing: Vec<_> = inserted_by_patch_lift()
        .difference(&hooks)
        .cloned()
        .collect();
    assert!(
        missing.is_empty(),
        "add these to versions/BCUS98124-1.00-hook-symbols.txt: {missing:?}"
    );
}

#[test]
fn update_list_has_every_recipe_hook() {
    let hooks = Hooks::of("BCUS98124-1.20").names();
    let missing: Vec<_> = inserted_by_update120_recipe()
        .difference(&hooks)
        .cloned()
        .collect();
    assert!(
        missing.is_empty(),
        "add these to versions/BCUS98124-1.20-hook-symbols.txt: {missing:?}"
    );
}

#[test]
fn european_list_is_the_usa_one_converted() {
    let us = Hooks::of("BCUS98124-1.00");
    let eu = Hooks::of("BCES00511-1.00");
    let map = read(&root().join("versions/BCES00511/addr_map.tsv"));
    let address: std::collections::HashMap<&str, &str> = map
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let mut w = l.split_whitespace();
            (w.next().unwrap(), w.next().unwrap())
        })
        .collect();
    let converted: Vec<String> = us
        .functions
        .iter()
        .map(|f| address[f.as_str()].to_owned())
        .collect();
    assert_eq!(eu.functions, converted);
    let (usn, eun) = (us.names(), eu.names());
    assert!(eun.is_subset(&usn), "{:?}", eun.difference(&usn));
    for (name, count) in &eu.hooks {
        assert_eq!(*count, us.count(name), "{name}");
    }
    // What it leaves out is what patch-lift only puts into the USA disc.
    let left_out: BTreeSet<String> = usn.difference(&eun).cloned().collect();
    assert_eq!(left_out, usa_only_hooks());
}

#[test]
fn menu_and_camera_hooks_are_checked_on_every_version() {
    for profile in PROFILES {
        let h = Hooks::of(profile);
        for name in [
            "acit_camera_turn",
            "acit_camera_peek",
            MENU,
            "acit_front_end_cards",
        ] {
            assert!(h.names().contains(name), "{profile}: {name}");
        }
        assert!(
            !h.functions.is_empty(),
            "{profile} needs @function lines to recognise its lift"
        );
    }
}

/// A lift with every hook called as often as listed, spread over `chunks` files. Each file
/// declares and defines the hooks the way patch-lift's preambles do.
fn lift(dir: &Path, h: &Hooks, leave_out: &[&str], chunks: usize, extra: &str) {
    let kept: Vec<&str> = h
        .hooks
        .iter()
        .map(|(n, _)| n.as_str())
        .filter(|n| !leave_out.contains(n))
        .collect();
    let calls = h
        .hooks
        .iter()
        .filter(|(n, _)| !leave_out.contains(&n.as_str()))
        .flat_map(|(n, c)| std::iter::repeat_n(n.clone(), *c));
    let mut files = vec![Vec::new(); chunks];
    for (i, name) in calls.enumerate() {
        files[i % chunks].push(name);
    }
    for f in &h.functions {
        files[0].push(format!("@{f}"));
    }
    for (index, names) in files.iter().enumerate() {
        let mut body = vec!["#include \"ppu_recomp.h\"".to_owned()];
        for name in &kept {
            // in every chunk; not calls
            body.push(format!("extern \"C\" void {name}(ppu_context* ctx);"));
            body.push(format!(
                "static inline unsigned long long {name}_now(void) {{ return 0; }}"
            ));
        }
        body.push("static inline void acit_unused_helper(ppu_context* ctx) { }".to_owned());
        body.push(format!(
            "void func_{:08X}(ppu_context* ctx) {{",
            0x10000 + index
        ));
        body.extend(
            names
                .iter()
                .filter(|n| !n.starts_with('@'))
                .map(|n| format!("    {n}(ctx);")),
        );
        body.push("}".to_owned());
        for name in names.iter().filter_map(|n| n.strip_prefix('@')) {
            // Named in a comment (which the check doesn't count), so patch-lift takes these
            // as patched already and leaves them be.
            body.push(format!("void func_{name}(ppu_context* ctx) {{"));
            body.push(format!("        /* patched: {} */", kept.join(" ")));
            body.push("}".to_owned());
        }
        if index == 0 {
            body.push(extra.to_owned());
        }
        write(
            &dir.join(format!("ppu_recomp_{index:03}.cpp")),
            &(body.join("\n") + "\n"),
        );
    }
}

fn check(dir: &Path, profile: &str, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_check-lift-hooks"))
        .arg(dir)
        .args(["--profile", profile, "--root"])
        .arg(root())
        .args(flags)
        .output()
        .unwrap()
}

/// `t` with each `%s` replaced by the next of `parts`.
fn fill(t: &str, parts: &[String]) -> String {
    let mut out = String::new();
    let mut pieces = t.split("%s");
    out.push_str(pieces.next().unwrap());
    for (p, part) in pieces.zip(parts) {
        out.push_str(part);
        out.push_str(p);
    }
    out
}

#[test]
fn complete_lift_passes() {
    for profile in PROFILES {
        let h = Hooks::of(profile);
        let d = Scratch::new("complete");
        lift(&d, &h, &[], 1, "");
        let r = check(&d, profile, &[]);
        assert!(r.status.success(), "{profile}: {}", text(&r));
    }
}

#[test]
fn chunk_count_does_not_change_the_count() {
    // Each chunk declares and defines the hooks again: only the calls count.
    let h = Hooks::of("BCUS98124-1.00");
    for chunks in [1, 3, 8] {
        let d = Scratch::new("chunks");
        lift(&d, &h, &[], chunks, "");
        let r = check(&d, "BCUS98124-1.00", &[]);
        assert!(r.status.success(), "{chunks} chunks: {}", text(&r));
        lift(&d, &h, &[MENU], chunks, "");
        assert!(
            !check(&d, "BCUS98124-1.00", &[]).status.success(),
            "{chunks} chunks"
        );
    }
}

#[test]
fn missing_hook_stops_the_build() {
    for profile in PROFILES {
        let h = Hooks::of(profile);
        let d = Scratch::new("missing");
        lift(&d, &h, &[MENU], 1, "");
        let r = check(&d, profile, &[]);
        assert!(!r.status.success(), "{profile}");
        assert!(text(&r).contains(MENU), "{}", text(&r));
    }
}

#[test]
fn commented_out_hook_is_missing() {
    let h = Hooks::of("BCUS98124-1.00");
    let want = h.count(MENU);
    for comment in [
        "    // acit_publish_menu_keyboard(ctx);",
        "    /* acit_publish_menu_keyboard(ctx); */",
        "    /*\n    acit_publish_menu_keyboard(ctx);\n    */",
        "    const char* s = \"acit_publish_menu_keyboard(ctx);\";",
    ] {
        let d = Scratch::new("comment");
        let extra = format!(
            "void func_00020000(ppu_context* ctx) {{\n{}\n}}",
            vec![comment; want].join("\n")
        );
        lift(&d, &h, &[MENU], 1, &extra);
        let r = check(&d, "BCUS98124-1.00", &[]);
        assert!(!r.status.success(), "{comment}");
        assert!(
            text(&r).contains("acit_publish_menu_keyboard (0 of"),
            "{}",
            text(&r)
        );
    }
}

#[test]
fn calls_outside_lifted_functions_or_in_if_0_are_missing() {
    let h = Hooks::of("BCUS98124-1.00");
    let want = h.count(MENU);
    let one = "    acit_publish_menu_keyboard(ctx);";
    let calls = vec![one; want].join("\n");
    for t in [
        "static void helper(ppu_context* ctx) {\n%s\n}",
        "void func_00020000(ppu_context* ctx) {\n#if 0\n%s\n#endif\n}",
        "void func_00020000(ppu_context* ctx) {\n#if 0\n#if 1\n%s\n#endif\n#endif\n}",
    ] {
        let extra = fill(t, std::slice::from_ref(&calls));
        let d = Scratch::new("outside");
        lift(&d, &h, &[MENU], 1, &extra);
        let r = check(&d, "BCUS98124-1.00", &[]);
        assert!(!r.status.success(), "{extra}");
        assert!(
            text(&r).contains("acit_publish_menu_keyboard (0 of"),
            "{}",
            text(&r)
        );
    }
    // #elif and #else of an #if 0, nested too: only the branch that is live counts.
    for (t, counted) in [
        (
            "void func_00020000(ppu_context* ctx) {\n#if 0\n%s\n#elif 1\n%s\n#else\n%s\n#endif\n}",
            [false, true, false],
        ),
        (
            "void func_00020000(ppu_context* ctx) {\n#if 1\n#if 0\n%s\n#else\n%s\n#endif\n#else\n%s\n#endif\n}",
            [false, true, false],
        ),
        (
            "void func_00020000(ppu_context* ctx) {\n#if 0\n#if 1\n%s\n#else\n%s\n#endif\n#elif 0\n%s\n#endif\n}",
            [false, false, false],
        ),
    ] {
        let blocks: Vec<String> = counted
            .iter()
            .map(|&c| {
                if c {
                    calls.clone()
                } else {
                    "    nothing();".to_owned()
                }
            })
            .collect();
        let d = Scratch::new("elif");
        let extra = fill(t, &blocks);
        lift(&d, &h, &[MENU], 1, &extra);
        let r = check(&d, "BCUS98124-1.00", &[]);
        assert_eq!(
            r.status.success(),
            counted.iter().any(|&c| c),
            "{extra}{}",
            text(&r)
        );
        // The same with calls in every branch: the dead ones must not add up.
        let d = Scratch::new("elif-all");
        let short = vec![one; want - 1].join("\n");
        lift(
            &d,
            &h,
            &[MENU],
            1,
            &fill(t, &[short.clone(), short.clone(), short]),
        );
        assert!(!check(&d, "BCUS98124-1.00", &[]).status.success(), "{t}");
    }
    // The #else of an #if 0 is code.
    let d = Scratch::new("else");
    let extra = fill(
        "void func_00020000(ppu_context* ctx) {\n#if 0\n    nothing();\n#else\n%s\n#endif\n}",
        &[calls],
    );
    lift(&d, &h, &[MENU], 1, &extra);
    let r = check(&d, "BCUS98124-1.00", &[]);
    assert!(r.status.success(), "{}", text(&r));
}

fn cpp_files(dir: &Path) -> Vec<(String, String)> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "cpp"))
        .map(|p| (p.display().to_string(), read(&p)))
        .collect();
    v.sort();
    v
}

const LUA_THROW: &str = "void func_0050A83C(ppu_context* ctx) {\n        return;\n}";

#[test]
fn verify_only_never_patches() {
    let h = Hooks::of("BCUS98124-1.00");
    let d = Scratch::new("verify");
    lift(&d, &h, &["acit_lua_throw_hook"], 1, LUA_THROW);
    let before = cpp_files(&d);
    let ok = d.join("ok");
    let r = check(&d, "BCUS98124-1.00", &["--stamp", ok.to_str().unwrap()]);
    assert!(!r.status.success());
    assert!(!stdout(&r).contains("re-running"));
    assert_eq!(cpp_files(&d), before);
    assert!(!ok.exists());
}

#[test]
fn patch_mode_repatches_a_stale_lift() {
    // A lift patched before acit_lua_throw_hook existed: --patch runs patch-lift, which puts
    // it in, and the check passes; a second run with the stamp leaves it be.
    let h = Hooks::of("BCUS98124-1.00");
    // patch-lift also stops unless it finds every mouse camera (tests/mouse_repatch.rs).
    let cams: String = cameras("_DISC_CAMERAS")
        .iter()
        .map(|(name, func)| camera_function(func, name))
        .collect();
    let d = Scratch::new("repatch");
    lift(
        &d,
        &h,
        &["acit_lua_throw_hook"],
        1,
        &format!("{LUA_THROW}\n{cams}{}", later_steps()),
    );
    let stamp = d.join("patched.ok");
    let stamp_arg = stamp.to_str().unwrap();
    let r = check(&d, "BCUS98124-1.00", &["--patch", "--stamp", stamp_arg]);
    assert!(r.status.success(), "{}", text(&r));
    assert!(stdout(&r).contains("re-running patch-lift"), "{}", text(&r));
    assert!(read(&d.join("ppu_recomp_000.cpp")).contains("acit_lua_throw_hook(ctx);"));
    assert!(stamp.exists());
    let again = check(&d, "BCUS98124-1.00", &["--patch", "--stamp", stamp_arg]);
    assert!(again.status.success(), "{}", text(&again));
    assert!(!stdout(&again).contains("re-running"));
}

#[test]
fn wrong_version_lift_fails_the_check_too() {
    // Without --patch as well: a USA lift doesn't pass as the European one.
    let d = Scratch::new("wrong");
    lift(&d, &Hooks::of("BCUS98124-1.00"), &[], 1, "");
    let r = check(&d, "BCES00511-1.00", &[]);
    assert!(!r.status.success());
    assert!(
        text(&r).contains("is not a BCES00511-1.00 lift"),
        "{}",
        text(&r)
    );
}

#[test]
fn wrong_version_lift_is_not_patched() {
    let d = Scratch::new("wrong-patch");
    lift(&d, &Hooks::of("BCUS98124-1.00"), &[], 1, "");
    let r = check(&d, "BCES00511-1.00", &["--patch", "--elf", "none.elf"]);
    assert!(!r.status.success());
    assert!(
        text(&r).contains("is not a BCES00511-1.00 lift"),
        "{}",
        text(&r)
    );
}
