//! Each level's `level_cached.psarc`, checked at every start and rebuilt when it is damaged.
//!
//! A level whose archive is cut short or has a bad index doesn't fail at launch: the game
//! boots, plays, and stops at that level's load (`fios open archive ... failed header check:
//! err = -139`, then a black screen with every thread waiting, or corrupted models). A `RACiT`
//! player hit exactly this entering the Vela Sector (2026-12-19). So before each start:
//!
//! - every archive's header and index are read and checked against the file's size: each
//!   entry's blocks must lie inside the file (a few KB read per level, every start);
//! - its SHA-256 is compared with the known disc copy's, but only when its size or modified
//!   time differs from the stamp written the last time it was hashed (`.aphelion-levels` beside
//!   `PS3_GAME`), so an unchanged game costs no rehash;
//! - a missing, damaged or changed archive is rebuilt from the player's own disc image or zip
//!   (the one `import-game` recorded in `.aphelion-source`), written beside it, checked, then
//!   renamed over it in one step. The game's disc cache (`cache/<title>/cache.idx` and
//!   `cache.dat`) is cleared after a rebuild, so it can't hand out blocks of the old file.
//!
//! An archive that is still damaged afterwards (no source recorded, or the source is damaged
//! too) stops the launch with a message naming the level, instead of the black screen later.

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::iso::{IsoImage, Source};
use crate::psarc::Psarc;
use crate::zip::GameZip;
use crate::{Error, Progress, Result, be32, invalid};

/// The stamps: one line per level, `name size mtime_ns sha256`.
pub const STAMPS: &str = ".aphelion-levels";
/// Where the game was imported from: `iso=PATH` (and `dkey=PATH`) or `zip=PATH`.
pub const SOURCE: &str = ".aphelion-source";
/// The image's disc key, copied beside [`SOURCE`] at import: players tidy the `.dkey` out of
/// Downloads, and without it a later repair can't read the image.
const KEY: &str = ".aphelion-source.dkey";

/// A level folder and, for the disc's levels, the disc copy's size and SHA-256.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub name: &'static str,
    pub disc: Option<(u64, &'static str)>,
}

const fn disc(name: &'static str, size: u64, sha256: &'static str) -> Level {
    Level {
        name,
        disc: Some((size, sha256)),
    }
}

/// Every level on the A Crack in Time disc (BCUS98124), with its `level_cached.psarc` as the
/// disc holds it.
pub const DISC_LEVELS: [Level; 22] = [
    disc(
        "agorian_arena",
        110_931_178,
        "ba66d93eaf078592a84131bc48bff8a5d9c2319ff23ab149b3e3e26d3c906230",
    ),
    disc(
        "axiom_city",
        147_729_892,
        "4e12d161eb21e0462a43270a96a337c3151bed89bfc913ec09785d753f62faae",
    ),
    disc(
        "front_end",
        22_881_065,
        "5a13e2c21dbb0bf9b5f915a70cfe18541535e345de981f871bcfefa7b83daa19",
    ),
    disc(
        "galacton_ship",
        159_739_071,
        "5527254900cae21f0ec1886d4cbbe7982be0d81759a0ae20a89fd174bba00c4e",
    ),
    disc(
        "gimlick_valley",
        152_180_008,
        "36e79d5f24e145007699c382ea5553ca6ed181eb13a8dbd654dadb691a7181d9",
    ),
    disc(
        "great_clock_a",
        99_672_983,
        "b01c13fd05e70166c950139fcb771c181db25bb78b99bb8255d397276051070a",
    ),
    disc(
        "great_clock_b",
        99_239_507,
        "d61e60a53af90896753112512266774ad38eda604707c0dfe48a8aa82e4eb4ea",
    ),
    disc(
        "great_clock_c",
        91_819_494,
        "78552228d74cfe81828a2814a287e037847e240a293cb4541ab93cea2ffca7b5",
    ),
    disc(
        "great_clock_d",
        105_797_485,
        "340c758195516c488cd2d40d68604298963442c8be72773b6327536592cec58c",
    ),
    disc(
        "great_clock_e",
        137_110_875,
        "277b6cef84b52a7a4b048e9654ea7ecf69ccd5e17935ed1a7a356c4688b8fab0",
    ),
    disc(
        "insomniac_museum",
        134_966_751,
        "6f2c16bfa34059cff7b9ef4ad7711aff49ba1f38f9227225ca9de7ddc9ae72e2",
    ),
    disc(
        "krell_canyon",
        169_091_623,
        "98fff107edc3c36599a16874d9e3c17fc0c18cb5f5d81f4d10afee54112cdb1a",
    ),
    disc(
        "molonoth",
        148_459_067,
        "2d7979c2f4e03099850daa65c1a7b06c95116361d25ddbc208b20a051689ea80",
    ),
    disc(
        "nefarious_station",
        144_346_152,
        "ae7a774e4a01a804e48dd463421c84d7db261846d94e97b2f658561d165cee1b",
    ),
    disc(
        "space_sector_1",
        134_875_469,
        "5c2f428a1c9288af18355d06d98e45f57f34c6ce4d5b5f3570e880a7672ceb29",
    ),
    disc(
        "space_sector_2",
        148_514_392,
        "05636777fa17d32ffeed9bd7ee5ef6d41a02b2772a328b819e4e48991d0d8c74",
    ),
    disc(
        "space_sector_3",
        157_249_890,
        "21b766ba6a24f79b6a82ca2cf898630537585c84dff0118169071a3c33ea10cd",
    ),
    disc(
        "space_sector_4",
        129_344_738,
        "5d30679bafb38f2f514c4997f6cc1a5d9c705d184ae8243d404a40d02dc3a866",
    ),
    disc(
        "space_sector_5",
        126_631_353,
        "1b5ad6278ecca67da2997df0fa9675bdf6f381414d5feadd0b5a2b97ebb53df8",
    ),
    disc(
        "tombli",
        156_065_164,
        "6462bad0b4f1942be8f02a31ade7df8781808f7ceec073f9412ffe0683821946",
    ),
    disc(
        "valkyrie_fleet",
        151_473_240,
        "1d9a3cbb52a4866c79709eb0a395cae60794c3d18e65299193a0bd46877b650b",
    ),
    disc(
        "zolar_forest",
        178_673_804,
        "22454dc84a154988b4264c551bc0dc5343887d818a570991e15f9d05d570058d",
    ),
];

/// A level archive's path inside a disc folder or image (`PS3_GAME/...`).
#[must_use]
pub fn archive_path(name: &str) -> String {
    format!("PS3_GAME/USRDIR/packed/levels/{name}/level_cached.psarc")
}

/// The player's own copy of the game, read one file at a time to rebuild a damaged one.
pub trait RepairSource {
    /// Writes the file at `path` (`PS3_GAME/...`, any case) to `out`; `false` if there's none.
    fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> Result<bool>;
}

impl<S: Source> RepairSource for IsoImage<S> {
    fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> Result<bool> {
        Self::copy_file(self, path, out)
    }
}

impl<R: Read + Seek> RepairSource for GameZip<R> {
    fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> Result<bool> {
        Self::copy_file(self, path, out)
    }
}

/// What the game was imported from, recorded so a damaged file can be rebuilt from it later.
pub enum Recorded {
    Iso {
        image: PathBuf,
        dkey: Option<PathBuf>,
    },
    Zip(PathBuf),
    /// The `PS3_GAME` folder it was copied from.
    Folder(PathBuf),
}

/// A path as [`SOURCE`] stores it: on Unix its own bytes, which need not be UTF-8.
fn path_bytes(p: &Path) -> Vec<u8> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()).to_vec();
    #[cfg(not(unix))]
    p.to_string_lossy().into_owned().into_bytes()
}

/// The path [`path_bytes`] stored.
fn bytes_path(b: &[u8]) -> PathBuf {
    #[cfg(unix)]
    return PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b));
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(b).into_owned())
}

impl Recorded {
    /// The image, zip or folder itself.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Iso { image, .. } => image,
            Self::Zip(path) | Self::Folder(path) => path,
        }
    }
}

/// What [`record_source`] recorded in `game_root`, the key's path made whole. Nothing is opened.
#[must_use]
pub fn recorded_as(game_root: &Path) -> Option<Recorded> {
    let text = fs::read(game_root.join(SOURCE)).ok()?;
    let field = |key: &str| {
        text.split(|&b| b == b'\n').find_map(|l| {
            l.strip_prefix(key.as_bytes())?
                .strip_prefix(b"=")
                .map(bytes_path)
        })
    };
    field("iso")
        .map(|image| Recorded::Iso {
            image,
            // The copy beside the record; an older record names the player's own file.
            dkey: field("dkey").map(|k| game_root.join(k)),
        })
        .or_else(|| field("zip").map(Recorded::Zip))
        .or_else(|| field("folder").map(Recorded::Folder))
}

/// After an import: the record made in its staging folder replaces the last game's, and the
/// last game's level stamps go. Without a record the game just can't be repaired later.
pub(crate) fn adopt_record(stage: &Path, game_root: &Path) {
    let _ = fs::remove_file(game_root.join(STAMPS));
    // The key first: a record never names a key that isn't there.
    for f in [KEY, SOURCE] {
        if fs::rename(stage.join(f), game_root.join(f)).is_err() {
            let _ = fs::remove_file(game_root.join(f));
        }
    }
}

/// Records `what` in `game_root` (the folder holding `PS3_GAME`), with a copy of the disc key.
pub fn record_source(game_root: &Path, what: &Recorded) -> io::Result<()> {
    let line = |key: &str, p: &Path| [key.as_bytes(), b"=", &path_bytes(p), b"\n"].concat();
    let text = match what {
        Recorded::Iso { image, dkey } => {
            let mut t = line("iso", image);
            if let Some(k) = dkey {
                write_replacing(&game_root.join(KEY), &fs::read(k)?)?;
                t.extend(line("dkey", Path::new(KEY)));
            }
            t
        }
        Recorded::Zip(zip) => line("zip", zip),
        Recorded::Folder(dir) => line("folder", dir),
    };
    write_replacing(&game_root.join(SOURCE), &text)
}

/// Opens the recorded source, if one was recorded and it is still there. `Err` names why a
/// recorded one couldn't be opened (moved, deleted, its key gone).
pub fn recorded_source(
    game_root: &Path,
) -> std::result::Result<Option<Box<dyn RepairSource>>, String> {
    let open = |p: &Path| File::open(p).map_err(|e| format!("{}: {e}", p.display()));
    match recorded_as(game_root) {
        Some(Recorded::Iso { image, dkey }) => {
            let mut iso =
                IsoImage::open(open(&image)?).map_err(|e| format!("{}: {e}", image.display()))?;
            if let Some(key) = dkey {
                let text =
                    fs::read_to_string(&key).map_err(|e| format!("{}: {e}", key.display()))?;
                iso.set_disc_key(&text).map_err(|e| e.to_string())?;
            }
            Ok(Some(Box::new(iso)))
        }
        Some(Recorded::Zip(zip)) => {
            let z = GameZip::open(open(&zip)?).map_err(|e| format!("{}: {e}", zip.display()))?;
            Ok(Some(Box::new(z)))
        }
        // A folder rebuilds nothing: its files are the ones that were copied.
        Some(Recorded::Folder(_)) | None => Ok(None),
    }
}

/// The recorded source, opened only when a file needs rebuilding (an image's directory is
/// read on open, which a good start shouldn't pay for).
pub struct LazySource {
    game_root: PathBuf,
    /// The answer of the one attempt to open it: a failure is kept too, so many damaged
    /// levels don't each read the image's directory again.
    opened: Option<std::result::Result<Option<Box<dyn RepairSource>>, String>>,
}

/// The source recorded in `game_root`, if `import-game` recorded one.
#[must_use]
pub fn recorded(game_root: &Path) -> Option<LazySource> {
    game_root.join(SOURCE).is_file().then(|| LazySource {
        game_root: game_root.to_path_buf(),
        opened: None,
    })
}

impl RepairSource for LazySource {
    fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> Result<bool> {
        match self
            .opened
            .get_or_insert_with(|| recorded_source(&self.game_root))
        {
            Ok(Some(s)) => s.copy_file(path, out),
            Ok(None) => Ok(false),
            Err(why) => Err(invalid(format!(
                "the game image recorded at import can't be opened ({why})"
            ))),
        }
    }
}

/// What [`check_levels`] did.
#[derive(Debug, Default)]
pub struct Report {
    /// Levels whose archive was read whole and hashed this time (size or time changed).
    pub hashed: usize,
    /// Levels rebuilt from the source.
    pub repaired: Vec<String>,
    /// Archives that read fine but aren't the known disc copy and couldn't be replaced.
    pub warnings: Vec<String>,
}

/// One stamp: the archive's size and modified time when it was last hashed, and that hash.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    size: u64,
    mtime: u128,
    sha256: String,
}

fn read_stamps(record: &Path) -> Vec<(String, Stamp)> {
    let Ok(text) = fs::read_to_string(record) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_ascii_whitespace();
            let name = f.next()?.to_owned();
            let size = f.next()?.parse().ok()?;
            let mtime = f.next()?.parse().ok()?;
            let sha256 = f.next()?.to_owned();
            (sha256.len() == 64).then_some((
                name,
                Stamp {
                    size,
                    mtime,
                    sha256,
                },
            ))
        })
        .collect()
}

fn write_stamps(record: &Path, stamps: &[(String, Stamp)]) -> io::Result<()> {
    let mut text = String::from("# level_cached.psarc: name, size, modified (ns), SHA-256\n");
    for (name, s) in stamps {
        let _ = writeln!(text, "{name} {} {} {}", s.size, s.mtime, s.sha256);
    }
    write_replacing(record, text.as_bytes())
}

/// Writes `path` through a file beside it renamed into place.
fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    fs::write(&part, bytes)?;
    fs::rename(&part, path)
}

fn size_and_time(path: &Path) -> io::Result<(u64, u128)> {
    let m = fs::metadata(path)?;
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Ok((m.len(), mtime))
}

fn sha256_file(path: &Path) -> io::Result<String> {
    Ok(sha256_while(path, &mut |_| true)?.expect("never told to stop"))
}

/// The file's SHA-256, `more` told each time how much has been read; `None` once it says no.
fn sha256_while(path: &Path, more: &mut dyn FnMut(u64) -> bool) -> io::Result<Option<String>> {
    let mut f = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        match f.read(&mut buffer)? {
            0 => break,
            n => {
                digest.update(&buffer[..n]);
                done += n as u64;
            }
        }
        if !more(done) {
            return Ok(None);
        }
    }
    Ok(Some(digest.finalize().iter().fold(
        String::with_capacity(64),
        |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        },
    )))
}

fn be_n(d: &[u8]) -> u64 {
    d.iter().fold(0, |v, &b| v << 8 | u64::from(b))
}

/// Checks a PSARC's header and whole index against the file: the magic, version and
/// compression, the index inside the file, and every entry's blocks inside the file. Reads only
/// the header and index. `Err` says what is wrong, for the log.
pub fn check_archive(path: &Path) -> std::result::Result<(), String> {
    let mut f = File::open(path).map_err(|e| format!("can't be opened ({e})"))?;
    let length = f.metadata().map_err(|e| e.to_string())?.len();
    let mut h = [0u8; 32];
    if length < 32 || f.read_exact(&mut h).is_err() {
        return Err(format!("is {length} bytes, too short for an archive"));
    }
    if &h[0..4] != b"PSAR" || be32(&h, 4) >> 16 != 1 || &h[8..12] != b"zlib" {
        return Err("has no PSARC v1 zlib header".into());
    }
    let toc_end = u64::from(be32(&h, 12));
    let toc_entry = u64::from(be32(&h, 16));
    let files = u64::from(be32(&h, 20));
    let block = u64::from(be32(&h, 24));
    if toc_entry < 30 || !(1..=1 << 24).contains(&files) || !(1..=16 << 20).contains(&block) {
        return Err("has a damaged header".into());
    }
    let size_bytes: u64 = match block {
        0..=0x1_0000 => 2,
        0x1_0001..=0x100_0000 => 3,
        _ => 4,
    };
    let sizes_at = 32 + files * toc_entry;
    if toc_end < sizes_at
        || toc_end > length.min(64 << 20)
        || (toc_end - sizes_at) % size_bytes != 0
    {
        return Err(format!(
            "has an index ({toc_end} bytes) that doesn't fit the file ({length} bytes)"
        ));
    }
    let mut toc = vec![0u8; toc_end as usize];
    toc[..32].copy_from_slice(&h);
    f.read_exact(&mut toc[32..])
        .map_err(|e| format!("index can't be read ({e})"))?;
    let sizes: Vec<u64> = toc[sizes_at as usize..]
        .chunks_exact(size_bytes as usize)
        .map(|c| match be_n(c) {
            0 => block,
            n => n,
        })
        .collect();
    for i in 0..files {
        let e = &toc[(32 + i * toc_entry) as usize..][..30];
        let first = u64::from(be32(e, 16));
        let unpacked = be_n(&e[20..25]);
        let offset = be_n(&e[25..30]);
        let count = unpacked.div_ceil(block);
        let Some(blocks) = sizes.get(first as usize..(first + count) as usize) else {
            return Err(format!("entry {i}'s block list runs past the index"));
        };
        if blocks.iter().any(|&b| b > block) {
            return Err(format!("entry {i} has a block larger than the block size"));
        }
        let end = offset + blocks.iter().sum::<u64>();
        if count > 0 && offset < toc_end {
            return Err(format!("entry {i} starts inside the index"));
        }
        if end > length {
            return Err(format!(
                "entry {i} ends at byte {end}, past the file's end ({length} bytes): the file is cut short"
            ));
        }
    }
    // The manifest (entry 0) unpacks and names no more files than the index holds.
    Psarc::open(path).map_err(|e| format!("has a damaged manifest ({e})"))?;
    Ok(())
}

/// Why an archive needs rebuilding.
enum Fault {
    Missing,
    Damaged(String),
    /// Reads fine but its bytes aren't the expected ones (`why` says against what).
    Differs(String),
}

impl Fault {
    fn describe(&self) -> String {
        match self {
            Self::Missing => "is missing".into(),
            Self::Damaged(why) | Self::Differs(why) => why.clone(),
        }
    }
}

/// Checks one archive. `Ok(stamp)`: good, with its (possibly new) stamp; `hashed` counts a
/// full read.
fn assess(
    path: &Path,
    level: &Level,
    stamp: Option<&Stamp>,
    hashed: &mut usize,
) -> std::result::Result<Stamp, (Fault, Option<Stamp>)> {
    let (size, mtime) = match size_and_time(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err((Fault::Missing, None)),
        Err(e) => return Err((Fault::Damaged(format!("can't be read ({e})")), None)),
    };
    check_archive(path).map_err(|why| (Fault::Damaged(why), None))?;
    if let Some(s) = stamp.filter(|s| s.size == size && s.mtime == mtime) {
        return Ok(s.clone());
    }
    *hashed += 1;
    let sha256 =
        sha256_file(path).map_err(|e| (Fault::Damaged(format!("can't be read ({e})")), None))?;
    let now = Stamp {
        size,
        mtime,
        sha256,
    };
    let expected = level.disc.map(|(s, h)| (s, h, "the disc's")).or_else(|| {
        stamp.map(|s| {
            (
                s.size,
                s.sha256.as_str(),
                "the one recorded when it was made",
            )
        })
    });
    match expected {
        Some((_, hash, _)) if hash == now.sha256 => Ok(now),
        Some((want, _, whose)) => {
            let why = if size == want {
                format!("reads as an archive but its bytes differ from {whose}")
            } else {
                format!("is {size} bytes, {whose} is {want}")
            };
            Err((Fault::Differs(why), Some(now)))
        }
        None => Ok(now),
    }
}

/// Rebuilds `path` from `source`: written beside it, checked, renamed over it.
fn rebuild(
    path: &Path,
    level: &Level,
    source: &mut dyn RepairSource,
) -> std::result::Result<Stamp, String> {
    let dir = path.parent().ok_or("no level folder")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let part = dir.join(".level_cached.psarc.repair");
    let result = (|| {
        let mut out =
            BufWriter::with_capacity(1 << 20, File::create(&part).map_err(|e| e.to_string())?);
        if !source
            .copy_file(&archive_path(level.name), &mut out)
            .map_err(|e| e.to_string())?
        {
            return Err("the source has no copy of it".to_owned());
        }
        out.into_inner()
            .map_err(|e| e.into_error().to_string())?
            .sync_all()
            .map_err(|e| e.to_string())?;
        check_archive(&part).map_err(|why| format!("the source's copy {why}"))?;
        let sha256 = sha256_file(&part).map_err(|e| e.to_string())?;
        fs::rename(&part, path).map_err(|e| e.to_string())?;
        let (size, mtime) = size_and_time(path).map_err(|e| e.to_string())?;
        Ok(Stamp {
            size,
            mtime,
            sha256,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Removes the game's disc cache (`cache/<title>/cache.idx` and `cache.dat` under
/// `game_root`), which may hold blocks of a file that was just replaced; the game builds it
/// again from the disc files.
fn clear_disc_cache(game_root: &Path, log: &mut dyn FnMut(&str)) {
    let Ok(titles) = fs::read_dir(game_root.join("cache")) else {
        return;
    };
    for title in titles.flatten() {
        for name in ["cache.idx", "cache.dat"] {
            let p = title.path().join(name);
            if p.is_file() && fs::remove_file(&p).is_ok() {
                log(&format!(
                    "[levels] cleared the game's disc cache {}",
                    p.display()
                ));
            }
        }
    }
}

/// Checks every level's archive under `game_root` (the folder holding `PS3_GAME`), rebuilds a
/// missing, damaged or changed one from `source` when there is one, and updates the stamps.
/// `Err` when an archive is still missing or damaged afterwards, naming each.
pub fn check_levels(
    game_root: &Path,
    levels: &[Level],
    mut source: Option<&mut dyn RepairSource>,
    log: &mut dyn FnMut(&str),
) -> Result<Report> {
    let record = game_root.join(STAMPS);
    let mut stamps = read_stamps(&record);
    let old = stamps.clone();
    let mut report = Report::default();
    let mut broken: Vec<(&str, String)> = Vec::new();
    let mut missing = 0usize;
    for level in levels {
        let path = game_root.join(archive_path(level.name));
        let at = stamps.iter().position(|(n, _)| n == level.name);
        let stamp = at.map(|i| &stamps[i].1);
        let fresh = match assess(&path, level, stamp, &mut report.hashed) {
            Ok(s) => Some(s),
            Err((fault, readable)) => {
                let what = fault.describe();
                match source.as_deref_mut() {
                    Some(src) => match rebuild(&path, level, src) {
                        Ok(s) => {
                            log(&format!(
                                "[levels] {}: level_cached.psarc {what}; rebuilt it from your game image",
                                level.name
                            ));
                            report.repaired.push(level.name.to_owned());
                            Some(s)
                        }
                        Err(e) => {
                            log(&format!(
                                "[levels] {}: level_cached.psarc {what}; rebuilding it failed: {e}",
                                level.name
                            ));
                            keep(
                                &fault,
                                readable,
                                level,
                                &mut report,
                                &mut broken,
                                &mut missing,
                                &what,
                            )
                        }
                    },
                    None => keep(
                        &fault,
                        readable,
                        level,
                        &mut report,
                        &mut broken,
                        &mut missing,
                        &what,
                    ),
                }
            }
        };
        match (fresh, at) {
            (Some(s), Some(i)) => stamps[i].1 = s,
            (Some(s), None) => stamps.push((level.name.to_owned(), s)),
            (None, Some(i)) => {
                stamps.remove(i);
            }
            (None, None) => {}
        }
    }
    if stamps != old {
        // A stamp that can't be written only costs a rehash next time.
        if let Err(e) = write_stamps(&record, &stamps) {
            log(&format!("[levels] couldn't save the level stamps: {e}"));
        }
    }
    if !report.repaired.is_empty() {
        clear_disc_cache(game_root, log);
    }
    if broken.is_empty() {
        return Ok(report);
    }
    let incomplete = missing == broken.len() && source.is_none();
    Err(unusable(game_root, levels.len(), &broken, incomplete))
}

/// [`check_levels`] for a start with nothing to rebuild an archive from (Android): only that
/// every archive is there and its index fits the file, which reads a few MB. Hashing them all
/// reads 2.8 GB, and could at most say that one differs from the disc's.
pub fn check_indexes(game_root: &Path, levels: &[Level]) -> Result<()> {
    let mut broken: Vec<(&str, String)> = Vec::new();
    let mut missing = 0usize;
    for level in levels {
        let path = game_root.join(archive_path(level.name));
        if matches!(fs::metadata(&path), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            missing += 1;
            broken.push((level.name, Fault::Missing.describe()));
        } else if let Err(why) = check_archive(&path) {
            broken.push((level.name, why));
        }
    }
    if broken.is_empty() {
        return Ok(());
    }
    let incomplete = missing == broken.len();
    Err(unusable(game_root, levels.len(), &broken, incomplete))
}

/// Reads every archive whole that `record` has no matching stamp for and returns a line for each
/// that isn't the disc's. A stop (`Error::Cancelled`) keeps what was read, so the next call
/// carries on. For the end of an import, or the background: 2.8 GB the first time.
pub fn verify_levels(
    game_root: &Path,
    levels: &[Level],
    record: &Path,
    progress: &mut dyn Progress,
) -> Result<Vec<String>> {
    let old = read_stamps(record);
    let mut stamps = Vec::with_capacity(levels.len());
    let mut unread = Vec::new();
    let mut odd = Vec::new();
    for level in levels {
        let path = game_root.join(archive_path(level.name));
        match size_and_time(&path) {
            Ok((size, mtime)) => {
                let known = old
                    .iter()
                    .find(|(n, s)| n == level.name && s.size == size && s.mtime == mtime);
                match known {
                    Some(s) => stamps.push(s.clone()),
                    None => unread.push((level, path, size, mtime)),
                }
            }
            Err(e) => odd.push(format!("{}: can't be read ({e})", level.name)),
        }
    }
    let total = unread.iter().map(|(_, _, size, _)| size).sum();
    let mut before = 0u64;
    for (level, path, size, mtime) in unread {
        let name = level.name;
        match sha256_while(&path, &mut |n| progress.update(name, before + n, total)) {
            Ok(Some(sha256)) => {
                stamps.push((
                    name.to_owned(),
                    Stamp {
                        size,
                        mtime,
                        sha256,
                    },
                ));
                // After each: an app that is closed meanwhile doesn't start over. One that
                // can't be written only costs a second read.
                let _ = write_stamps(record, &stamps);
            }
            Ok(None) => return Err(Error::Cancelled),
            Err(e) => odd.push(format!("{name}: can't be read ({e})")),
        }
        before += size;
    }
    for (name, s) in &stamps {
        let level = levels.iter().find(|l| l.name == name);
        if let Some((size, sha256)) = level.and_then(|l| l.disc)
            && s.sha256 != sha256
        {
            odd.push(if s.size == size {
                format!("{name}: some of its bytes are different")
            } else {
                format!("{name}: {} bytes, the disc's has {size}", s.size)
            });
        }
    }
    Ok(odd)
}

/// The error naming each level that can't be played; `incomplete`: they are all just missing.
fn unusable(
    game_root: &Path,
    levels: usize,
    broken: &[(&str, String)],
    incomplete: bool,
) -> crate::Error {
    let list = broken
        .iter()
        .map(|(n, why)| format!("{n} ({why})"))
        .collect::<Vec<_>>()
        .join(", ");
    let fix = if incomplete {
        "The game data is incomplete: extract the whole disc and point Aphelion at it, or import your disc image with `aphelion import-game`."
    } else {
        "Import your disc image again (`aphelion import-game YOUR.iso`, or Import on Android) and Aphelion rebuilds them from it."
    };
    invalid(format!(
        "{} of {levels} level archives under {} can't be used: {list}. {fix}",
        broken.len(),
        game_root.join("PS3_GAME/USRDIR/packed/levels").display()
    ))
}

/// The fallback when an archive can't be rebuilt: a readable one that only differs from the
/// disc's is kept with a warning (it may be a reprint), anything else stops the launch.
fn keep(
    fault: &Fault,
    readable: Option<Stamp>,
    level: &Level,
    report: &mut Report,
    broken: &mut Vec<(&'static str, String)>,
    missing: &mut usize,
    what: &str,
) -> Option<Stamp> {
    match (fault, readable) {
        (Fault::Differs(_), Some(s)) => {
            report
                .warnings
                .push(format!("{}: level_cached.psarc {what}", level.name));
            Some(s)
        }
        (Fault::Missing, _) => {
            *missing += 1;
            broken.push((level.name, what.to_owned()));
            None
        }
        _ => {
            broken.push((level.name, what.to_owned()));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psarc::tests::build;
    use std::collections::HashMap;

    struct Files(HashMap<String, Vec<u8>>);

    impl RepairSource for Files {
        fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> Result<bool> {
            Ok(match self.0.get(path) {
                Some(b) => {
                    out.write_all(b)?;
                    true
                }
                None => false,
            })
        }
    }

    const LEVELS: [Level; 2] = [
        Level {
            name: "alpha",
            disc: None,
        },
        Level {
            name: "beta",
            disc: None,
        },
    ];

    fn archive(seed: u32) -> Vec<u8> {
        // Noise, so the blocks stay near full size and a cut lands inside the data.
        let mut x = seed.wrapping_mul(0x9e37_79b9) | 1;
        let data: Vec<u8> = (0..300_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        build("/built/level.dat", &data)
    }

    /// A game folder with both levels, the stamps made, and a source holding the good copies.
    fn game(tag: &str) -> (PathBuf, Files) {
        let root = std::env::temp_dir().join(format!("aph-levels-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut files = HashMap::new();
        for (k, l) in LEVELS.iter().enumerate() {
            let p = root.join(archive_path(l.name));
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let bytes = archive(k as u32 + 3);
            fs::write(&p, &bytes).unwrap();
            files.insert(archive_path(l.name), bytes);
        }
        let report = check_levels(&root, &LEVELS, None, &mut |_| {}).unwrap();
        assert_eq!(report.hashed, 2);
        (root, Files(files))
    }

    fn level_file(root: &Path, name: &str) -> PathBuf {
        root.join(archive_path(name))
    }

    fn quiet() -> impl FnMut(&str) {
        |_| {}
    }

    #[test]
    fn an_unchanged_game_is_not_rehashed() {
        let (root, _) = game("same");
        let report = check_levels(&root, &LEVELS, None, &mut quiet()).unwrap();
        assert_eq!(report.hashed, 0);
        assert!(report.repaired.is_empty() && report.warnings.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_truncated_archive_is_rebuilt() {
        let (root, mut source) = game("cut");
        let p = level_file(&root, "beta");
        let good = fs::read(&p).unwrap();
        fs::write(&p, &good[..good.len() - 5000]).unwrap();
        let err = check_levels(&root, &LEVELS, None, &mut quiet())
            .unwrap_err()
            .to_string();
        assert!(err.contains("beta") && err.contains("cut short"), "{err}");
        let mut lines = Vec::new();
        let report = check_levels(&root, &LEVELS, Some(&mut source), &mut |l| {
            lines.push(l.to_owned());
        })
        .unwrap();
        assert_eq!(report.repaired, ["beta"]);
        assert_eq!(fs::read(&p).unwrap(), good);
        assert!(
            lines
                .iter()
                .any(|l| l.contains("beta") && l.contains("rebuilt")),
            "{lines:?}"
        );
        assert_eq!(
            check_levels(&root, &LEVELS, None, &mut quiet())
                .unwrap()
                .hashed,
            0
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_flipped_index_byte_is_caught_and_rebuilt() {
        let (root, mut source) = game("toc");
        let p = level_file(&root, "alpha");
        let good = fs::read(&p).unwrap();
        let mut bad = good.clone();
        // Entry 1's offset, its high byte: now far past the end of the file.
        bad[32 + 30 + 25] ^= 0x40;
        fs::write(&p, &bad).unwrap();
        assert!(check_archive(&p).is_err());
        assert!(check_levels(&root, &LEVELS, None, &mut quiet()).is_err());
        let report = check_levels(&root, &LEVELS, Some(&mut source), &mut quiet()).unwrap();
        assert_eq!(report.repaired, ["alpha"]);
        assert_eq!(fs::read(&p).unwrap(), good);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_changed_byte_the_index_check_misses_is_caught_by_the_stamp() {
        let (root, mut source) = game("hash");
        let p = level_file(&root, "alpha");
        let good = fs::read(&p).unwrap();
        let mut bad = good.clone();
        // Entry 1's name hash: the index still reads, the bytes don't match the stamp.
        bad[32 + 30] ^= 0xff;
        fs::write(&p, &bad).unwrap();
        assert!(check_archive(&p).is_ok());
        let report = check_levels(&root, &LEVELS, Some(&mut source), &mut quiet()).unwrap();
        assert_eq!(report.repaired, ["alpha"]);
        assert_eq!(fs::read(&p).unwrap(), good);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_start_reads_no_archive_whole_and_still_stops_at_a_broken_one() {
        let (root, _) = game("quick");
        let p = level_file(&root, "alpha");
        // Sparse and huge: hashing it takes minutes, its index doesn't change.
        let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_len(256 << 30).unwrap();
        let started = std::time::Instant::now();
        check_indexes(&root, &LEVELS).unwrap();
        assert!(started.elapsed().as_secs() < 5);
        f.set_len(100).unwrap();
        let err = check_indexes(&root, &LEVELS).unwrap_err().to_string();
        assert!(err.contains("1 of 2") && err.contains("alpha"), "{err}");
        fs::remove_file(&p).unwrap();
        let err = check_indexes(&root, &LEVELS).unwrap_err().to_string();
        assert!(err.contains("alpha (is missing)"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stopped_read_carries_on_and_nothing_is_read_twice() {
        let (root, _) = game("verify");
        let record = root.join("read");
        let hash = sha256_file(&level_file(&root, "alpha")).unwrap();
        let hash: &'static str = Box::leak(hash.into_boxed_str());
        let mut levels = LEVELS;
        levels[0].disc = Some((1, hash));
        levels[1].disc = Some((1, hash)); // beta is another file
        let mut first = |name: &str, _: u64, _: u64| name != "beta";
        assert!(matches!(
            verify_levels(&root, &levels, &record, &mut first),
            Err(Error::Cancelled)
        ));
        let mut read = Vec::new();
        let mut rest = |name: &str, _: u64, _: u64| {
            read.push(name.to_owned());
            true
        };
        let odd = verify_levels(&root, &levels, &record, &mut rest).unwrap();
        assert!(odd.len() == 1 && odd[0].starts_with("beta: "), "{odd:?}");
        assert!(read.iter().all(|n| n == "beta") && !read.is_empty());
        let mut none = |name: &str, _: u64, _: u64| -> bool { panic!("{name} read again") };
        let again = verify_levels(&root, &levels, &record, &mut none).unwrap();
        assert_eq!(again, odd, "what differs is still told");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_archive_is_rebuilt_and_the_disc_cache_cleared() {
        let (root, mut source) = game("gone");
        let p = level_file(&root, "beta");
        let good = fs::read(&p).unwrap();
        fs::remove_dir_all(p.parent().unwrap()).unwrap();
        let cache = root.join("cache/BCUS98124");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("cache.idx"), b"fioscach").unwrap();
        fs::write(cache.join("cache.dat"), b"blocks").unwrap();
        let err = check_levels(&root, &LEVELS, None, &mut quiet())
            .unwrap_err()
            .to_string();
        assert!(err.contains("beta (is missing)"), "{err}");
        assert!(cache.join("cache.idx").exists());
        let report = check_levels(&root, &LEVELS, Some(&mut source), &mut quiet()).unwrap();
        assert_eq!(report.repaired, ["beta"]);
        assert_eq!(fs::read(&p).unwrap(), good);
        assert!(!cache.join("cache.idx").exists() && !cache.join("cache.dat").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_damaged_source_leaves_the_launch_stopped() {
        let (root, mut source) = game("badsrc");
        let p = level_file(&root, "beta");
        let good = fs::read(&p).unwrap();
        fs::write(&p, &good[..100]).unwrap();
        source
            .0
            .insert(archive_path("beta"), good[..good.len() / 2].to_vec());
        let err = check_levels(&root, &LEVELS, Some(&mut source), &mut quiet())
            .unwrap_err()
            .to_string();
        assert!(err.contains("beta"), "{err}");
        assert!(
            !p.parent()
                .unwrap()
                .join(".level_cached.psarc.repair")
                .exists()
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_disc_hash_is_checked_without_a_stamp() {
        let (root, mut source) = game("disc");
        let good = fs::read(level_file(&root, "alpha")).unwrap();
        let levels = [Level {
            name: "alpha",
            disc: Some((good.len() as u64, "0".repeat(64).leak())),
        }];
        fs::remove_file(root.join(STAMPS)).unwrap();
        // Not the disc's copy, the source has the same bytes: kept with a warning, not a stop.
        let report = check_levels(&root, &levels, None, &mut quiet()).unwrap();
        assert_eq!(report.warnings.len(), 1);
        let real = sha256_file(&level_file(&root, "alpha")).unwrap();
        let levels = [Level {
            name: "alpha",
            disc: Some((good.len() as u64, real.leak())),
        }];
        fs::remove_file(root.join(STAMPS)).unwrap();
        let report = check_levels(&root, &levels, Some(&mut source), &mut quiet()).unwrap();
        assert!(report.repaired.is_empty() && report.warnings.is_empty());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_disc_table_is_well_formed() {
        for l in DISC_LEVELS {
            let (size, hash) = l.disc.unwrap();
            assert!(
                size > 1 << 20 && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
            );
        }
    }

    #[test]
    fn the_source_record_round_trips() {
        let root = std::env::temp_dir().join(format!("aph-levels-src-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        assert!(recorded_source(&root).unwrap().is_none());
        record_source(&root, &Recorded::Zip(root.join("nowhere.zip"))).unwrap();
        assert!(recorded_source(&root).is_err_and(|e| e.contains("nowhere.zip")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_failed_open_is_not_tried_again_for_every_level() {
        let root = std::env::temp_dir().join(format!("aph-levels-once-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        record_source(&root, &Recorded::Zip(root.join("nowhere.zip"))).unwrap();
        let mut source = recorded(&root).unwrap();
        let mut out = Vec::new();
        assert!(source.copy_file("a", &mut out).is_err());
        // Only a second look at the record could answer anything else now.
        fs::remove_file(root.join(SOURCE)).unwrap();
        let e = source.copy_file("b", &mut out).unwrap_err().to_string();
        assert!(e.contains("nowhere.zip"), "{e}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_disc_key_is_kept_with_the_record() {
        let root = std::env::temp_dir().join(format!("aph-levels-key-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let downloaded = root.join("downloaded.dkey");
        fs::write(&downloaded, "the key").unwrap();
        let what = Recorded::Iso {
            image: root.join("game.iso"),
            dkey: Some(downloaded.clone()),
        };
        record_source(&root, &what).unwrap();
        fs::remove_file(&downloaded).unwrap();
        assert_eq!(fs::read_to_string(root.join(KEY)).unwrap(), "the key");
        let text = fs::read_to_string(root.join(SOURCE)).unwrap();
        assert!(!text.contains("downloaded.dkey"), "{text}");
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_comes_back_whole() {
        use std::os::unix::ffi::OsStrExt;
        let p = Path::new(std::ffi::OsStr::from_bytes(b"/games/caf\xe9/disc.iso"));
        assert_eq!(bytes_path(&path_bytes(p)), p);
    }
}
