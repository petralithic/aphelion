//! One small text file over HTTPS, held in memory only: capped in size, never written to disk,
//! and never quoted in an error. The caller reads it as untrusted text.

use crate::download::agent;
use crate::{Error, Result};
use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

/// Requests for one address when the server asks for a pause.
const TRIES: u32 = 3;
/// The longest pause a server gets.
const LONGEST: Duration = Duration::from_mins(1);
const STALL: Duration = Duration::from_secs(20);

/// Asks each address in turn for a file `fits` understands, and returns the first that does. An
/// address whose file is gone, too big or not understood leads to the next one; no network and a
/// server asking for a pause end it. `waiting` is told the time left of a pause, several times a
/// second, and answers false to cancel.
pub fn first(
    addresses: &[&str],
    cap: usize,
    fits: &dyn Fn(&str) -> bool,
    waiting: &mut dyn FnMut(Duration) -> bool,
) -> Result<Zeroizing<String>> {
    let agent = agent(STALL, 0);
    let mut last = Error::Gone;
    for address in addresses {
        match one(&agent, address, cap, waiting) {
            Ok(text) if fits(&text) => return Ok(text),
            Ok(_) => last = Error::WrongFile,
            Err(e @ (Error::Gone | Error::WrongFile | Error::Redirected | Error::Http(_))) => {
                last = e;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// The pause a 429 or 403 asks for: seconds from now, or GitHub's time of day.
fn asked(headers: &ureq::http::HeaderMap) -> Option<Duration> {
    let number = |name: &str| headers.get(name)?.to_str().ok()?.trim().parse::<u64>().ok();
    number("retry-after").map(Duration::from_secs).or_else(|| {
        let at = UNIX_EPOCH.checked_add(Duration::from_secs(number("x-ratelimit-reset")?))?;
        at.duration_since(SystemTime::now()).ok()
    })
}

fn one(
    agent: &ureq::Agent,
    address: &str,
    cap: usize,
    waiting: &mut dyn FnMut(Duration) -> bool,
) -> Result<Zeroizing<String>> {
    let mut wait = None;
    for n in 1..=TRIES {
        let response = agent.get(address).call().map_err(|_| Error::Offline)?;
        match response.status().as_u16() {
            200 => {
                // All its room at once, so no part of it is left behind by growing.
                let mut text = Zeroizing::new(String::with_capacity(cap + 1));
                let body = response.into_body();
                let read = body
                    .into_with_config()
                    .limit(u64::MAX)
                    .reader()
                    .take(cap as u64 + 1)
                    .read_to_string(&mut text);
                return match read {
                    Ok(n) if n <= cap => Ok(text),
                    Err(e) if e.kind() != std::io::ErrorKind::InvalidData => {
                        Err(Error::Interrupted)
                    }
                    _ => Err(Error::WrongFile),
                };
            }
            403 | 429 => {
                wait = asked(response.headers());
                let now = wait.unwrap_or(Duration::from_secs(5));
                // Longer than a player would sit through: say so now, rather than ask early.
                if n == TRIES || now > LONGEST {
                    break;
                }
                pause(now, waiting)?;
            }
            300..=399 => return Err(Error::Redirected),
            404 | 410 => return Err(Error::Gone),
            code => return Err(Error::Http(code)),
        }
    }
    Err(Error::Busy(wait))
}

fn pause(mut left: Duration, waiting: &mut dyn FnMut(Duration) -> bool) -> Result<()> {
    while !left.is_zero() {
        if !waiting(left) {
            return Err(Error::Cancelled);
        }
        let nap = left.min(Duration::from_millis(200));
        std::thread::sleep(nap);
        left -= nap;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// Answers `/N` with the Nth list's next reply (its last one again and again).
    fn serve(replies: Vec<Vec<String>>) -> (String, Arc<Mutex<Vec<usize>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                let which: usize = first[5..6].parse().unwrap();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let mut log = log.lock().unwrap();
                let before = log.iter().filter(|w| **w == which).count();
                log.push(which);
                drop(log);
                let list = &replies[which];
                let _ = stream.write_all(list[before.min(list.len() - 1)].as_bytes());
            }
        });
        (at, asked)
    }

    fn ok(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    fn status(line: &str) -> String {
        format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\n\r\n")
    }

    fn ask(replies: Vec<Vec<String>>) -> (Result<u32>, Vec<usize>) {
        let count = replies.len();
        let (at, asked) = serve(replies);
        let all: Vec<String> = (0..count).map(|n| format!("{at}/{n}")).collect();
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        let value = |t: &str| t.strip_prefix("value ")?.trim().parse::<u32>().ok();
        let r = first(&all, 100, &|t| value(t).is_some(), &mut |_| true);
        let r = r.map(|t| value(&t).unwrap());
        let asked = asked.lock().unwrap().clone();
        (r, asked)
    }

    #[test]
    fn a_good_first_answer_is_the_only_request() {
        let (r, asked) = ask(vec![vec![ok("value 7")], vec![ok("value 8")]]);
        assert_eq!((r.unwrap(), asked), (7, vec![0]));
    }

    #[test]
    fn moved_garbage_and_huge_files_lead_to_the_next_address() {
        for bad in [
            status("404 Not Found"),
            status("301 Moved Permanently\r\nLocation: http://127.0.0.1:9/"),
            ok("<html>nothing here</html>"),
            ok(&"value 7".repeat(100)),
            "HTTP/1.1 200 OK\r\nContent-Length: 200000000000\r\n\r\nvalue ".to_owned()
                + &"9".repeat(200),
        ] {
            let (r, asked) = ask(vec![vec![bad.clone()], vec![ok("value 8")]]);
            assert_eq!((r.unwrap(), asked), (8, vec![0, 1]));
            assert!(ask(vec![vec![bad]]).0.is_err());
        }
    }

    #[test]
    fn a_busy_server_gets_its_pause_and_then_an_end() {
        let busy = |after: u32| status(&format!("429 Slow Down\r\nRetry-After: {after}"));
        let (r, asked) = ask(vec![vec![busy(0), ok("value 7")]]);
        assert_eq!((r.unwrap(), asked), (7, vec![0, 0]));
        let (r, asked) = ask(vec![vec![busy(0)], vec![ok("value 8")]]);
        assert!(matches!(r, Err(Error::Busy(_))));
        assert_eq!(asked.len(), TRIES as usize);
        // An hour: no waiting, and no asking again.
        let (r, asked) = ask(vec![vec![busy(3600)]]);
        assert!(matches!(r, Err(Error::Busy(Some(d))) if d == Duration::from_hours(1)));
        assert_eq!(asked.len(), 1);
        // GitHub also gives the time of day it is free again.
        let at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 1800;
        let reset = status(&format!("403 Forbidden\r\nx-ratelimit-reset: {at}"));
        let (r, _) = ask(vec![vec![reset]]);
        assert!(matches!(r, Err(Error::Busy(Some(d))) if (1700..=1800).contains(&d.as_secs())));

        let (at, _) = serve(vec![vec![busy(30)]]);
        let r = first(&[&format!("{at}/0")], 100, &|_| true, &mut |left| {
            assert_eq!(left, Duration::from_secs(30));
            false
        });
        assert!(matches!(r, Err(Error::Cancelled)));
    }

    #[test]
    fn no_network_says_so() {
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let r = first(
            &[&format!("http://{closed}/0")],
            100,
            &|_| true,
            &mut |_| true,
        );
        assert!(matches!(r, Err(Error::Offline)));
    }
}
