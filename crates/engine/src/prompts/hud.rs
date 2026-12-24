//! Keycaps for the HUD's own button pictures (was hud_keycaps.h).
//!
//! The HUD's texture table holds, right after the 183x52 "R2 + square" picture, three 52x52
//! DXT5 face-button pictures: what the game draws for its in-world prompts (the "hold
//! [square]" bubble over a bolt crank, "[triangle] Shop for weapons" at a vendor). The quick
//! select ring's badges are two more. With keyboard prompts on each is replaced in guest memory
//! by a key labelled with its binding (or the controller's own picture), and put back for a
//! PlayStation pad, as the font glyphs are. Which button a face picture shows is read from the
//! picture: it is compared with the font's E001-E004 glyphs, with the symbol's colour as the
//! fallback.

use super::draw::{self, Style};
use super::{
    BADGE_BYTES, BADGE_H, BADGE_PITCH, BADGE_W, FACE_BYTES, FACE_COLS, FACE_PITCH, FACE_W,
    HUD_BYTES, HUD_PITCH, HUD_ROWS, HUD_W, Host, KEY_H, KEY_W, Pad, Prompts, R1X, R2X, ROW_Y, Vm,
    dump_ppm, dxt, hud_blocks,
};

/// Writes `put` over a HUD picture only if, right now, its table entry still points at `ea`
/// and the bytes there still equal `expect`: making a key takes a while, and the game may have
/// freed and reused the memory meanwhile.
fn write_checked(
    h: &impl Host,
    entry: u32,
    location: i32,
    ea: u32,
    expect: &[u8],
    put: &[u8],
) -> bool {
    let vm = Vm(h.base());
    let n = put.len() as u32;
    if !h.readable(entry, 32)
        || !h.readable(ea, n)
        || h.resolve(location, vm.be32(entry)) != ea
        || !vm.eq(ea, expect)
    {
        return false;
    }
    vm.write(ea, put);
    true
}

impl Prompts {
    pub(super) fn hudkey_dump(&self, ea: u32, a: &[u8], b: &[u8], w: i32, h: i32) {
        if let Some(dir) = &self.dump {
            dump_ppm(&format!("{dir}/hudkey_{ea:08X}.ppm"), a, b, w, h);
        }
    }

    /// Which face button (0 circle, 1 square, 2 cross, 3 triangle) a picture shows.
    fn face_key(&self, h: &impl Host, rgba: &[u8], w: i32, hh: i32) -> Option<usize> {
        let (mut best, mut key) = (-1i64, None);
        'keys: for k in 0..4 {
            let (mut err, mut n) = (0i64, 0);
            for y in (0..hh).step_by(2) {
                for x in (0..w).step_by(2) {
                    let Some(g) = self.glyph_pixel(h, k, x, y) else {
                        continue 'keys;
                    };
                    let p = &rgba[(4 * (y * w + x)) as usize..][..4];
                    for i in 0..4 {
                        err += i64::from((i32::from(g[i]) - i32::from(p[i])).abs());
                    }
                    n += 1;
                }
            }
            if n > 0 && (best < 0 || err < best) {
                best = err;
                key = Some(k);
            }
        }
        let per = if best >= 0 {
            best / i64::from((w / 2) * (hh / 2))
        } else {
            -1
        };
        if key.is_some() && per <= 60 {
            return key;
        }
        // The symbol's colour: saturated, opaque pixels.
        let (mut sr, mut sg, mut sb, mut n) = (0i64, 0i64, 0i64, 0i64);
        for p in rgba[..(w * hh * 4) as usize].as_chunks::<4>().0 {
            let (mx, mn) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
            if p[3] > 128 && mx - mn > 60 {
                sr += i64::from(p[0]);
                sg += i64::from(p[1]);
                sb += i64::from(p[2]);
                n += 1;
            }
        }
        let mut hue = -1;
        if n > 20 {
            (sr, sg, sb) = (sr / n, sg / n, sb / n);
            hue = if sg >= sr && sg >= sb {
                3
            } else if sb >= sr && sb >= sg {
                2
            } else if sb * 100 > sr * 55 {
                1
            } else {
                0
            };
        }
        eprintln!(
            "[prompts] HUD face picture: font match {} (difference {per}), colour {sr},{sg},{sb} -> {hue}",
            key.map_or(-1, |k| k as i32)
        );
        // The colour alone also "matched" freed memory the game had reused: only a picture
        // near a glyph is a face button.
        if (0..=150).contains(&per) {
            usize::try_from(hue).ok()
        } else {
            None
        }
    }

    /// The face pictures listed with the tether entry `hud`: 52x52 DXT5 entries of its table.
    pub(super) fn hud_faces_find(&mut self, h: &impl Host, hud: u32) {
        let vm = Vm(h.base());
        let mut n = 0;
        for k in -96i32..=96 {
            if n >= 8 {
                break;
            }
            let e = hud.wrapping_add_signed(32 * k);
            if !h.readable(e, 32) {
                continue;
            }
            if i32::from(vm.be16(e + 0x18)) != FACE_W
                || i32::from(vm.be16(e + 0x1A)) != FACE_W
                || vm.b8(e + 6) != 0xA8
                || u32::from(vm.be16(e + 0x1E)) != FACE_PITCH
            {
                continue;
            }
            let ea = h.resolve(0, vm.be32(e));
            if ea == 0 {
                continue;
            }
            let f = &mut self.faces[n];
            n += 1;
            if f.entry != e || f.ea != ea {
                (f.entry, f.ea, f.have) = (e, ea, false);
                eprintln!("[prompts] HUD face picture found at {ea:08X} (table {e:08X})");
            }
        }
        self.nface = n;
    }

    pub(super) fn hud_faces_sync(&mut self, h: &impl Host, pad: &Pad, keyboard: bool) {
        let vm = Vm(h.base());
        for i in 0..self.nface {
            let (entry, ea) = (self.faces[i].entry, self.faces[i].ea);
            if ea == 0 {
                continue;
            }
            if !h.readable(entry, 32) || !h.readable(ea, FACE_BYTES as u32) {
                self.faces[i].ea = 0;
                continue;
            }
            if i32::from(vm.be16(entry + 0x18)) != FACE_W
                || i32::from(vm.be16(entry + 0x1A)) != FACE_W
                || vm.b8(entry + 6) != 0xA8
            {
                self.faces[i].ea = 0; // memory reused
                continue;
            }
            if h.resolve(0, vm.be32(entry)) != ea {
                (self.faces[i].ea, self.faces[i].have) = (0, false); // the picture moved
                continue;
            }
            let tex = vm.vec(ea, FACE_BYTES);
            let f = &self.faces[i];
            let is_mine = f.have && tex == f.mine;
            let mut is_orig = f.have && tex == f.orig;
            if f.have && !is_mine && !is_orig {
                // Something else is here now: the game freed the picture and reused the memory.
                eprintln!(
                    "[prompts] HUD face picture at {ea:08X}: changed, left alone until the next scan"
                );
                (self.faces[i].ea, self.faces[i].have) = (0, false);
                continue;
            }
            if keyboard && f.have && !f.label.is_empty() {
                // Another label than wanted now: the game's picture back; the key is made again
                // from it on the next pass.
                let (want, st) = self.label_for(h, pad, f.key);
                if want != f.label || Some(st) != f.style {
                    if is_mine {
                        let f = &self.faces[i];
                        write_checked(h, entry, 0, ea, &f.mine, &f.orig);
                    }
                    self.faces[i].have = false;
                    continue;
                }
            }
            if !is_mine && !is_orig {
                if !keyboard {
                    continue; // made on first need, from the game's own picture
                }
                // Work from the copy taken now: write_checked then writes only if the memory
                // still holds exactly what was identified and keyed.
                let n = (FACE_W * FACE_W * 4) as usize;
                let (mut a, mut b) = (vec![0u8; n], vec![0u8; n]);
                dxt::to_rgba(&tex, FACE_PITCH, FACE_COLS, FACE_COLS, &mut a);
                let Some(key) = self.face_key(h, &a, FACE_W, FACE_W) else {
                    eprintln!(
                        "[prompts] HUD face picture at {ea:08X}: not a face button, left alone"
                    );
                    self.faces[i].ea = 0;
                    continue;
                };
                let (label, st) = self.label_for(h, pad, key);
                draw::keycap_rgba(FACE_W, FACE_W, &label, &mut b, st);
                let mut mine = vec![0u8; FACE_BYTES];
                dxt::from_rgba(
                    &b, FACE_COLS, FACE_COLS, FACE_PITCH, 0, FACE_COLS, &tex, &mut mine,
                );
                dxt::to_rgba(&mine, FACE_PITCH, FACE_COLS, FACE_COLS, &mut b);
                self.hudkey_dump(ea, &a, &b, FACE_W, FACE_W);
                eprintln!(
                    "[prompts] HUD face picture at {ea:08X}: E{:03X}, key {label}",
                    key + 1
                );
                let f = &mut self.faces[i];
                f.label = draw::label(&label);
                f.style = Some(st);
                f.key = key;
                f.orig.clone_from(&tex);
                f.mine = mine;
                f.have = true;
                is_orig = true;
            }
            let f = &self.faces[i];
            let (expect, put) = if keyboard && is_orig {
                (&f.orig, &f.mine)
            } else if !keyboard && is_mine {
                (&f.mine, &f.orig)
            } else {
                continue;
            };
            if !write_checked(h, entry, 0, ea, expect, put) {
                eprintln!(
                    "[prompts] HUD face picture at {ea:08X}: changed while the key was made, left alone"
                );
                (self.faces[i].ea, self.faces[i].have) = (0, false);
                continue;
            }
            eprintln!(
                "[prompts] HUD face picture at {ea:08X}: {}",
                if keyboard {
                    "keycap drawn in"
                } else {
                    "put back"
                }
            );
        }
    }

    /// Whether `tex`'s left key is the font's R2 or R1 art.
    pub(super) fn tether_is_picture(&self, h: &impl Host, tex: &[u8]) -> bool {
        let Some(page) = self.font_page(h) else {
            return false;
        };
        let vm = Vm(h.base());
        [R2X, R1X].into_iter().any(|fx| {
            let mut err = 0i64;
            for y in 0..KEY_H {
                for x in 0..KEY_W - 3 {
                    let a = self.font_art_pixel(vm, &page, i32::from(fx) + x, i32::from(ROW_Y) + y);
                    let b = dxt::pixel5(tex, HUD_PITCH, x, y);
                    for k in 0..4 {
                        err += i64::from((i32::from(a[k]) - i32::from(b[k])).abs());
                    }
                }
            }
            err <= 40 * i64::from(KEY_H * (KEY_W - 3))
        })
    }

    /// The tether picture's two labels and looks in the prompts' mode now, and both as one
    /// string to compare.
    fn tether_labels(
        &self,
        h: &impl Host,
        pad: &Pad,
    ) -> ((String, Style), (String, Style), String) {
        let (r2, r2s) = self.label_for(h, pad, 11);
        let (sq, sqs) = self.label_for(h, pad, 1);
        let all = format!(
            "{r2}/{}{}{}{}/{sq}/{}",
            r2s.ink[0],
            r2s.ink[1],
            u8::from(r2s.round),
            u8::from(sqs.round),
            sqs.ink[0]
        );
        let mut n = all.len().min(23);
        while !all.is_char_boundary(n) {
            n -= 1;
        }
        ((r2, r2s), (sq, sqs), all[..n].to_string())
    }

    /// "R2 + [square]" with keys: the R2 picture's 87 columns and the square's 52 at its right
    /// edge become the R2 and SQUARE keys; the "+" between them stays.
    pub(super) fn hud_keys_sync(&mut self, h: &impl Host, pad: &Pad, keyboard: bool) {
        let vm = Vm(h.base());
        let bytes = HUD_BYTES as u32;
        // Left alone earlier but its entry is known: look again every second instead of waiting
        // for the next scan.
        if self.hud.entry == 0 || !h.readable(self.hud.entry, 32) {
            self.hudkb.have = false;
            return;
        }
        if self.hud.ea != 0 && !h.readable(self.hud.ea, bytes) {
            return; // hud_sync drops it
        }
        let t = self.hud.entry;
        if i32::from(vm.be16(t + 0x18)) != HUD_W
            || i32::from(vm.be16(t + 0x1A)) != KEY_H
            || vm.b8(t + 6) != 0xA8
        {
            if self.hud.ea == 0 {
                self.hudkb.have = false;
            }
            return;
        }
        // The picture moved and the entry with it: follow it (its content is checked below).
        let now = h.resolve(0, vm.be32(t));
        if now == 0 || !h.readable(now, bytes) {
            self.hud.ea = 0;
            self.hudkb.have = false;
            return;
        }
        if now != self.hud.ea {
            if self.latch.is_rejected(now, &vm.vec(now, HUD_BYTES)) {
                self.hud.ea = 0;
                return;
            }
            if self.hud.ea != 0 {
                eprintln!(
                    "[prompts] HUD picture \"R2 + square\" moved {:08X} -> {now:08X}",
                    self.hud.ea
                );
            }
            self.hud.ea = now;
        }
        let ea = self.hud.ea;
        if self.hudkb.ea != ea {
            // Moved: the game copied the picture as it was, keys and all. Still ours when the
            // new memory holds the keys or the picture they were made from.
            let moved = vm.vec(ea, HUD_BYTES);
            let same = self.hudkb.have && (moved == self.hudkb.keys || moved == self.hudkb.before);
            self.hudkb.ea = ea;
            if !same {
                self.hudkb.have = false;
            }
        }
        let tex = vm.vec(ea, HUD_BYTES);
        let is_keys = self.hudkb.have && tex == self.hudkb.keys;
        if !keyboard {
            if is_keys && write_checked(h, t, 0, ea, &self.hudkb.keys, &self.hudkb.before) {
                eprintln!("[prompts] HUD picture \"R2 + square\" at {ea:08X}: put back");
            }
            return;
        }
        let ((r2, r2s), (sq, sqs), all) = self.tether_labels(h, pad);
        if is_keys && all != self.hudkb.labels {
            // Other labels now: the picture as it was back, keyed again on the next pass.
            write_checked(h, t, 0, ea, &self.hudkb.keys, &self.hudkb.before);
            self.hudkb.have = false;
            return;
        }
        if is_keys {
            return;
        }
        // Identify, key and check against one copy taken now.
        let snap = tex;
        // Only the picture itself gets keys, never memory the game has since reused.
        if !(self.hudkb.have && snap == self.hudkb.before) {
            let cur = hud_blocks(&snap);
            let known = self.hud.have && (cur == self.hud.orig || cur == self.hud.mine);
            if !known && !self.tether_is_picture(h, &snap) {
                eprintln!(
                    "[prompts] HUD picture at {ea:08X}: not the \"R2 + square\" picture now, left alone until it changes"
                );
                self.latch.reject(ea, &snap);
                self.hud.ea = 0;
                self.hudkb.have = false;
                return;
            }
        }
        let cols = (HUD_PITCH / 16) as usize;
        let w = cols as i32 * 4;
        let n = cols * 4 * HUD_ROWS * 4 * 4;
        let mut a = vec![0u8; n];
        dxt::to_rgba(&snap, HUD_PITCH, cols, HUD_ROWS, &mut a);
        let mut b = a.clone();
        let mut key = vec![0u8; (KEY_W * KEY_H * 4) as usize];
        draw::keycap_rgba(KEY_W, KEY_H, &r2, &mut key, r2s);
        for y in 0..KEY_H as usize {
            b[4 * y * w as usize..][..4 * KEY_W as usize]
                .copy_from_slice(&key[4 * y * KEY_W as usize..][..4 * KEY_W as usize]);
        }
        draw::keycap_rgba(FACE_W, KEY_H, &sq, &mut key, sqs);
        let sx = (HUD_W - FACE_W) as usize;
        for y in 0..KEY_H as usize {
            b[4 * (y * w as usize + sx)..][..4 * FACE_W as usize]
                .copy_from_slice(&key[4 * y * FACE_W as usize..][..4 * FACE_W as usize]);
        }
        let mut keys = vec![0u8; HUD_BYTES];
        dxt::from_rgba(
            &b,
            cols,
            HUD_ROWS,
            HUD_PITCH,
            0,
            (HUD_W as usize).div_ceil(4),
            &snap,
            &mut keys,
        );
        // The "+" between: the game's own blocks.
        for c in (KEY_W as usize).div_ceil(4)..sx / 4 {
            for r in 0..HUD_ROWS {
                let at = r * HUD_PITCH as usize + c * 16;
                keys[at..at + 16].copy_from_slice(&snap[at..at + 16]);
            }
        }
        if !self.hudkb.have {
            dxt::to_rgba(&keys, HUD_PITCH, cols, HUD_ROWS, &mut b);
            self.hudkey_dump(ea, &a, &b, w, HUD_ROWS as i32 * 4);
        }
        self.hudkb.labels = all;
        self.hudkb.before = snap;
        self.hudkb.keys = keys;
        self.hudkb.have = true;
        if !write_checked(h, t, 0, ea, &self.hudkb.before, &self.hudkb.keys) {
            eprintln!(
                "[prompts] HUD picture at {ea:08X}: changed while the keys were made, left alone"
            );
            self.hudkb.have = false;
            return;
        }
        eprintln!("[prompts] HUD picture \"R2 + square\" at {ea:08X}: keys drawn in");
    }

    /// A ring badge's label in the prompts' mode now (`key` 10 R1, 6 L1) and its look, and
    /// both as one string. The keys that page the ring while it is open: QS_NEXT_RING /
    /// QS_PREV_RING (T / R), or on a controller what presses the game's R1 / L1.
    fn badge_label(&self, h: &impl Host, pad: &Pad, key: usize) -> (String, Style, String) {
        let (label, st) = if self.mode == 2 {
            // The ring is only visible while TRIANGLE is held, when Fire on R2 lets L2/LT page
            // left; while it's closed, ask for L2 on non-remapped Xbox/Switch pads.
            let qk = if key == 6
                && pad.layout != 0
                && self.family != 3
                && !pad.quickselect
                && !pad.hoverboots
            {
                7
            } else {
                key
            };
            self.label_for(h, pad, qk)
        } else if key == 10 {
            (super::binding_label(h, "QS_NEXT_RING", "T"), draw::KEY)
        } else {
            (super::binding_label(h, "QS_PREV_RING", "R"), draw::KEY)
        };
        let all = format!("{label}/{}{}", st.ink[0], u8::from(st.round));
        (label, st, all)
    }

    pub(super) fn badge_keys_sync(&mut self, h: &impl Host, pad: &Pad, keyboard: bool) {
        let vm = Vm(h.base());
        let n = BADGE_BYTES as u32;
        for i in 0..2 {
            let (entry, ea) = (self.badges[i].entry, self.badges[i].ea);
            if ea == 0 || !h.readable(ea, n) || !h.readable(entry, 32) {
                self.badgekb[i].have = false;
                continue;
            }
            if i32::from(vm.be16(entry + 0x18)) != BADGE_W
                || i32::from(vm.be16(entry + 0x1A)) != BADGE_H
                || vm.b8(entry + 6) != 0xA8
                || h.resolve(1, vm.be32(entry)) != ea
            {
                (self.badges[i].ea, self.badges[i].have, self.badgekb[i].have) = (0, false, false); // reused or moved
                continue;
            }
            if self.badgekb[i].ea != ea {
                (self.badgekb[i].ea, self.badgekb[i].have) = (ea, false);
            }
            let tex = vm.vec(ea, BADGE_BYTES);
            let (bd, k) = (&self.badges[i], &self.badgekb[i]);
            let is_keys = k.have && tex == k.keys;
            if k.have
                && !is_keys
                && tex != k.before
                && !(bd.have && (tex == bd.orig || tex == bd.mine))
            {
                // Neither state of this badge: the memory was reused. Leave it.
                eprintln!(
                    "[prompts] quick select badge at {ea:08X}: changed, left alone until the next scan"
                );
                (self.badges[i].ea, self.badges[i].have, self.badgekb[i].have) = (0, false, false);
                continue;
            }
            if !keyboard {
                if is_keys && write_checked(h, entry, 1, ea, &k.keys, &k.before) {
                    eprintln!("[prompts] quick select badge at {ea:08X}: put back");
                }
                continue;
            }
            if is_keys {
                let (_, _, all) = self.badge_label(h, pad, k.key);
                if all != k.label && write_checked(h, entry, 1, ea, &k.keys, &k.before) {
                    self.badgekb[i].have = false; // keyed again next pass
                }
                continue;
            }
            let (w, hh) = (BADGE_W as usize, BADGE_H as usize);
            let mut a = vec![0u8; w * hh * 4];
            let mut b = vec![0u8; w * hh * 4];
            dxt::to_rgba(&tex, BADGE_PITCH, w / 4, hh / 4, &mut a);
            let ink = |x: usize, y: usize| {
                let q = &a[4 * (y * w + x)..][..4];
                q[3] > 128 && u32::from(q[0]) + u32::from(q[1]) + u32::from(q[2]) > 3 * 170
            };
            let mut col = [0u32; BADGE_W as usize];
            for (x, c) in col.iter_mut().enumerate() {
                *c = (0..hh).map(|y| u32::from(ink(x, y))).sum();
            }
            // The letter: the first run of inked columns.
            let x0 = col.iter().position(|&c| c != 0).unwrap_or(w);
            let x1 = x0 + col[x0.min(w)..].iter().take_while(|&&c| c != 0).count();
            let (mut y0, mut y1) = (BADGE_H, -1);
            for y in 0..hh {
                for x in x0..x1 {
                    if ink(x, y) {
                        y0 = y0.min(y as i32);
                        y1 = y1.max(y as i32);
                    }
                }
            }
            if x1 - x0 < 3 || y1 - y0 < 5 {
                eprintln!("[prompts] quick select badge at {ea:08X}: no letter found, left alone");
                continue;
            }
            // Ink in the right half of the letter's top third, away from its stem: an "R".
            let mut ur = 0;
            for y in y0..y0 + (y1 - y0) / 3 {
                for x in x0 + (x1 - x0) * 2 / 3..x1 {
                    ur += u32::from(ink(x, y as usize));
                }
            }
            // The ring's L1 / R1 page rings; while it's open the game's L1 / R1 keys don't, so
            // the badge shows the keys that do.
            let key = if ur > 0 { 10 } else { 6 };
            let (label, st, all) = self.badge_label(h, pad, key);
            draw::keycap_rgba(BADGE_W, BADGE_H, &label, &mut b, st);
            let mut keys = vec![0u8; BADGE_BYTES];
            dxt::from_rgba(&b, w / 4, hh / 4, BADGE_PITCH, 0, w / 4, &tex, &mut keys);
            if !self.badgekb[i].have {
                dxt::to_rgba(&keys, BADGE_PITCH, w / 4, hh / 4, &mut b);
                self.hudkey_dump(ea, &a, &b, BADGE_W, BADGE_H);
                eprintln!(
                    "[prompts] quick select badge at {ea:08X}: {}, key {label}",
                    if key == 10 { "R1" } else { "L1" }
                );
            }
            let k = &mut self.badgekb[i];
            k.key = key;
            k.label = all;
            k.before = tex;
            k.keys = keys;
            k.have = true;
            if !write_checked(h, entry, 1, ea, &k.before, &k.keys) {
                eprintln!(
                    "[prompts] quick select badge at {ea:08X}: changed while the key was made, left alone"
                );
                (self.badges[i].ea, self.badges[i].have, self.badgekb[i].have) = (0, false, false);
            }
        }
    }
}
