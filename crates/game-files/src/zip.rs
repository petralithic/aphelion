//! Importing the game from a `.zip` of the player's own files, beside the ISO ([`game_import`])
//! and a plain folder. The zip may hold the disc folder (`BCUS98124/PS3_GAME/...` and
//! `PS3_DISC.SFB`), `PS3_GAME/` at its root, or update 1.20's folder (`PARAM.SFO` and `USRDIR`),
//! at any depth. Zip64, stored, deflate and deflate64 entries are read (the `zip` crate, pure
//! Rust), one file at a time through a fixed buffer, so memory stays bounded whatever the size.
//!
//! Every entry name is checked before anything is written: an absolute path, a `..` component
//! or a symbolic link entry rejects the whole zip. The disc's files go through the same staging
//! as an ISO ([`game_import::staged`], then [`game_import::commit`]), so a failed or cancelled
//! import leaves the current game as it was.

use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};

use ::zip::result::ZipError;
use ::zip::{CompressionMethod, ZipArchive};

use aphelion_games::{ACIT, Game};

use crate::{Error, Progress, Result, game_import, invalid, update};

/// What a zip holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// A disc dump: the folder holding `PS3_GAME`.
    Disc,
    /// Update 1.20 as the PS3 installs it: `PARAM.SFO` and `USRDIR`.
    Update,
}

/// The zip holds a whole disc image, which has to be unpacked first.
#[must_use]
pub fn holds_image(file: &Path) -> bool {
    File::open(file)
        .ok()
        .and_then(|f| ZipArchive::new(f).ok())
        .is_some_and(|z| {
            z.file_names().flatten().any(|n| {
                Path::new(&*n)
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("iso"))
            })
        })
}

/// Where a disc keeps the PS3 system software.
const SYSTEM: &str = "PS3_UPDATE/PS3UPDAT.PUP";

/// One file to extract: its index in the zip, its path in the output and its size.
struct Item {
    index: usize,
    path: String,
    size: u64,
}

/// An open zip of the game or its update, its layout found and every entry checked.
pub struct GameZip<R: Read + Seek> {
    archive: ZipArchive<R>,
    layout: Layout,
    /// Output paths: `PS3_GAME/...` for a disc, relative to the update folder for an update.
    files: Vec<Item>,
    /// A disc's `PS3_UPDATE/PS3UPDAT.PUP`: read with [`Self::copy_file`], never imported.
    system: Option<Item>,
}

fn zip_error(e: ZipError) -> Error {
    match e {
        ZipError::Io(e) if e.kind() == io::ErrorKind::NotSeekable => invalid(
            "The selected provider cannot seek this zip. Save it to local device storage first.",
        ),
        ZipError::Io(e) => Error::Io(e),
        other => invalid(format!("The zip is damaged or unsupported: {other}")),
    }
}

/// The entry's path split into its parts, or `None` if it is absolute or climbs out with `..`.
/// Both separators count: some Windows tools write `\`.
fn safe_parts(name: &str) -> Option<Vec<&str>> {
    if name.starts_with(['/', '\\']) || name.contains('\0') {
        return None;
    }
    let parts: Vec<&str> = name
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let drive = parts.first().is_some_and(|p| p.ends_with(':'));
    (!drive && !parts.contains(&"..")).then_some(parts)
}

/// `path` lowercased ends with `/tail` or is `tail`; returns the prefix before `tail`.
fn prefix_of<'a>(path: &'a str, tail: &str) -> Option<&'a str> {
    let cut = path.len().checked_sub(tail.len())?;
    let (head, end) = (path.get(..cut)?, path.get(cut..)?);
    (end.eq_ignore_ascii_case(tail) && (head.is_empty() || head.ends_with('/'))).then_some(head)
}

impl<R: Read + Seek> GameZip<R> {
    /// Reads the zip's directory, checks every entry and finds the game in it.
    pub fn open(reader: R) -> Result<Self> {
        let archive = ZipArchive::new(reader).map_err(zip_error)?;
        let mut entries: Vec<(usize, String, u64)> = Vec::new();
        for index in 0..archive.len() {
            let entry = archive.by_index_data(index).map_err(zip_error)?;
            let name = entry.name().map_err(zip_error)?;
            let Some(parts) = safe_parts(&name) else {
                return Err(invalid(format!(
                    "The zip has an unsafe entry ({name}): absolute paths and .. are not allowed."
                )));
            };
            if entry.is_symlink() {
                return Err(invalid(format!(
                    "The zip has a symbolic link ({name}); game zips hold plain files only."
                )));
            }
            // A Mac adds hidden files of its own (`._NAME`, `.DS_Store`); the disc has none.
            let hidden = parts.last().is_none_or(|p| p.starts_with('.'));
            if entry.is_dir() || hidden || parts[0] == "__MACOSX" {
                continue;
            }
            if entry.encrypted() {
                return Err(invalid(
                    "The zip is password-protected; zip it again without a password.",
                ));
            }
            if !matches!(
                entry.compression(),
                CompressionMethod::Stored
                    | CompressionMethod::Deflated
                    | CompressionMethod::Deflate64
            ) {
                return Err(invalid(format!(
                    "The zip uses {} compression for {name}; zip it again with deflate or no compression.",
                    entry.compression()
                )));
            }
            entries.push((index, parts.join("/"), entry.size()));
        }
        let shortest = |tail: &str, ok: &dyn Fn(&str) -> bool| {
            entries
                .iter()
                .filter_map(|(_, p, _)| prefix_of(p, tail))
                .filter(|prefix| ok(prefix))
                .min_by_key(|prefix| prefix.len())
                .map(str::to_owned)
        };
        let (layout, root) = if let Some(root) = shortest("PS3_GAME/PARAM.SFO", &|_| true) {
            (Layout::Disc, format!("{root}PS3_GAME/"))
        } else if let Some(root) = shortest("PARAM.SFO", &|prefix| {
            let usrdir = format!("{prefix}USRDIR/");
            entries.iter().any(|(_, p, _)| {
                p.get(..usrdir.len())
                    .is_some_and(|h| h.eq_ignore_ascii_case(&usrdir))
            })
        }) {
            (Layout::Update, root)
        } else {
            return Err(invalid(
                "This zip has no game in it: no PS3_GAME/PARAM.SFO (a disc dump) and no PARAM.SFO with USRDIR (update 1.20).",
            ));
        };
        let system = root.strip_suffix("PS3_GAME/").and_then(|disc| {
            let want = format!("{disc}{SYSTEM}");
            let (index, _, size) = entries
                .iter()
                .find(|(_, p, _)| p.eq_ignore_ascii_case(&want))?;
            Some(Item {
                index: *index,
                path: SYSTEM.to_owned(),
                size: *size,
            })
        });
        let files = entries
            .into_iter()
            .filter_map(|(index, path, size)| {
                let rest = path.get(root.len()..)?;
                if !path[..root.len()].eq_ignore_ascii_case(&root) {
                    return None;
                }
                let path = match layout {
                    Layout::Disc => format!("PS3_GAME/{rest}"),
                    Layout::Update => rest.to_owned(),
                };
                Some(Item { index, path, size })
            })
            .collect();
        Ok(Self {
            archive,
            layout,
            files,
            system,
        })
    }

    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// The bytes the import writes.
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Up to `max` bytes of the file at output path `path` (empty if there is none).
    fn head(&mut self, path: &str, max: usize) -> Result<Vec<u8>> {
        let Some(item) = self.files.iter().find(|f| f.path == path) else {
            return Ok(Vec::new());
        };
        let file = self.archive.by_index(item.index).map_err(zip_error)?;
        let mut out = Vec::with_capacity(item.size.min(max as u64) as usize);
        file.take(max as u64).read_to_end(&mut out)?;
        Ok(out)
    }

    /// Writes the whole file at output path `path` (any case) to `out`; `false` when the zip has
    /// no such file. Used to rebuild one damaged file without a whole import.
    pub fn copy_file(&mut self, path: &str, out: &mut dyn Write) -> Result<bool> {
        let Some(item) = self
            .files
            .iter()
            .chain(&self.system)
            .find(|f| f.path.eq_ignore_ascii_case(path))
        else {
            return Ok(false);
        };
        let file = self.archive.by_index(item.index).map_err(zip_error)?;
        let written = io::copy(&mut file.take(item.size + 1), out)?;
        if written != item.size {
            return Err(invalid(format!(
                "{} is {written} bytes in the zip, its directory says {}; the zip is damaged.",
                item.path, item.size
            )));
        }
        Ok(true)
    }

    /// Checks the zip's game before anything is copied: `game` with plain headers for a disc,
    /// update 1.20's `PARAM.SFO` for an update.
    pub fn inspect(&mut self, game: &Game) -> Result<()> {
        match self.layout {
            Layout::Disc => {
                let paths: Vec<String> = self.files.iter().map(|f| f.path.clone()).collect();
                let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
                let mut head = |p: &str, n: usize| self.head(p, n);
                if game_import::check_game("zip", game, &paths, &mut head)? {
                    Ok(())
                } else {
                    Err(invalid(
                        "The zip's game headers are unreadable: the files may still be encrypted (dump them decrypted) or damaged.",
                    ))
                }
            }
            Layout::Update => {
                let sfo = self.head("PARAM.SFO", 65536)?;
                update::check_param_sfo(&sfo)
            }
        }
    }

    /// Writes every file into `out` at its output path, each through a `.part` file renamed into
    /// place; a file already there whole (an import carried on) stays. Progress counts bytes over [`Self::total_bytes`]. Returns the bytes written.
    fn extract(&mut self, out: &Path, progress: &mut dyn Progress) -> Result<u64> {
        let total = self.total_bytes();
        let mut buffer = vec![0u8; 1 << 20];
        let mut done = 0u64;
        for item in &self.files {
            if game_import::have(out, &item.path, item.size) {
                done += item.size;
                if !progress.update(&item.path, done, total) {
                    return Err(Error::Cancelled);
                }
                continue;
            }
            let target: PathBuf = item
                .path
                .split('/')
                .fold(out.to_path_buf(), |p, c| p.join(c));
            let parent = target
                .parent()
                .ok_or_else(|| invalid("A zip path has no folder."))?;
            fs::create_dir_all(parent)?;
            let part = parent.join(format!(
                ".zip-import-{}.part",
                target.file_name().unwrap_or_default().to_string_lossy()
            ));
            let result = (|| {
                let mut file = self.archive.by_index(item.index).map_err(zip_error)?;
                let mut output = io::BufWriter::with_capacity(1 << 20, File::create(&part)?);
                let mut written = 0u64;
                loop {
                    let n = file.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    written += n as u64;
                    if written > item.size {
                        return Err(invalid(format!(
                            "{} is larger in the zip than its directory says; the zip is damaged.",
                            item.path
                        )));
                    }
                    output.write_all(&buffer[..n])?;
                    if !progress.update(&item.path, done + written, total) {
                        return Err(Error::Cancelled);
                    }
                }
                if written != item.size {
                    return Err(invalid(format!(
                        "{} is cut short in the zip; the zip is damaged.",
                        item.path
                    )));
                }
                output
                    .into_inner()
                    .map_err(io::IntoInnerError::into_error)?
                    .sync_data()?;
                fs::rename(&part, &target)?;
                Ok(written)
            })();
            match result {
                Ok(n) => done += n,
                Err(e) => {
                    let _ = fs::remove_file(&part);
                    return Err(e);
                }
            }
            if !progress.update(&item.path, done, total) {
                return Err(Error::Cancelled);
            }
        }
        Ok(done)
    }
}

/// Checks a disc zip, then copies its `PS3_GAME` files into the staging folder in `base`, as [`game_import::stage`] does for an ISO. Returns the staged folder (holding
/// `PS3_GAME`) and the bytes copied; the caller validates it and calls [`game_import::commit`], or
/// removes it.
pub fn stage<R: Read + Seek>(
    zip: &mut GameZip<R>,
    game: &Game,
    base: &Path,
    options: &game_import::StageOptions<'_>,
    progress: &mut dyn Progress,
) -> Result<(PathBuf, u64)> {
    if zip.layout != Layout::Disc {
        return Err(invalid(
            "This zip holds update 1.20, not the disc's game; add it as the update.",
        ));
    }
    zip.inspect(game)?;
    let total = zip.total_bytes();
    let files = zip.files.len();
    game_import::staged(base, total, files, options, |stage| {
        zip.extract(stage, progress)
    })
}

/// Checks an update zip, then extracts it into `incoming` (made new; removed again on failure)
/// and validates the result. The caller swaps `incoming` in as the installed update.
pub fn stage_update<R: Read + Seek>(
    zip: &mut GameZip<R>,
    incoming: &Path,
    free_bytes: u64,
    progress: &mut dyn Progress,
) -> Result<u64> {
    if zip.layout != Layout::Update {
        return Err(invalid(
            "This zip holds the disc's game, not update 1.20; import it as the game.",
        ));
    }
    zip.inspect(&ACIT)?;
    let total = zip.total_bytes();
    if total > free_bytes.saturating_sub(256 << 20) {
        return Err(invalid(
            "Not enough free space for the update: it needs its size plus 256 MB.",
        ));
    }
    if fs::symlink_metadata(incoming).is_ok() {
        fs::remove_dir_all(incoming)?;
    }
    fs::create_dir_all(incoming)?;
    let result = zip
        .extract(incoming, progress)
        .and_then(|n| update::validate(incoming).map(|()| n));
    if result.is_err() {
        let _ = fs::remove_dir_all(incoming);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::zip::write::{SimpleFileOptions, ZipWriter};
    use std::io::Cursor;

    fn sfo(fields: &[(&str, &str)]) -> Vec<u8> {
        let (mut keys, mut data, mut index) = (Vec::new(), Vec::new(), Vec::new());
        for (k, v) in fields {
            let (ko, dof) = (keys.len() as u16, data.len() as u32);
            keys.extend_from_slice(k.as_bytes());
            keys.push(0);
            data.extend_from_slice(v.as_bytes());
            data.push(0);
            let len = (v.len() + 1) as u32;
            index.extend_from_slice(&ko.to_le_bytes());
            index.extend_from_slice(&0x0204u16.to_le_bytes());
            index.extend_from_slice(&len.to_le_bytes());
            index.extend_from_slice(&len.to_le_bytes());
            index.extend_from_slice(&dof.to_le_bytes());
        }
        let key_off = (20 + index.len()) as u32;
        let data_off = key_off + keys.len() as u32;
        let mut d = b"\0PSF".to_vec();
        d.extend_from_slice(&0x101u32.to_le_bytes());
        d.extend_from_slice(&key_off.to_le_bytes());
        d.extend_from_slice(&data_off.to_le_bytes());
        d.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        d.extend(index);
        d.extend(keys);
        d.extend(data);
        d
    }

    /// A tiny game: PARAM.SFO, an EBOOT, a packed archive and a built file, under `root`.
    fn game(root: &str) -> Vec<(String, Vec<u8>)> {
        let mut big = b"PSAR".to_vec();
        big.extend((0..200_000u32).map(|i| (i % 251) as u8));
        [
            ("PS3_GAME/PARAM.SFO", sfo(&[("TITLE_ID", "BCUS98124")])),
            ("PS3_GAME/USRDIR/EBOOT.BIN", b"SCE\0rest".to_vec()),
            ("PS3_GAME/USRDIR/packed/game/global.psarc", big),
            ("PS3_GAME/USRDIR/built/a.bin", b"built".to_vec()),
            ("PS3_DISC.SFB", b"sfb".to_vec()),
        ]
        .into_iter()
        .map(|(p, d)| (format!("{root}{p}"), d))
        .collect()
    }

    fn build(files: &[(String, Vec<u8>)]) -> Cursor<Vec<u8>> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        for (i, (name, data)) in files.iter().enumerate() {
            // Alternate stored and deflated entries, as real zips mix them.
            let method = if i % 2 == 0 {
                CompressionMethod::Stored
            } else {
                CompressionMethod::Deflated
            };
            w.start_file(
                name,
                SimpleFileOptions::default().compression_method(method),
            )
            .unwrap();
            w.write_all(data).unwrap();
        }
        Cursor::new(w.finish().unwrap().into_inner())
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aph-zip-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn room() -> game_import::StageOptions<'static> {
        game_import::StageOptions {
            free_bytes: u64::MAX,
            ..Default::default()
        }
    }

    fn import(files: &[(String, Vec<u8>)], name: &str) -> Result<PathBuf> {
        let base = tmp(name);
        let mut zip = GameZip::open(build(files))?;
        let mut calls = 0;
        let (stage, done) = stage(
            &mut zip,
            &ACIT,
            &base,
            &room(),
            &mut |_: &str, d: u64, t: u64| {
                assert!(d <= t);
                calls += 1;
                true
            },
        )?;
        assert_eq!(done, zip.total_bytes());
        assert!(calls > 0);
        game_import::commit(&base, &stage)?;
        Ok(base)
    }

    fn check(base: &Path) {
        let data = fs::read(base.join("PS3_GAME/USRDIR/packed/game/global.psarc")).unwrap();
        assert_eq!(data.len(), 200_004);
        assert_eq!(&data[..4], b"PSAR");
        assert_eq!(
            fs::read(base.join("PS3_GAME/USRDIR/built/a.bin")).unwrap(),
            b"built"
        );
        // Only PS3_GAME is imported, as from an ISO; no staging left behind.
        assert!(!base.join("PS3_DISC.SFB").exists());
        assert!(!base.join("PS3_GAME/USRDIR/._EBOOT.BIN").exists());
        let left: Vec<_> = fs::read_dir(base)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["PS3_GAME"]);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn imports_a_zipped_disc_folder() {
        check(&import(&game("BCUS98124/"), "disc").unwrap());
    }

    #[test]
    fn the_discs_system_software_is_readable_but_not_imported() {
        for root in ["", "BCUS98124/"] {
            let mut files = game(root);
            files.push((format!("{root}PS3_UPDATE/PS3UPDAT.PUP"), b"SCEUF".to_vec()));
            let mut out = Vec::new();
            let mut zip = GameZip::open(build(&files)).unwrap();
            assert!(zip.copy_file(SYSTEM, &mut out).unwrap());
            assert_eq!(out, b"SCEUF");
            check(&import(&files, "system").unwrap());
            let mut without = GameZip::open(build(&game(root))).unwrap();
            assert!(!without.copy_file(SYSTEM, &mut out).unwrap());
        }
    }

    #[test]
    fn imports_ps3_game_at_the_root() {
        check(&import(&game(""), "root").unwrap());
    }

    #[test]
    fn finds_the_game_in_a_nested_folder() {
        let mut files = game("Games/PS3/BCUS98124/");
        files.push(("__MACOSX/Games/._x".into(), b"junk".to_vec()));
        files.push((
            "Games/PS3/BCUS98124/PS3_GAME/USRDIR/._EBOOT.BIN".into(),
            b"junk".to_vec(),
        ));
        files.push(("Games/readme.txt".into(), b"hi".to_vec()));
        check(&import(&files, "nested").unwrap());
    }

    #[test]
    fn rejects_traversal_and_absolute_entries() {
        for bad in [
            "../evil",
            "BCUS98124/../../evil",
            "/etc/evil",
            "C:/evil",
            "a\\..\\..\\evil",
        ] {
            let mut files = game("");
            files.push((bad.into(), b"x".to_vec()));
            let e = GameZip::open(build(&files)).err().unwrap().to_string();
            assert!(e.contains("unsafe entry"), "{bad}: {e}");
        }
    }

    #[test]
    fn rejects_symlink_entries() {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        w.add_symlink("PS3_GAME/link", "/etc", SimpleFileOptions::default())
            .unwrap();
        let zip = Cursor::new(w.finish().unwrap().into_inner());
        let e = GameZip::open(zip).err().unwrap().to_string();
        assert!(e.contains("symbolic link"), "{e}");
    }

    #[test]
    fn rejects_a_zip_without_a_game() {
        let files = vec![("photos/a.jpg".to_string(), b"jpg".to_vec())];
        let e = GameZip::open(build(&files)).err().unwrap().to_string();
        assert!(e.contains("no game"), "{e}");
    }

    #[test]
    fn rejects_another_game_and_leaves_the_current_one() {
        let base = tmp("other");
        fs::create_dir_all(base.join("PS3_GAME")).unwrap();
        fs::write(base.join("PS3_GAME/old"), b"1").unwrap();
        let mut files = game("");
        files[0].1 = sfo(&[("TITLE_ID", "BCES00726")]);
        let mut zip = GameZip::open(build(&files)).unwrap();
        let e = stage(&mut zip, &ACIT, &base, &room(), &mut |_: &str, _, _| true)
            .unwrap_err()
            .to_string();
        assert!(e.contains("BCES00726"), "{e}");
        assert!(base.join("PS3_GAME/old").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_cancel_leaves_the_current_game() {
        let base = tmp("cancel");
        fs::create_dir_all(base.join("PS3_GAME")).unwrap();
        fs::write(base.join("PS3_GAME/old"), b"1").unwrap();
        let mut zip = GameZip::open(build(&game("BCUS98124/"))).unwrap();
        let e = stage(
            &mut zip,
            &ACIT,
            &base,
            &room(),
            &mut |_: &str, d: u64, _| d < 100_000,
        );
        assert!(matches!(e, Err(Error::Cancelled)));
        let left: Vec<_> = fs::read_dir(&base)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["PS3_GAME"]);
        assert!(base.join("PS3_GAME/old").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn stages_an_update_zip() {
        let files = vec![
            (
                "dev_hdd0/game/BCUS98124/PARAM.SFO".to_string(),
                sfo(&[("APP_VER", "01.20"), ("TITLE_ID", "BCUS98124")]),
            ),
            (
                "dev_hdd0/game/BCUS98124/USRDIR/EBOOT.BIN".to_string(),
                b"SCE\0".to_vec(),
            ),
        ];
        let mut zip = GameZip::open(build(&files)).unwrap();
        assert_eq!(zip.layout(), Layout::Update);
        assert!(
            stage(
                &mut zip,
                &ACIT,
                &tmp("upd-disc"),
                &room(),
                &mut |_: &str, _, _| { true }
            )
            .is_err()
        );
        let d = tmp("upd");
        let incoming = d.join("BCUS98124.incoming");
        stage_update(&mut zip, &incoming, u64::MAX, &mut |_: &str, _, _| true).unwrap();
        assert!(incoming.join("USRDIR/EBOOT.BIN").is_file());
        assert!(incoming.join("PARAM.SFO").is_file());
        fs::remove_dir_all(&d).unwrap();
        let _ = fs::remove_dir_all(tmp("upd-disc"));
    }

    #[test]
    fn reads_zip64() {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(true);
        for (name, data) in game("") {
            w.start_file(name, options).unwrap();
            w.write_all(&data).unwrap();
        }
        let mut zip = GameZip::open(Cursor::new(w.finish().unwrap().into_inner())).unwrap();
        zip.inspect(&ACIT).unwrap();
    }
}
