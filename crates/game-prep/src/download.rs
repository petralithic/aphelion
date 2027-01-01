//! One pinned file over HTTP: resumed where it stopped, retried a bounded number of times, and
//! handed over only when its size and hash are the ones in this source.

use crate::{Error, Result, Step, Tick, hex};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// A file this source knows: where it is, and exactly what it must be.
#[derive(Clone, Copy, Debug)]
pub struct Pinned {
    pub url: &'static str,
    pub name: &'static str,
    pub size: u64,
    pub sum: Sum,
    /// Redirects followed. Sony's server answers directly; GitHub's downloads redirect.
    pub redirects: u32,
}

/// What a file must add up to.
#[derive(Clone, Copy, Debug)]
pub enum Sum {
    /// A package of Sony's: the whole file's, and Sony's own, the SHA-1 of all but its last
    /// [`PKG_TAIL`] bytes, which hold that sum. (The whole file's SHA-1 is a different number.)
    Package {
        sha256: &'static str,
        sony_sha1: &'static str,
    },
    /// The number Git has for a file, which GitHub tells without a download: the SHA-1 of `blob`,
    /// the size and the file.
    Git(&'static str),
}

/// A PS3 package ends with its SHA-1 and 12 zero bytes.
const PKG_TAIL: u64 = 32;

pub const UPDATE_120_SHA256: &str =
    "5d0e122a68da8f7df9a0a183a9b88d1e283c40096f9affdb34f450ab26c369f2";

/// BCUS98124's update 1.20, as Sony's update list names it. Plain HTTP, as the console fetches it.
pub const UPDATE_120: Pinned = Pinned {
    url: "http://b0.ww.np.dl.playstation.net/tppkg/np/BCUS98124/BCUS98124_T3/8ce4a3d7a6452add/UP9000-BCUS98124_00-RATCHET550000001-A0120-V0101-PE.pkg",
    name: "BCUS98124-1.20.pkg",
    size: aphelion_games::ACIT_UPDATE.package_size,
    sum: Sum::Package {
        sha256: UPDATE_120_SHA256,
        sony_sha1: "63b5141a7f3612ffab495e7316aeed01b7ebd33e",
    },
    redirects: 0,
};

/// The first bytes of any PS3 package.
pub const PKG_MAGIC: &[u8] = b"\x7fPKG";

impl Pinned {
    fn check(&self, path: &Path) -> io::Result<bool> {
        let mut file = File::open(path)?;
        if file.metadata()?.len() != self.size {
            return Ok(false);
        }
        let mut sha256 = Sha256::new();
        let mut sha1 = Sha1::new();
        let mut body = match self.sum {
            Sum::Package { .. } => self.size.saturating_sub(PKG_TAIL),
            Sum::Git(_) => {
                sha1.update(format!("blob {}\0", self.size));
                self.size
            }
        };
        let mut buffer = vec![0u8; 1 << 18];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            if matches!(self.sum, Sum::Package { .. }) {
                sha256.update(&buffer[..n]);
            }
            let part = usize::try_from(body).map_or(n, |b| b.min(n));
            sha1.update(&buffer[..part]);
            body -= part as u64;
        }
        let sha1 = hex(&sha1.finalize());
        Ok(match self.sum {
            Sum::Package {
                sha256: whole,
                sony_sha1,
            } => hex(&sha256.finalize()) == whole && sha1 == sony_sha1,
            Sum::Git(want) => sha1 == want,
        })
    }
}

type Open = dyn Fn(&Path, bool) -> io::Result<Box<dyn Write>>;

/// How patient a download is, and where its bytes go.
struct Downloader {
    /// The first wait between tries; each further one doubles.
    pause: Duration,
    /// Without a byte for this long, a transfer counts as stopped.
    stall: Duration,
    /// Opens the partial file (to append, or from the start). Tests fill a disk with it.
    open: Box<Open>,
}

/// Tries in a row that brought nothing.
const EMPTY_TRIES: u32 = 4;
/// Tries in all, however much each brought.
const TRIES: u32 = 30;

/// How one try ended, when another could do better.
enum Again {
    /// No answer at all.
    NoAnswer,
    Cut,
    Stop(Error),
}

impl<E: Into<Error>> From<E> for Again {
    fn from(e: E) -> Self {
        Self::Stop(e.into())
    }
}

/// Gets `what` into `dir` and returns its path. A whole copy already there is used without
/// touching the network. Cancelled or cut short, the part that came stays for the next call.
pub fn get(what: &Pinned, dir: &Path, step: Step, tick: &mut Tick<'_>) -> Result<PathBuf> {
    Downloader {
        pause: Duration::from_secs(1),
        stall: Duration::from_secs(20),
        open: Box::new(|part, append| {
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .append(append)
                .truncate(!append)
                .open(part)?;
            Ok(Box::new(file))
        }),
    }
    .get(what, dir, step, tick)
}

/// Takes the player's own copy of `what`, read from `from`, into `dir`, where [`get`] uses it
/// instead of the network. Anything but that exact file gives [`Error::WrongFile`], and `dir` keeps
/// what it had.
pub fn given(what: &Pinned, from: &mut dyn Read, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let copy = dir.join(format!("{}.given", what.name));
    let taken = (|| {
        // One byte more than it should have tells a longer file.
        io::copy(&mut from.take(what.size + 1), &mut File::create(&copy)?)?;
        if !what.check(&copy)? {
            return Err(Error::WrongFile);
        }
        fs::rename(&copy, dir.join(what.name))?;
        Ok(())
    })();
    if taken.is_err() {
        let _ = fs::remove_file(&copy);
    }
    taken
}

// ring, as the rest of the launcher's TLS already uses (see crates/launcher's build/fetch.rs).
#[allow(
    deprecated,
    reason = "ring has no post-quantum key exchange; the files are public and pinned by hash"
)]
pub(crate) fn agent(stall: Duration, redirects: u32) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        // Nothing that tells one player from another, or this program from a browser.
        .user_agent("Mozilla/5.0")
        // A proxy left in the environment is not used behind the player's back.
        .proxy(None)
        .timeout_connect(Some(stall))
        .timeout_recv_response(Some(stall))
        .timeout_per_read(Some(stall))
        // A kept connection the server has since closed would look like no network.
        .max_idle_connections(0)
        .max_redirects(redirects)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .build()
        .new_agent()
}

impl Downloader {
    fn get(&self, what: &Pinned, dir: &Path, step: Step, tick: &mut Tick<'_>) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let whole = dir.join(what.name);
        let part = dir.join(format!("{}.part", what.name));
        let have = || fs::metadata(&part).map_or(0, |m| m.len());
        let agent = agent(self.stall, what.redirects);
        let (mut empty, mut answered, mut resumed) = (0, false, have() > 0);
        for _ in 0..TRIES {
            // Asked before every try: the player can add their own copy meanwhile ([`given`]).
            if whole.is_file() && what.check(&whole)? {
                return Ok(whole);
            }
            let before = have();
            match self.once(&agent, what, &part, step, tick) {
                Ok(()) => {
                    if what.check(&part)? {
                        fs::rename(&part, &whole)?;
                        return Ok(whole);
                    }
                    fs::remove_file(&part)?;
                    // A part from another day may have been the bad half: once more, from the
                    // start. A file that came whole in one go is simply wrong.
                    if !resumed {
                        return Err(Error::WrongFile);
                    }
                    resumed = false;
                    continue;
                }
                Err(Again::Stop(e)) => return Err(e),
                Err(Again::NoAnswer) => {}
                Err(Again::Cut) => answered = true,
            }
            resumed = true;
            empty = if have() > before { 0 } else { empty + 1 };
            if empty == EMPTY_TRIES {
                break;
            }
            self.wait(empty, what, have(), step, tick)?;
        }
        Err(if answered {
            Error::Interrupted
        } else {
            Error::Offline
        })
    }

    /// The pause before the next try, still listening for a cancel.
    fn wait(
        &self,
        empty: u32,
        what: &Pinned,
        have: u64,
        step: Step,
        tick: &mut Tick<'_>,
    ) -> Result<()> {
        let mut left = self.pause * 2u32.pow(empty);
        while !left.is_zero() {
            if !tick(step, have, what.size) {
                return Err(Error::Cancelled);
            }
            let nap = left.min(Duration::from_millis(100));
            std::thread::sleep(nap);
            left -= nap;
        }
        Ok(())
    }

    /// One request, appending to `part` what it brings. `Ok` once `part` has the full size.
    fn once(
        &self,
        agent: &ureq::Agent,
        what: &Pinned,
        part: &Path,
        step: Step,
        tick: &mut Tick<'_>,
    ) -> std::result::Result<(), Again> {
        let mut have = fs::metadata(part).map_or(0, |m| m.len());
        if have > what.size {
            fs::remove_file(part)?;
            have = 0;
        }
        if !tick(step, have, what.size) {
            return Err(Again::Stop(Error::Cancelled));
        }
        if have == what.size {
            return Ok(());
        }
        let mut request = agent.get(what.url);
        if have > 0 {
            request = request.header("Range", format!("bytes={have}-"));
        }
        let response = request.call().map_err(|_| Again::NoAnswer)?;
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let append = match response.status().as_u16() {
            200 => {
                have = 0;
                false
            }
            206 if header("content-range")
                .is_some_and(|r| r.trim().starts_with(&format!("bytes {have}-"))) =>
            {
                true
            }
            // The server and this part disagree about the file: start it over.
            206 | 416 => {
                fs::remove_file(part)?;
                return Err(Again::Cut);
            }
            300..=399 => return Err(Again::Stop(Error::Redirected)),
            404 | 410 => return Err(Again::Stop(Error::Gone)),
            408 | 429 | 500..=599 => return Err(Again::Cut),
            code => return Err(Again::Stop(Error::Http(code))),
        };
        // A page in the file's place is refused before the part already here is touched.
        if header("content-length")
            .and_then(|l| l.parse::<u64>().ok())
            .is_some_and(|l| have + l != what.size)
        {
            return Err(Again::Stop(Error::WrongFile));
        }
        let mut out = (self.open)(part, append)?;
        let mut body = response.into_body();
        let mut reader = body.with_config().limit(u64::MAX).reader();
        let mut buffer = vec![0u8; 1 << 16];
        while have < what.size {
            let n = match reader.read(&mut buffer) {
                Ok(0) | Err(_) => return Err(Again::Cut),
                Ok(n) => n,
            };
            let room = usize::try_from(what.size - have).unwrap_or(n);
            out.write_all(&buffer[..n.min(room)])?;
            have += n.min(room) as u64;
            if !tick(step, have, what.size) {
                return Err(Again::Stop(Error::Cancelled));
            }
        }
        out.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch;
    use std::io::{BufRead, BufReader};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Mutex;

    fn payload() -> Vec<u8> {
        (0..300_000u32).map(|i| (i * 7 % 251) as u8).collect()
    }

    /// A server that answers the nth connection with `answer(n, range start, stream)`; returns
    /// its address and the range starts it was asked for.
    fn serve(
        answer: impl Fn(usize, u64, &mut TcpStream) + Send + 'static,
    ) -> (String, Arc<Mutex<Vec<u64>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/u.pkg", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                let mut from = 0;
                for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                    let line = line.unwrap_or_default().to_ascii_lowercase();
                    if let Some(r) = line.strip_prefix("range: bytes=") {
                        from = r.trim_end_matches('-').parse().unwrap();
                    }
                    if line.is_empty() {
                        break;
                    }
                }
                log.lock().unwrap().push(from);
                answer(n, from, &mut stream);
            }
        });
        (url, asked)
    }

    /// The part of `data` from `from`, with honest headers, stopping after `upto` bytes.
    fn send(stream: &mut TcpStream, data: &[u8], from: u64, upto: usize) {
        let rest = &data[usize::try_from(from).unwrap()..];
        let head = if from == 0 {
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", rest.len())
        } else {
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{}/{}\r\n\r\n",
                rest.len(),
                data.len() - 1,
                data.len()
            )
        };
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&rest[..upto.min(rest.len())]);
    }

    fn pinned(url: String, data: &[u8]) -> Pinned {
        Pinned {
            url: url.leak(),
            name: "u.pkg",
            size: data.len() as u64,
            sum: Sum::Package {
                sha256: hex(&Sha256::digest(data)).leak(),
                sony_sha1: hex(&Sha1::digest(&data[..data.len() - 32])).leak(),
            },
            redirects: 0,
        }
    }

    fn quick() -> Downloader {
        Downloader {
            pause: Duration::from_millis(1),
            stall: Duration::from_millis(500),
            open: Box::new(|p, append| {
                Ok(Box::new(
                    OpenOptions::new()
                        .create(true)
                        .write(true)
                        .append(append)
                        .truncate(!append)
                        .open(p)?,
                ))
            }),
        }
    }

    fn run(d: &Downloader, what: &Pinned, dir: &Path) -> Result<PathBuf> {
        d.get(what, dir, Step::DownloadUpdate, &mut |_, _, _| true)
    }

    #[test]
    fn carries_on_after_a_cut_and_uses_the_whole_file_offline() {
        let dir = scratch("cut");
        let data = payload();
        let (url, asked) = serve(move |n, from, s| {
            send(
                s,
                &payload(),
                from,
                if n < 2 { 100_000 } else { usize::MAX },
            );
        });
        let what = pinned(url, &data);
        let mut told = Vec::new();
        let got = quick()
            .get(&what, &dir, Step::DownloadUpdate, &mut |_, done, _| {
                told.push(done);
                true
            })
            .unwrap();
        assert_eq!(fs::read(&got).unwrap(), data);
        // A cut doesn't take back what came.
        assert!(told.is_sorted(), "{told:?}");
        let asked_for = asked.lock().unwrap().clone();
        assert_eq!(asked_for.len(), 3);
        assert_eq!(asked_for[0], 0);
        assert!(asked_for[1] > 0 && asked_for[2] > asked_for[1]);
        // Already here: no connection, even with nothing listening.
        let away = Pinned {
            url: "http://127.0.0.1:9/u.pkg",
            ..what
        };
        assert_eq!(run(&quick(), &away, &dir).unwrap(), got);
        assert_eq!(asked.lock().unwrap().len(), 3);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_wrong_file_is_refused_and_a_bad_part_is_fetched_again() {
        let dir = scratch("wrong");
        let data = payload();
        let mut other = data.clone();
        other[5] ^= 1;
        let (url, _) = serve(move |_, from, s| send(s, &other, from, usize::MAX));
        assert!(matches!(
            run(&quick(), &pinned(url, &data), &dir),
            Err(Error::WrongFile)
        ));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        // A damaged part from before: one more go, from the start.
        fs::write(dir.join("u.pkg.part"), vec![0u8; 1000]).unwrap();
        let (url, asked) = serve(|_, from, s| send(s, &payload(), from, usize::MAX));
        let got = run(&quick(), &pinned(url, &data), &dir).unwrap();
        assert_eq!(fs::read(got).unwrap(), data);
        assert_eq!(*asked.lock().unwrap(), [1000, 0]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_redirect_a_page_and_a_missing_file_say_what_they_are() {
        let dir = scratch("page");
        let data = payload();
        fs::write(dir.join("u.pkg.part"), &data[..1000]).unwrap();
        let reply = |text: &'static str| {
            let (url, asked) = serve(move |_, _, s| {
                let _ = s.write_all(text.as_bytes());
            });
            let r = run(&quick(), &pinned(url, &payload()), &dir);
            assert_eq!(asked.lock().unwrap().len(), 1, "{text}");
            r
        };
        assert!(matches!(
            reply(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:9/login\r\nContent-Length: 0\r\n\r\n"
            ),
            Err(Error::Redirected)
        ));
        assert!(matches!(
            reply("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nLogin"),
            Err(Error::WrongFile)
        ));
        assert!(matches!(
            reply("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
            Err(Error::Gone)
        ));
        // None of them cost the part already here.
        assert_eq!(fs::read(dir.join("u.pkg.part")).unwrap(), data[..1000]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_network_and_a_dead_server_give_up() {
        let dir = scratch("offline");
        let closed = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            format!("http://{}/u.pkg", l.local_addr().unwrap())
        };
        assert!(matches!(
            run(&quick(), &pinned(closed, &payload()), &dir),
            Err(Error::Offline)
        ));
        let (url, asked) = serve(|_, _, s| {
            let _ = s.write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n");
        });
        assert!(matches!(
            run(&quick(), &pinned(url, &payload()), &dir),
            Err(Error::Interrupted)
        ));
        assert_eq!(asked.lock().unwrap().len(), EMPTY_TRIES as usize);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_full_disk_stops_at_once() {
        struct Full(usize);
        impl Write for Full {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                if self.0 == 0 {
                    return Err(io::ErrorKind::StorageFull.into());
                }
                let n = b.len().min(self.0);
                self.0 -= n;
                Ok(n)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let dir = scratch("full");
        let (url, asked) = serve(|_, from, s| send(s, &payload(), from, usize::MAX));
        let d = Downloader {
            open: Box::new(|_, _| Ok(Box::new(Full(70_000)))),
            ..quick()
        };
        assert!(matches!(
            run(&d, &pinned(url, &payload()), &dir),
            Err(Error::DiskFull)
        ));
        assert_eq!(asked.lock().unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_cancel_keeps_what_came() {
        let dir = scratch("cancel");
        let data = payload();
        let (url, asked) = serve(|_, from, s| send(s, &payload(), from, usize::MAX));
        let what = pinned(url, &data);
        let r = quick().get(&what, &dir, Step::DownloadUpdate, &mut |_, done, _| {
            done < 100_000
        });
        assert!(matches!(r, Err(Error::Cancelled)));
        let kept = fs::metadata(dir.join("u.pkg.part")).unwrap().len();
        assert!((100_000..data.len() as u64).contains(&kept));
        assert_eq!(fs::read(run(&quick(), &what, &dir).unwrap()).unwrap(), data);
        assert_eq!(*asked.lock().unwrap(), [0, kept]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_players_own_copy_is_used_and_no_other() {
        let dir = scratch("given");
        let data = payload();
        // Nobody answers there.
        let what = pinned("http://127.0.0.1:9/u.pkg".into(), &data);
        let longer = [&data[..], b"x"].concat();
        for wrong in [&data[..100], &longer[..], &vec![0; data.len()][..]] {
            let r = given(&what, &mut &*wrong, &dir);
            assert!(matches!(r, Err(Error::WrongFile)));
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        }
        given(&what, &mut &*data, &dir).unwrap();
        // A wrong one later doesn't take its place.
        assert!(given(&what, &mut &b"no"[..], &dir).is_err());
        assert_eq!(fs::read(run(&quick(), &what, &dir).unwrap()).unwrap(), data);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_added_while_the_download_gets_nowhere_ends_it() {
        let dir = scratch("given-late");
        let data = payload();
        let what = pinned("http://127.0.0.1:9/u.pkg".into(), &data);
        let mut added = false;
        let got = quick().get(&what, &dir, Step::DownloadUpdate, &mut |_, _, _| {
            if !added {
                given(&what, &mut &*data, &dir).unwrap();
                added = true;
            }
            true
        });
        assert_eq!(fs::read(got.unwrap()).unwrap(), data);
        fs::remove_dir_all(dir).unwrap();
    }

    /// The sums are `git hash-object`'s.
    #[test]
    fn a_file_pinned_by_gits_number_is_checked_whole() {
        let dir = scratch("git");
        let path = dir.join("hello");
        let what = |size, sum| Pinned {
            url: "",
            name: "hello",
            size,
            sum: Sum::Git(sum),
            redirects: 0,
        };
        let sum = "ce013625030ba8dba906f756967f9e9ca394464a";
        fs::write(&path, "hello\n").unwrap();
        assert!(what(6, sum).check(&path).unwrap());
        assert!(!what(7, sum).check(&path).unwrap());
        fs::write(&path, "hellO\n").unwrap();
        assert!(!what(6, sum).check(&path).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Live: the real package, once (`cargo test -p aphelion-game-prep -- --ignored sony`).
    #[test]
    #[ignore = "downloads 14.6 MB from Sony"]
    fn sony_still_serves_the_pinned_update() {
        let dir = scratch("live");
        get(&UPDATE_120, &dir, Step::DownloadUpdate, &mut |_, _, _| true).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
}
