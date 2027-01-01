//! Post-lift source patches for A Crack in Time (re-run after every lift). It replaced
//! scripts/patch_lift.py, scripts/update120_hooks.py and scripts/fix_vmx_alias.py, and
//! writes the same bytes they did.
//!
//!     patch-lift [RECOMP] [--elf EBOOT.ELF] [--profile PROFILE] [--root APH]
//!     patch-lift --check-profile EBOOT.ELF [PROFILE|auto]
//!     patch-lift --identify-profile EBOOT.ELF [PROFILE|auto]
//!     patch-lift --apply-update-hooks RECOMP EBOOT.ELF
//!     patch-lift --fix-vmx RECOMP [--check]
//!
//! 1. Guest setjmp/longjmp (Lua error handling: luaD_rawrunprotected at 0x50A6BC calls
//!    setjmp 0x90B138; luaD_throw at 0x50A83C calls longjmp 0x90B25C). A static lift turns
//!    longjmp into "restore guest regs, return to caller", which falls through with r3=1
//!    and dereferences garbage. Here the protected frame does a real host setjmp in its own
//!    C frame (registered on a per-thread stack keyed by the guest jmp_buf), and the lifted
//!    longjmp, after restoring guest registers exactly as before, host-longjmps to it.
//! 2. GPU-idle wait in func_005CB084 (0x5CB1AC): the title reads ctrl->get once and spins
//!    until ctrl->put equals it. Re-read get inside the loop, which is what the source meant.
//! 3. End-of-frame blit in func_005F3E50: tell the runtime at both put writes so the FIFO
//!    walker catches up first (crates/engine/src/acit acit_gcm_put_moved has the full account).
//! 11. Vector instructions whose destination is also a source (src/vmx.rs).
//!
//! The numbered steps below keep scripts/patch_lift.py's numbers and comments.
//!
//! Guest addresses are written as retarget (crates/guest-addr) rewrites them for another disc:
//! func_XXXXXXXX, loc_XXXXXXXX and 0x00XXXXXX (update 1.20's in lower case, which it leaves).
//!
//! Speed: each chunk's lifted functions are listed once, and a step whose function is not
//! in that chunk is not looked for again.

use acit_lift::{
    Result, base, contains, count, find, find_from, insert_after_include, lifted_sources, profile,
    replace_all, replace_first, rfind, splice, update120, vmx,
};
use regex::bytes::{Captures, Regex};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

// ---- helpers -----------------------------------------------------------------------------

/// The function NAME's span: (start of its head, start of its body, its closing "\n}\n").
fn func_span(src: &[u8], name: &str) -> Result<Option<(usize, usize, usize)>> {
    let head = acit_lift::func_head(src, name);
    let Some(start) = find(src, head.as_bytes()) else {
        return Ok(None);
    };
    let body = start + head.len();
    let end = find_from(src, b"\n}\n", body)
        .ok_or_else(|| format!("{name}: substring not found (no closing brace)"))?;
    Ok(Some((start, body, end)))
}

/// The lifted function names in a chunk ("void func_XXXXXXXX(...) {\n" with either of
/// acit_lift::LIFTED_PARAMS, anywhere, as func_span would find them).
fn function_names(src: &[u8]) -> HashSet<Vec<u8>> {
    let mut names = HashSet::new();
    for i in memchr::memmem::find_iter(src, b"void func_") {
        let name = i + 5;
        let close = name + 13;
        let head = |p: &str| {
            let tail = [p.as_bytes(), b" {\n"].concat();
            src.len() >= close + tail.len() && src[close..close + tail.len()] == tail[..]
        };
        if acit_lift::LIFTED_PARAMS.iter().any(|p| head(p)) {
            names.insert(src[name..close].to_vec());
        }
    }
    names
}

fn assert_that(cond: bool, msg: impl Into<String>) -> Result<()> {
    if cond {
        Ok(())
    } else {
        Err(format!("AssertionError: {}", msg.into()))
    }
}

/// The 1.00 disc's hooks in one chunk.
struct Chunk<'a> {
    src: Vec<u8>,
    names: HashSet<Vec<u8>>,
    changed: bool,
    build_title: &'a str,
}

impl Chunk<'_> {
    fn span(&self, name: &str) -> Result<Option<(usize, usize, usize)>> {
        if !self.names.contains(name.as_bytes()) {
            return Ok(None);
        }
        func_span(&self.src, name)
    }

    fn fn_contains(&self, sp: (usize, usize, usize), needle: &str) -> bool {
        contains(&self.src[sp.0..sp.2], needle.as_bytes())
    }

    fn has(&self, needle: &str) -> bool {
        contains(&self.src, needle.as_bytes())
    }

    fn set_fn(&mut self, sp: (usize, usize, usize), fun: &[u8]) {
        self.src = splice(&self.src, sp.0, sp.2, fun);
    }

    /// The declaration after the first #include, unless `test` is in the chunk already.
    fn declare(&mut self, test: &str, decl: &str) -> Result<()> {
        if !self.has(test) {
            self.src = insert_after_include(&self.src, decl.as_bytes())?;
        }
        Ok(())
    }

    /// Insert `line` after a function's head (replace head with head + line).
    fn after_head(fun: &[u8], name: &str, line: &str) -> Vec<u8> {
        let head = acit_lift::func_head(fun, name);
        replace_first(fun, head.as_bytes(), format!("{head}{line}").as_bytes())
    }

    fn uses_usa(&self) -> bool {
        self.build_title == "BCUS98124"
    }
}

/// Script (Lua C) functions traced by APH_LUA_CTRACE; addresses from the title's
/// registration table of (name, function descriptor) pairs at ~0xC8D000.
const LUA_CTRACE: &[(&str, &str)] = &[
    ("func_00279EA8", "actor_speak"),
    ("func_00279E18", "actor_is_speaking"),
    ("func_00279FD4", "make_actor"),
    ("func_00279828", "actor_move"),
    ("func_00290804", "queue_scene"),
    ("func_00290A2C", "queue_movie"),
    ("func_00290998", "queue_cinematic"),
    ("func_00290E8C", "on_next_cine_end"),
    ("func_002918C8", "on_elapsed"),
    ("func_00290BD8", "unset_event"),
    ("func_00288928", "set_follow_cam"),
    ("func_002882B0", "activate_cam"),
    ("func_00281774", "hero_lockout_control"),
    ("func_00282DA0", "hero_give_weapon"),
    ("func_00292E84", "has_valid_checkpoint"),
    ("func_00292EC8", "checkpoint"),
    ("func_0028B398", "warp"),
    ("func_00279350", "scene_show_subtitle"),
    ("func_002792EC", "scene_hide_subtitle"),
    ("func_00507EC4", "print"),
    ("func_0051C048", "stop_all_vo"),
    ("func_00521804", "run_script"),
    ("func_00292B5C", "add_mission"),
    ("func_00292D44", "request_auto_save"),
    ("func_0026DC64", "qwark_door_enable_break"),
    ("func_0052194C", "screen_out"),
    ("func_0007DE04", "screen_out2"),
    // space: what makes a planet / moon landable, and the ship radio
    ("func_0026C71C", "space_enable_planet"),
    ("func_0026C7EC", "space_enable_moon"),
    ("func_0026C964", "space_land_ship"),
    ("func_0026C0A0", "space_unlock_level"),
    ("func_0026C5D4", "space_set_planet_tag"),
    ("func_0026C678", "space_set_moon_tag"),
    ("func_0026C58C", "space_enable_takeoff"),
    ("func_0026C268", "space_set_objective"),
    ("func_0026B5E4", "space_show_radio"),
    ("func_0026BA24", "space_set_radio_channel"),
    // the radio's chain (global space_radio.lua): each track's end starts the next
    ("func_00285B54", "play_music"),
    ("func_00285ADC", "stop_music"),
    ("func_00291444", "on_audio_end"),
    ("func_0051CF70", "play_explicit_dialog_spec"),
    ("func_0051D078", "play_explicit_sound_spec"),
    ("func_0051C4D8", "stop_vo"),
];

fn patch_chunk(c: &mut Chunk) -> Result<()> {
    // Each half is tested on its own function: the lifter may put the setjmp caller and
    // longjmp in different chunks.
    if let Some(sp) = c.span("func_0050A6BC")?
        && !c.fn_contains(sp, "acit_jb_push")
    {
        let mut fun = c.src[sp.0..sp.2].to_vec();
        let call = b"ctx->lr = 0x0050A6F8; func_0090B138(ctx); DRAIN_TRAMPOLINE(ctx);";
        assert_that(
            contains(&fun, call),
            "rawrunprotected setjmp call not found",
        )?;
        fun = Chunk::after_head(&fun, "func_0050A6BC", "        RacJbFrame _jbf;\n");
        fun = replace_first(
                &fun,
                call,
                b"ctx->lr = 0x0050A6F8;\n        acit_jb_push(&_jbf, (uint32_t)ctx->gpr[3]);\n        if (setjmp(_jbf.env) == 0) { func_0090B138(ctx); DRAIN_TRAMPOLINE(ctx); }\n        else { g_trampoline_fn = 0; PPU_CTX_CHANGED(ctx); /* longjmp landed: guest regs restored, r3 = val */ }",
            );
        // pop the frame on the (only) normal exit
        let tail = rfind(&fun, b"        return;")
            .ok_or("substring not found: return in func_0050A6BC")?;
        fun = splice(&fun, tail, tail, b"        acit_jb_pop(&_jbf);\n");
        c.set_fn(sp, &fun);
        c.changed = true;
    }

    if let Some(sp) = c.span("func_0090B25C")?
        && !c.fn_contains(sp, "acit_longjmp")
    {
        let mut fun = c.src[sp.0..sp.2].to_vec();
        fun = Chunk::after_head(
            &fun,
            "func_0090B25C",
            "        uint32_t _jb = (uint32_t)ctx->gpr[3];\n",
        );
        let first_ret =
            find(&fun, b"        return;").ok_or("substring not found: return in func_0090B25C")?;
        fun = splice(&fun, first_ret, first_ret, b"        acit_longjmp(_jb);\n");
        c.set_fn(sp, &fun);
        c.changed = true;
    }

    if let Some(sp) = c.span("func_005CB084")?
        && !c.has("/* acit: get re-read */")
    {
        let fun = c.src[sp.0..sp.2].to_vec();
        let old = b"        ctx->gpr[29] = vm_read32(ctx->gpr[12] + 0x4);\nloc_005CB1BC:\n";
        assert_that(
            contains(&fun, old),
            "GPU idle wait not found in func_005CB084",
        )?;
        let fun = replace_first(
                &fun,
                old,
                b"loc_005CB1BC:\n        ctx->gpr[29] = vm_read32(ctx->gpr[12] + 0x4);   /* acit: get re-read */\n",
            );
        c.set_fn(sp, &fun);
        c.changed = true;
    }

    if let Some(sp) = c.span("func_0050A83C")?
        && !c.has("acit_lua_throw_hook")
    {
        let fun = Chunk::after_head(
            &c.src[sp.0..sp.2],
            "func_0050A83C",
            "        acit_lua_throw_hook(ctx);   /* acit: log Lua errors */\n",
        );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_lua_throw_hook",
            "extern \"C\" void acit_lua_throw_hook(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    if let Some(sp) = c.span("func_0005069C")?
        && !c.has("acit_lua_exec_hook")
    {
        let fun = Chunk::after_head(
            &c.src[sp.0..sp.2],
            "func_0005069C",
            "        acit_lua_exec_hook(ctx);   /* acit: log Lua execute() strings */\n",
        );
        c.set_fn(sp, &fun);
        c.src = insert_after_include(
            &c.src,
            b"extern \"C\" void acit_lua_exec_hook(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 12. Sound starts (crates/engine/src/acit acit_snd_play_hook): func_00577ED8 is the
    //     engine's play-a-sound-spec entry; func_0057AEC0 is the virtual it ends in. Their
    //     callers and arguments say what is playing -- the DualSense speaker routing keys on them.
    for (fname, tag) in [
        ("func_00577ED8", 0),
        ("func_0057AEC0", 1),
        ("func_006DDC90", 2),
        ("func_00979CF0", 3),
    ] {
        if let Some(sp) = c.span(fname)?
            && !c.fn_contains(sp, "acit_snd_play_hook")
        {
            let fun = c.src[sp.0..sp.2].to_vec();
            let head = acit_lift::func_head(&fun, fname);
            assert_that(
                count(&fun, head.as_bytes()) == 1,
                format!("{fname} head not found"),
            )?;
            let fun = Chunk::after_head(
                &fun,
                fname,
                &format!(
                    "        acit_snd_play_hook(ctx, {tag});   /* acit: sound starts (DualSense routing) */\n"
                ),
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_snd_play_hook",
                "extern \"C\" void acit_snd_play_hook(ppu_context* ctx, int tag);\n",
            )?;
            c.changed = true;
        }
    }

    //     func_006DDC90 starts one Insomniac sound instance through SCREAM's func_00979CF0;
    //     the instance's stops (acit_snd_stop_hook, r3 = the instance): func_006DE478 sets
    //     its stopping flag, func_006DDC58 stops it at once.
    for (fname, tag) in [("func_006DE478", 0), ("func_006DDC58", 1)] {
        if let Some(sp) = c.span(fname)?
            && !c.fn_contains(sp, "acit_snd_stop_hook")
        {
            let fun = c.src[sp.0..sp.2].to_vec();
            let head = acit_lift::func_head(&fun, fname);
            assert_that(
                count(&fun, head.as_bytes()) == 1,
                format!("{fname} head not found"),
            )?;
            let fun = Chunk::after_head(
                &fun,
                fname,
                &format!(
                    "        acit_snd_stop_hook(ctx, {tag});   /* acit: sound stops (DualSense speaker) */\n"
                ),
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_snd_stop_hook",
                "extern \"C\" void acit_snd_stop_hook(ppu_context* ctx, int tag);\n",
            )?;
            c.changed = true;
        }
    }
    if let Some(sp) = c.span("func_006DDC90")?
        && !c.fn_contains(sp, "acit_snd_start_end")
    {
        let mut fun = c.src[sp.0..sp.2].to_vec();
        assert_that(
            count(&fun, b"        return;") == 1,
            "func_006DDC90: expected exactly one return",
        )?;
        let tail = rfind(&fun, b"        return;").unwrap();
        fun = splice(&fun, tail, tail, b"        acit_snd_start_end();\n");
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_snd_start_end",
            "extern \"C\" void acit_snd_start_end(void);\n",
        )?;
        c.changed = true;
    }

    // 4. Start skips movies (crates/engine/src/acit): the movie-slot update's "still playing" result
    //    and every BinkOpen go through hooks.
    const MOVIE_DECLS: &str = "extern \"C\" uint32_t acit_movie_update_hook(uint32_t slot, uint32_t playing);\nextern \"C\" void acit_bink_opened(uint32_t bink, uint32_t path_ea);\n";
    if let Some(sp) = c.span("func_006511BC")?
        && !c.fn_contains(sp, "acit_movie_update_hook")
    {
        let mut fun = c.src[sp.0..sp.2].to_vec();
        let anchor = b"        ctx->gpr[28] = ctx->gpr[3] + ctx->gpr[0];\n";
        assert_that(
            contains(&fun, anchor),
            "movie slot computation not found in func_006511BC",
        )?;
        fun = Chunk::after_head(&fun, "func_006511BC", "        uint32_t _rac_slot = 0;\n");
        fun = replace_first(
            &fun,
            anchor,
            &[
                &anchor[..],
                b"        _rac_slot = (uint32_t)ctx->gpr[28];   /* acit: movie slot */\n",
            ]
            .concat(),
        );
        let tail = rfind(&fun, b"        return;")
            .ok_or("substring not found: return in func_006511BC")?;
        fun = splice(
            &fun,
            tail,
            tail,
            b"        ctx->gpr[3] = acit_movie_update_hook(_rac_slot, (uint32_t)ctx->gpr[3]);\n",
        );
        c.set_fn(sp, &fun);
        c.declare("uint32_t acit_movie_update_hook", MOVIE_DECLS)?;
        c.changed = true;
    }

    if let Some(sp) = c.span("func_0065282C")?
        && !c.fn_contains(sp, "acit_bink_opened")
    {
        let mut fun = c.src[sp.0..sp.2].to_vec();
        for lr in ["0x0065298C", "0x006529E4"] {
            let call = format!("ctx->lr = {lr}; func_009A8798(ctx); DRAIN_TRAMPOLINE(ctx);");
            assert_that(
                contains(&fun, call.as_bytes()),
                "BinkOpen call not found in func_0065282C",
            )?;
            fun = replace_first(
                    &fun,
                    call.as_bytes(),
                    format!(
                        "{{ uint32_t _rac_path = (uint32_t)ctx->gpr[3]; {call} acit_bink_opened((uint32_t)ctx->gpr[3], _rac_path); }}"
                    )
                    .as_bytes(),
                );
        }
        c.set_fn(sp, &fun);
        c.declare("void acit_bink_opened", MOVIE_DECLS)?;
        c.changed = true;
    }

    // 5. Every cutscene skippable (crates/engine/src/acit acit_force_abort).
    for (fname, kind) in [
        ("func_0004E7B8", 0),
        ("func_0004E598", 1),
        ("func_0004E6F0", 2),
    ] {
        if let Some(sp) = c.span(fname)?
            && !c.fn_contains(sp, "acit_force_abort")
        {
            let fun = Chunk::after_head(
                &c.src[sp.0..sp.2],
                fname,
                &format!("        acit_force_abort((uint32_t)ctx->gpr[5], {kind});   /* acit */\n"),
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_force_abort",
                "extern \"C\" void acit_force_abort(uint32_t opts, int kind);\n",
            )?;
            c.changed = true;
        }
    }

    // 6. End-of-frame blit (crates/engine/src/acit acit_gcm_put_moved): the two ctrl->put writes
    //    at the tail of func_005F3E50.
    if let Some(sp) = c.span("func_005F3E50")?
        && !c.fn_contains(sp, "acit_gcm_put_moved")
    {
        let mut fun = c.src[sp.0..sp.2].to_vec();
        // put = end of the scratch packet; the title then waits for idle itself
        let l1 = "        vm_write32(ctx->gpr[28] + 0x0, ctx->gpr[7]);\n";
        let l2 = "        ctx->lr = 0x005F4324; func_0066117C(ctx); DRAIN_TRAMPOLINE(ctx);\n";
        // put = the other main buffer (the return JUMP's target); no wait follows
        let s1 = "        vm_write32(ctx->gpr[24] + 0x0, ctx->gpr[25]);\n";
        let s2 = "        vm_write32(ctx->gpr[23] + 0x0, ctx->gpr[21]);\n";
        let (first, second) = (format!("{l1}{l2}"), format!("{s1}{s2}"));
        assert_that(
            count(&fun, first.as_bytes()) == 1,
            "first put write not found in func_005F3E50",
        )?;
        assert_that(
            count(&fun, second.as_bytes()) == 1,
            "second put write not found in func_005F3E50",
        )?;
        fun = replace_first(
            &fun,
            first.as_bytes(),
            format!("{l1}        acit_gcm_put_moved(0);   /* acit: wake the FIFO walker */\n{l2}")
                .as_bytes(),
        );
        fun = replace_first(
                &fun,
                second.as_bytes(),
                format!("{s1}        acit_gcm_put_moved(1);   /* acit: RSX takes the return JUMP now */\n{s2}").as_bytes(),
            );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_gcm_put_moved",
            "extern \"C\" void acit_gcm_put_moved(int wait);\n",
        )?;
        c.changed = true;
    }

    // 7. Test hook APH_START_LEVEL (crates/engine/src/acit acit_level_change): the level id
    //    argument of the level change func_0029A4F4.
    if let Some(sp) = c.span("func_0029A4F4")?
        && !c.fn_contains(sp, "acit_level_change")
    {
        let fun = Chunk::after_head(
            &c.src[sp.0..sp.2],
            "func_0029A4F4",
            "        ctx->gpr[3] = acit_level_change((uint32_t)ctx->gpr[3]);   /* acit */\n",
        );
        c.set_fn(sp, &fun);
        c.declare(
            "uint32_t acit_level_change",
            "extern \"C\" uint32_t acit_level_change(uint32_t level);\n",
        )?;
        c.changed = true;
    }

    // 13. The game's GPU watchdog (func_005C50AC, its wait for a kick's end label): 2.5 s to
    //     20 s, as a real hang still has to get out (0x5F2EDC00 ticks at 79.8 MHz).
    if let Some(sp) = c.span("func_005C50AC")?
        && c.fn_contains(sp, "0xBE4 << 16")
    {
        let fun = replace_first(
            &c.src[sp.0..sp.2],
            b"(uint32_t)0xBE4 << 16",
            b"(uint32_t)0x5F2E << 16",
        );
        let fun = replace_first(&fun, b"ctx->gpr[8] | 0x20E0", b"ctx->gpr[8] | 0xDC00");
        c.set_fn(sp, &fun);
        c.changed = true;
    }

    // 14. SCREAM's stream pause callback (crates/engine/src/acit acit_stream_pause_hook).
    if let Some(sp) = c.span("func_0099B4E0")?
        && !c.fn_contains(sp, "acit_stream_pause_hook")
    {
        let fun = Chunk::after_head(
            &c.src[sp.0..sp.2],
            "func_0099B4E0",
            "        acit_stream_pause_hook(ctx);   /* acit */\n",
        );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_stream_pause_hook",
            "extern \"C\" void acit_stream_pause_hook(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 8. Diagnostic APH_LUA_CTRACE (crates/engine/src/acit acit_luac_trace): the entry of the
    //    script functions that drive scenes, speech and control.
    for (fname, lname) in LUA_CTRACE {
        if let Some(sp) = c.span(fname)?
            && !c.fn_contains(sp, "acit_luac_trace")
        {
            let fun = Chunk::after_head(
                &c.src[sp.0..sp.2],
                fname,
                &format!("        acit_luac_trace(ctx, \"{lname}\");   /* acit */\n"),
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_luac_trace",
                "extern \"C\" void acit_luac_trace(ppu_context* ctx, const char* name);\n",
            )?;
            c.changed = true;
        }
    }

    // 9. Per-object shadow maps (crates/engine/src/acit acit_caster_box): refresh a caster's
    //    stale camera-space box (moby in r17) before func_005EDEE8 fits its shadow map to
    //    it, at loc_005EE1E8.
    if let Some(sp) = c.span("func_005EDEE8")?
        && !c.fn_contains(sp, "acit_caster_box")
    {
        let fun = c.src[sp.0..sp.2].to_vec();
        let lab = b"loc_005EE1E8:\n";
        assert_that(
            count(&fun, lab) == 1,
            "loc_005EE1E8 not found in func_005EDEE8",
        )?;
        let fun = replace_first(
            &fun,
            lab,
            &[
                &lab[..],
                b"        acit_caster_box((uint32_t)ctx->gpr[17]);   /* acit */\n",
            ]
            .concat(),
        );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_caster_box",
            "extern \"C\" void acit_caster_box(uint32_t moby);\n",
        )?;
        c.changed = true;
    }

    // 10. SPU kick on wait (Perihelion, aph_spu_kick): the job handle
    //     wait func_00696614, the batch-counter wait func_00660924 and the async object's
    //     ready-bit spin func_00555EAC wake the parked SPU lanes as the wait begins. The
    //     synchronous collision query's spin on the fixed command, func_00555A18 (1.20
    //     func_005562B8; about 30 call sites, one of them func_004E7E04, which has about 20
    //     callers) gets the same, so it is kicked and timed too.
    for fname in [
        "func_00696614",
        "func_00660924",
        "func_00555EAC",
        "func_00555A18",
    ] {
        if let Some(sp) = c.span(fname)?
            && !c.fn_contains(sp, "aph_wait_begin")
        {
            let mut fun = c.src[sp.0..sp.2].to_vec();
            let head = acit_lift::func_head(&fun, fname);
            assert_that(
                count(&fun, head.as_bytes()) == 1,
                format!("{fname} head not found"),
            )?;
            assert_that(
                count(&fun, b"        return;") == 1,
                format!("{fname}: expected exactly one return"),
            )?;
            fun = Chunk::after_head(
                &fun,
                fname,
                "        aph_wait_begin(ctx);   /* acit: wake parked SPUs, time the wait */\n",
            );
            let tail = rfind(&fun, b"        return;").unwrap();
            fun = splice(&fun, tail, tail, b"        aph_wait_end();\n");
            c.set_fn(sp, &fun);
            c.declare(
                    "void aph_wait_begin",
                    "extern \"C\" void aph_wait_begin(ppu_context* ctx);\nextern \"C\" void aph_wait_end(void);\n",
                )?;
            c.changed = true;
        }
    }

    // 10b. igPm's job queue push, func_00695E84 (1.20 func_00695C70): igPm gives each SPU
    //      its own queue, and this is where a job is put on one (r4 the queue, r3 the
    //      descriptor, lr the submitter). acit_igpm_push (crates/engine/src/igpm.rs) logs
    //      each push as timeline event 'P' (PS3_TIMELINE). The second argument is the TOC slot
    //      this function loads its base from, with bit 0 set to mark 1.00.
    if let Some(sp) = c.span("func_00695E84")?
        && !c.fn_contains(sp, "acit_igpm_push")
    {
        let fun = Chunk::after_head(
            &c.src[sp.0..sp.2],
            "func_00695E84",
            "        acit_igpm_push(ctx, ((uint32_t)ctx->gpr[2] - 0x4F24u) | 1u);   /* acit */\n",
        );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_igpm_push",
            "extern \"C\" void acit_igpm_push(ppu_context* ctx, uint32_t toc_slot);\n",
        )?;
        c.changed = true;
    }

    // 15. The game's per-title language list (func_0066C518): a BCUS disc allows only
    //     English, French and Spanish though it holds the full German, Italian and Dutch text
    //     and speech (APH_LANGUAGE, crates/engine/src/acit).
    if let Some(sp) = c.span("func_0066C518")?
        && !c.fn_contains(sp, "acit: on the disc")
    {
        let read = "ctx->gpr[10] = vm_read8(ctx->gpr[9] + 0x70);\n";
        let fun = replace_first(
                &c.src[sp.0..sp.2],
                read.as_bytes(),
                format!("{read}        if ((uint32_t)ctx->gpr[11] - 4 <= 2) ctx->gpr[10] = 1;   /* acit: on the disc */\n")
                    .as_bytes(),
            );
        c.set_fn(sp, &fun);
        c.changed = true;
    }

    // 16. Ratchet's armor look (crates/engine/src/acit acit_armor_look): func_001709B4's one
    //     read of the armor level goes through the setting.
    if let Some(sp) = c.span("func_001709B4")?
        && !c.fn_contains(sp, "acit_armor_look")
    {
        let read = b"ctx->gpr[8] = vm_read32(ctx->gpr[12] + 0x5BC);\n";
        if count(&c.src[sp.0..sp.2], read) == 1 {
            let fun = replace_first(
                &c.src[sp.0..sp.2],
                read,
                b"ctx->gpr[8] = acit_armor_look(vm_read32(ctx->gpr[12] + 0x5BC));   /* acit */\n",
            );
            c.set_fn(sp, &fun);
            c.declare(
                "uint32_t acit_armor_look",
                "extern \"C\" uint32_t acit_armor_look(uint32_t armor);\n",
            )?;
            c.changed = true;
        }
    }

    // 17. The armor looks in the game's Extras > Skins menu (crates/engine/src/acit): the skin list
    //     builder func_004A3DB4 and the EquipSkin command func_004A27F8.
    if let Some(sp) = c.span("func_004A3DB4")?
        && !c.fn_contains(sp, "acit_skin_armor_rows")
    {
        let lab = "\nloc_004A4DB4:\n";
        let last = "        ctx->lr = 0x004A4EE8; func_0095D30C(ctx); DRAIN_TRAMPOLINE(ctx);\n";
        let fun = c.src[sp.0..sp.2].to_vec();
        if count(&fun, lab.as_bytes()) == 1 && count(&fun, last.as_bytes()) == 1 {
            let fun = replace_first(
                &fun,
                lab.as_bytes(),
                format!("{lab}        acit_skin_armor_selected(ctx);   /* acit */\n").as_bytes(),
            );
            let fun = replace_first(
                &fun,
                last.as_bytes(),
                format!("{last}        acit_skin_armor_rows(ctx);   /* acit */\n").as_bytes(),
            );
            c.set_fn(sp, &fun);
            c.declare(
                    "void acit_skin_armor_rows",
                    "extern \"C\" void acit_skin_armor_selected(ppu_context* ctx);\nextern \"C\" void acit_skin_armor_rows(ppu_context* ctx);\n",
                )?;
            c.changed = true;
        }
    }
    if let Some(sp) = c.span("func_004A27F8")?
        && !c.fn_contains(sp, "acit_equip_skin")
    {
        let parse = "        ctx->lr = 0x004A2B54; func_00906828(ctx); DRAIN_TRAMPOLINE(ctx);\n";
        if count(&c.src[sp.0..sp.2], parse.as_bytes()) == 1 {
            let fun = replace_first(
                    &c.src[sp.0..sp.2],
                    parse.as_bytes(),
                    format!("{parse}        ctx->gpr[3] = acit_equip_skin((uint32_t)ctx->gpr[3]);   /* acit */\n").as_bytes(),
                );
            c.set_fn(sp, &fun);
            c.declare(
                "uint32_t acit_equip_skin",
                "extern \"C\" uint32_t acit_equip_skin(uint32_t skin);\n",
            )?;
            c.changed = true;
        }
    }

    // 17b. Quit Game in the game's own pause menu (crates/engine menu_prepare.rs adds the row,
    //      crates/engine/src/acit aph_menu_fscommand takes its fscommand): the FSCommand
    //      dispatcher func_004A27F8 (r5 the command) asks it first, at its head, and returns
    //      "handled" (r3 = 1) when it takes the command. Update 1.20's dispatcher is
    //      func_004A2DF4 (versions/BCUS98124-1.20-hooks.json).
    if let Some(sp) = c.span("func_004A27F8")?
        && !c.fn_contains(sp, "aph_menu_fscommand")
    {
        let head = acit_lift::func_head(&c.src[sp.0..sp.2], "func_004A27F8");
        if count(&c.src[sp.0..sp.2], head.as_bytes()) != 1 {
            return Err("patch-lift #17b: func_004A27F8's head not found once: stopping rather than building without the Quit Game hook".into());
        }
        let fun = replace_first(
            &c.src[sp.0..sp.2],
            head.as_bytes(),
            format!("{head}        if (aph_menu_fscommand(ctx)) return;   /* acit: Quit Game in the game's menus */\n").as_bytes(),
        );
        c.set_fn(sp, &fun);
        c.declare(
            "int aph_menu_fscommand",
            "extern \"C\" int aph_menu_fscommand(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 17c. The main menu's own command handler func_004C9608 (LoadGame, DeleteGame, StartGame,
    //      ChangeOption; r4 the command) asks acit_mainmenu_fscommand first, at its head,
    //      and returns at once when it takes the command. Update 1.20's is in
    //      versions/BCUS98124-1.20-hooks.json.
    if let Some(sp) = c.span("func_004C9608")?
        && !c.fn_contains(sp, "acit_mainmenu_fscommand")
    {
        let head = acit_lift::func_head(&c.src[sp.0..sp.2], "func_004C9608");
        if count(&c.src[sp.0..sp.2], head.as_bytes()) != 1 {
            return Err("patch-lift #17c: func_004C9608's head not found once: stopping rather than building without the main menu's Quit Game hook".into());
        }
        let fun = replace_first(
            &c.src[sp.0..sp.2],
            head.as_bytes(),
            format!("{head}        if (acit_mainmenu_fscommand(ctx)) return;   /* acit: Quit Game on the main menu */\n").as_bytes(),
        );
        c.set_fn(sp, &fun);
        c.declare(
            "int acit_mainmenu_fscommand",
            "extern \"C\" int acit_mainmenu_fscommand(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 18. Field of view and camera distance (Settings > General > Camera; crates/engine/src/acit),
    //     both on the follow camera, so cutscenes and other cameras keep the game's own.
    let hooks18: [(&str, &str, &str, &str); 5] = [
        (
            "func_0003E874",
            "aph_follow_fov",
            "        { uint32_t tmp = vm_read32(ctx->gpr[3] + 0x1D4); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[13] = ftmp; }\n",
            "        ctx->fpr[13] = aph_follow_fov(ctx->fpr[13]);   /* acit */\n",
        ),
        (
            "func_0022CDC0",
            "acit_follow_fov_unscale",
            "        ctx->lr = 0x0022CE60; func_0003E874(ctx); DRAIN_TRAMPOLINE(ctx);\n",
            "        ctx->fpr[1] = acit_follow_fov_unscale(ctx->fpr[1]);   /* acit */\n",
        ),
        (
            "func_00042558",
            "aph_follow_dist",
            "        { uint32_t tmp = vm_read32(ctx->gpr[31] + 0x1D0); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[2] = ftmp; }\n        { uint32_t tmp = vm_read32(ctx->gpr[31] + 0x1CC); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }\n",
            "        ctx->fpr[2] = aph_follow_dist(ctx->fpr[2]);   /* acit */\n",
        ),
        (
            "func_0003E9F0",
            "aph_follow_dist",
            "        { uint32_t tmp = vm_read32(ctx->gpr[3] + 0x1D0); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[2] = ftmp; }\n",
            "        ctx->fpr[2] = aph_follow_dist(ctx->fpr[2]);   /* acit */\n",
        ),
        (
            "func_0022D058",
            "acit_follow_dist_unscale",
            "        { uint32_t tmp = vm_read32(ctx->gpr[3] + 0x1CC); float ftmp; memcpy(&ftmp, &tmp, 4); ctx->fpr[1] = ftmp; }\n",
            "        ctx->fpr[1] = acit_follow_dist_unscale(ctx->fpr[1]);   /* acit */\n",
        ),
    ];
    for (name, hook, anchor, add) in hooks18 {
        let Some(sp) = c.span(name)? else { continue };
        if c.fn_contains(sp, &format!("{hook}(")) {
            continue;
        }
        let n = count(&c.src[sp.0..sp.2], anchor.as_bytes());
        if n != 1 {
            println!("patch_lift #18: {name}: anchor not found once ({n})");
            continue;
        }
        let fun = replace_first(
            &c.src[sp.0..sp.2],
            anchor.as_bytes(),
            format!("{anchor}{add}").as_bytes(),
        );
        c.set_fn(sp, &fun);
        c.declare(
            &format!("double {hook}("),
            &format!("extern \"C\" double {hook}(double d);\n"),
        )?;
        c.changed = true;
    }

    // 19. The game's owner bonuses (crates/engine/src/acit acit_bonus_owned / acit_bonus_grant).
    if let Some(sp) = c.span("func_0029AFCC")?
        && !c.fn_contains(sp, "acit_bonus_owned(")
    {
        let anchor = "        vm_write8(ctx->gpr[11] + 0x6, ctx->gpr[0]);\n";
        let n = count(&c.src[sp.0..sp.2], anchor.as_bytes());
        if n != 1 {
            println!("patch_lift #19: func_0029AFCC: anchor not found once ({n})");
        } else {
            let fun = replace_first(
                &c.src[sp.0..sp.2],
                anchor.as_bytes(),
                format!("{anchor}        acit_bonus_owned((uint32_t)ctx->gpr[11]);   /* acit */\n")
                    .as_bytes(),
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_bonus_owned(",
                "extern \"C\" void acit_bonus_owned(uint32_t flags);\n",
            )?;
            c.changed = true;
        }
    }
    if let Some(sp) = c.span("func_0029B1D8")?
        && !c.fn_contains(sp, "acit_bonus_grant(")
    {
        let anchor = "        ctx->gpr[0] = vm_read64(ctx->gpr[1] + 0xA0);\n";
        let n = count(&c.src[sp.0..sp.2], anchor.as_bytes());
        if n != 1 {
            println!("patch_lift #19: func_0029B1D8: anchor not found once ({n})");
        } else {
            let fun = replace_first(
                    &c.src[sp.0..sp.2],
                    anchor.as_bytes(),
                    format!("        acit_bonus_grant(vm_read32(ctx->gpr[30] + -0x7FC4), (uint32_t)ctx->gpr[30]);   /* acit */\n{anchor}").as_bytes(),
                );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_bonus_grant(",
                "extern \"C\" void acit_bonus_grant(uint32_t player, uint32_t pool);\n",
            )?;
            c.changed = true;
        }
    }

    // 20. The cheat menu's lockout (crates/engine/src/acit acit_skillpoint_blocked).
    if let Some(sp) = c.span("func_0021EF30")?
        && !c.fn_contains(sp, "acit_skillpoint_blocked(")
    {
        let fun = Chunk::after_head(
            &c.src[sp.0..sp.2],
            "func_0021EF30",
            "        if (acit_skillpoint_blocked((uint32_t)ctx->gpr[3])) return;   /* acit */\n",
        );
        c.set_fn(sp, &fun);
        c.declare(
            "int acit_skillpoint_blocked(",
            "extern \"C\" int acit_skillpoint_blocked(uint32_t id);\n",
        )?;
        c.changed = true;
    }

    // 21. Boot straight to the main menu (crates/engine/src/acit acit_front_end_cards and
    //     acit_front_end_menu).
    if let Some(sp) = c.span("func_004C8898")?
        && !c.fn_contains(sp, "acit_front_end_cards")
    {
        // The call's TOC restore holds the disc's own TOC, so the anchor matches any value.
        static ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"        ctx->ctr = \(uint32_t\)ctx->lr; ps3_indirect_call\(ctx\); DRAIN_TRAMPOLINE\(ctx\);\n        ctx->gpr\[2\] = 0x[0-9A-F]+ULL; /\*TOCFIX ld r2,N\(r1\)\*/\n").unwrap()
        });
        const NEXT: &[u8] = b"        ctx->gpr[6] = vm_read32(ctx->gpr[30] + -0x7F24);\n";
        let fun = c.src[sp.0..sp.2].to_vec();
        // (?=...) after each match: the next line must follow.
        let hits: Vec<(usize, usize)> = ANCHOR
            .find_iter(&fun)
            .filter(|m| fun[m.end()..].starts_with(NEXT))
            .map(|m| (m.start(), m.end()))
            .collect();
        let name_load = b"        ctx->gpr[4] = vm_read32(ctx->gpr[30] + -0x7F28);\n";
        if hits.len() == 1 && contains(&fun[..hits[0].0], name_load) {
            let cut = hits[0].1;
            let fun = splice(
                &fun,
                cut,
                cut,
                b"        acit_front_end_cards(ctx);   /* acit */\n",
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_front_end_cards",
                "extern \"C\" void acit_front_end_cards(ppu_context* ctx);\n",
            )?;
            c.changed = true;
        } else {
            println!(
                "patch_lift #21: func_004C8898: startMode SetVariable not found once ({})",
                hits.len()
            );
        }
    }
    if let Some(sp) = c.span("func_004C8898")?
        && !c.fn_contains(sp, "acit_front_end_menu")
    {
        // The Invoke of "Init" is the last call before the epilogue.
        static INIT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"        ctx->lr = 0x[0-9A-F]+; func_[0-9A-F]{8}\(ctx\); DRAIN_TRAMPOLINE\(ctx\);\n        /\* nop \*/;\n").unwrap()
        });
        static NEXT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\Aloc_[0-9A-F]{8}:\n        ctx->gpr\[3\] = vm_read64\(ctx->gpr\[1\] \+ 0x140\);\n").unwrap()
        });
        let fun = c.src[sp.0..sp.2].to_vec();
        let hits: Vec<usize> = INIT
            .find_iter(&fun)
            .filter(|m| NEXT.is_match(&fun[m.end()..]))
            .map(|m| m.end())
            .collect();
        if hits.len() == 1 {
            let cut = hits[0];
            let fun = splice(
                &fun,
                cut,
                cut,
                b"        acit_front_end_menu(ctx);   /* acit */\n",
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void acit_front_end_menu",
                "extern \"C\" void acit_front_end_menu(ppu_context* ctx);\n",
            )?;
            c.changed = true;
        } else {
            println!(
                "patch_lift #21: func_004C8898: Init call not found once ({})",
                hits.len()
            );
        }
    }

    // 23. Keyboard keycaps in the menus (crates/engine menu_keycaps.rs and menu_prepare.rs):
    //     before each frame of the menu movies' two frame paths, the bound key labels and the
    //     input mode go to the movie through its own string setter.
    for (entry, offsets) in [("func_004C6F6C", &[4][..]), ("func_004ADB3C", &[8, 4][..])] {
        let Some(sp) = c.span(entry)? else { continue };
        if c.fn_contains(sp, "acit_publish_menu_keyboard(") {
            if let Some(src) = acit_lift::drop_menu_keycaps_include(&c.src) {
                c.src = src;
                c.declare(
                    acit_lift::MENU_KEYCAPS_DECL,
                    &format!("{}\n", acit_lift::MENU_KEYCAPS_DECL),
                )?;
                c.changed = true;
            }
            continue;
        }
        let marker = acit_lift::func_head(&c.src[sp.0..sp.2], entry);
        if count(&c.src[sp.0..sp.2], marker.as_bytes()) != 1 {
            println!("patch_lift #23: {entry}: function start not found once");
            continue;
        }
        let calls: String = offsets
            .iter()
            .map(|o| format!("        acit_publish_menu_keyboard(ctx, {o});   /* acit */\n"))
            .collect();
        let fun = Chunk::after_head(&c.src[sp.0..sp.2], entry, &calls);
        c.set_fn(sp, &fun);
        c.declare(
            acit_lift::MENU_KEYCAPS_DECL,
            &format!("{}\n", acit_lift::MENU_KEYCAPS_DECL),
        )?;
        c.changed = true;
    }

    const OTHER_DISC: &str = "The function is in this lift but not the code update 1.20's port expects (another disc?): stopping rather than building without the fix.";

    // 24. Update 1.20's hero part masks in the disc build (crates/engine/src/acit
    //     acit_u120_part_masks). USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_004C3C44")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "acit: 1.20 default")
    {
        let fun = c.src[sp.0..sp.2].to_vec();
        let li = b"        ctx->gpr[5] = (int64_t)(int32_t)(0);\n";
        let st = b"        vm_write32(ctx->gpr[1] + 0x78, ctx->gpr[5]);\n";
        let ok = count(&fun, li) == 1
            && count(&fun, st) == 1
            && count(&fun, b"vm_write32(ctx->gpr[1] + 0x78, ") == 3
            && find(&fun, li) < find(&fun, st)
            && !contains(
                &fun[find(&fun, li).unwrap() + li.len()..find(&fun, st).unwrap()],
                b"ctx->gpr[5] =",
            );
        if !ok {
            return Err(format!(
                "patch_lift #24: func_004C3C44: group 1 row 3 default not found once. {OTHER_DISC}"
            ));
        }
        let fun = replace_first(
            &fun,
            li,
            b"        ctx->gpr[5] = (int64_t)(int32_t)(3);   /* acit: 1.20 default (was 0) */\n",
        );
        c.set_fn(sp, &fun);
        c.changed = true;
    }
    let sp = if c.uses_usa() {
        c.span("func_004C46FC")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "acit_u120_part_masks")
    {
        let fun = c.src[sp.0..sp.2].to_vec();
        let bound: &[u8] = b"        ctx->gpr[28] = vm_read32(ctx->gpr[9] + 0x0);\n        { uint64_t a = (uint32_t)ctx->gpr[28]; uint64_t b = (uint64_t)0x3;";
        let join: &[u8] = b"\nloc_004C4C68:\n";
        if !(count(&fun, bound) == 1
            && count(&fun, join) == 1
            && find(&fun, bound) < find(&fun, join))
        {
            return Err(format!(
                "patch_lift #24: func_004C46FC: row bound or mask join not found once. {OTHER_DISC}"
            ));
        }
        let new_bound = replace_first(
            bound,
            b"(uint64_t)0x3;",
            b"(uint64_t)0x4; /* acit: 1.20 bound (was 3) */",
        );
        let fun = replace_first(&fun, bound, &new_bound);
        let fun = replace_first(
            &fun,
            join,
            &[join, b"        acit_u120_part_masks(ctx);   /* acit */\n"].concat(),
        );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_u120_part_masks",
            "extern \"C\" void acit_u120_part_masks(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 25. Update 1.20's level heap budget in the disc build (crates/engine/src/acit
    //     acit_u120_level_budget). USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_0032C7A4")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "acit_u120_level_budget")
    {
        let fun = c.src[sp.0..sp.2].to_vec();
        let two: &[u8] = b"        ctx->gpr[0] = (int64_t)(int32_t)((uint32_t)0x74 << 16);\n        ctx->gpr[19] = (int64_t)(int32_t)((uint32_t)0x74 << 16);\n";
        if !(count(&fun, two) == 1 && count(&fun, b"0x74 << 16") == 2) {
            return Err(format!(
                "patch_lift #25: func_0032C7A4: level budget loads not found once. {OTHER_DISC}"
            ));
        }
        let fun = replace_first(
                &fun,
                two,
                b"        { const uint32_t b_ = acit_u120_level_budget(ctx);   /* acit: 1.20 level budget (was 0x740000) */\n          ctx->gpr[0] = (int64_t)(int32_t)b_; ctx->gpr[19] = (int64_t)(int32_t)b_; }\n",
            );
        c.set_fn(sp, &fun);
        c.declare(
            "uint32_t acit_u120_level_budget",
            "extern \"C\" uint32_t acit_u120_level_budget(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 26. Update 1.20's space-mission bits resync in the disc build (crates/engine/src/acit
    //     acit_u120_space_bits), at the disc function's only return. USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_0047B7E8")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "acit_u120_space_bits")
    {
        let fun = c.src[sp.0..sp.2].to_vec();
        let tail: &[u8] = b"        ctx->gpr[1] = ctx->gpr[1] + (int64_t)(0x90);\n        return;";
        if !(count(&fun, tail) == 1
            && count(&fun, b"return;") == 1
            && contains(&fun, b"vm_write8(ctx->gpr[29] + 0x1B8, "))
        {
            return Err(format!(
                "patch_lift #26: func_0047B7E8: epilogue not found once. {OTHER_DISC}"
            ));
        }
        let fun = replace_first(
                &fun,
                tail,
                b"        ctx->gpr[1] = ctx->gpr[1] + (int64_t)(0x90);\n        acit_u120_space_bits(ctx);   /* acit: 1.20 mission bits resync */\n        return;",
            );
        c.set_fn(sp, &fun);
        c.declare(
            "void acit_u120_space_bits",
            "extern \"C\" void acit_u120_space_bits(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 27. Frame-rate unlock, the game clock (crates/engine/src/acit acit_clock_tick): at the head
    //     of func_0066A424 (Clock_Tick). USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_0066A424")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "acit_clock_tick")
    {
        if !contains(&c.src[sp.1..sp.2], b"ppu_timebase_now()") {
            return Err("patch_lift #27: func_0066A424 does not read the timebase: not the game clock on this disc. \
                            Stopping rather than hooking the wrong function."
                    .into());
        }
        c.src = splice(
            &c.src,
            sp.1,
            sp.1,
            b"        acit_clock_tick(ctx);   /* acit: frame-rate unlock */\n",
        );
        c.declare(
            "void acit_clock_tick",
            "extern \"C\" void acit_clock_tick(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 28. Frame-rate unlock: code that counts frames as time (crates/engine/src/acit
    //     acit_frame60_at / acit_every). Counts are the disc's; another lift whose
    //     functions differ stops the build. USA disc only.
    if c.uses_usa() {
        frame60(c)?;
    }

    // 29. Frame-rate unlock, the CPU frame limiter (crates/engine/src/acit aph_frame_limit): at
    //     the head of func_005C4C00. USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_005C4C00")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "aph_frame_limit")
    {
        let fun = &c.src[sp.1..sp.2];
        if !contains(fun, b"ctx->gpr[2] + -0x5120")
            || !contains(fun, b"ctx->gpr[30] + -0x7FF8")
            || !contains(fun, b"+ 0x2D8)")
        {
            return Err("patch_lift #29: func_005C4C00 does not read the display deadline: not the frame limiter \
                            on this disc. Stopping rather than hooking the wrong function."
                    .into());
        }
        c.src = splice(
            &c.src,
            sp.1,
            sp.1,
            b"        if (aph_frame_limit(ctx)) return;   /* acit: frame-rate unlock */\n",
        );
        c.declare(
            "int aph_frame_limit",
            "extern \"C\" int aph_frame_limit(ppu_context* ctx);\n",
        )?;
        c.changed = true;
    }

    // 31. Aspect ratio (crates/engine/src/aspect.rs aph_aspect_game): the game's get_aspect,
    //     func_0052C608 (1.20's func_0052CEA8 through its recipe), hands back 4:3 or 16:9
    //     from the display's widescreen flag; its answer goes through the hook on the way out.
    //     USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_0052C608")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "aph_aspect_game(")
    {
        let fun = &c.src[sp.0..sp.2];
        let anchor = "loc_0052C640:\n        ctx->gpr[4] = vm_read64(ctx->gpr[1] + 0x90);\n";
        if count(fun, anchor.as_bytes()) != 1 || !contains(fun, b"vm_read32(ctx->gpr[3] + 0x18)") {
            return Err(
                "patch_lift #31: func_0052C608 is not get_aspect on this disc. \
                 Stopping rather than hooking the wrong function."
                    .into(),
            );
        }
        let fun = replace_first(
            fun,
            b"loc_0052C640:\n",
            b"loc_0052C640:\n        ctx->fpr[1] = aph_aspect_game(ctx->fpr[1]);   /* aphelion: aspect ratio */\n",
        );
        c.set_fn(sp, &fun);
        c.declare(
            "double aph_aspect_game",
            "extern \"C\" double aph_aspect_game(double game);\n",
        )?;
        c.changed = true;
    }

    // 32. Aspect ratio, the 3D views (crates/engine/src/aspect.rs aph_aspect_projection): the
    //     camera frustum builders func_0060C448 and func_0060C578 (1.20's func_0060CCE8 and
    //     func_0060CE18 through its recipe) store a camera's projection at camera + 0x140
    //     through the matrix setter func_00626AD4; r3 still points at it after the call, and
    //     the hook widens it there. USA disc only.
    for (name, call) in [
        (
            "func_0060C448",
            "        ctx->lr = 0x0060C548; func_00626AD4(ctx); DRAIN_TRAMPOLINE(ctx);\n        /* nop */;\n",
        ),
        (
            "func_0060C578",
            "        ctx->lr = 0x0060C650; func_00626AD4(ctx); DRAIN_TRAMPOLINE(ctx);\n        /* nop */;\n",
        ),
    ] {
        let sp = if c.uses_usa() { c.span(name)? } else { None };
        let Some(sp) = sp else { continue };
        if c.fn_contains(sp, "aph_aspect_projection(") {
            continue;
        }
        let fun = &c.src[sp.0..sp.2];
        if count(fun, call.as_bytes()) != 1
            || !contains(fun, b"ctx->gpr[3] = ctx->gpr[3] + (int64_t)(0x140);")
        {
            return Err(format!(
                "patch_lift #32: {name} is not a camera frustum builder on this disc. \
                 Stopping rather than hooking the wrong function."
            ));
        }
        let fun = replace_first(
            fun,
            call.as_bytes(),
            format!(
                "{call}        aph_aspect_projection((uint32_t)ctx->gpr[3]);   /* aphelion: aspect ratio */\n"
            )
            .as_bytes(),
        );
        c.set_fn(sp, &fun);
        c.declare(
            "void aph_aspect_projection",
            "extern \"C\" void aph_aspect_projection(uint32_t ea);\n",
        )?;
        c.changed = true;
    }

    // 33. Aspect ratio, the Scaleform menus (crates/engine/src/aspect.rs aph_aspect_viewport):
    //     Scaleform's SetViewport func_007651C8 (1.20's func_00764FB8 through its recipe)
    //     copies the new viewport into the movie at r31 + 0x34 and then lays the stage out
    //     from it in func_0075F598; the hook narrows a full-frame viewport between the two.
    //     USA disc only.
    {
        let call = "        ctx->lr = 0x00765284; func_0075F598(ctx); DRAIN_TRAMPOLINE(ctx);\n";
        let sp = if c.uses_usa() {
            c.span("func_007651C8")?
        } else {
            None
        };
        if let Some(sp) = sp
            && !c.fn_contains(sp, "aph_aspect_viewport(")
        {
            let fun = &c.src[sp.0..sp.2];
            if count(fun, call.as_bytes()) != 1
                || !contains(fun, b"vm_write32(ctx->gpr[31] + 0x64, ctx->gpr[9]);")
            {
                return Err(
                    "patch_lift #33: func_007651C8 is not Scaleform's SetViewport on this \
                            disc. Stopping rather than hooking the wrong function."
                        .into(),
                );
            }
            let fun = replace_first(
                fun,
                call.as_bytes(),
                format!(
                    "        aph_aspect_viewport((uint32_t)ctx->gpr[31]);   /* aphelion: aspect ratio */\n{call}"
                )
                .as_bytes(),
            );
            c.set_fn(sp, &fun);
            c.declare(
                "void aph_aspect_viewport",
                "extern \"C\" void aph_aspect_viewport(uint32_t movie);\n",
            )?;
            c.changed = true;
        }
    }

    // 30. Loading screens skip most of the frame limiter's wait (crates/engine/src/acit
    //     acit_loading_frame): in the level loader's screen frame func_0032DCC0, just
    //     around its one call of the frame end func_0052BFE0 (which runs the limiter): marked
    //     just before it and cleared just after, so neither an early return nor a frame end
    //     that skips the limiter leaves the mark for a later frame. USA disc only.
    let sp = if c.uses_usa() {
        c.span("func_0032DCC0")? // one lift chunk holds it, the others don't
    } else {
        None
    };
    // Already hooked: exactly one mark before the one frame end call and one clear after it.
    if let Some(sp) = sp
        && c.fn_contains(sp, "acit_loading_frame")
    {
        let fun = &c.src[sp.1..sp.2];
        let on = memchr::memmem::find_iter(fun, b"acit_loading_frame(1);").collect::<Vec<_>>();
        let off = memchr::memmem::find_iter(fun, b"acit_loading_frame(0);").collect::<Vec<_>>();
        let call = memchr::memmem::find_iter(fun, b"func_0052BFE0(ctx)").collect::<Vec<_>>();
        if on.len() != 1
            || off.len() != 1
            || call.len() != 1
            || !(on[0] < call[0] && call[0] < off[0])
        {
            return Err(
                "patch_lift #30: func_0032DCC0's loading frame marks are not one pair around its frame end call"
                    .into(),
            );
        }
    }
    if let Some(sp) = sp
        && !c.fn_contains(sp, "acit_loading_frame")
    {
        let fun = &c.src[sp.1..sp.2];
        let call = memchr::memmem::find_iter(fun, b"func_0052BFE0(ctx)").collect::<Vec<_>>();
        if call.len() != 1
            || !contains(fun, b"ctx->gpr[29] + 0x29")
            || !contains(fun, b"ppu_timebase_now()")
        {
            return Err(
                "patch_lift #30: func_0032DCC0 is not the loading screen frame on this disc. \
                            Stopping rather than hooking the wrong function."
                    .into(),
            );
        }
        let line = sp.1
            + fun[..call[0]]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |i| i + 1);
        let Some(end) = find_from(&c.src, b"\n", sp.1 + call[0]).map(|i| i + 1) else {
            return Err("patch_lift #30: func_0032DCC0 ends inside its frame end call".into());
        };
        // After first, so the earlier offset stays valid.
        c.src = splice(&c.src, end, end, b"        acit_loading_frame(0);\n");
        c.src = splice(
            &c.src,
            line,
            line,
            b"        acit_loading_frame(1);   /* acit: fast loading screens */\n",
        );
        c.declare(
            "void acit_loading_frame",
            "extern \"C\" void acit_loading_frame(int in_frame_end);\n",
        )?;
        c.changed = true;
    }

    // 34. Aim assist on the USA disc 1.00: its AutoAim setter is func_0008A75C, the same
    //     store as update 1.20's func_0008A7A0 (apply_touch_autoaim, below).
    let sp = if c.uses_usa() {
        c.span("func_0008A75C")?
    } else {
        None
    };
    if let Some(sp) = sp
        && !c.fn_contains(sp, "aph_aim_autoaim_store(")
    {
        let fun = autoaim_edit(&c.src[sp.0..sp.2]).ok_or(
            "patch_lift #34: func_0008A75C is not the weapon AutoAim setter on this disc. \
             Stopping rather than hooking the wrong function.",
        )?;
        c.set_fn(sp, &fun);
        c.declare(
            "float aph_aim_autoaim_store",
            "extern \"C\" float aph_aim_autoaim_store(uint32_t ea, float game);\n",
        )?;
        c.changed = true;
    }

    if (c.has("acit_jb_push(") || c.has("acit_longjmp(")) && !c.has("acit: guest setjmp") {
        // declarations after the first include
        c.src = insert_after_include(&c.src, acit_lift::SETJMP_DECLS.as_bytes())?;
        c.changed = true;
    }
    Ok(())
}

const F60_LOADS: &[(&str, usize)] = &[
    ("func_000106FC", 1),
    ("func_000119A8", 1),
    ("func_00012F40", 2),
    ("func_00016B6C", 2),
    ("func_00016F14", 1),
    ("func_00018E54", 1),
    ("func_000190C0", 1),
    ("func_00019160", 3),
    ("func_0001BFD8", 15),
    ("func_0001F694", 1),
    ("func_0001FD68", 1),
    ("func_0001FE0C", 1),
    ("func_0001FF64", 2),
    ("func_00020DCC", 2),
    ("func_00022798", 1),
    ("func_00023DE4", 2),
];
const G60_GATES: &[(&str, usize)] = &[
    ("func_00023DE4", 2),
    ("func_00022798", 1),
    ("func_00012F40", 2),
    ("func_00019160", 2),
    ("func_00018E54", 1),
    ("func_00016B6C", 2),
    ("func_00016F14", 1),
    ("func_0001BFD8", 1),
    ("func_000BC018", 1),
    ("func_00148DA4", 1),
    ("func_0010DDB8", 1),
    ("func_00169EDC", 1),
    ("func_002B7828", 1),
    ("func_002B9B88", 1),
    ("func_002BF4F0", 1),
    ("func_00384858", 1),
    ("func_00385E78", 1),
    ("func_004735E8", 1),
    ("func_0046DB90", 1),
];

static F60_LOAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"vm_read32\(ctx->gpr\[(\d+)\] \+ 0xD0\)").unwrap());
static F60_ANY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:vm_read32\(ctx->gpr\[\d+\] \+ 0xD0\)|acit_frame60_at\(\(uint32_t\)ctx->gpr\[\d+\]\))",
    )
    .unwrap()
});
static F60_BR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*if \(\(!\(\(ctx->cr >> \d+\) & [12]\)\)\) goto loc_[0-9A-F]+;$").unwrap()
});
/// `count / n`, by the register that holds n and the one that holds the count.
static F60_DIV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"_b=\(uint32_t\)ctx->gpr\[(\d+)\]; ctx->gpr\[\d+\] = \(uint32_t\)\(_b==0\?0:\(uint32_t\)ctx->gpr\[(\d+)\]/_b\)",
    )
    .unwrap()
});
/// `count % 4`: its last two bits.
static F60_MOD4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"= ppc_rlw64\(ctx->gpr\[(\d+)\], 0, 30, 31, 0, 0\);").unwrap());
static F60_SET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"ctx->gpr\[(\d+)\] = ").unwrap());

/// The branch past an "every n frames" check, `count % n != 0`, as a call that knows how far the
/// count moved since the last frame. `None` when `test`, the lines up to it, are no such check.
fn every(test: &[Vec<u8>], branch: &[u8]) -> Option<Vec<u8>> {
    let (at, count, n) = test.iter().enumerate().find_map(|(i, l)| {
        if let Some(m) = F60_DIV.captures(l) {
            return Some((i, m[2].to_vec(), Some(m[1].to_vec())));
        }
        F60_MOD4.captures(l).map(|m| (i, m[1].to_vec(), None))
    })?;
    // Both still hold what they did at the branch.
    let kept = test[at..].iter().all(|l| {
        F60_SET
            .captures_iter(l)
            .all(|m| m[1] != count[..] && n.as_deref() != Some(&m[1]))
    });
    if !kept {
        return None;
    }
    let to = &branch[find(branch, b"goto ")?..];
    let n = n.map_or(b"4u".to_vec(), |r| {
        [b"(uint32_t)ctx->gpr[", &r[..], b"]"].concat()
    });
    Some(
        [
            b"        if (!acit_every((uint32_t)ctx->gpr[",
            &count[..],
            b"], ",
            &n,
            b")) ",
            to,
        ]
        .concat(),
    )
}

fn frame60_sub(line: &[u8]) -> Vec<u8> {
    F60_LOAD
        .replace_all(line, |m: &Captures| {
            [&b"acit_frame60_at((uint32_t)ctx->gpr["[..], &m[1], b"])"].concat()
        })
        .into_owned()
}

fn frame60(c: &mut Chunk) -> Result<()> {
    let names: BTreeSet<&str> = F60_LOADS.iter().chain(G60_GATES).map(|(n, _)| *n).collect();
    for fname in names {
        let Some(sp) = c.span(fname)? else { continue };
        if c.fn_contains(sp, "acit_every") || c.fn_contains(sp, "acit_frame60_at") {
            continue;
        }
        let mut lines: Vec<Vec<u8>> = c.src[sp.0..sp.2]
            .split(|&b| b == b'\n')
            .map(<[u8]>::to_vec)
            .collect();
        if let Some(&(_, want)) = G60_GATES.iter().find(|(n, _)| *n == fname) {
            let mut gates = 0;
            for k in 0..lines.len() {
                if !F60_ANY.is_match(&lines[k]) {
                    continue;
                }
                for j in k + 1..(k + 9).min(lines.len()) {
                    if !F60_BR.is_match(&lines[j]) {
                        continue;
                    }
                    if let Some(every) = every(&lines[k..j], &lines[j]) {
                        lines[j] = every;
                        lines[k] = frame60_sub(&lines[k]);
                        gates += 1;
                    }
                    break;
                }
            }
            if gates != want {
                return Err(format!(
                    "patch_lift #28: {fname}: {gates} frame gates, expected {want} -- not the disc's function"
                ));
            }
        }
        let mut fun = lines.join(&b'\n');
        if let Some(&(_, want)) = F60_LOADS.iter().find(|(n, _)| *n == fname) {
            let n = F60_LOAD.find_iter(&fun).count() + count(&fun, b"acit_frame60_at(");
            if n != want {
                return Err(format!(
                    "patch_lift #28: {fname}: {n} frame-counter loads, expected {want} -- not the disc's function"
                ));
            }
            fun = frame60_sub(&fun);
        }
        c.set_fn(sp, &fun);
        for decl in [
            "extern \"C\" uint32_t acit_frame60_at(uint32_t base);",
            "extern \"C\" int acit_every(uint32_t sum, uint32_t n);",
        ] {
            if !c.has(decl) {
                c.src = insert_after_include(&c.src, format!("{decl}\n").as_bytes())?;
            }
        }
        c.changed = true;
    }
    Ok(())
}

// ---- 22. the mouse cameras -----------------------------------------------------------------

// 22. The mouse turns every camera the right stick turns, directly (crates/mouse;
//     public PRs #34 and #66, petralithic). Each camera's update takes the mouse motion since
//     the last camera update (radians, used once) and adds it to that camera's own yaw and
//     pitch step, after the stick's: a controller keeps working with the mouse captured.
//
//     MOUSE_CAMERAS is the recipe per camera, with places relative to the function's start so
//     one recipe serves every executable; mouse_camera_funcs says where each camera's update
//     is in each profile. An edit is Before(offset, code): before the call returning to
//     start+offset; After(offset, code): after it; Text(line, code): before that line. Signs
//     follow "the mouse is the right stick with the game's invert settings off". The build
//     stops if any camera of the profile is missing a hook.
#[derive(Clone, Copy)]
enum Edit {
    Before(u32, &'static str),
    After(u32, &'static str),
    Text(&'static str, &'static str),
}
use Edit::{After, Before, Text};

const PEEK: &str = "peek";

const MOUSE_CAMERAS: &[(&str, &[Edit])] = &[
    // Follow camera (the default third-person one). f1 is the yaw step into the rotation;
    // f31 the pitch target, kept within the game's own limits ([r30-0x7F24], [r30-0x7F1C]).
    (
        "follow",
        &[
            Before(0x398, "ctx->fpr[1] -= mouse_angles[0];"),
            Text(
                "ctx->fpr[3] = ppu_fp_single(ppu_fsub(ctx->fpr[31], ctx->fpr[1]));",
                "{ uint32_t lb = vm_read32(ctx->gpr[30] - 0x7F24), hb = vm_read32(ctx->gpr[30] - 0x7F1C);\n          float lo, hi; memcpy(&lo, &lb, 4); memcpy(&hi, &hb, 4);\n          const double target = ctx->fpr[31] + mouse_angles[1] - ctx->fpr[1];\n          ctx->fpr[31] = fmin(fmax(target, lo), hi) + ctx->fpr[1]; }",
            ),
        ],
    ),
    // Two free-look cameras: yaw then pitch step, each into its own rotation.
    (
        "look",
        &[
            Before(0x264, "ctx->fpr[1] -= mouse_angles[0];"),
            Before(0x280, "ctx->fpr[1] += mouse_angles[1];"),
        ],
    ),
    (
        "look2",
        &[
            Before(0x270, "ctx->fpr[1] -= mouse_angles[0];"),
            Before(0x294, "ctx->fpr[1] += mouse_angles[1];"),
        ],
    ),
    // An orbit camera: the step returned for the yaw and the pitch angle.
    (
        "orbit",
        &[
            After(0x270, "ctx->fpr[1] -= mouse_angles[0];"),
            After(0x2D4, "ctx->fpr[1] -= mouse_angles[1];"),
        ],
    ),
    // A camera that reads the stick with its axes swapped: pitch first, then yaw.
    (
        "free",
        &[
            Before(0x3D8, "ctx->fpr[1] -= mouse_angles[1];"),
            Before(0x3F8, "ctx->fpr[1] += mouse_angles[0];"),
        ],
    ),
    // Strafe (L2, over the shoulder): yaw and pitch steps, which the game then limits.
    (
        "strafe",
        &[
            After(0x300, "ctx->fpr[1] -= mouse_angles[0];"),
            After(0x3A4, "ctx->fpr[1] += mouse_angles[1];"),
        ],
    ),
    // The lock camera (class 0xC239BC): the yaw step, and its tilt, which follows the stick's
    // vertical axis and springs back; the mouse's pitch goes into that input right before the
    // game's own gate picks it.
    (
        "lock",
        &[
            Text(
                "ctx->fpr[12] = (ctx->fpr[1] >= 0.0) ? ctx->fpr[13] : ctx->fpr[0];",
                "ctx->fpr[13] = (float)fmin(fmax(ctx->fpr[13] - mouse_angles[1] * 20.0, -1.0), 1.0);",
            ),
            Before(0x4C8, "ctx->fpr[1] -= mouse_angles[0];"),
        ],
    ),
    // First-person look (hero state): the yaw step, and the pitch before the game clamps it.
    (
        "hero_look",
        &[
            Before(0x228, "ctx->fpr[1] -= mouse_angles[0];"),
            Text(
                "ctx->fpr[6] = ppu_fp_single(ppu_fadd(ctx->fpr[31], ctx->fpr[8]));",
                "ctx->fpr[31] += mouse_angles[1];",
            ),
        ],
    ),
    // Turrets: yaw and pitch steps into the turret's own limited turns.
    (
        "turret",
        &[
            Before(0x110, "ctx->fpr[1] -= mouse_angles[0];"),
            Before(0x11C, "ctx->fpr[1] += mouse_angles[1];"),
        ],
    ),
    // The camera that hands back to the default one when the stick moves: a mouse move
    // counts as that push. It only looks; the camera it hands to takes the motion.
    ("handback", &[After(0x9C, PEEK)]),
];

const DISC_CAMERAS: &[(&str, &str)] = &[
    ("follow", "func_000459D4"),
    ("look", "func_0003DD98"),
    ("look2", "func_00044050"),
    ("orbit", "func_00047104"),
    ("strafe", "func_0004833C"),
    ("free", "func_00048B38"),
    ("lock", "func_00041E34"),
    ("hero_look", "func_001AFF7C"),
    ("turret", "func_0037F18C"),
    ("handback", "func_00049450"),
];
// Update 1.20 (tools/acit_update120_fndiff.py): written as numbers so retarget leaves them.
const UPDATE120_CAMERAS: &[(&str, u32)] = &[
    ("follow", 0x459d4),
    ("look", 0x3dd98),
    ("look2", 0x44050),
    ("orbit", 0x47104),
    ("strafe", 0x4833c),
    ("free", 0x48b38),
    ("lock", 0x41e34),
    ("hero_look", 0x1aff80),
    ("turret", 0x37f4c4),
    ("handback", 0x49450),
];

fn mouse_camera_funcs(profile_id: &str) -> Option<BTreeMap<&'static str, String>> {
    match profile_id {
        "BCUS98124-1.00" | "BCES00511-1.00" => Some(
            DISC_CAMERAS
                .iter()
                .map(|(n, f)| (*n, f.to_string()))
                .collect(),
        ),
        "BCUS98124-1.20" => Some(
            UPDATE120_CAMERAS
                .iter()
                .map(|(n, a)| (*n, format!("func_{a:08X}")))
                .collect(),
        ),
        _ => None,
    }
}

fn camera_names() -> BTreeSet<&'static str> {
    MOUSE_CAMERAS.iter().map(|(n, _)| *n).collect()
}

const MOUSE_DECLS: &str = "extern \"C\" int acit_camera_turn(const char*, double*, unsigned long long);\nextern \"C\" int acit_camera_peek(unsigned long long);\nextern \"C\" unsigned long long SDL_GetPerformanceCounter(void);\nextern \"C\" unsigned long long SDL_GetPerformanceFrequency(void);\nstatic inline unsigned long long acit_mouse_now(void) { return (unsigned long long)((double)SDL_GetPerformanceCounter() * 1000000000.0 / (double)SDL_GetPerformanceFrequency()); }\n";

// What v1.0.0 put into the follow camera (func_000459D4) before this recipe: patch_lift step
// 22 on the disc, the update 1.20 recipe on 1.20. A lift patched then still has it, and the
// recipe would declare mouse_angles a second time, so it comes out first.
const OLD_FOLLOW_MOUSE: &[&str] = &[
    // The disc's step 22.
    "        double mouse_angles[2] = {};   /* acit */\n        const int mouse_direct = acit_camera_take(mouse_angles, (uint64_t)((double)SDL_GetPerformanceCounter() * 1000000000.0 / (double)SDL_GetPerformanceFrequency()));\n",
    "        if (mouse_direct) ctx->fpr[1] -= mouse_angles[0];   /* acit: added to the stick turn (PR #66) */\n",
    "        if (mouse_direct) {   /* acit */\n            uint32_t lb = vm_read32(ctx->gpr[30] - 0x7F24), hb = vm_read32(ctx->gpr[30] - 0x7F1C);\n            float lo, hi; memcpy(&lo, &lb, 4); memcpy(&hi, &hb, 4);\n            const double target = ctx->fpr[31] + mouse_angles[1] - ctx->fpr[1];\n            ctx->fpr[31] = fmin(fmax(target, lo), hi) + ctx->fpr[1];\n        }\n",
    // Update 1.20's recipe (versions/BCUS98124-1.20-hooks.json in v1.0.0).
    "        double mouse_angles[2] = {};\n        const int mouse_direct = acit_camera_take(mouse_angles,(uint64_t)((double)SDL_GetPerformanceCounter()*1000000000.0/(double)SDL_GetPerformanceFrequency()));\n",
    "        if (mouse_direct) {\n            uint32_t lb=vm_read32(ctx->gpr[30]-0x7F24), hb=vm_read32(ctx->gpr[30]-0x7F1C);\n            float lo,hi; memcpy(&lo,&lb,4); memcpy(&hi,&hb,4);\n            /* Clamp before the original angle wrapping so a fast vertical\n             * swipe cannot jump across the pole or wrap to the other limit. */\n            const double target=mouse_angles[1]-ctx->fpr[1];\n            ctx->fpr[31]=fmin(fmax(target,lo),hi)+ctx->fpr[1];\n        }\n",
    "        if (mouse_direct) ctx->fpr[1] = -mouse_angles[0];\n",
    // 494cfa6 and 3efe71f (before 1.0.0): what the shipped v1.0.0 USA Windows exes were built from.
    "        double mouse_angles[2] = {};\n        const int mouse_direct = acit_camera_take(mouse_angles, SDL_GetPerformanceCounter() * (1000000000.0 / SDL_GetPerformanceFrequency()));\n",
    "        if (mouse_direct) {\n            uint32_t lb=vm_read32(ctx->gpr[30]-0x7F24), hb=vm_read32(ctx->gpr[30]-0x7F1C);\n            float lo,hi; memcpy(&lo,&lb,4); memcpy(&hi,&hb,4);\n            const double target=mouse_angles[1]-ctx->fpr[1];\n            ctx->fpr[31]=fmin(fmax(target,lo),hi)+ctx->fpr[1];\n        }\n",
];
const OLD_MOUSE_DECL: &str = "extern \"C\" int acit_camera_take(double*, unsigned long long);\n";
// 494cfa6 also declared SDL's counter beside it.
const OLD_SDL_DECL: &str = "extern \"C\" unsigned long long SDL_GetPerformanceCounter(void);\nextern \"C\" unsigned long long SDL_GetPerformanceFrequency(void);\n";

const MOUSE_HEAD: &str = "        double mouse_angles[2] = {0, 0}; int mouse_taken = 0, mouse_direct = 0;   /* acit */\n";

/// fn without v1.0.0's follow camera mouse patch (None when it has none).
fn strip_old_follow_mouse(fun: &[u8], func: &str) -> Result<Option<Vec<u8>>> {
    if !contains(fun, b"acit_camera_take") {
        return Ok(None);
    }
    let mut f = fun.to_vec();
    for block in OLD_FOLLOW_MOUSE {
        f = replace_first(&f, block.as_bytes(), b"");
    }
    if contains(&f, b"acit_camera_take")
        || contains(&f, b"mouse_direct")
        || contains(&f, b"mouse_angles")
    {
        return Err(format!(
            "patch_lift #22: {func} holds a mouse patch this script does not know; regenerate the lift (acit-lift's pipeline)"
        ));
    }
    println!("patch_lift #22: {func}: the v1.0.0 follow camera patch taken out");
    Ok(Some(f))
}

/// fn with one edit of camera name applied, or None when its place is not there once.
fn mouse_camera_edit(fun: &[u8], start: u32, name: &str, edit: Edit) -> Option<Vec<u8>> {
    let code_of = |code: &str| {
        if code == PEEK {
            format!(
                "if (acit_camera_peek(acit_mouse_now())) ctx->fpr[1] = 1.0;   /* acit mouse: {name} */\n"
            )
        } else {
            format!(
                "if (!mouse_taken) {{ mouse_taken = 1; mouse_direct = acit_camera_turn(\"{name}\", mouse_angles, acit_mouse_now()); }}\n        if (mouse_direct) {code}   /* acit mouse: {name} */\n"
            )
        }
    };
    let (places, code): (Vec<usize>, String) = match edit {
        Text(line, code) => {
            let re = Regex::new(&format!(r"(?m)^ *{}\n", regex::escape(line))).unwrap();
            (
                re.find_iter(fun).map(|m| m.start()).collect(),
                code_of(code),
            )
        }
        Before(off, code) | After(off, code) => {
            let re = Regex::new(&format!(
                r"(?m)^ *ctx->lr = 0x{:08X}; func_[0-9A-F]{{8}}\(ctx\); DRAIN_TRAMPOLINE\(ctx\);\n",
                start + off
            ))
            .unwrap();
            let before = matches!(edit, Before(..));
            (
                re.find_iter(fun)
                    .map(|m| if before { m.start() } else { m.end() })
                    .collect(),
                code_of(code),
            )
        }
    };
    if places.len() != 1 {
        return None;
    }
    Some(splice(
        fun,
        places[0],
        places[0],
        format!("        {code}").as_bytes(),
    ))
}

/// fn without this script's own edits for camera name (and its mouse_angles line).
fn strip_camera_marks(fun: &[u8], name: &str) -> Vec<u8> {
    let mark = regex::escape(&format!("/* acit mouse: {name} */"));
    let a = Regex::new(&format!(
        r"(?ms)^        if \(!mouse_taken\) \{{[^\n]*\n        if \(mouse_direct\) .*?{mark}\n"
    ))
    .unwrap();
    let b = Regex::new(&format!(
        r"(?m)^        if \(acit_camera_peek\([^\n]*{mark}\n"
    ))
    .unwrap();
    let f = a.replace_all(fun, &b""[..]).into_owned();
    let mut f = b.replace_all(&f, &b""[..]).into_owned();
    if !contains(&f, b"acit mouse:") {
        f = replace_first(&f, MOUSE_HEAD.as_bytes(), b"");
    }
    f
}

fn recipe(name: &str) -> &'static [Edit] {
    MOUSE_CAMERAS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, e)| *e)
        .unwrap()
}

/// fn with camera name's recipe put in, or None when a place for it is missing.
fn add_camera_edits(fun: &[u8], func: &str, name: &str) -> Option<Vec<u8>> {
    let start = u32::from_str_radix(&func[5..], 16).ok()?;
    let mut f = fun.to_vec();
    for edit in recipe(name) {
        f = mouse_camera_edit(&f, start, name, *edit)?;
    }
    let looks = recipe(name)
        .iter()
        .any(|e| !matches!(e, Before(_, PEEK) | After(_, PEEK) | Text(_, PEEK)));
    if looks && !contains(&f, b"double mouse_angles[2]") {
        let head = acit_lift::func_head(&f, func);
        f = replace_first(
            &f,
            head.as_bytes(),
            format!("{head}{MOUSE_HEAD}").as_bytes(),
        );
    }
    Some(f)
}

/// Puts every camera's mouse hook into the lift; stops the build if one is missing.
fn apply_mouse_cameras(recomp: &Path, profile_id: &str) -> Result<()> {
    let funcs = mouse_camera_funcs(profile_id)
        .filter(|f| f.keys().copied().collect::<BTreeSet<_>>() == camera_names())
        .ok_or_else(|| {
            format!("patch_lift #22: no complete mouse camera table for {profile_id}")
        })?;
    let mut done: BTreeSet<&str> = BTreeSet::new();
    let mut failed: Vec<String> = Vec::new();
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        let names = function_names(&src);
        if !funcs.values().any(|f| names.contains(f.as_bytes())) {
            continue;
        }
        let mut changed = false;
        for (&name, func) in &funcs {
            let Some(sp) = func_span(&src, func)? else {
                continue;
            };
            let fun = src[sp.0..sp.2].to_vec();
            let mark = format!("/* acit mouse: {name} */");
            if contains(&fun, mark.as_bytes()) {
                // Patched before: up to date when taking our edits out and putting this
                // recipe's in gives the same function; otherwise an earlier recipe is replaced.
                let bare = strip_camera_marks(&fun, name);
                if contains(&bare, mark.as_bytes()) {
                    failed.push(format!(
                        "{name} ({func}: an earlier patch this script cannot take out)"
                    ));
                    continue;
                }
                match add_camera_edits(&bare, func, name) {
                    Some(fresh) if fresh == fun => {
                        done.insert(name);
                    }
                    None => failed.push(format!("{name} ({func})")),
                    Some(fresh) => {
                        src = splice(&src, sp.0, sp.2, &fresh);
                        println!(
                            "patch_lift #22: {func}: the earlier {name} camera patch replaced"
                        );
                        done.insert(name);
                        changed = true;
                    }
                }
                continue;
            }
            let (mut sp, mut fun) = (sp, fun);
            if let Some(stripped) = strip_old_follow_mouse(&fun, func)? {
                src = splice(&src, sp.0, sp.2, &stripped);
                changed = true;
                sp = func_span(&src, func)?.unwrap();
                fun = src[sp.0..sp.2].to_vec();
            }
            match add_camera_edits(&fun, func, name) {
                None => failed.push(format!("{name} ({func})")),
                Some(f) => {
                    src = splice(&src, sp.0, sp.2, &f);
                    done.insert(name);
                    changed = true;
                }
            }
        }
        if changed {
            src = replace_all(
                &src,
                format!("{OLD_MOUSE_DECL}{OLD_SDL_DECL}").as_bytes(),
                b"",
            );
            src = replace_all(&src, OLD_MOUSE_DECL.as_bytes(), b"");
            if !contains(&src, b"acit_mouse_now(void)") {
                src = insert_after_include(&src, MOUSE_DECLS.as_bytes())?;
            }
            acit_lift::write(&path, &src)?;
        }
    }
    let missing: Vec<&str> = camera_names()
        .into_iter()
        .filter(|n| !done.contains(n))
        .collect();
    if !failed.is_empty() || !missing.is_empty() {
        let mut all = failed.clone();
        for m in &missing {
            if !failed.iter().any(|f| f.starts_with(&format!("{m} "))) {
                all.push(format!("{m} ({} not found)", funcs[m]));
            }
        }
        return Err(format!(
            "patch_lift #22: mouse camera hooks missing for {profile_id}: {}",
            all.join(", ")
        ));
    }
    println!(
        "patch_lift #22: mouse hooks in all {} cameras ({profile_id})",
        done.len()
    );
    Ok(())
}

/// The recipe as tests/mouse_repatch.rs reads it: MOUSE_CAMERAS ([kind, where, code]
/// per edit), _DISC_CAMERAS, UPDATE120_CAMERAS, OLD_FOLLOW_MOUSE and OLD_MOUSE_DECL.
fn mouse_recipe_json() -> String {
    use serde_json::{Map, Value, json};
    let mut cameras = Map::new();
    for (name, edits) in MOUSE_CAMERAS {
        let rows: Vec<Value> = edits
            .iter()
            .map(|e| match *e {
                Before(o, c) => json!(["before", o, c]),
                After(o, c) => json!(["after", o, c]),
                Text(w, c) => json!(["text", w, c]),
            })
            .collect();
        cameras.insert(name.to_string(), Value::Array(rows));
    }
    let table = |id: &str| -> Value {
        Value::Object(
            mouse_camera_funcs(id)
                .unwrap()
                .into_iter()
                .map(|(k, v)| (k.to_string(), Value::String(v)))
                .collect(),
        )
    };
    json!({
        "MOUSE_CAMERAS": cameras,
        "_DISC_CAMERAS": table("BCUS98124-1.00"),
        "UPDATE120_CAMERAS": table("BCUS98124-1.20"),
        "OLD_FOLLOW_MOUSE": OLD_FOLLOW_MOUSE,
        "OLD_MOUSE_DECL": OLD_MOUSE_DECL,
    })
    .to_string()
}

/// Every known profile (versions/profiles.json) has a place for every mouse camera.
fn check_mouse_camera_tables(root: &Path) -> Result<()> {
    let bad: Vec<String> = profile::load(root)?
        .into_iter()
        .filter(|p| {
            mouse_camera_funcs(&p.id).map(|f| f.keys().copied().collect::<BTreeSet<_>>())
                != Some(camera_names())
        })
        .map(|p| p.id)
        .collect();
    if !bad.is_empty() {
        return Err(format!(
            "patch_lift #22: mouse camera table incomplete for {}",
            bad.join(", ")
        ));
    }
    Ok(())
}

// ---- 13. an older lift's SCREAM synth hooks out ----------------------------------------------

/// v42-v62 hooked the SCREAM synth to copy the controller's sounds out of its mix. The
/// controller has its own player now: an older patched lift has those hook calls removed.
fn unpatch_spu(spu_dir: &Path) -> Result<()> {
    static HOOK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bacit_syn_(voice|mix|mix4)_hook\b").unwrap());
    for lift in ["sub_BFD480_04000", "spu_0001_at_00BED400"] {
        let p = spu_dir.join(lift).join("spu_recomp.c");
        if !p.exists() {
            continue;
        }
        let src = acit_lift::read(&p)?;
        let lines: Vec<&[u8]> = src.split(|&b| b == b'\n').collect();
        let out: Vec<&[u8]> = lines
            .iter()
            .copied()
            .filter(|l| !HOOK.is_match(l))
            .collect();
        if out.len() != lines.len() {
            acit_lift::write(&p, &out.join(&b'\n'))?;
            println!("unpatched {lift}");
        }
    }
    Ok(())
}

// ---- the command line ------------------------------------------------------------------------

fn check_game_profile(
    root: &Path,
    elf: &Path,
    selected: &str,
    require_buildable: bool,
    quiet: bool,
) -> Result<profile::Profile> {
    let actual = profile::identify(root, elf, selected, require_buildable)
        .map_err(|e| format!("{e}. Generation stopped."))?;
    if !quiet {
        println!(
            "Game profile: {} (SHA-256 {})",
            actual.id, actual.elf_sha256
        );
    }
    Ok(actual)
}

// ---- 29. the transform-constant job on the PPU thread --------------------------------------

// 29. APH_INLINE_XFORM (crates/engine ffi.rs): the moby module's transform-constant job
//     (43F00602, job_B63680) can run on the thread that submits it, which waits for it right
//     away. moby_consts_submit asks aph_xform_inline_submit first, after it read the count and
//     the descriptor array (module + 0x104 and + 0x108); on 1 it stores a zero handle at
//     module + 0x388 and returns as a skipped submit does. moby_consts_wait calls
//     aph_xform_inline_wait after its job wait, which runs the job there (or checks it).
//     Off, both hooks return at once. This step is the discs' (1.00); update 1.20 gets the
//     same edits from its recipe (versions/BCUS98124-1.20-hooks.json, 006458C0 and 00645874).
const INLINE_MARK: &str = "/* aphelion: inline xform */";
const INLINE_DECLS: &str = "extern \"C\" int aph_xform_inline_submit(uint32_t base);\nextern \"C\" void aph_xform_inline_wait(uint32_t base);\n";

/// (submit, wait) per disc profile.
fn inline_xform_funcs(profile_id: &str) -> Option<(String, String)> {
    match profile_id {
        "BCUS98124-1.00" | "BCES00511-1.00" => {
            Some(("func_00644FC0".into(), "func_00644F74".into()))
        }
        _ => None,
    }
}

/// The submit with its hook: after the read of the descriptor array, before its count test.
fn inline_submit_edit(fun: &[u8]) -> Option<Vec<u8>> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^ *ctx->gpr\[0\] = vm_read32\(ctx->gpr\[31\] \+ 0x108\);\n *if \(\(\(ctx->cr >> 2\) & 1\)\) goto (loc_[0-9A-F]{8});\n").unwrap()
    });
    let mut it = RE.captures_iter(fun);
    let (c, None) = (it.next()?, it.next()) else {
        return None;
    };
    let read_end = find_from(fun, b"\n", c.get(0)?.start())? + 1;
    let skip = std::str::from_utf8(&c[1]).ok()?;
    if !contains(fun, b"vm_write64(ctx->gpr[31] + 0x388, ctx->gpr[3]);") {
        return None;
    }
    let line = format!(
        "        if (aph_xform_inline_submit((uint32_t)ctx->gpr[31])) {{ vm_write64(ctx->gpr[31] + 0x388, 0); goto {skip}; }}   {INLINE_MARK}\n"
    );
    Some(splice(fun, read_end, read_end, line.as_bytes()))
}

/// The wait with its hook: right after its one job wait (the handle at r29 + 0x388).
fn inline_wait_edit(fun: &[u8]) -> Option<Vec<u8>> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^ *ctx->gpr\[3\] = ctx->gpr\[29\] \+ \(int64_t\)\(0x388\);\n *ctx->lr = 0x[0-9A-F]{8}; func_[0-9A-F]{8}\(ctx\); DRAIN_TRAMPOLINE\(ctx\);\n").unwrap()
    });
    let mut it = RE.find_iter(fun);
    let (m, None) = (it.next()?, it.next()) else {
        return None;
    };
    let line = format!("        aph_xform_inline_wait((uint32_t)ctx->gpr[29]);   {INLINE_MARK}\n");
    Some(splice(fun, m.end(), m.end(), line.as_bytes()))
}

fn apply_inline_xform(recomp: &Path, profile_id: &str) -> Result<()> {
    let Some((submit, wait)) = inline_xform_funcs(profile_id) else {
        return Err(format!(
            "patch_lift #29: no inline xform places for {profile_id}"
        ));
    };
    let mut done = 0;
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        let names = function_names(&src);
        let mut changed = false;
        for (func, edit) in [
            (&submit, inline_submit_edit as fn(&[u8]) -> Option<Vec<u8>>),
            (&wait, inline_wait_edit),
        ] {
            if !names.contains(func.as_bytes()) {
                continue;
            }
            let Some(sp) = func_span(&src, func)? else {
                continue;
            };
            let fun = &src[sp.0..sp.2];
            if contains(fun, INLINE_MARK.as_bytes()) {
                done += 1;
                continue;
            }
            let f = edit(fun).ok_or_else(|| {
                format!("patch_lift #29: {func} is not the transform job's submit or wait")
            })?;
            src = splice(&src, sp.0, sp.2, &f);
            done += 1;
            changed = true;
        }
        if changed {
            if !contains(&src, b"int aph_xform_inline_submit(") {
                src = insert_after_include(&src, INLINE_DECLS.as_bytes())?;
            }
            acit_lift::write(&path, &src)?;
        }
    }
    if done != 2 {
        return Err(format!(
            "patch_lift #29: inline xform hooks: {done} of 2 ({submit}, {wait}) for {profile_id}"
        ));
    }
    println!("patch_lift #29: inline xform hooks in {submit} and {wait}");
    Ok(())
}

// 30. The PPU call recorder (Aphelion, APH_PPU_RECORD, crates/engine/src/ppu_record.rs): each
//     function on the list gets a first line that, with recording on, hands the call to the
//     recorder, which may record it (in a forked copy of the game) before the function runs as
//     usual. The lines are only in a recording build (APH_PPU_RECORDER=1 when the lift is
//     patched): even off, a line cost a load and a branch per call, took the function's
//     address and kept small hot functions from being inlined (about 2% of the replay bench,
//     2026-12-07). The list is the main thread's hottest lifted code on update 1.20 that the
//     replay bench (crates/ppu-replay) can run alone; docs/replay-benchmarks.md says how it was picked.
const RECORD_MARK: &str = "/* aphelion: ppu record */";
const RECORD_DECLS: &str = "extern \"C\" int g_aph_ppu_record;\nextern \"C\" void aph_ppu_record(void*, uint32_t, void (*)(void*), uint32_t);\n";
const PPU_RECORDED_120: &[u32] = &[
    0x00526310, 0x00552CEC, 0x00491D94, 0x00117384, 0x004909F4, 0x006B1888, 0x0048BDFC, 0x006B66E0,
    0x006597E0, 0x0064DA24, 0x0064D098, 0x0064C48C, 0x0068AE98, 0x0056FF78, 0x00946A40, 0x003255B4,
    0x0049DBC8, 0x005E90DC, 0x000993DC, 0x0056E8E8, 0x0094A51C, 0x0094A31C, 0x0094A428, 0x005E79C4,
    0x00623E24, 0x0062A410, 0x006E067C, 0x005B01D0, 0x003A8FFC, 0x00600C8C, 0x005B276C, 0x00602F3C,
    // Added 2026-12-04 from the 2x spike profile (main after #204): the largest main-thread
    // subtrees outside waits not already listed.
    0x00526BC4, 0x002A29B8, 0x004E6984, 0x004E72FC, 0x0003C680, 0x0003C208, 0x004E4E4C, 0x00947024,
    0x004930F4, 0x0048B858, 0x006B6D94, 0x00567B88, 0x002A5D28, 0x006B0860, 0x0009FDBC, 0x0009CCD4,
    0x00493CCC, 0x005E86C4, 0x00090958,
    // Added 2026-12-07 from a fresh 2x sample of main 29a41922: the main thread's larger
    // subtrees not already listed (the fc-ppu chain's recording).
    0x004E8600, 0x002A88C4, 0x005D15D8, 0x005FA1A0, 0x0003CB68, 0x004E9F00, 0x0055ABFC, 0x0004551C,
    0x004E88E4, 0x0055C828, 0x002A2958, 0x002A20D0, 0x00526AF8, 0x0054D7A4, 0x0021A1BC, 0x00646294,
    0x006480C8, 0x005269B4, 0x002A1888, 0x002A8984, 0x004F91B0, 0x001E21FC, 0x002A5528, 0x004F3574,
    0x004F3BEC, 0x004F4D04, 0x002A4434, 0x004E4A98, 0x004EFA74, 0x004E86A4, 0x00171088, 0x0055706C,
    0x006B5E40, 0x0055593C, 0x00642070, 0x006DDC6C, 0x001705C4, 0x002A2008, 0x002A1EAC,
];

fn ppu_recorded(profile_id: &str) -> &'static [u32] {
    match profile_id {
        "BCUS98124-1.20" => PPU_RECORDED_120,
        _ => &[],
    }
}

/// The function with its recorder line, right after its head.
fn record_edit(fun: &[u8], addr: u32) -> Option<Vec<u8>> {
    let head = acit_lift::func_head(fun, &format!("func_{addr:08X}"));
    if !fun.starts_with(head.as_bytes()) {
        return None;
    }
    let line = format!(
        "    if (__builtin_expect(__atomic_load_n(&g_aph_ppu_record, __ATOMIC_RELAXED) != 0, 0)) aph_ppu_record(ctx, 0x{addr:08X}u, (void (*)(void*))func_{addr:08X}, (uint32_t)sizeof(*ctx));   {RECORD_MARK}\n"
    );
    Some(splice(fun, head.len(), head.len(), line.as_bytes()))
}

fn apply_ppu_record(recomp: &Path, profile_id: &str) -> Result<()> {
    let want = ppu_recorded(profile_id);
    if want.is_empty() {
        return Ok(());
    }
    let mut done = 0;
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        let names = function_names(&src);
        let mut changed = false;
        for &addr in want {
            let func = format!("func_{addr:08X}");
            if !names.contains(func.as_bytes()) {
                continue;
            }
            let Some(sp) = func_span(&src, &func)? else {
                continue;
            };
            let fun = &src[sp.0..sp.2];
            if contains(fun, RECORD_MARK.as_bytes()) {
                done += 1;
                continue;
            }
            let f = record_edit(fun, addr)
                .ok_or_else(|| format!("patch_lift #30: {func} has no head to record at"))?;
            src = splice(&src, sp.0, sp.2, &f);
            done += 1;
            changed = true;
        }
        if changed {
            if !contains(&src, b"void aph_ppu_record(") {
                src = insert_after_include(&src, RECORD_DECLS.as_bytes())?;
            }
            acit_lift::write(&path, &src)?;
        }
    }
    if done != want.len() {
        return Err(format!(
            "patch_lift #30: ppu recorder lines: {done} of {} for {profile_id}",
            want.len()
        ));
    }
    println!("patch_lift #30: ppu recorder in {done} functions");
    Ok(())
}

// 31. Native PPU functions (Aphelion, crates/engine/src/ppu_native): each function on the list
//     gets a first line that asks its Rust version first; on 1 the lifted body returns at once.
//     `APH_NATIVE_PPU` and `APH_NATIVE_PPU_<KEY>` pick lifted, Rust or check per function, and a
//     build without the engine declines every call (crates/engine bridge.rs). This step is the
//     discs' (1.00); update 1.20 gets the same lines from its recipe
//     (versions/BCUS98124-1.20-hooks.json, the 1.20 addresses in the comments).
const NATIVE_MARK: &str = "/* aphelion: native */";

/// (function, Rust entry) per disc profile: the game's vector math library (0094A31C,
/// 0094A428 and 0094A51C on 1.20), the bounding sphere cull (005E79C4), the 4x4 matrix
/// product (0062A410), the sphere-in-view test (00623E24), and the collision command record
/// writer (005552C4) and the command builder around it (0055ABFC).
fn native_funcs(profile_id: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match profile_id {
        "BCUS98124-1.00" | "BCES00511-1.00" => Some(&[
            ("func_0094A52C", "aph_ppu_vec_log"),
            ("func_0094A638", "aph_ppu_vec_exp"),
            ("func_0094A72C", "aph_ppu_vec_pow"),
            ("func_005E7124", "aph_ppu_sphere_cull"),
            ("func_00629B6C", "aph_ppu_mat4_mul"),
            ("func_00623580", "aph_ppu_sphere_visible"),
            ("func_00554A24", "aph_ppu_cmd_record"),
            ("func_0055A35C", "aph_ppu_build_cmd"),
        ]),
        _ => None,
    }
}

/// The function with its native line, right after its head.
fn native_edit(fun: &[u8], func: &str, entry: &str) -> Option<Vec<u8>> {
    let head = acit_lift::func_head(fun, func);
    if !fun.starts_with(head.as_bytes()) {
        return None;
    }
    let line = format!(
        "        if ({entry}(ctx, (uint32_t)sizeof(*ctx), (void (*)(void*)){func})) return;   {NATIVE_MARK}\n"
    );
    Some(splice(fun, head.len(), head.len(), line.as_bytes()))
}

fn apply_ppu_native(recomp: &Path, profile_id: &str) -> Result<()> {
    let Some(want) = native_funcs(profile_id) else {
        return Err(format!(
            "patch_lift #31: no native PPU functions for {profile_id}"
        ));
    };
    let mut done = 0;
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        let names = function_names(&src);
        let mut decls = String::new();
        let mut changed = false;
        for &(func, entry) in want {
            if !names.contains(func.as_bytes()) {
                continue;
            }
            let Some(sp) = func_span(&src, func)? else {
                continue;
            };
            let fun = &src[sp.0..sp.2];
            done += 1;
            if contains(fun, NATIVE_MARK.as_bytes()) {
                continue;
            }
            let f = native_edit(fun, func, entry)
                .ok_or_else(|| format!("patch_lift #31: {func} has no head to hook"))?;
            src = splice(&src, sp.0, sp.2, &f);
            changed = true;
            let decl = format!("extern \"C\" int {entry}(void*, uint32_t, void (*)(void*));\n");
            if !contains(&src, decl.as_bytes()) {
                decls += &decl;
            }
        }
        if !decls.is_empty() {
            src = insert_after_include(&src, decls.as_bytes())?;
        }
        if changed {
            acit_lift::write(&path, &src)?;
        }
    }
    if done != want.len() {
        return Err(format!(
            "patch_lift #31: native PPU lines: {done} of {} for {profile_id}",
            want.len()
        ));
    }
    println!("patch_lift #31: native PPU lines in {done} functions");
    Ok(())
}

// 32. Poll pauses (Aphelion, crates/engine/src/poll.rs): the main thread's SPU job handle
//     wait and RSX label wait poll with sys_timer_usleep(30) and (50), which the runtime
//     honours, so a job or label that lands just after a poll is seen 15 to 40 us late. Their
//     usleep becomes `if (!aph_poll_pause(ctx)) lv2_syscall(ctx);`: a pause of about 2 us
//     (APH_POLL_PAUSE_US; 0 keeps the usleep). Both loops time out by the timebase, not by
//     counting polls. Every profile, 1.20 included (its addresses as numbers so retarget
//     leaves them).
const POLL_MARK: &str = "/* aphelion: poll pause */";
const POLL_DECLS: &str = "extern \"C\" int aph_poll_pause(ppu_context* ctx);\n";

/// (function, the usleep's microseconds) per profile.
fn poll_pause_funcs(profile_id: &str) -> Option<Vec<(String, u32)>> {
    match profile_id {
        "BCUS98124-1.00" | "BCES00511-1.00" => Some(vec![
            ("func_00696614".into(), 0x1E),
            ("func_005C50AC".into(), 0x32),
        ]),
        "BCUS98124-1.20" => Some(
            [(0x696400u32, 0x1E), (0x5c594c, 0x32)]
                .iter()
                .map(|&(a, us)| (format!("func_{a:08X}"), us))
                .collect(),
        ),
        _ => None,
    }
}

/// The function with its one `usleep(us)` syscall made a poll pause.
fn poll_pause_edit(fun: &[u8], us: u32) -> Option<Vec<u8>> {
    let re = Regex::new(&format!(
        r"(?m)^ *ctx->gpr\[3\] = \(int64_t\)\(int32_t\)\(0x{us:X}\);\n *ctx->gpr\[11\] = \(int64_t\)\(int32_t\)\(0x8D\);\n( *)lv2_syscall\(ctx\);\n"
    ))
    .ok()?;
    let mut it = re.captures_iter(fun);
    let (c, None) = (it.next()?, it.next()) else {
        return None;
    };
    let indent = std::str::from_utf8(&c[1]).ok()?;
    let call = c.get(1)?.start();
    let line = format!("{indent}if (!aph_poll_pause(ctx)) lv2_syscall(ctx);   {POLL_MARK}\n");
    Some(splice(fun, call, c.get(0)?.end(), line.as_bytes()))
}

fn apply_poll_pause(recomp: &Path, profile_id: &str) -> Result<()> {
    let Some(want) = poll_pause_funcs(profile_id) else {
        return Err(format!(
            "patch_lift #32: no poll pause places for {profile_id}"
        ));
    };
    let mut done = 0;
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        let names = function_names(&src);
        let mut changed = false;
        for (func, us) in &want {
            if !names.contains(func.as_bytes()) {
                continue;
            }
            let Some(sp) = func_span(&src, func)? else {
                continue;
            };
            let fun = &src[sp.0..sp.2];
            done += 1;
            if contains(fun, POLL_MARK.as_bytes()) {
                continue;
            }
            let f = poll_pause_edit(fun, *us)
                .ok_or_else(|| format!("patch_lift #32: {func} has no usleep({us}) poll"))?;
            src = splice(&src, sp.0, sp.2, &f);
            changed = true;
        }
        if changed {
            if !contains(&src, b"int aph_poll_pause(") {
                src = insert_after_include(&src, POLL_DECLS.as_bytes())?;
            }
            acit_lift::write(&path, &src)?;
        }
    }
    if done != want.len() {
        return Err(format!(
            "patch_lift #32: poll pauses: {done} of {} for {profile_id}",
            want.len()
        ));
    }
    println!("patch_lift #32: poll pauses in {done} functions");
    Ok(())
}

// 39. Spin pauses (crates/engine/src/poll.rs): the physics waits read a halfword between runs of
//     the PPU's `db16cyc` (`or r31,r31,r31`), which lift to `x = x | x`: nothing, so the wait
//     spun as hard as a core can. Each run becomes `aph_spin_pause();`. Every profile.
//     The mark says how many hints it was, for the update recipe's fingerprints.
const SPIN_MARK: &str = "/* aphelion: spin pause ";
const SPIN_DECLS: &str = "extern \"C\" void aph_spin_pause(void);\n";

/// `src` with its runs of `db16cyc` made spin pauses, and how many there were.
fn spin_pause_edit(src: &[u8]) -> Result<(Vec<u8>, usize)> {
    let re = Regex::new(
        r"(?m)^( *)(?:(?:g31_ = g31_ \| g31_|ctx->gpr\[31\] = ctx->gpr\[31\] \| ctx->gpr\[31\]);\n *){15,}(?:g31_ = g31_ \| g31_|ctx->gpr\[31\] = ctx->gpr\[31\] \| ctx->gpr\[31\]);\n",
    )
    .map_err(|e| e.to_string())?;
    let mut n = 0;
    let out = re.replace_all(src, |c: &regex::bytes::Captures| {
        n += 1;
        let mut line = c[1].to_vec();
        let hints = count(&c[0], b"\n");
        line.extend_from_slice(format!("aph_spin_pause();   {SPIN_MARK}{hints} */\n").as_bytes());
        line
    });
    Ok((out.into_owned(), n))
}

fn apply_spin_pause(recomp: &Path) -> Result<()> {
    let (mut done, mut had) = (0, 0);
    for path in lifted_sources(recomp) {
        let src = acit_lift::read(&path)?;
        had += count(&src, SPIN_MARK.as_bytes());
        let (mut out, n) = spin_pause_edit(&src)?;
        if n == 0 {
            continue;
        }
        done += n;
        if !contains(&out, SPIN_DECLS.as_bytes()) {
            out = insert_after_include(&out, SPIN_DECLS.as_bytes())?;
        }
        acit_lift::write(&path, &out)?;
    }
    if done + had == 0 {
        return Err("patch_lift #39: no db16cyc waits found".into());
    }
    println!("patch_lift #39: spin pauses in {} waits", done + had);
    Ok(())
}

// 34. Aim assist for every input (crates/engine/src/aim.rs aph_aim_autoaim_store): update
//     1.20's weapon stat table AutoAim setter, func_0008A7A0, stores a weapon level's value at
//     weapon + 0x110 + 4 * level + 4. Passing the destination guest address lets aph_aim_frame
//     re-apply strength live when switching between touch, controller and mouse or changing
//     the in-game Aim assist setting. The USA disc 1.00 gets the same edit in patch_chunk
//     (func_0008A75C).
const AUTOAIM_FUNC: &str = "func_0008A7A0";
const AUTOAIM_STORE: &str = "{ float ftmp = (float)ctx->fpr[1]; uint32_t tmp; memcpy(&tmp, &ftmp, 4); vm_write32(ctx->gpr[28] + 0x4, tmp); }";
const AUTOAIM_HOOKED_OLD: &str = "{ float ftmp = aph_touch_autoaim((float)ctx->fpr[1]); uint32_t tmp; memcpy(&tmp, &ftmp, 4); vm_write32(ctx->gpr[28] + 0x4, tmp); }   /* aphelion: touch aim assist */";
const AUTOAIM_HOOKED: &str = "{ float ftmp = aph_aim_autoaim_store((uint32_t)(ctx->gpr[28] + 0x4), (float)ctx->fpr[1]); uint32_t tmp; memcpy(&tmp, &ftmp, 4); vm_write32(ctx->gpr[28] + 0x4, tmp); }   /* aphelion: aim assist */";

/// The setter with its store through the hook, or `None` when it isn't the AutoAim setter.
/// Upgrades lifts previously patched with `aph_touch_autoaim` too.
fn autoaim_edit(fun: &[u8]) -> Option<Vec<u8>> {
    if !contains(fun, b"ctx->gpr[6] + (int64_t)(0x110)") {
        return None;
    }
    if count(fun, AUTOAIM_STORE.as_bytes()) == 1 {
        return Some(replace_first(
            fun,
            AUTOAIM_STORE.as_bytes(),
            AUTOAIM_HOOKED.as_bytes(),
        ));
    }
    if count(fun, AUTOAIM_HOOKED_OLD.as_bytes()) == 1 {
        return Some(replace_first(
            fun,
            AUTOAIM_HOOKED_OLD.as_bytes(),
            AUTOAIM_HOOKED.as_bytes(),
        ));
    }
    None
}

fn apply_touch_autoaim(recomp: &Path) -> Result<()> {
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        if !function_names(&src).contains(AUTOAIM_FUNC.as_bytes()) {
            continue;
        }
        let Some(sp) = func_span(&src, AUTOAIM_FUNC)? else {
            continue;
        };
        let fun = &src[sp.0..sp.2];
        if contains(fun, b"aph_aim_autoaim_store(") {
            return Ok(());
        }
        let f = autoaim_edit(fun).ok_or_else(|| {
            format!("patch_lift #34: {AUTOAIM_FUNC} is not the weapon AutoAim setter: stopping rather than hooking the wrong function")
        })?;
        src = splice(&src, sp.0, sp.2, &f);
        if !contains(&src, b"float aph_aim_autoaim_store(") {
            src = insert_after_include(
                &src,
                b"extern \"C\" float aph_aim_autoaim_store(uint32_t ea, float game);\n",
            )?;
        }
        acit_lift::write(&path, &src)?;
        println!("patch_lift #34: aim assist in {AUTOAIM_FUNC}");
        return Ok(());
    }
    Err(format!(
        "patch_lift #34: {AUTOAIM_FUNC} not found in the lift"
    ))
}

// 35. Photo mode (crates/engine/src/acit/photo.rs): the camera manager's finish asks
//     acit_photo_lens just before it builds the projection from mgr + 0x2940, and
//     acit_photo_view just before it builds the view from the rows at mgr + 0x28D0 (r31 is the
//     manager throughout). Every profile: the function, then the two builders it calls.
const PHOTO_MARK: &str = "/* aphelion: photo mode */";
const PHOTO_DECLS: &str = "extern \"C\" void acit_photo_lens(uint32_t mgr);\nextern \"C\" void acit_photo_view(uint32_t mgr);\n";

fn photo_funcs(profile_id: &str) -> Option<[&'static str; 3]> {
    match profile_id {
        "BCUS98124-1.00" | "BCES00511-1.00" => {
            Some(["func_004E60E4", "func_004E4EB8", "func_00627BE8"])
        }
        "BCUS98124-1.20" => Some(["func_004E6984", "func_004E5758", "func_0062848C"]),
        _ => None,
    }
}

/// The manager's finish with both hooks, or `None` when it isn't that function.
fn photo_edit(fun: &[u8], projection: &str, view: &str) -> Option<Vec<u8>> {
    let has = |s: &str| contains(fun, s.as_bytes());
    if !has("ctx->gpr[31] = ctx->gpr[3] | ctx->gpr[3];")
        || !has("vm_write32(ctx->gpr[31] + 0x2940, tmp)")
        || !has("vm_write32(ctx->gpr[31] + 0x2908, tmp)")
    {
        return None;
    }
    let call = |f: &str| {
        let re = Regex::new(&format!(r"(?m)^ *ctx->lr = 0x[0-9A-F]{{8}}; {f}\(ctx\);")).ok()?;
        let mut it = re.find_iter(fun);
        let (m, None) = (it.next()?, it.next()) else {
            return None;
        };
        Some(m.start())
    };
    let (lens, rows) = (call(projection)?, call(view)?);
    let line = |hook: &str| format!("        {hook}((uint32_t)ctx->gpr[31]);   {PHOTO_MARK}\n");
    // The later one first: the earlier one's place doesn't move.
    let fun = (lens < rows).then(|| splice(fun, rows, rows, line("acit_photo_view").as_bytes()))?;
    Some(splice(&fun, lens, lens, line("acit_photo_lens").as_bytes()))
}

fn apply_photo(recomp: &Path, profile_id: &str) -> Result<()> {
    let Some([func, projection, view]) = photo_funcs(profile_id) else {
        return Err(format!(
            "patch_lift #35: no camera manager for {profile_id}"
        ));
    };
    for path in lifted_sources(recomp) {
        let mut src = acit_lift::read(&path)?;
        if !function_names(&src).contains(func.as_bytes()) {
            continue;
        }
        let Some(sp) = func_span(&src, func)? else {
            continue;
        };
        let fun = &src[sp.0..sp.2];
        if contains(fun, PHOTO_MARK.as_bytes()) {
            return Ok(());
        }
        let f = photo_edit(fun, projection, view)
            .ok_or_else(|| format!("patch_lift #35: {func} is not the camera manager's finish"))?;
        src = splice(&src, sp.0, sp.2, &f);
        if !contains(&src, b"void acit_photo_lens(") {
            src = insert_after_include(&src, PHOTO_DECLS.as_bytes())?;
        }
        acit_lift::write(&path, &src)?;
        println!("patch_lift #35: photo mode in {func}");
        return Ok(());
    }
    Err(format!("patch_lift #35: {func} not found in the lift"))
}

fn patch_disc(root: &Path, recomp: &Path, profile_id: &str) -> Result<()> {
    // The disc this tree builds: retarget (crates/guest-addr) marks its copy's profile buildable.
    let profiles = profile::load(root)?;
    let build_title = profiles
        .iter()
        .find(|p| p.buildable)
        .map(|p| p.title_id.clone())
        .unwrap_or_else(|| "BCUS98124".into());
    let profile_id = if profile_id.is_empty() {
        format!("{build_title}-1.00")
    } else {
        profile_id.to_string()
    };

    let sources = lifted_sources(recomp);
    // The chunks are independent: patch them in parallel, report in order.
    let results: Vec<Result<bool>> = acit_lift::parallel_map(&sources, 0, |path| {
        let src = acit_lift::read(path)?;
        let names = function_names(&src);
        let mut c = Chunk {
            src,
            names,
            changed: false,
            build_title: &build_title,
        };
        patch_chunk(&mut c).map_err(|e| format!("{}: {e}", base(path)))?;
        if c.changed {
            acit_lift::write(path, &c.src)?;
        }
        Ok(c.changed)
    });
    let mut n = 0;
    for (path, r) in sources.iter().zip(results) {
        if r? {
            println!("patched {}", base(path));
            n += 1;
        }
    }
    println!("{n} file(s) patched");

    check_mouse_camera_tables(root)?;
    apply_mouse_cameras(recomp, &profile_id)?;
    apply_inline_xform(recomp, &profile_id)?;
    apply_ppu_native(recomp, &profile_id)?;
    apply_poll_pause(recomp, &profile_id)?;
    apply_spin_pause(recomp)?;
    apply_photo(recomp, &profile_id)?;
    let spu = std::env::var_os("APH_SPU_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("game/spu"));
    unpatch_spu(&spu)?;
    // 11. Vector instructions (src/vmx.rs). Its errors did not stop a disc build before.
    if let Err(e) = vmx::run(recomp, false) {
        eprintln!("{e}");
    }
    required_hooks(root, recomp)
}

/// retarget's copy (crates/guest-addr) for another disc lists every hook the USA lift gets in
/// versions/required-hooks.txt: on that disc a wrong address must stop the build.
fn required_hooks(root: &Path, recomp: &Path) -> Result<()> {
    let list = root.join("versions/required-hooks.txt");
    let Ok(text) = std::fs::read_to_string(&list) else {
        return Ok(());
    };
    let required: Vec<&str> = text
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    let mut found = vec![false; required.len()];
    for path in lifted_sources(recomp) {
        let src = acit_lift::read(&path)?;
        for (i, r) in required.iter().enumerate() {
            found[i] |= contains(&src, r.as_bytes());
        }
    }
    let missing: Vec<&str> = required
        .iter()
        .zip(&found)
        .filter(|(_, f)| !**f)
        .map(|(r, _)| *r)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "patch_lift: hooks not applied: {}",
            missing.join(", ")
        ));
    }
    println!("patch_lift: all {} hooks applied", required.len());
    Ok(())
}

fn usage() -> String {
    "usage: patch-lift [RECOMP] [--elf EBOOT.ELF] [--profile PROFILE] [--root APH]".into()
}

fn run() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut root = acit_lift::default_root();
    if let Some(i) = args.iter().position(|a| a == "--root") {
        let v = args.get(i + 1).ok_or("--root needs a value")?.clone();
        root = PathBuf::from(v);
        args.drain(i..i + 2);
    }
    match args.first().map(String::as_str) {
        Some("--check-profile") | Some("--identify-profile") => {
            let check = args[0] == "--check-profile";
            if !(2..=3).contains(&args.len()) {
                return Err(format!(
                    "usage: patch-lift {} EBOOT.ELF [PROFILE_ID|auto]",
                    args[0]
                ));
            }
            let selected = args.get(2).map(String::as_str).unwrap_or("auto");
            let p = check_game_profile(&root, Path::new(&args[1]), selected, check, !check)?;
            if !check {
                println!("{}", p.id);
            }
            return Ok(());
        }
        // The last step of a lift, on its own: nothing can match the lifter's text after it.
        Some("--locals") => {
            let [_, recomp, profile] = args.as_slice() else {
                return Err("usage: patch-lift --locals RECOMP_DIR PROFILE_ID".into());
            };
            return acit_lift::reg_locals::apply(Path::new(recomp), &root, profile);
        }
        Some("--apply-update-hooks") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --apply-update-hooks RECOMP EBOOT.ELF".into());
            }
            return update120::apply(&root, Path::new(&args[1]), Path::new(&args[2]));
        }
        // For tests/mouse_repatch.rs: the mouse recipe, and the camera pass on its own.
        Some("--mouse-recipe") => {
            println!("{}", mouse_recipe_json());
            return Ok(());
        }
        Some("--mouse-cameras") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --mouse-cameras RECOMP PROFILE".into());
            }
            return apply_mouse_cameras(Path::new(&args[1]), &args[2]);
        }
        // The inline transform job hooks (#29) on their own.
        Some("--inline-xform") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --inline-xform RECOMP PROFILE".into());
            }
            return apply_inline_xform(Path::new(&args[1]), &args[2]);
        }
        // The native PPU lines (#31) on their own.
        Some("--ppu-native") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --ppu-native RECOMP PROFILE".into());
            }
            return apply_ppu_native(Path::new(&args[1]), &args[2]);
        }
        // The poll pauses (#32) on their own.
        Some("--poll-pause") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --poll-pause RECOMP PROFILE".into());
            }
            return apply_poll_pause(Path::new(&args[1]), &args[2]);
        }
        // The photo mode hooks (#35) on their own.
        Some("--photo") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --photo RECOMP PROFILE".into());
            }
            return apply_photo(Path::new(&args[1]), &args[2]);
        }
        // The PPU recorder lines (#30) on their own.
        Some("--ppu-record") => {
            if args.len() != 3 {
                return Err("usage: patch-lift --ppu-record RECOMP PROFILE".into());
            }
            return apply_ppu_record(Path::new(&args[1]), &args[2]);
        }
        // The drain elision on its own (restored first, so it can run on an elided lift).
        Some("--elide-drains") => {
            if args.len() != 2 {
                return Err("usage: patch-lift --elide-drains RECOMP".into());
            }
            let recomp = Path::new(&args[1]);
            acit_lift::drain::restore(recomp)?;
            let (dropped, kept) = acit_lift::drain::elide(recomp)?;
            println!("patch_lift: drains elided after {dropped} direct calls, {kept} kept");
            return Ok(());
        }
        Some("--fix-vmx") => {
            let recomp = args
                .get(1)
                .filter(|a| !a.starts_with("--"))
                .ok_or("usage: patch-lift --fix-vmx RECOMP [--check]")?;
            return vmx::run(Path::new(recomp), args.iter().any(|a| a == "--check"));
        }
        _ => {}
    }

    let (mut recomp, mut elf) = (None, None);
    let mut selected = std::env::var("APH_GAME_PROFILE").unwrap_or_else(|_| "auto".into());
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--elf" => elf = Some(PathBuf::from(it.next().ok_or("--elf needs a value")?)),
            "--profile" => selected = it.next().ok_or("--profile needs a value")?,
            "-h" | "--help" => return Err(usage()),
            _ if a.starts_with("--") => {
                return Err(format!(
                    "{}\npatch-lift: error: unrecognized arguments: {a}",
                    usage()
                ));
            }
            _ if recomp.is_none() => recomp = Some(PathBuf::from(a)),
            _ => {
                return Err(format!(
                    "{}\npatch-lift: error: unrecognized arguments: {a}",
                    usage()
                ));
            }
        }
    }
    let recomp = recomp.unwrap_or_else(|| root.join("game/src/recomp"));
    if elf.is_none() && selected != "auto" {
        return Err(format!(
            "{}\npatch-lift: error: --profile requires --elf to verify the selected executable",
            usage()
        ));
    }
    // Every pass sees the drains the lifter wrote; the elision decides again on the result.
    acit_lift::drain::restore(&recomp)?;
    patch(&root, &recomp, elf.as_deref(), &selected)?;
    let (dropped, kept) = acit_lift::drain::elide(&recomp)?;
    println!("patch_lift: drains elided after {dropped} direct calls, {kept} kept");
    Ok(())
}

fn patch(root: &Path, recomp: &Path, elf: Option<&Path>, selected: &str) -> Result<()> {
    let Some(elf) = elf else {
        return patch_disc(root, recomp, "");
    };
    let p = check_game_profile(root, elf, selected, false, false)?;
    if p.id == "BCUS98124-1.20" {
        update120::apply(root, recomp, elf)?;
        check_mouse_camera_tables(root)?;
        apply_mouse_cameras(recomp, &p.id)?;
        if std::env::var_os("APH_PPU_RECORDER").is_some_and(|v| v == "1") {
            apply_ppu_record(recomp, &p.id)?;
        }
        apply_poll_pause(recomp, &p.id)?;
        apply_spin_pause(recomp)?;
        apply_touch_autoaim(recomp)?;
        acit_lift::boots_steer::apply(recomp)?;
        apply_photo(recomp, &p.id)?;
        vmx::run(recomp, false)?;
        return apply_ctxpass(recomp, Some(acit_lift::ctxpass::LD_CHECKED_120));
    }
    // A disc 1.00: the USA one here, the European one in retarget's copy (crates/guest-addr).
    if p.app_version != "1.00" || !p.buildable {
        return Err(format!("No PPU hook implementation for {}", p.id));
    }
    patch_disc(root, recomp, &p.id)?;
    // Found by its shape, checked on update 1.20 only: without it the discs steer as they did.
    if let Err(e) = acit_lift::boots_steer::apply(recomp) {
        println!("{e}: left as it is");
    }
    // The discs have no fault census yet, so their loads keep the range test.
    apply_ctxpass(recomp, None)
}

// 33. noescape on every context-taking declaration, and unchecked guest loads where a fault
//     census says which functions keep the test (acit-lift ctxpass.rs).
fn apply_ctxpass(recomp: &Path, keep: Option<&[u32]>) -> Result<()> {
    let (files, found) = acit_lift::ctxpass::apply(recomp, keep)?;
    let census = keep.map_or("none: all tested", |_| "unchecked elsewhere");
    println!(
        "patch_lift #33: noescape in {files} files; tested loads in {found} functions ({census})"
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn autoaim_store_goes_through_the_hook_once() {
        let dir = std::env::temp_dir().join(format!("patch-lift-aim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ppu_recomp_001.cpp");
        let body = format!(
            "void func_0008A7A0(ppu_context* PPU_NOALIAS ctx) {{\n        ctx->gpr[5] = ctx->gpr[6] + (int64_t)(0x110);\n        {}\n        return;\n}}\n",
            super::AUTOAIM_STORE
        );
        std::fs::write(&p, format!("#include \"ppu_recomp.h\"\n{body}")).unwrap();
        super::apply_touch_autoaim(&dir).unwrap();
        super::apply_touch_autoaim(&dir).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(
            text.matches(
                "aph_aim_autoaim_store((uint32_t)(ctx->gpr[28] + 0x4), (float)ctx->fpr[1])"
            )
            .count(),
            1
        );
        assert_eq!(
            text.matches("extern \"C\" float aph_aim_autoaim_store(uint32_t ea, float game);")
                .count(),
            1
        );
        // Previously patched lifts with aph_touch_autoaim upgrade cleanly too.
        let legacy = format!(
            "#include \"ppu_recomp.h\"\nextern \"C\" float aph_touch_autoaim(float game);\nvoid func_0008A7A0(ppu_context* PPU_NOALIAS ctx) {{\n        ctx->gpr[5] = ctx->gpr[6] + (int64_t)(0x110);\n        {}\n        return;\n}}\n",
            super::AUTOAIM_HOOKED_OLD
        );
        std::fs::write(&p, legacy).unwrap();
        super::apply_touch_autoaim(&dir).unwrap();
        super::apply_touch_autoaim(&dir).unwrap();
        let upgraded = std::fs::read_to_string(&p).unwrap();
        // One call, through the new hook, and one declaration for it (the C++ needs both).
        assert_eq!(
            upgraded
                .matches(
                    "aph_aim_autoaim_store((uint32_t)(ctx->gpr[28] + 0x4), (float)ctx->fpr[1])"
                )
                .count(),
            1
        );
        assert_eq!(
            upgraded
                .matches("extern \"C\" float aph_aim_autoaim_store(uint32_t ea, float game);")
                .count(),
            1
        );
        assert!(!upgraded.contains("aph_touch_autoaim((float)"));
        // Another function at that address is refused rather than hooked.
        std::fs::write(&p, "#include \"ppu_recomp.h\"\nvoid func_0008A7A0(ppu_context* ctx) {\n        return;\n}\n").unwrap();
        assert!(super::apply_touch_autoaim(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_recorder_line_goes_first_and_once() {
        let dir = std::env::temp_dir().join(format!("patch-lift-rec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ppu_recomp_000.cpp");
        let body = "void func_00526310(ppu_context* ctx) {\n    PPU_MM_SNAP\n        ctx->gpr[3] = 0;\n        return;\n}\n";
        std::fs::write(&p, format!("#include \"ppu_recomp.h\"\n{body}")).unwrap();
        // The whole list isn't in this one file: the pass says so.
        assert!(super::apply_ppu_record(&dir, "BCUS98124-1.20").is_err());
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(
            text.starts_with("#include \"ppu_recomp.h\"\nextern \"C\" int g_aph_ppu_record;\n")
        );
        assert!(text.contains("void func_00526310(ppu_context* ctx) {\n    if (__builtin_expect(__atomic_load_n(&g_aph_ppu_record, __ATOMIC_RELAXED) != 0, 0)) aph_ppu_record(ctx, 0x00526310u, (void (*)(void*))func_00526310, (uint32_t)sizeof(*ctx));   /* aphelion: ppu record */\n    PPU_MM_SNAP\n"));
        // A second pass leaves a recorded function alone.
        let _ = super::apply_ppu_record(&dir, "BCUS98124-1.20");
        assert_eq!(
            std::fs::read_to_string(&p)
                .unwrap()
                .matches("aph_ppu_record(ctx")
                .count(),
            1
        );
        // Other profiles get no recorder.
        assert!(super::apply_ppu_record(&dir, "BCUS98124-1.00").is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn photo_hooks_go_before_each_build_and_nowhere_else() {
        let fun = |lens: &str, view: &str| {
            format!(
                "void func_004E6984(ppu_context* ctx) {{\n        ctx->gpr[31] = ctx->gpr[3] | ctx->gpr[3];\n        vm_write32(ctx->gpr[31] + 0x2940, tmp); }}\n        ctx->lr = 0x004E6AE0; {lens}(ctx); /* drain elided */\n        vm_write32(ctx->gpr[31] + 0x2908, tmp); }}\n        ctx->lr = 0x004E6BAC; {view}(ctx); DRAIN_TRAMPOLINE(ctx);\n        return;\n}}\n"
            )
        };
        let (l, v) = ("func_004E5758", "func_0062848C");
        let out =
            String::from_utf8(super::photo_edit(fun(l, v).as_bytes(), l, v).unwrap()).unwrap();
        let at = |s: &str| out.find(s).unwrap();
        assert!(at("+ 0x2940") < at("acit_photo_lens((uint32_t)ctx->gpr[31])"));
        assert!(at("acit_photo_lens(") < at(l) && at(l) < at("acit_photo_view("));
        assert!(at("+ 0x2908") < at("acit_photo_view(") && at("acit_photo_view(") < at(v));
        // Another function, or one that calls a builder twice, is refused.
        assert!(super::photo_edit(fun(l, "func_00000004").as_bytes(), l, v).is_none());
        let twice = fun(l, v).replace(
            "        return;",
            "        ctx->lr = 0x004E6BB0; func_0062848C(ctx);\n",
        );
        assert!(super::photo_edit(twice.as_bytes(), l, v).is_none());
    }

    #[test]
    fn a_run_of_rest_hints_becomes_one_spin_pause() {
        let fun = |hint: &str, n: usize| {
            format!(
                "loc_1:\n        a();\n{}        b();\n",
                format!("        {hint}\n").repeat(n)
            )
        };
        for hint in [
            "g31_ = g31_ | g31_;",
            "ctx->gpr[31] = ctx->gpr[31] | ctx->gpr[31];",
        ] {
            for n in [16, 32] {
                let want = format!(
                    "loc_1:\n        a();\n        aph_spin_pause();   /* aphelion: spin pause {n} */\n        b();\n"
                );
                let (out, found) = super::spin_pause_edit(fun(hint, n).as_bytes()).unwrap();
                assert_eq!((String::from_utf8(out).unwrap(), found), (want, 1));
            }
            // One or two may be anything's.
            assert_eq!(
                super::spin_pause_edit(fun(hint, 2).as_bytes()).unwrap().1,
                0
            );
        }
    }

    #[test]
    fn the_poll_pause_wraps_the_one_usleep() {
        let fun = |us: &str| {
            format!(
                "void func_00696400(ppu_context* ctx) {{\nloc_00696520:\n        ctx->gpr[3] = (int64_t)(int32_t)({us});\n        ctx->gpr[11] = (int64_t)(int32_t)(0x8D);\n        lv2_syscall(ctx);\n        return;\n}}\n"
            )
        };
        let f = super::poll_pause_edit(fun("0x1E").as_bytes(), 0x1E).unwrap();
        assert_eq!(
            String::from_utf8(f).unwrap(),
            "void func_00696400(ppu_context* ctx) {\nloc_00696520:\n        ctx->gpr[3] = (int64_t)(int32_t)(0x1E);\n        ctx->gpr[11] = (int64_t)(int32_t)(0x8D);\n        if (!aph_poll_pause(ctx)) lv2_syscall(ctx);   /* aphelion: poll pause */\n        return;\n}\n"
        );
        // Another sleep length, or two of them, is not the poll.
        assert!(super::poll_pause_edit(fun("0x32").as_bytes(), 0x1E).is_none());
        let twice = fun("0x1E").replace(
            "        return;",
            "        ctx->gpr[3] = (int64_t)(int32_t)(0x1E);\n        ctx->gpr[11] = (int64_t)(int32_t)(0x8D);\n        lv2_syscall(ctx);\n        return;",
        );
        assert!(super::poll_pause_edit(twice.as_bytes(), 0x1E).is_none());
    }

    #[test]
    fn the_native_line_goes_first_and_once() {
        let dir = std::env::temp_dir().join(format!("patch-lift-nat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ppu_recomp_028.cpp");
        let f = |a: &str| {
            format!("void func_{a}(ppu_context* ctx) {{\n    PPU_MM_SNAP\n        return;\n}}\n")
        };
        let src = format!(
            "#include \"ppu_recomp.h\"\n{}{}{}{}",
            f("0094A52C"),
            f("0094A638"),
            f("0094A72C"),
            f("005E7124")
        ) + &f("00629B6C")
            + &f("00623580")
            + &f("00554A24")
            + &f("0055A35C");
        std::fs::write(&p, src).unwrap();
        for _ in 0..2 {
            super::apply_ppu_native(&dir, "BCUS98124-1.00").unwrap();
        }
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("#include \"ppu_recomp.h\"\nextern \"C\" int aph_ppu_vec_log(void*, uint32_t, void (*)(void*));\n"));
        assert!(text.contains("void func_0094A72C(ppu_context* ctx) {\n        if (aph_ppu_vec_pow(ctx, (uint32_t)sizeof(*ctx), (void (*)(void*))func_0094A72C)) return;   /* aphelion: native */\n    PPU_MM_SNAP\n"));
        assert_eq!(text.matches("/* aphelion: native */").count(), 8);
        assert_eq!(text.matches("extern \"C\" int aph_ppu_vec_").count(), 3);
        // Update 1.20 gets its lines from its recipe instead.
        assert!(super::apply_ppu_native(&dir, "BCUS98124-1.20").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
