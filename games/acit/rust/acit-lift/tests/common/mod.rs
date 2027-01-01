//! What the lift tool tests share: the checkout, scratch folders, the built tools and the mouse
//! recipe patch-lift prints. No game files.
#![allow(dead_code, reason = "each test file uses a part")]

use serde_json::Value;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// games/acit: the root every tool takes as `--root`.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A scratch folder of its own, removed when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "acit-lift-test-{}-{tag}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

/// stdout then stderr, for messages and `contains` checks.
pub fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

pub fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// patch-lift with this checkout as its root.
pub fn patch_lift() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_patch-lift"));
    c.arg("--root").arg(root());
    c
}

pub fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap()
}

pub fn write(p: &Path, s: &str) {
    fs::write(p, s).unwrap();
}

/// MOUSE_CAMERAS, _DISC_CAMERAS, UPDATE120_CAMERAS, OLD_FOLLOW_MOUSE and OLD_MOUSE_DECL, from
/// `patch-lift --mouse-recipe`.
pub fn recipe() -> &'static Value {
    static R: OnceLock<Value> = OnceLock::new();
    R.get_or_init(|| {
        let o = patch_lift().arg("--mouse-recipe").output().unwrap();
        assert!(o.status.success(), "{}", text(&o));
        serde_json::from_slice(&o.stdout).unwrap()
    })
}

/// A recipe table of camera name to lifted function, in name order.
pub fn cameras(table: &str) -> Vec<(String, String)> {
    let mut v: Vec<_> = recipe()[table]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect();
    v.sort();
    v
}

pub fn camera_of(table: &str, name: &str) -> String {
    recipe()[table][name].as_str().unwrap().to_owned()
}

/// The guest address of `func_XXXXXXXX`.
pub fn address(func: &str) -> u32 {
    u32::from_str_radix(&func[5..], 16).unwrap()
}

/// A camera function with only the lines the mouse recipe for `camera` looks for.
pub fn camera_function(func: &str, camera: &str) -> String {
    let start = address(func);
    let mut lines = vec![
        format!("void {func}(ppu_context* ctx) {{"),
        "        ctx->gpr[3] = 0;".to_owned(),
    ];
    for edit in recipe()["MOUSE_CAMERAS"][camera].as_array().unwrap() {
        let (kind, at) = (edit[0].as_str().unwrap(), &edit[1]);
        if kind == "text" {
            lines.push(format!("        {}", at.as_str().unwrap()));
        } else {
            let at = u32::try_from(at.as_u64().unwrap()).unwrap();
            lines.push(format!(
                "        ctx->lr = 0x{:08X}; func_00633C34(ctx); DRAIN_TRAMPOLINE(ctx);",
                start + at
            ));
        }
        lines.push("        ctx->gpr[4] = 1;".to_owned());
    }
    lines.push("}".to_owned());
    lines.join("\n") + "\n"
}

/// The native PPU functions patch-lift step 31 hooks on a disc lift: only their heads matter.
const NATIVE: [&str; 8] = [
    "0094A52C", "0094A638", "0094A72C", "005E7124", "00629B6C", "00623580", "00554A24", "0055A35C",
];

/// The functions patch-lift's later steps must find on a disc lift, with the lines they look
/// for: the transform job's submit and wait (#29) the two polls (#32) and a physics wait (#39). The native PPU
/// functions (#31) only need a head.
const LATER_STEPS: &str = "void func_00644FC0(ppu_context* ctx) {
        ctx->gpr[0] = vm_read32(ctx->gpr[31] + 0x108);
        if (((ctx->cr >> 2) & 1)) goto loc_00645000;
        vm_write64(ctx->gpr[31] + 0x388, ctx->gpr[3]);
loc_00645000:
        return;
}
void func_00696614(ppu_context* ctx) {
        ctx->gpr[3] = (int64_t)(int32_t)(0x1E);
        ctx->gpr[11] = (int64_t)(int32_t)(0x8D);
        lv2_syscall(ctx);
        return;
}
void func_005C50AC(ppu_context* ctx) {
        ctx->gpr[3] = (int64_t)(int32_t)(0x32);
        ctx->gpr[11] = (int64_t)(int32_t)(0x8D);
        lv2_syscall(ctx);
        return;
}
void func_00644F74(ppu_context* ctx) {
        ctx->gpr[3] = ctx->gpr[29] + (int64_t)(0x388);
        ctx->lr = 0x00644F90; func_00600000(ctx); DRAIN_TRAMPOLINE(ctx);
        return;
}
";

/// The camera manager's finish, as far as step 35 (photo mode) looks at it.
const CAMERA_FINISH: &str = "void func_004E60E4(ppu_context* ctx) {
        ctx->gpr[31] = ctx->gpr[3] | ctx->gpr[3];
        { float ftmp = (float)ctx->fpr[6]; uint32_t tmp; memcpy(&tmp, &ftmp, 4); vm_write32(ctx->gpr[31] + 0x2940, tmp); }
        ctx->lr = 0x004E6240; func_004E4EB8(ctx); DRAIN_TRAMPOLINE(ctx);
        { float ftmp = (float)ctx->fpr[7]; uint32_t tmp; memcpy(&tmp, &ftmp, 4); vm_write32(ctx->gpr[31] + 0x2908, tmp); }
        ctx->lr = 0x004E630C; func_00627BE8(ctx); DRAIN_TRAMPOLINE(ctx);
        return;
}
";

/// What patch-lift's steps after the mouse cameras need on a disc lift ([`LATER_STEPS`] and the
/// native functions).
pub fn later_steps() -> String {
    let natives: String = NATIVE
        .iter()
        .map(|a| format!("void func_{a}(ppu_context* ctx) {{\n        return;\n}}\n"))
        .collect();
    // A physics wait's rest hints (#39).
    let rest = "        ctx->gpr[31] = ctx->gpr[31] | ctx->gpr[31];\n".repeat(32);
    let wait = format!("void func_0055674C(ppu_context* ctx) {{\n{rest}        return;\n}}\n");
    format!("{LATER_STEPS}{wait}{natives}{CAMERA_FINISH}")
}
