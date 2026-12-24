//! patch-lift re-patches a lift that v1.0.0 already patched, without a second mouse_angles.
//!
//! v1.0.0's step 22 (and its update 1.20 recipe) put acit_camera_take into the follow camera,
//! func_000459D4. The mouse recipe for every camera declares mouse_angles there too, so on such
//! a lift it must take the old patch out first, or the lift doesn't compile. These build a tiny
//! lift with the ten camera functions (only the lines the recipe looks for), the follow camera
//! carrying the v1.0.0 patch, and run patch-lift on it twice. No game files.

mod common;

use common::{
    Scratch, address, camera_function, camera_of, cameras, later_steps, patch_lift, read, recipe,
    stdout, text, write,
};
use std::path::{Path, PathBuf};

const STICK_READ: &str = "        ctx->lr = 0x{:08X}; func_006417C0(ctx); DRAIN_TRAMPOLINE(ctx);\n"; // at +0x104
const GATE: &str = "        ctx->fpr[12] = (ctx->fpr[1] >= 0.0) ? ctx->fpr[13] : ctx->fpr[0];\n";
const TAKE: &str = "        if (!mouse_taken) { mouse_taken = 1; mouse_direct = acit_camera_turn(\"lock\", mouse_angles, acit_mouse_now()); }\n";

fn stick_read(func: &str) -> String {
    STICK_READ.replace("{:08X}", &format!("{:08X}", address(func) + 0x104))
}

fn old_follow_mouse() -> Vec<String> {
    recipe()["OLD_FOLLOW_MOUSE"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

/// func_000459D4 as v1.0.0's step 22 (or its update 1.20 recipe) left it.
fn old_patched_follow(update120: bool) -> String {
    let all = old_follow_mouse();
    let old = if update120 {
        // head; after the yaw call; before the pitch line
        [all[3].clone(), all[5].clone(), all[4].clone()]
    } else {
        [all[0].clone(), all[1].clone(), all[2].clone()]
    };
    let mut f = camera_function("func_000459D4", "follow");
    let head = "void func_000459D4(ppu_context* ctx) {\n";
    f = f.replacen(head, &format!("{head}{}", old[0]), 1);
    let call = "        ctx->lr = 0x00045D6C;";
    f = f.replacen(call, &format!("{}{call}", old[1]), 1);
    let pitch = "        ctx->fpr[3] = ppu_fp_single(ppu_fsub(ctx->fpr[31], ctx->fpr[1]));";
    f.replacen(pitch, &format!("{}{pitch}", old[2]), 1)
}

/// The lock camera's lines the recipes look for: the stick read (+0x104), the tilt gate, and
/// the yaw step's call (+0x4C8).
fn lock_function(func: &str) -> String {
    let f = camera_function(func, "lock");
    let head = "        ctx->gpr[3] = 0;\n";
    f.replacen(head, &format!("{head}{}", stick_read(func)), 1)
}

/// The lock camera as an earlier recipe left it: the yaw only (round 6), or with the tilt
/// written into [r1+0x78] right after the stick read (round 7).
fn old_lock(func: &str, tilt_after_read: bool) -> String {
    let mut f = lock_function(func);
    let head = format!("void {func}(ppu_context* ctx) {{\n");
    f = f.replacen(&head, &format!("{head}        double mouse_angles[2] = {{0, 0}}; int mouse_taken = 0, mouse_direct = 0;   /* acit */\n"), 1);
    let call = format!("        ctx->lr = 0x{:08X};", address(func) + 0x4C8);
    f = f.replacen(
        &call,
        &format!("{TAKE}        if (mouse_direct) ctx->fpr[1] -= mouse_angles[0];   /* acit mouse: lock */\n{call}"),
        1,
    );
    if tilt_after_read {
        let read = stick_read(func);
        f = f.replacen(
            &read,
            &format!(
                "{read}{TAKE}        if (mouse_direct) {{ uint32_t yb = vm_read32(ctx->gpr[1] + 0x78); float y; memcpy(&y, &yb, 4);\n          y = (float)fmin(fmax(y + mouse_angles[1] * 20.0, -1.0), 1.0);\n          memcpy(&yb, &y, 4); vm_write32(ctx->gpr[1] + 0x78, yb); }}   /* acit mouse: lock */\n"
            ),
            1,
        );
    }
    f
}

/// A lift of one chunk: the cameras of `table`, with `follow` as the follow camera.
fn lift(dir: &Path, follow: &str, table: &str) -> PathBuf {
    let mut parts = vec!["#include \"ppu_recomp.h\"\n".to_owned()];
    parts.push(if follow.contains("acit_camera_take") {
        recipe()["OLD_MOUSE_DECL"].as_str().unwrap().to_owned()
    } else {
        String::new()
    });
    for (name, func) in cameras(table) {
        parts.push(match name.as_str() {
            "follow" => follow.to_owned(),
            "lock" => lock_function(&func),
            _ => camera_function(&func, &name),
        });
    }
    if table == "_DISC_CAMERAS" {
        // patch-lift's later steps stop a disc lift without their functions.
        parts.push(later_steps());
    }
    let path = dir.join("ppu_recomp_000.cpp");
    write(&path, &parts.concat());
    path
}

fn patch(dir: &Path) -> String {
    let o = patch_lift().arg(dir).output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    stdout(&o)
}

/// The update 1.20 path: that profile is only chosen for its own executable, which a test
/// doesn't have, so the test runs the camera pass with the profile itself.
fn patch_update120(dir: &Path) -> String {
    let o = patch_lift()
        .arg("--mouse-cameras")
        .arg(dir)
        .arg("BCUS98124-1.20")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", text(&o));
    stdout(&o)
}

fn function_of(text: &str, func: &str) -> String {
    let start = text
        .find(&format!("void {func}(ppu_context* ctx) {{"))
        .unwrap();
    let end = start + text[start..].find("\n}\n").unwrap();
    text[start..end].to_owned()
}

fn follow_of(path: &Path) -> (String, String) {
    let text = read(path);
    let follow = function_of(&text, "func_000459D4");
    (text, follow)
}

fn fresh_follow() -> String {
    camera_function("func_000459D4", "follow")
}

#[test]
fn v100_patch_is_replaced() {
    let d = Scratch::new("v100");
    let path = lift(&d, &old_patched_follow(false), "_DISC_CAMERAS");
    let out = patch(&d);
    assert!(
        out.contains("v1.0.0 follow camera patch taken out"),
        "{out}"
    );
    assert!(out.contains("mouse hooks in all 10 cameras"), "{out}");
    let (text, follow) = follow_of(&path);
    assert_eq!(
        follow.matches("double mouse_angles[2]").count(),
        1,
        "{follow}"
    );
    assert!(!text.contains("acit_camera_take"));
    assert!(follow.contains("acit_camera_turn(\"follow\""));
    // And again: nothing more goes in.
    patch(&d);
    assert_eq!(read(&path), text);
}

#[test]
fn v100_update120_patch_is_replaced() {
    let d = Scratch::new("v100-u120");
    // The 1.20 lift: its own camera table (two cameras sit elsewhere), patched by the 1.20
    // camera pass.
    assert_ne!(cameras("UPDATE120_CAMERAS"), cameras("_DISC_CAMERAS"));
    let path = lift(&d, &old_patched_follow(true), "UPDATE120_CAMERAS");
    let out = patch_update120(&d);
    assert!(out.contains("taken out"), "{out}");
    assert!(
        out.contains("mouse hooks in all 10 cameras (BCUS98124-1.20)"),
        "{out}"
    );
    let (_, follow) = follow_of(&path);
    assert_eq!(
        follow.matches("double mouse_angles[2]").count(),
        1,
        "{follow}"
    );
    assert!(!follow.contains("acit_camera_take"));
}

#[test]
fn fresh_lift_is_patched_once() {
    let d = Scratch::new("fresh");
    let path = lift(&d, &fresh_follow(), "_DISC_CAMERAS");
    let out = patch(&d);
    assert!(!out.contains("taken out"), "{out}");
    let (_, follow) = follow_of(&path);
    assert_eq!(
        follow.matches("double mouse_angles[2]").count(),
        1,
        "{follow}"
    );
}

fn check_lock(path: &Path, func: &str) -> String {
    let text = read(path);
    let lock = function_of(&text, func);
    assert_eq!(lock.matches("/* acit mouse: lock */").count(), 2, "{lock}");
    assert_eq!(lock.matches("double mouse_angles[2]").count(), 1, "{lock}");
    assert_eq!(
        lock.matches("ctx->fpr[1] -= mouse_angles[0];").count(),
        1,
        "{lock}"
    );
    assert!(!lock.contains("vm_write32(ctx->gpr[1] + 0x78"), "{lock}");
    // The tilt goes on the stick input right before the game's gate, the other way up from
    // mouse_angles[1].
    let tilt = lock
        .find("ctx->fpr[13] = (float)fmin(fmax(ctx->fpr[13] - mouse_angles[1] * 20.0, -1.0), 1.0);")
        .unwrap_or_else(|| panic!("no tilt: {lock}"));
    assert!(tilt < lock.find(GATE.trim()).unwrap(), "{lock}");
    let read_at = lock
        .find(&format!("ctx->lr = 0x{:08X};", address(func) + 0x104))
        .unwrap();
    assert!(read_at < tilt, "{lock}");
    text
}

#[test]
fn old_lock_patch_gets_tilt() {
    for update120 in [false, true] {
        let table = if update120 {
            "UPDATE120_CAMERAS"
        } else {
            "_DISC_CAMERAS"
        };
        let func = camera_of(table, "lock");
        let d = Scratch::new("old-lock");
        let follow = camera_function(&camera_of(table, "follow"), "follow");
        let path = lift(&d, &follow, table);
        let text = read(&path);
        let fresh = lock_function(&func);
        write(
            &path,
            &text.replacen(&fresh, &old_lock(&func, update120), 1),
        );
        let run = |d: &Path| {
            if update120 {
                patch_update120(d)
            } else {
                patch(d)
            }
        };
        let out = run(&d);
        assert!(
            out.contains("earlier lock camera patch replaced"),
            "update120 {update120}: {out}"
        );
        let text = check_lock(&path, &func);
        // And again: nothing more goes in.
        run(&d);
        assert_eq!(read(&path), text, "update120 {update120}");
    }
}

#[test]
fn fresh_lock_gets_yaw_and_tilt() {
    let d = Scratch::new("fresh-lock");
    let path = lift(&d, &fresh_follow(), "_DISC_CAMERAS");
    patch(&d);
    check_lock(&path, &camera_of("_DISC_CAMERAS", "lock"));
}

/// A lift patched when strafe's pitch went the other way up (+=) gets it the way up of the
/// recipe now, once, and nothing else changes.
#[test]
fn strafe_pitch_the_other_way_up_is_replaced() {
    let d = Scratch::new("strafe");
    let path = lift(&d, &fresh_follow(), "_DISC_CAMERAS");
    patch(&d);
    let now = read(&path);
    let want = recipe()["MOUSE_CAMERAS"]["strafe"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e[2].as_str().unwrap())
        .find(|t| t.contains("mouse_angles[1]"))
        .unwrap();
    assert!(now.contains(want));
    let line = format!("{want}   /* acit mouse: strafe */");
    assert_eq!(now.matches(&line).count(), 1);
    let other = if want.contains("-=") {
        want.replace("-=", "+=")
    } else {
        want.replace("+=", "-=")
    };
    write(
        &path,
        &now.replace(&line, &format!("{other}   /* acit mouse: strafe */")),
    );
    let out = patch(&d);
    assert!(
        out.contains("earlier strafe camera patch replaced"),
        "{out}"
    );
    assert_eq!(read(&path), now);
}

/// The lift the shipped v1.0.0 USA Windows exes came from: patched by 494cfa6's recipe (text as
/// it was there), with its three declarations at the top.
#[test]
fn follow_patch_of_494cfa6_is_replaced() {
    let mut f = fresh_follow();
    let changes = [
        // 494cfa6:scripts/patch_lift.py, the follow-camera distances step
        (
            "void func_000459D4(ppu_context* ctx) {",
            "void func_000459D4(ppu_context* ctx) {\n        double mouse_angles[2] = {};\n        const int mouse_direct = acit_camera_take(mouse_angles, SDL_GetPerformanceCounter() * (1000000000.0 / SDL_GetPerformanceFrequency()));",
        ),
        (
            "        ctx->lr = 0x00045D6C; func_00633C34(ctx); DRAIN_TRAMPOLINE(ctx);",
            "        if (mouse_direct) ctx->fpr[1] = -mouse_angles[0];\n        ctx->lr = 0x00045D6C; func_00633C34(ctx); DRAIN_TRAMPOLINE(ctx);",
        ),
        (
            "        ctx->fpr[3] = ppu_fp_single(ppu_fsub(ctx->fpr[31], ctx->fpr[1]));",
            "        if (mouse_direct) {
            uint32_t lb=vm_read32(ctx->gpr[30]-0x7F24), hb=vm_read32(ctx->gpr[30]-0x7F1C);
            float lo,hi; memcpy(&lo,&lb,4); memcpy(&hi,&hb,4);
            const double target=mouse_angles[1]-ctx->fpr[1];
            ctx->fpr[31]=fmin(fmax(target,lo),hi)+ctx->fpr[1];
        }
        ctx->fpr[3] = ppu_fp_single(ppu_fsub(ctx->fpr[31], ctx->fpr[1]));",
        ),
    ];
    for (old, new) in changes {
        assert_eq!(f.matches(old).count(), 1, "{old}");
        f = f.replacen(old, new, 1);
    }
    let decls = "extern \"C\" int acit_camera_take(double*, unsigned long long);\n\
                 extern \"C\" unsigned long long SDL_GetPerformanceCounter(void);\n\
                 extern \"C\" unsigned long long SDL_GetPerformanceFrequency(void);\n";
    let d = Scratch::new("494cfa6");
    let path = lift(&d, &f, "_DISC_CAMERAS");
    let text = read(&path);
    let i = text.find('\n').unwrap() + 1;
    write(&path, &format!("{}{decls}{}", &text[..i], &text[i..]));
    let out = patch(&d);
    assert!(
        out.contains("v1.0.0 follow camera patch taken out"),
        "{out}"
    );
    let (text, follow) = follow_of(&path);
    assert_eq!(
        follow.matches("double mouse_angles[2]").count(),
        1,
        "{follow}"
    );
    assert!(!text.contains("acit_camera_take"));
    assert_eq!(
        text.matches("extern \"C\" unsigned long long SDL_GetPerformanceCounter(void);")
            .count(),
        1
    );
    assert!(follow.contains("acit_camera_turn(\"follow\""));
    patch(&d);
    assert_eq!(read(&path), text);
}

#[test]
fn unknown_old_patch_stops() {
    let d = Scratch::new("unknown");
    let follow = old_patched_follow(false).replace(
        "mouse_angles[0];   /* acit: added",
        "mouse_angles[0] * 2;   /* acit: added",
    );
    lift(&d, &follow, "_DISC_CAMERAS");
    let o = patch_lift().arg(&*d).output().unwrap();
    assert!(!o.status.success());
    assert!(text(&o).contains("regenerate the lift"), "{}", text(&o));
}
