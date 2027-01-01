//! Which threads were busy since the last `[heat]` line: a phone's log then says whether the
//! processor held the game back, or it waited for something else.

use std::collections::HashMap;

/// The threads named on a line, busiest first.
const SHOWN: usize = 5;
/// Threads under this share of a core are left out.
const LEAST: u64 = 5;

/// One thread's name and the CPU time it has used, in clock ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub name: String,
    pub ticks: u64,
}

/// `/proc/self/task/TID/stat`. The name is in brackets and may hold spaces and brackets itself.
#[must_use]
pub fn parse(stat: &str) -> Option<Thread> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    // After the name: the state is field 3, user time 14 and system time 15.
    let mut rest = stat.get(close + 1..)?.split_ascii_whitespace().skip(11);
    let mut ticks = || rest.next()?.parse::<u64>().ok();
    Some(Thread {
        ticks: ticks()? + ticks()?,
        name: stat
            .get(open + 1..close)?
            .chars()
            .map(|c| {
                if c.is_whitespace() || c == ',' {
                    '-'
                } else {
                    c
                }
            })
            .collect(),
    })
}

/// ` busy=NAME:TID:PERCENT,...`: each thread's share of one core over `window` ticks. A thread that
/// began since counts from zero.
#[must_use]
pub fn line(was: &HashMap<u32, Thread>, now: &HashMap<u32, Thread>, window: u64) -> String {
    if window == 0 {
        return String::new();
    }
    let mut busy: Vec<_> = now
        .iter()
        .map(|(tid, t)| {
            let before = was.get(tid).map_or(0, |w| w.ticks);
            let share = (t.ticks.saturating_sub(before) * 100 + window / 2) / window;
            (share.min(100), *tid, t.name.as_str())
        })
        .filter(|b| b.0 >= LEAST)
        .collect();
    busy.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let all: Vec<_> = busy
        .iter()
        .take(SHOWN)
        .map(|(share, tid, name)| format!("{name}:{tid}:{share}"))
        .collect();
    if all.is_empty() {
        String::new()
    } else {
        format!(" busy={}", all.join(","))
    }
}

#[cfg(target_os = "android")]
pub use here::{Last, since_last};

#[cfg(target_os = "android")]
mod here {
    use super::{HashMap, Thread, line, parse};
    use std::fs;
    use std::time::Instant;

    /// What the last line saw.
    pub struct Last {
        at: Instant,
        threads: HashMap<u32, Thread>,
    }

    fn threads() -> HashMap<u32, Thread> {
        fs::read_dir("/proc/self/task")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let tid = e.file_name().to_str()?.parse().ok()?;
                Some((
                    tid,
                    parse(&fs::read_to_string(e.path().join("stat")).ok()?)?,
                ))
            })
            .collect()
    }

    /// The busiest threads since the last call. The first call only looks.
    pub fn since_last(last: &mut Option<Last>) -> String {
        // SAFETY: a plain query.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let hz = u64::try_from(hz).unwrap_or(100).max(1);
        let now = Last {
            at: Instant::now(),
            threads: threads(),
        };
        let text = last.as_ref().map_or_else(String::new, |was| {
            let ms = u64::try_from((now.at - was.at).as_millis()).unwrap_or(0);
            line(&was.threads, &now.threads, ms * hz / 1000)
        });
        *last = Some(now);
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(name: &str, user: u64, system: u64) -> Option<Thread> {
        parse(&format!(
            "7796 ({name}) R 1 2 3 4 5 6 7 8 9 10 {user} {system} 0 0 20 0 60 0 1"
        ))
    }

    #[test]
    fn a_name_may_hold_anything() {
        let t = stat("a) (b, c", 30, 12).unwrap();
        assert_eq!((t.name.as_str(), t.ticks), ("a)-(b--c", 42));
        assert_eq!(parse("7796 (x) R 1"), None);
        assert_eq!(parse(")("), None);
    }

    #[test]
    fn the_busiest_since_the_last_line() {
        let at = |all: &[(u32, &str, u64)]| -> HashMap<u32, Thread> {
            all.iter()
                .map(|(id, n, t)| (*id, stat(n, *t, 0).unwrap()))
                .collect()
        };
        let was = at(&[(1, "main", 5000), (2, "gpu", 100), (3, "idle", 7)]);
        let now = at(&[
            (1, "main", 5970),
            (2, "gpu", 500),
            (3, "idle", 8),
            (4, "new", 2000),
        ]);
        assert_eq!(line(&was, &now, 1000), " busy=new:4:100,main:1:97,gpu:2:40");
        assert_eq!(line(&now, &now, 1000), "");
        assert_eq!(line(&was, &now, 0), "");
    }
}
