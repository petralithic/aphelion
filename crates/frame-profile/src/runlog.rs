//! A game log read back into a short diagnosis (`read-log`, docs/logs.md).

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// `key=value` and `key="a value"` after a line's `[tag]`.
#[must_use]
pub fn fields(line: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(eq) = rest.find('=') {
        let key = rest[..eq].rsplit(char::is_whitespace).next().unwrap_or("");
        let after = &rest[eq + 1..];
        let (value, next) = after.strip_prefix('"').map_or_else(
            || after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
            |quoted| {
                let end = quoted.find('"').unwrap_or(quoted.len());
                (&quoted[..end], quoted.get(end + 1..).unwrap_or(""))
            },
        );
        if !key.is_empty() {
            out.push((key, value));
        }
        rest = next;
    }
    out
}

fn text<'a>(f: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    f.iter()
        .find(|(k, v)| *k == key && *v != "unknown")
        .map(|(_, v)| *v)
}

fn number(f: &[(&str, &str)], key: &str) -> Option<f64> {
    text(f, key)?.parse().ok()
}

/// One value over the run.
#[derive(Clone, Copy, Debug)]
struct Range {
    first: f64,
    last: f64,
    least: f64,
    most: f64,
    sum: f64,
    n: f64,
}

impl Range {
    const fn add(was: Option<Self>, v: f64) -> Self {
        match was {
            None => Self {
                first: v,
                last: v,
                least: v,
                most: v,
                sum: v,
                n: 1.0,
            },
            Some(r) => Self {
                first: r.first,
                last: v,
                least: r.least.min(v),
                most: r.most.max(v),
                sum: r.sum + v,
                n: r.n + 1.0,
            },
        }
    }
}

/// The frames of one place.
#[derive(Default)]
struct Place {
    frames: f64,
    ms: f64,
    over: f64,
    worst: f64,
}

/// A window's worst frame, where it was.
struct Worst {
    ms: f64,
    minute: f64,
    place: String,
}

/// What the lines of a log add up to.
#[derive(Default)]
pub struct Run {
    about: Vec<String>,
    limits: Vec<String>,
    places: BTreeMap<String, Place>,
    worst: Vec<Worst>,
    heat: BTreeMap<&'static str, Range>,
    busy: BTreeMap<String, f64>,
    heats: u32,
    windows: u32,
    /// Windows whose mean frame rate came within 5 % of the limit.
    at_limit: u32,
    limited: u32,
}

/// Values of the `[heat]` line in the report, with what they are.
const HEAT: [(&str, &str); 9] = [
    ("battery_c", "battery, degrees C"),
    ("battery", "battery, percent"),
    ("watts", "watts (below 0 drains)"),
    ("thermal_status", "Android's heat status (0-6)"),
    ("thermal_headroom", "heat, 1.0 = slows down"),
    ("gpu_mhz", "graphics clock, MHz"),
    ("gpu_busy", "graphics chip busy, percent"),
    ("cpu", "processor, percent of a core"),
    ("rss_mb", "memory, MB"),
];

impl Run {
    pub fn line(&mut self, line: &str) {
        if let Some(at) = line.find("[about] ") {
            self.about.push(line[at + 8..].trim().into());
        } else if let Some(at) = line.find("[RSX vulkan] using device ") {
            self.about.push(line[at + 13..].trim().into());
        } else if let Some(at) = line.find("[limit] ") {
            let when = line[..at].trim();
            self.limits
                .push(format!("{when} {}", line[at + 8..].trim()).trim().into());
        } else if let Some(at) = line.find("[perf] window_s=") {
            self.perf(&fields(&line[at..]));
        } else if let Some(at) = line.find("[heat] ") {
            self.heats += 1;
            self.heat(&fields(&line[at..]));
        }
    }

    fn perf(&mut self, f: &[(&str, &str)]) {
        self.windows += 1;
        let get = |k| number(f, k).unwrap_or(0.0);
        // `play:8,menu:2`: what there was most of.
        let doing = text(f, "doing")
            .and_then(|d| d.split([':', ',']).next())
            .unwrap_or("?");
        let level = text(f, "level").unwrap_or("?");
        let id = text(f, "level_id").unwrap_or("?");
        let place = format!("{level} ({id}), {doing}");
        let frames = get("frames");
        let p = self.places.entry(place.clone()).or_default();
        p.frames += frames;
        p.ms += frames * get("frame_mean_ms");
        p.over += get("frames_over_33ms");
        p.worst = p.worst.max(get("frame_worst_ms"));
        self.worst.push(Worst {
            ms: get("frame_worst_ms"),
            minute: f64::from(self.windows) / 6.0,
            place,
        });
        // An older log has the heat on this line.
        self.heat(f);
        if let Some(limit) = number(f, "limit").filter(|l| *l > 0.0) {
            self.limited += 1;
            self.at_limit += u32::from(get("fps_avg") >= limit * 0.95);
        }
    }

    fn heat(&mut self, f: &[(&str, &str)]) {
        for (key, _) in HEAT {
            if let Some(v) = number(f, key) {
                let r = Range::add(self.heat.get(key).copied(), v);
                self.heat.insert(key, r);
            }
        }
        for thread in text(f, "busy").into_iter().flat_map(|b| b.split(',')) {
            // NAME:TID:PERCENT
            let mut parts = thread.rsplitn(3, ':');
            let share = parts.next().and_then(|p| p.parse::<f64>().ok());
            if let (Some(share), Some(name)) = (share, parts.nth(1)) {
                *self.busy.entry(name.to_owned()).or_default() += share;
            }
        }
    }

    #[must_use]
    pub fn report(&self) -> String {
        let mut s = String::new();
        let title = |s: &mut String, t: &str| {
            let _ = writeln!(s, "{}{t}", if s.is_empty() { "" } else { "\n" });
        };
        title(&mut s, "DEVICE AND SETTINGS");
        for a in &self.about {
            let _ = writeln!(s, "  {a}");
        }
        if self.about.is_empty() {
            s += "  not in this log\n";
        }
        title(&mut s, "FRAME LIMIT");
        for l in &self.limits {
            let _ = writeln!(s, "  {l}");
        }
        let _ = writeln!(
            s,
            "  held in {} of {} windows of 10 s with a limit",
            self.at_limit, self.limited
        );
        title(&mut s, "FRAME RATE BY PLACE");
        let mut places: Vec<_> = self.places.iter().filter(|(_, p)| p.ms > 0.0).collect();
        places.sort_by(|a, b| b.1.ms.total_cmp(&a.1.ms));
        for (name, p) in places {
            let _ = writeln!(
                s,
                "  {name}: {:.1} fps over {:.0} s, {:.0} frames over 33 ms, worst {:.0} ms",
                p.frames * 1000.0 / p.ms,
                p.ms / 1000.0,
                p.over,
                p.worst
            );
        }
        title(&mut s, "HEAT AND POWER (start, end, least to most, mean)");
        for (key, what) in HEAT {
            let Some(r) = self.heat.get(key) else {
                continue;
            };
            let _ = writeln!(
                s,
                "  {what}: {:.1}, {:.1}, {:.1} to {:.1}, {:.1}",
                r.first,
                r.last,
                r.least,
                r.most,
                r.sum / r.n
            );
        }
        title(&mut s, "BUSIEST THREADS (mean percent of a core)");
        let mut busy: Vec<_> = self.busy.iter().collect();
        busy.sort_by(|a, b| b.1.total_cmp(a.1));
        // An older log has them on the [perf] line.
        let lines = f64::from(
            if self.heats > 0 {
                self.heats
            } else {
                self.windows
            }
            .max(1),
        );
        for (name, sum) in busy.iter().take(8) {
            let _ = writeln!(s, "  {name}: {:.0}", *sum / lines);
        }
        if busy.is_empty() {
            s += "  not in this log\n";
        }
        title(&mut s, "WORST FRAMES");
        let mut worst: Vec<_> = self.worst.iter().collect();
        worst.sort_by(|a, b| b.ms.total_cmp(&a.ms));
        for w in worst.iter().take(5) {
            let _ = writeln!(s, "  {:.0} ms at {:.1} min: {}", w.ms, w.minute, w.place);
        }
        s
    }
}

/// The log's runs, each from its `======== run` line on; one for a log without them.
#[must_use]
pub fn runs(log: &str) -> Vec<Run> {
    let mut all = vec![Run::default()];
    for line in log.lines() {
        if line.starts_with("======== run ") {
            all.push(Run::default());
        }
        if let Some(r) = all.last_mut() {
            r.line(line);
        }
    }
    all.retain(|r| r.windows > 0);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
    0.0 [about] device=\"OnePlus CPH2749\" chip=\"QTI SM8850\"
    1.0 [limit] fps=60 cap=60 saver=0 screen_hz=120 at=start why=\"picked\"
   12.1 [perf] window_s=10 fps_avg=59.8 fps_low1=50.0 frame_mean_ms=16.72 frame_p99_ms=20.0 frame_worst_ms=40.0 frames_over_33ms=1 frames=598 level=\"Zolar Forest\" level_id=2 doing=play:8,menu:2 camera=1.0,2.0,3.0 limit=60 why=\"picked\" render=960x704
   12.2 [heat] battery_c=31.0 battery=80 plugged=no ma=-1000 volts=4.00 watts=-4.0 current_sign=android thermal_status=0 thermal_headroom=0.20 mhz=1000/3000/3600 gpu_mhz=unknown gpu_busy=unknown cpu=250 rss_mb=2000 busy=main:12:90,rsx-walker:13:50
   22.1 [perf] window_s=10 fps_avg=30.0 fps_low1=20.0 frame_mean_ms=33.33 frame_p99_ms=50.0 frame_worst_ms=172.2 frames_over_33ms=150 frames=300 level=\"Zolar Forest\" level_id=2 doing=play:10 limit=60 why=\"picked\" render=960x704
   22.2 [heat] battery_c=39.5 battery=79 watts=-6.0 thermal_status=1 thermal_headroom=0.80 cpu=350 rss_mb=2100 busy=main:12:70
";

    #[test]
    fn values_with_spaces() {
        assert_eq!(
            fields("[x] a=1 b=\"two words\" c="),
            [("a", "1"), ("b", "two words"), ("c", "")]
        );
    }

    #[test]
    fn a_log_says_what_happened() {
        let all = runs(LOG);
        assert_eq!(all.len(), 1);
        let r = all[0].report();
        for want in [
            "OnePlus CPH2749",
            "1.0 fps=60 cap=60",
            "held in 1 of 2 windows",
            "Zolar Forest (2), play: 44.9 fps over 20 s, 151 frames over 33 ms, worst 172 ms",
            "battery, degrees C: 31.0, 39.5, 31.0 to 39.5, 35.2",
            "main: 80\n  rsx-walker: 25",
            "172 ms at 0.3 min: Zolar Forest (2), play",
        ] {
            assert!(r.contains(want), "{want}\n{r}");
        }
        assert!(!r.contains("graphics clock"), "unknown is not a value");
    }

    #[test]
    fn the_runs_of_a_sent_log_stay_apart() {
        let two = format!("======== run 1: a ========\n{LOG}======== run 2: b ========\n{LOG}");
        assert_eq!(runs(&two).len(), 2);
        assert!(runs("nothing").is_empty());
    }
}
