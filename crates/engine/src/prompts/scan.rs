//! Finding the fonts and HUD pictures in guest memory, the checks for headless runs, and one
//! step of the prompts thread.

use super::{
    BADGE_BYTES, BADGE_H, BADGE_PITCH, BADGE_W, FACE_BYTES, HUD_BYTES, HUD_PITCH, HUD_ROWS, HUD_W,
    Host, KEY_H, KEY_W, Pad, Prompts, Vm,
};
use super::{PadContext, ShoulderPrompts, SwapConfig, controller_label, font_state, swap_records};
use std::collections::BTreeMap;

impl Prompts {
    /// Every readable stretch of guest memory in 16-byte steps (the records sit at 16-byte
    /// offsets in a font.dat the game loads 16-byte aligned): the fonts, the letter font, the
    /// tether entry and the ring badges.
    pub fn scan(&mut self, h: &impl Host) {
        let vm = Vm(h.base());
        let t0 = std::time::Instant::now();
        self.lf_calls = 0;
        let mut fonts: Vec<u32> = Vec::new();
        let (mut hud, mut badges) = (0u32, Vec::new());
        let mut letter_fonts = Vec::new();
        let mut tables = Vec::new();
        // Each pattern needs a non-zero byte at its last offset checked, so a record that runs
        // past `e` (zeros from there) can't match and is not read.
        h.stretches(&mut |s, e, end| {
            let mut p = (s + 15) & !15;
            while u64::from(p) + 96 <= u64::from(end) && u64::from(p) + 6 <= u64::from(e) {
                let q = |o: u32| vm.b8(p + o);
                let (to20, to22) = (
                    u64::from(p) + 0x20 <= u64::from(e),
                    u64::from(p) + 0x22 <= u64::from(e),
                );
                if to20
                    && q(0x19) == 0xB7
                    && q(0x1B) == 0x34
                    && q(0x18) == 0
                    && q(0x1A) == 0
                    && q(6) == 0xA8
                    && u32::from(vm.be16(p + 0x1E)) == HUD_PITCH
                    && hud == 0
                {
                    hud = p; // the HUD's "R2 + square" entry
                }
                if to22
                    && q(0) == 0
                    && q(1) == b'1'
                    && q(16) == 0
                    && q(17) == b'2'
                    && q(32) == 0
                    && q(33) == b'3'
                {
                    letter_fonts.push(p);
                }
                if to20
                    && q(0x18) == 0
                    && i32::from(q(0x19)) == BADGE_W
                    && q(0x1A) == 0
                    && i32::from(q(0x1B)) == BADGE_H
                    && q(6) == 0xA8
                    && u32::from(vm.be16(p + 0x1E)) == BADGE_PITCH
                    && badges.len() < 2
                {
                    badges.push(p); // the ring's two badges
                }
                if q(0) == 0xE0
                    && q(1) == 0x07
                    && q(4) == 0
                    && q(5) == 0x74
                    && font_state(vm, p) != 0
                    && fonts.len() < 16
                    && !fonts.contains(&p)
                {
                    fonts.push(p);
                }
                if u64::from(p) + 448 <= u64::from(end)
                    && vm.be16(p) == 0xE001
                    && vm.be16(p + 16) == 0xE002
                    && vm.be16(p + 32) == 0xE003
                    && vm.be16(p + 48) == 0xE004
                {
                    tables.push(p); // a button-glyph record table
                }
                p += 16;
            }
        });
        for p in letter_fonts {
            self.letter_font(h, p);
        }
        eprintln!(
            "[prompts] memory scan: {} ms, {} letter-font candidates",
            t0.elapsed().as_millis(),
            self.lf_calls
        );
        self.tables = tables;
        self.diag(h, hud);
        if fonts.len() != self.fonts.len() {
            eprintln!("[prompts] button glyphs found in {} font(s)", fonts.len());
        }
        self.fonts = fonts;
        self.heads.clear();
        self.refresh_heads(h);
        for (k, &entry) in badges.iter().enumerate() {
            let bd = &mut self.badges[k];
            if entry == bd.entry && bd.ea != 0 {
                continue;
            }
            let ea = h.resolve(1, vm.be32(entry));
            if ea == 0 {
                continue;
            }
            (bd.entry, bd.ea, bd.have) = (entry, ea, false);
            eprintln!("[prompts] quick select badge found at {ea:08X} (table {entry:08X})");
        }
        if hud != 0 {
            // Resolved again on every scan: the picture can move while its entry stays.
            let ea = h.resolve(0, vm.be32(hud));
            if ea != 0 && (hud != self.hud.entry || ea != self.hud.ea) {
                (self.hud.entry, self.hud.ea) = (hud, ea);
                eprintln!(
                    "[prompts] HUD picture \"R2 + square\" found at {ea:08X} (table {hud:08X})"
                );
            }
        }
        if self.hud.entry != 0 {
            self.hud_faces_find(h, self.hud.entry);
        }
    }

    /// APH_PROMPT_DIAG=1: every button-glyph record table and the HUD texture table round the
    /// tether entry, at each scan; with APH_PROMPT_DUMP too, the font's other button glyphs.
    fn diag(&self, h: &impl Host, hud: u32) {
        if !self.diag {
            return;
        }
        let vm = Vm(h.base());
        for &p in &self.tables {
            let mut line = format!("[prompt-diag] glyph table at {p:08X}:");
            for k in 0..26 {
                let r = p + 16 * k;
                line += &format!(
                    " {:04X}@{},{} p{} {}x{}",
                    vm.be16(r),
                    vm.be16(r + 2),
                    vm.be16(r + 4),
                    vm.be16(r + 6),
                    vm.b8(r + 10),
                    vm.b8(r + 11)
                );
            }
            eprintln!("{line}");
        }
        if let Some(&font) = self.fonts.first() {
            for key in 14..26 {
                let rec = font - 6 * 16 + key as u32 * 16;
                if !h.readable(rec, 16) || u32::from(vm.be16(rec)) != 0xE001 + key as u32 {
                    continue;
                }
                let (w, gh) = (i32::from(vm.b8(rec + 10)), i32::from(vm.b8(rec + 11)));
                let mut img = vec![0u8; (w * gh * 4) as usize];
                let mut ok = w > 0 && gh > 0;
                'px: for y in 0..gh {
                    for x in 0..w {
                        match self.glyph_pixel(h, key, x, y) {
                            Some(p) => img[(4 * (y * w + x)) as usize..][..4].copy_from_slice(&p),
                            None => {
                                ok = false;
                                break 'px;
                            }
                        }
                    }
                }
                if ok {
                    self.hudkey_dump(0xE001 + key as u32, &img, &img, w, gh);
                }
            }
        }
        if hud != 0 && h.readable(hud - 64 * 32, 129 * 32) {
            for k in -64i32..=64 {
                let t = hud.wrapping_add_signed(32 * k);
                let mut line = format!("[prompt-diag] hud {k:+} {t:08X}:");
                for i in 0..32 {
                    line += &format!("{}{:02X}", if i % 4 == 0 { " " } else { "" }, vm.b8(t + i));
                }
                eprintln!("{line}");
            }
        }
    }

    /// APH_PROMPT_CHECK=1 (tests): every 5 s one "[prompt-check]" line says whether any button
    /// picture the player could see still shows the other input's art. The glyph tables are the
    /// last scan's: a table with no font record then counts as unscanned.
    fn check(&mut self, h: &impl Host, pad: &Pad, keyboard: bool) {
        if !self.check {
            return;
        }
        let tick = self.check_tick;
        self.check_tick += 1;
        if !tick.is_multiple_of(5) {
            return;
        }
        let vm = Vm(h.base());
        let (mut tables, mut unknown, mut glyphs, mut pictures, mut wrong) = (0, 0, 0, 0, 0);
        let mut detail = String::new();
        let note = |detail: &mut String, what: &str, id: u32, ea: u32| {
            if detail.len() + 40 < 600 {
                *detail += &format!(" {what}{}{id:03X}@{ea:08X}", if id != 0 { "E" } else { "" });
            }
        };
        for &p in &self.tables {
            tables += 1;
            if !self.fonts.iter().any(|&f| f - 6 * 16 == p) {
                unknown += 1;
                wrong += 1;
                note(&mut detail, "unscanned-font", 0, p);
            }
        }
        // Neighbouring glyphs share blocks: replay every glyph's blocks in desktop_prompts'
        // order (keys front to back, originals back to front) and compare memory with that.
        struct Want {
            bytes: [u8; 16],
            key: usize,
            rec: u32,
        }
        let mut want: BTreeMap<u32, Want> = BTreeMap::new();
        let mut order: Vec<(usize, usize, bool)> = Vec::new();
        for (fi, &font) in self.fonts.iter().enumerate() {
            for key in 0..20usize {
                if key == 18 {
                    continue; // E013: the grenade picture, not a button
                }
                let rec = font - 6 * 16 + key as u32 * 16;
                if !h.readable(rec, 16) || u32::from(vm.be16(rec)) != 0xE001 + key as u32 {
                    continue;
                }
                let Some(page) = self.font_page_at(h, fi, vm.be16(rec + 6)) else {
                    continue;
                };
                glyphs += 1;
                let g = self
                    .glyphs
                    .iter()
                    .position(|g| g.rec == rec && g.page == page.ea);
                // Controller names leave some glyphs as the game drew them (the sticks, the d-pad).
                let drawn = keyboard
                    && (self.mode != 2 || controller_label(h, pad, key, self.family).is_some());
                match g {
                    None if drawn => {
                        wrong += 1;
                        note(&mut detail, "no-key-", key as u32 + 1, rec);
                    }
                    None => {}
                    Some(g) => order.push((g, key, drawn)),
                }
            }
        }
        if !keyboard {
            order.reverse();
        }
        for &(gi, key, drawn) in &order {
            let g = &self.glyphs[gi];
            let level0 = if drawn { &g.keys } else { &g.original };
            for r in 0..g.r.rows {
                for c in 0..g.r.cols {
                    let at = g.page + (g.r.by + r) as u32 * g.pitch + (g.r.bx + c) as u32 * 16;
                    let o = ((r * g.r.cols + c) * 16) as usize;
                    want.insert(
                        at,
                        Want {
                            bytes: level0[o..o + 16].try_into().unwrap_or_default(),
                            key,
                            rec: g.rec,
                        },
                    );
                }
            }
            let smaller = if drawn { &g.mkeys } else { &g.morig };
            let mut o = 0;
            for d in &g.mips {
                for r in 0..d.rows {
                    for c in 0..d.cols {
                        let at = d.ea + (d.by + r) as u32 * d.pitch + (d.bx + c) as u32 * 16;
                        want.insert(
                            at,
                            Want {
                                bytes: smaller[o..o + 16].try_into().unwrap_or_default(),
                                key,
                                rec: g.rec,
                            },
                        );
                        o += 16;
                    }
                }
            }
        }
        let mut bad: Vec<u32> = Vec::new();
        for (&ea, w) in &want {
            if !vm.eq(ea, &w.bytes) && !bad.contains(&w.rec) {
                bad.push(w.rec);
                wrong += 1;
                note(&mut detail, "glyph-", w.key as u32 + 1, w.rec);
            }
        }
        for f in &self.faces[..self.nface] {
            if f.ea == 0 || !f.have || !h.readable(f.ea, FACE_BYTES as u32) {
                continue;
            }
            pictures += 1;
            if !vm.eq(f.ea, if keyboard { &f.mine } else { &f.orig }) {
                wrong += 1;
                note(&mut detail, "hud-face", 0, f.ea);
            }
        }
        if self.hudkb.have
            && self.hud.ea == self.hudkb.ea
            && h.readable(self.hudkb.ea, HUD_BYTES as u32)
        {
            pictures += 1;
            let tex = vm.vec(self.hudkb.ea, HUD_BYTES);
            // With the controller: the picture as the game left it, or with the shoulder key
            // redrawn for the other layout (the R1): then everything right of it must be the
            // game's own blocks, never a key.
            let mut controller_art = tex == self.hudkb.before;
            if !controller_art && self.tether_is_picture(h, &tex) {
                controller_art = (0..HUD_ROWS).all(|r| {
                    ((KEY_W as usize).div_ceil(4)..(HUD_W as usize).div_ceil(4)).all(|c| {
                        let at = r * HUD_PITCH as usize + c * 16;
                        tex[at..at + 16] == self.hudkb.before[at..at + 16]
                    })
                });
            }
            if if keyboard {
                tex != self.hudkb.keys
            } else {
                !controller_art
            } {
                wrong += 1;
                note(&mut detail, "hud-tether", 0, self.hudkb.ea);
            }
        } else if keyboard && self.hud.entry != 0 && h.readable(self.hud.entry, 32) {
            // The tether picture without keys yet: wrong while it still shows the controller's
            // R2 + square where its entry points at two checks in a row (one alone is a picture
            // the game has just loaded).
            let t = self.hud.entry;
            let ea = h.resolve(0, vm.be32(t));
            if i32::from(vm.be16(t + 0x18)) == HUD_W
                && i32::from(vm.be16(t + 0x1A)) == KEY_H
                && vm.b8(t + 6) == 0xA8
                && ea != 0
                && h.readable(ea, HUD_BYTES as u32)
                && self.tether_is_picture(h, &vm.vec(ea, HUD_BYTES))
            {
                pictures += 1;
                if self.unprepared == ea {
                    wrong += 1;
                    note(&mut detail, "hud-tether-unprepared", 0, ea);
                } else {
                    eprintln!("[prompt-check] tether picture at {ea:08X} just loaded, no keys yet");
                }
                self.unprepared = ea;
            } else {
                self.unprepared = 0;
            }
        }
        for i in 0..2 {
            let (k, bd) = (&self.badgekb[i], &self.badges[i]);
            if !k.have || k.ea == 0 || !h.readable(k.ea, BADGE_BYTES as u32) {
                continue;
            }
            pictures += 1;
            let tex = vm.vec(k.ea, BADGE_BYTES);
            // With the controller: as the game left it, or one of the badge's two states.
            let controller_art =
                tex == k.before || (bd.have && bd.ea == k.ea && (tex == bd.orig || tex == bd.mine));
            if if keyboard {
                tex != k.keys
            } else {
                !controller_art
            } {
                wrong += 1;
                note(&mut detail, "badge", 0, k.ea);
            }
        }
        let who = if self.mode == 2 {
            match self.family {
                3 => "remapped PlayStation controller",
                2 => "Switch controller",
                _ => "Xbox controller",
            }
        } else if keyboard {
            "keyboard"
        } else {
            "controller"
        };
        let what = if self.mode == 2 {
            "wrong pictures"
        } else if keyboard {
            "controller's"
        } else {
            "keys"
        };
        eprintln!(
            "[prompt-check] {who}: {tables} glyph tables ({unknown} unscanned), {glyphs} glyphs, {pictures} HUD pictures; {wrong} showing the {what}{detail}"
        );
    }

    /// One step of the prompts thread (every 50 ms): the fonts' shoulder records, the drawn
    /// glyphs and (once a second, `second`, or when what they depend on changed) the HUD pictures
    /// in step with `pad`. `force_layout` is APH_PROMPT_LAYOUT, `force_qs` APH_PROMPT_QS.
    pub fn tick(
        &mut self,
        h: &impl Host,
        pad: &Pad,
        force_layout: Option<i32>,
        force_qs: bool,
        second: bool,
    ) {
        let vm = Vm(h.base());
        // Xbox-style, Switch and remapped PlayStation pads get the glyphs drawn as their own
        // pictures (mode 2); a PlayStation pad keeps the game's pictures, with the swaps below.
        let family = if pad.keyboard { 0 } else { pad.family };
        self.mode = if pad.keyboard {
            1
        } else if family != 0 {
            2
        } else {
            0
        };
        self.family = family;
        self.refresh_heads(h);
        let keyboard = self.mode != 0;
        let layout = if keyboard {
            0
        } else {
            force_layout.unwrap_or(pad.layout)
        };
        // R1 <-> R2 with the layout swapped (R2 fires); L1 <-> L2 only while the quick select
        // ring is open, where L2 / R2 page. Bumpers and triggers swapped trades both pairs again.
        let shoulders = !keyboard && pad.shoulder_swap;
        let flags = ShoulderPrompts::for_state(
            SwapConfig {
                fire_on_r2: layout != 0,
                swap_shoulders: shoulders,
            },
            PadContext {
                quickselect: pad.quickselect || force_qs,
                hoverboots: false,
            },
        );
        if !keyboard {
            self.desktop_prompts(h, pad, 0, 0);
        }
        let mut changed = false;
        let mut i = 0;
        while i < self.fonts.len() {
            let font = self.fonts[i];
            let st = font_state(vm, font);
            if st == 0 {
                self.fonts.swap_remove(i); // memory reused
                if i < self.heads.len() {
                    self.heads.swap_remove(i);
                }
                continue;
            }
            let (has_l, has_r) = ((st - 1) & 1 != 0, (st - 1) >> 1 & 1 != 0);
            if has_l != flags.swap_l {
                swap_records(vm, font, font + 16); // L1 <-> L2
                changed = true;
            }
            if has_r != flags.swap_r {
                swap_records(vm, font + 64, font + 80); // R1 <-> R2
                changed = true;
            }
            i += 1;
        }
        if keyboard {
            self.desktop_prompts(h, pad, self.mode, family);
        }
        let hud_state = self.mode as u32
            | (self.family as u32) << 2
            | u32::from(flags.swap_hud_r2) << 5
            | u32::from(flags.swap_badge_l) << 6
            | u32::from(flags.swap_badge_r) << 7
            | u32::from(pad.shoulder_swap) << 8
            | u32::from(pad.layout != 0) << 9;
        if second || hud_state != self.last_hud {
            self.last_hud = hud_state;
            // HUD pictures: keys, or the controller's own (with the R1 / "2" swaps).
            self.hud_faces_sync(h, pad, keyboard);
            self.hud_keys_sync(h, pad, keyboard);
            self.badge_keys_sync(h, pad, keyboard);
            if !keyboard {
                self.hud_sync(h, flags.swap_hud_r2);
                self.badge_sync(h, flags.swap_badge_l, flags.swap_badge_r);
            }
        }
        if second {
            self.check(h, pad, keyboard);
        }
        let (layout, shoulders) = (
            u32::try_from(layout).unwrap_or(u32::MAX),
            u32::from(shoulders),
        );
        if ((changed && !(pad.quickselect || force_qs))
            || layout != self.last_layout
            || shoulders != self.last_shoulders)
            && !self.fonts.is_empty()
        {
            eprintln!(
                "[prompts] controller layout {} (shoulders {}): L1/L2 {}, R1/R2 {}",
                layout as i32,
                if shoulders != 0 { "swapped" } else { "normal" },
                if shoulders != 0 {
                    "swapped"
                } else if layout != 0 {
                    "normal (swapped in quick select)"
                } else {
                    "normal"
                },
                if flags.swap_r { "swapped" } else { "normal" }
            );
        }
        if !self.fonts.is_empty() {
            (self.last_layout, self.last_shoulders) = (layout, shoulders);
        }
    }

    /// The level changed: the tether picture is looked for again.
    pub fn level_changed(&mut self, level: u32) {
        self.heads.fill(0);
        self.latch.on_level_change(level);
        self.hud.ea = 0;
        self.hud.have = false;
        self.hudkb.ea = 0;
        self.hudkb.have = false;
    }

    #[must_use]
    pub fn fonts(&self) -> usize {
        self.fonts.len()
    }
}
