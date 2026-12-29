//! The `audio:` summary line: how often the sound broke up in a run, read from the runtime's
//! own cellAudio reports in game.log.
//!
//! The SDL output (Perihelion's audio engine) time-stretches the game's audio, so a late block
//! is played a little longer instead of leaving a hole. What the player hears as a hitch is
//! what the stretcher can't hide, and the runtime counts both kinds every 30 s:
//! - a dropout: the stretcher had nothing new for 85 ms and faded out (an underrun);
//! - a jump: the game's read index skipped blocks the game never finished (a gap in the ring).
//!
//! Each report also says how many blocks the output keeps in hand: it grows by two after a
//! dropout with sound, so its peak is the largest ring gap the run had to cover.
//!
//! Long frames come from the renderer's `[hitch] frame N X ms` (RSX_HITCH) and
//! `[present-slow] X ms` lines. A dropout whose 30 s window holds a frame of at least
//! `LONG_FRAME_MS` is counted as explained by frame-time stutter; the rest point at the
//! audio path itself.

/// A frame this long or longer can starve the output: 6 blocks in hand (32 ms) plus the 85 ms
/// the stretcher carries on before fading is the worst case, but the game's audio thread
/// shares the main thread's stalls well before that.
pub const LONG_FRAME_MS: f64 = 50.0;

/// One report covers the 30 s before it: six `[clock] 5 s` lines, plus the partial one.
const WINDOW_SLOTS: usize = 7;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub minutes: f64,
    pub reports: u32,
    pub dropouts: u32,
    pub jumps: u32,
    /// Dropouts and jumps whose 30 s window had no long frame.
    pub dropouts_without_long_frame: u32,
    pub jumps_without_long_frame: u32,
    /// Mean of the reports' stretched percentages (reports come only from windows that
    /// stretched, dropped or jumped, so a quiet run has none).
    pub stretched_pct: Option<f64>,
    /// Mean of the reports' `game finished N blocks/s` and `read index N/s` (187.5 is the
    /// console's rate: 48 kHz in 256-sample blocks).
    pub finished_per_s: Option<f64>,
    pub read_per_s: Option<f64>,
    pub max_in_hand_blocks: u32,
    pub long_frames: u32,
    pub worst_frame_ms: f64,
    /// Whether the run logged long frames at all (RSX_HITCH or a slow present).
    pub frame_log: bool,
}

/// `[cellAudio] in the last 30 s: stretched P% of the time, D dropouts, J jumps, ... (in hand H blocks)`
fn report(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line
        .split("[cellAudio] in the last 30 s: stretched ")
        .nth(1)?;
    let (pct, rest) = rest.split_once("% of the time, ")?;
    let (drop, rest) = rest.split_once(" dropouts, ")?;
    let (jump, rest) = rest.split_once(" jumps")?;
    let hand = rest.split("(in hand ").nth(1)?.split(' ').next()?;
    Some((
        pct.trim().parse().ok()?,
        drop.trim().parse().ok()?,
        jump.trim().parse().ok()?,
        hand.parse().ok()?,
    ))
}

/// A report's `game finished F blocks/s, read index R/s`.
fn rates_of(line: &str) -> Option<(f64, f64)> {
    let rest = line.split("game finished ").nth(1)?;
    let (f, rest) = rest.split_once(" blocks/s, read index ")?;
    let r = rest.split_once("/s")?.0;
    Some((f.trim().parse().ok()?, r.trim().parse().ok()?))
}

/// The milliseconds of a `[hitch] frame N X ms:` or `[present-slow] X ms:` line. The
/// `[present-slow] frame N: <part> X ms` lines name parts of a present already counted.
fn long_frame(line: &str) -> Option<f64> {
    let ms = |s: &str| s.split_once(" ms")?.0.trim().parse::<f64>().ok();
    if let Some(rest) = line.split("[hitch] frame ").nth(1) {
        return ms(rest.split_once(' ')?.1);
    }
    let rest = line.split("[present-slow] ").nth(1)?;
    if rest.starts_with("frame ") {
        return None;
    }
    ms(rest)
}

pub fn summarize(text: &str) -> Summary {
    let mut s = Summary::default();
    let mut clock_lines = 0u32;
    // Worst frame in each 5 s clock slot, newest last.
    let mut slots: Vec<f64> = vec![0.0];
    let mut stretched_sum = 0.0;
    let (mut fin, mut rd, mut rates) = (0.0, 0.0, 0u32);
    for line in text.lines() {
        if line.starts_with("[clock] 5 s:") {
            clock_lines += 1;
            slots.push(0.0);
            continue;
        }
        if let Some(ms) = long_frame(line) {
            s.frame_log = true;
            if ms >= LONG_FRAME_MS {
                s.long_frames += 1;
            }
            s.worst_frame_ms = s.worst_frame_ms.max(ms);
            let last = slots.last_mut().expect("slots starts non-empty");
            *last = last.max(ms);
            continue;
        }
        if let Some((pct, drop, jump, hand)) = report(line) {
            s.reports += 1;
            s.dropouts += drop;
            s.jumps += jump;
            stretched_sum += pct as f64;
            if let Some((f, r)) = rates_of(line) {
                fin += f;
                rd += r;
                rates += 1;
            }
            s.max_in_hand_blocks = s.max_in_hand_blocks.max(hand);
            let from = slots.len().saturating_sub(WINDOW_SLOTS);
            if !slots[from..].iter().any(|&m| m >= LONG_FRAME_MS) {
                s.dropouts_without_long_frame += drop;
                s.jumps_without_long_frame += jump;
            }
        }
    }
    s.minutes = if clock_lines > 0 {
        clock_lines as f64 * 5.0 / 60.0
    } else {
        s.reports as f64 * 0.5
    };
    if s.reports > 0 {
        s.stretched_pct = Some(stretched_sum / s.reports as f64);
    }
    if rates > 0 {
        s.finished_per_s = Some(fin / f64::from(rates));
        s.read_per_s = Some(rd / f64::from(rates));
    }
    s
}

impl Summary {
    pub fn line(&self) -> String {
        let per_min = |n: u32| {
            if self.minutes > 0.0 {
                format!("{:.2}/min", n as f64 / self.minutes)
            } else {
                "n/a/min".into()
            }
        };
        let hand_ms = self.max_in_hand_blocks as f64 * 256.0 * 1000.0 / 48_000.0;
        let stretched = self
            .stretched_pct
            .map_or("none".into(), |p| format!("{p:.0}% of reported time"));
        let rate = match (self.finished_per_s, self.read_per_s) {
            (Some(f), Some(r)) => {
                format!("game finished {f:.1} blocks/s, read index {r:.1}/s (of 187.5); ")
            }
            _ => String::new(),
        };
        let frames = if self.frame_log {
            format!(
                "{} frames >= {LONG_FRAME_MS:.0} ms (worst {:.1} ms); without one in their 30 s: {} dropouts, {} jumps",
                self.long_frames,
                self.worst_frame_ms,
                self.dropouts_without_long_frame,
                self.jumps_without_long_frame
            )
        } else {
            "no long-frame log (set RSX_HITCH to tie dropouts to frames)".into()
        };
        format!(
            "audio: {} dropouts ({}), {} jumps ({}) over {:.1} min; stretched {stretched}; {rate}most in hand {} blocks ({hand_ms:.0} ms); {frames}\n",
            self.dropouts,
            per_min(self.dropouts),
            self.jumps,
            per_min(self.jumps),
            self.minutes,
            self.max_in_hand_blocks,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R0: &str = "[cellAudio] in the last 30 s: stretched 96% of the time, 0 dropouts, 1 jumps, game finished 185.8 blocks/s, read index 185.7/s (in hand 6 blocks)";
    const R1: &str = "[cellAudio] in the last 30 s: stretched 6% of the time, 1 dropouts, 0 jumps, game finished 183.7 blocks/s, read index 187.1/s (in hand 8 blocks)";
    const CLOCK: &str = "[clock] 5 s: real 1.000 game 1.000 (x wall), 120.0 ticked frames/s, min_dt 0.00417 max_dt 0.0800 mode 0";

    #[test]
    fn parses_reports() {
        assert_eq!(report(R0), Some((96, 0, 1, 6)));
        assert_eq!(report(R1), Some((6, 1, 0, 8)));
        assert_eq!(report("[cellAudio] output: 48000 Hz"), None);
    }

    #[test]
    fn parses_long_frames() {
        assert_eq!(
            long_frame("[hitch] frame 4355 70.8 ms: 36 draws, sink 40.8 ms"),
            Some(70.8)
        );
        assert_eq!(
            long_frame("[RSX vulkan] [present-slow] 99.6 ms: blit 0.0, ui 0.0"),
            Some(99.6)
        );
        assert_eq!(
            long_frame("[present-slow] frame 12: small-target writeback 31.0 ms"),
            None
        );
    }

    #[test]
    fn dropout_beside_a_long_frame_is_explained() {
        let log = [CLOCK, "[hitch] frame 9 77.5 ms: 35 draws", CLOCK, R1].join("\n");
        let s = summarize(&log);
        assert_eq!((s.dropouts, s.dropouts_without_long_frame), (1, 0));
        assert_eq!(s.long_frames, 1);
        assert!(s.frame_log);
    }

    #[test]
    fn dropout_long_after_a_long_frame_is_not() {
        let mut lines = vec![CLOCK, "[hitch] frame 9 77.5 ms: 35 draws"];
        lines.extend([CLOCK; 8]);
        lines.push(R1);
        let s = summarize(&lines.join("\n"));
        assert_eq!((s.dropouts, s.dropouts_without_long_frame), (1, 1));
    }

    #[test]
    fn rates_and_line() {
        let mut lines = vec![CLOCK; 12];
        lines.extend([R0, R1]);
        let s = summarize(&lines.join("\n"));
        assert!((s.minutes - 1.0).abs() < 1e-9);
        assert_eq!((s.dropouts, s.jumps, s.max_in_hand_blocks), (1, 1, 8));
        assert_eq!(s.stretched_pct, Some(51.0));
        assert!((s.finished_per_s.unwrap() - 184.75).abs() < 1e-9);
        assert!((s.read_per_s.unwrap() - 186.4).abs() < 1e-9);
        assert!(
            s.line()
                .contains("game finished 184.8 blocks/s, read index 186.4/s")
        );
        let line = s.line();
        assert!(line.starts_with("audio: 1 dropouts (1.00/min), 1 jumps (1.00/min) over 1.0 min"));
        assert!(line.contains("most in hand 8 blocks (43 ms)"));
        assert!(line.contains("no long-frame log"));
    }

    #[test]
    fn quiet_run() {
        let s = summarize(&[CLOCK; 30].join("\n"));
        assert_eq!(s.reports, 0);
        assert!(s.line().starts_with(
            "audio: 0 dropouts (0.00/min), 0 jumps (0.00/min) over 2.5 min; stretched none"
        ));
    }
}
