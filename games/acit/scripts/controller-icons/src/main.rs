//! controller-icons: writes crates/engine/src/prompts/icons.rs from the Kenney Input Prompts
//! pictures in assets/controller-icons (CC0, www.kenney.nl).
//!
//! Run from games/acit: `cargo run --release --manifest-path scripts/controller-icons/Cargo.toml`.
//!
//! Each picture is white on clear with its letters cut out. The cut-outs (clear
//! pixels the outside can't reach) are filled dark, so the letters read on any
//! background. The pictures are then stored as a palette of RGBA colours and
//! runs of palette indices (count 1-255, index), row after row.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;

/// The icons in the order of `ControllerIcon` in the header: per family, SDL's
/// inputs 0-22 (buttons by position, 21 / 22 the triggers) and then the stick
/// and d-pad pictures. "" is an input with no picture (its name is drawn).
const XBOX: [&str; 26] = [
    "xbox_button_color_a", "xbox_button_color_b", "xbox_button_color_x", "xbox_button_color_y",
    "xbox_button_view", "xbox_guide", "xbox_button_menu", "xbox_ls", "xbox_rs", "xbox_lb", "xbox_rb",
    "xbox_dpad_up", "xbox_dpad_down", "xbox_dpad_left", "xbox_dpad_right", "xbox_button_share",
    "xbox_elite_paddle_top_right", "xbox_elite_paddle_top_left", "xbox_elite_paddle_bottom_right",
    "xbox_elite_paddle_bottom_left", "", "xbox_lt", "xbox_rt",
    "xbox_stick_l", "xbox_stick_r", "xbox_dpad",
];
const SWITCH: [&str; 26] = [
    "switch_button_b", "switch_button_a", "switch_button_y", "switch_button_x",
    "switch_button_minus", "switch_button_home", "switch_button_plus", "switch_stick_l_press",
    "switch_stick_r_press", "switch_button_l", "switch_button_r",
    "switch_dpad_up", "switch_dpad_down", "switch_dpad_left", "switch_dpad_right", "",
    "switch_button_sr", "switch_button_sl", "switch_button_sl", "switch_button_sr", "",
    "switch_button_zl", "switch_button_zr",
    "switch_stick_l", "switch_stick_r", "switch_dpad",
];
const PLAYSTATION: [&str; 26] = [
    "playstation_button_color_cross", "playstation_button_color_circle", "playstation_button_color_square",
    "playstation_button_color_triangle", "playstation3_button_select", "", "playstation3_button_start",
    "playstation_button_l3", "playstation_button_r3", "playstation_trigger_l1", "playstation_trigger_r1",
    "playstation_dpad_up", "playstation_dpad_down", "playstation_dpad_left", "playstation_dpad_right",
    "playstation5_button_mute", "", "", "", "", "playstation5_touchpad", "playstation_trigger_l2", "playstation_trigger_r2",
    "playstation_stick_l", "playstation_stick_r", "playstation_dpad",
];
const HOLE: [u8; 4] = [24, 24, 28, 255];

fn load(name: &str) -> (u32, u32, Vec<[u8; 4]>) {
    let path = format!("assets/controller-icons/{name}.png");
    let mut dec = png::Decoder::new(std::io::BufReader::new(fs::File::open(&path).unwrap_or_else(|e| panic!("{path}: {e}"))));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().expect("png header");
    let mut buf = vec![0; reader.output_buffer_size().expect("size")];
    let info = reader.next_frame(&mut buf).expect("png data");
    let (w, h) = (info.width, info.height);
    let ch = info.color_type.samples();
    let mut px = Vec::with_capacity((w * h) as usize);
    for i in 0..(w * h) as usize {
        let s = &buf[i * ch..i * ch + ch];
        px.push(match ch { 4 => [s[0], s[1], s[2], s[3]], 2 => [s[0], s[0], s[0], s[1]], _ => panic!("{path}: {ch} channels") });
    }
    // Fill the cut-outs: clear pixels the border can't reach through clear pixels.
    let clear = |p: &[u8; 4]| p[3] < 128;
    let mut outside = vec![false; px.len()];
    let mut stack: Vec<(u32, u32)> = Vec::new();
    for x in 0..w { stack.push((x, 0)); stack.push((x, h - 1)); }
    for y in 0..h { stack.push((0, y)); stack.push((w - 1, y)); }
    while let Some((x, y)) = stack.pop() {
        let i = (y * w + x) as usize;
        if outside[i] || !clear(&px[i]) { continue; }
        outside[i] = true;
        if x > 0 { stack.push((x - 1, y)); }
        if y > 0 { stack.push((x, y - 1)); }
        if x + 1 < w { stack.push((x + 1, y)); }
        if y + 1 < h { stack.push((x, y + 1)); }
    }
    for (i, p) in px.iter_mut().enumerate() {
        if !outside[i] && p[3] < 255 {
            // A cut-out (or the soft edge round one): the picture's colour over dark.
            let a = p[3] as u32;
            let mut o = HOLE;
            for k in 0..3 { o[k] = ((p[k] as u32 * a + HOLE[k] as u32 * (255 - a)) / 255) as u8; }
            *p = o;
        }
    }
    (w, h, px)
}

/// Where the pictures go, from games/acit.
const OUT: &str = "../../crates/engine/src/prompts/icons.rs";

fn bytes(out: &mut String, b: &[u8]) {
    out.push('[');
    for (j, x) in b.iter().enumerate() {
        if j % 32 == 0 {
            out.push_str("\n        ");
        }
        let _ = write!(out, "{x},");
    }
    out.push_str("\n    ]");
}

fn main() {
    let mut out = String::new();
    out.push_str("//! Generated by games/acit/scripts/controller-icons from games/acit/assets/controller-icons\n");
    out.push_str("//! (Kenney Input Prompts, CC0, www.kenney.nl). Do not edit: change the tool or the pictures\n");
    out.push_str("//! and run it again. Each picture: a palette of RGBA colours and runs of (count, palette\n");
    out.push_str("//! index), row after row.\n\n");
    out.push_str("/// A controller picture.\npub struct Icon {\n    pub w: u16,\n    pub h: u16,\n    pub palette: &'static [u8],\n    pub runs: &'static [u8],\n}\n\n");
    let mut names: Vec<&str> = Vec::new();
    for n in XBOX.iter().chain(SWITCH.iter()).chain(PLAYSTATION.iter()) {
        if !n.is_empty() && !names.contains(n) {
            names.push(n);
        }
    }
    let mut index = HashMap::new();
    let mut body = String::new();
    for (i, n) in names.iter().enumerate() {
        let (w, h, px) = load(n);
        let mut pal: Vec<u8> = Vec::new();
        let mut map: HashMap<[u8; 4], u8> = HashMap::new();
        let mut runs: Vec<u8> = Vec::new();
        let mut cur: Option<(u8, u8)> = None;
        for p in &px {
            let p = if p[3] == 0 { [0, 0, 0, 0] } else { *p };
            let id = *map.entry(p).or_insert_with(|| {
                pal.extend(p);
                assert!(pal.len() <= 1024, "{n}: over 256 colours");
                u8::try_from(pal.len() / 4 - 1).expect("palette index")
            });
            cur = match cur {
                Some((c, v)) if v == id && c < 255 => Some((c + 1, v)),
                Some((c, v)) => {
                    runs.extend([c, v]);
                    Some((1, id))
                }
                None => Some((1, id)),
            };
        }
        if let Some((c, v)) = cur {
            runs.extend([c, v]);
        }
        let _ = write!(body, "    // {i} {n}\n    Icon {{\n        w: {w},\n        h: {h},\n        palette: &");
        bytes(&mut body, &pal);
        body.push_str(",\n        runs: &");
        bytes(&mut body, &runs);
        body.push_str(",\n    },\n");
        index.insert(*n, i);
    }
    let _ = write!(out, "pub static ICONS: [Icon; {}] = [\n{body}];\n\n", names.len());
    out.push_str("/// Per family (0 Xbox, 1 Switch, 2 PlayStation): SDL input 0-22, then 23 left stick, 24 right\n");
    out.push_str("/// stick, 25 d-pad; -1 for none (the input's name is drawn instead).\n");
    out.push_str("pub static ICON_FOR: [[i8; 26]; 3] = [\n");
    for fam in [&XBOX, &SWITCH, &PLAYSTATION] {
        out.push_str("    [");
        for (j, n) in fam.iter().enumerate() {
            let _ = write!(out, "{}{}", if j > 0 { ", " } else { "" }, if n.is_empty() { -1 } else { index[n] as i64 });
        }
        out.push_str("],\n");
    }
    out.push_str("];\n");
    fs::write(OUT, out).unwrap_or_else(|e| panic!("write {OUT}: {e}"));
    eprintln!("{OUT}: {} pictures", names.len());
}
