//! A copy of the saves in the player's own cloud storage, for when no other device is on.
//!
//! It is one file, wherever the player's Google Drive, iCloud Drive or Dropbox folder is
//! on a computer, or a document the player picked on a phone (its launcher copies that in and out).
//! It holds a whole store: a device merges it into its own and, when it has something the file
//! lacks, writes the result back. Any order of writes ends the same, and a device whose write was
//! overwritten by another's puts its part back at its next sync. So the storage needs no locks and
//! the player no account with us. A file cut short on its way (a phone that lost its network) is
//! written anew from what the devices have.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use meld::{Heads, Store};

/// The name of the file in the folder the player picks.
pub const NAME: &str = "Aphelion saves.aphsync";

/// What the file starts with, so another file is never read as saves or overwritten.
const HEAD: &[u8] = b"APHSYNC1";

/// More than any store of saves takes.
const MOST: u64 = 256 << 20;

/// In the sync home: the file's path.
const WHERE: &str = "cloud";

/// The cloud copy of the sync home `dir`, if the player set one up.
#[must_use]
pub fn path(dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dir.join(WHERE)).ok()?;
    Some(text.trim())
        .filter(|t| !t.is_empty())
        .map(PathBuf::from)
}

/// Keeps a copy in `file` from now on, or none. The file itself stays where it is.
///
/// # Errors
/// The sync home can't be written, or `file` is there and isn't one of these.
pub fn set(dir: &Path, file: Option<&Path>) -> io::Result<()> {
    let at = dir.join(WHERE);
    let Some(file) = file else {
        return match fs::remove_file(at) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let text = file
        .to_str()
        .ok_or_else(|| io::Error::other("the folder's name can't be written down"))?;
    read(file)?;
    fs::create_dir_all(dir)?;
    fs::write(at, text)
}

/// The store in `file`; an empty one when it is new.
fn read(file: &Path) -> io::Result<Store<Heads>> {
    let bytes = match fs::metadata(file) {
        Ok(m) if m.len() > MOST => return Err(io::Error::other("the cloud copy is too large")),
        Ok(_) => fs::read(file)?,
        // A storage that isn't there (its app is closed, a drive is out) is not an empty one.
        Err(e)
            if e.kind() == io::ErrorKind::NotFound && file.parent().is_some_and(Path::is_dir) =>
        {
            Vec::new()
        }
        Err(e) => return Err(e),
    };
    if HEAD.starts_with(&bytes) {
        return Ok(Store::new());
    }
    let store = bytes
        .strip_prefix(HEAD)
        .ok_or_else(|| io::Error::other("the cloud copy isn't a file of Aphelion's"))?;
    Ok(Store::decode(store).unwrap_or_else(|e| {
        eprintln!("save sync: the cloud copy is damaged and is written anew: {e}");
        Store::new()
    }))
}

/// Merges `file` into `store`, and what it lacks into `file`.
///
/// # Errors
/// The file can't be read or written, or isn't a store. It is left as it is then.
pub fn exchange(file: &Path, store: &Mutex<Store<Heads>>) -> io::Result<()> {
    let theirs = read(file)?;
    let out = {
        let mut ours = store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let new = theirs.missing_from(&ours.summary());
        ours.absorb(&new);
        let lacks = !ours.missing_from(&theirs.summary()).is_empty();
        let out = lacks.then(|| ours.encode());
        drop(ours);
        out
    };
    let Some(out) = out.filter(|b| !b.is_empty()) else {
        return Ok(());
    };
    // Whole or not at all, for the storage's own uploader too.
    let mut name = file.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = file.with_file_name(name);
    fs::write(&tmp, [HEAD, out.as_slice()].concat())
        .and_then(|()| fs::rename(&tmp, file))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use meld::Stamp;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("savesync-cloud-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(s: &Mutex<Store<Heads>>, key: &str, content: &str, device: &str) {
        let mut s = s.lock().unwrap();
        let mut item = s.items.get(key).cloned().unwrap_or_default();
        item.write(content.into(), Stamp::now(device));
        s.items.insert(key.to_owned(), item);
    }

    fn has(s: &Mutex<Store<Heads>>, key: &str) -> Vec<String> {
        s.lock().unwrap().get(key).map_or_default(|h| {
            h.contents()
                .into_iter()
                .map(|c| String::from_utf8_lossy(c).into_owned())
                .collect()
        })
    }

    #[test]
    fn devices_that_are_never_on_together_get_each_others_saves() {
        let d = scratch("apart");
        let file = d.join(NAME);
        let (pc, phone) = (Mutex::default(), Mutex::default());
        write(&pc, "A", "pc", "pc");
        exchange(&file, &pc).unwrap();
        write(&phone, "B", "phone", "phone");
        exchange(&file, &phone).unwrap();
        assert_eq!(has(&phone, "A"), ["pc"]);
        exchange(&file, &pc).unwrap();
        assert_eq!(has(&pc, "B"), ["phone"]);
        // Nothing new: the file isn't uploaded again.
        let was = fs::metadata(&file).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        exchange(&file, &phone).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), was);
        assert_eq!(
            fs::read_dir(&d).unwrap().count(),
            1,
            "nothing left beside it"
        );
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_write_another_device_overwrote_comes_back() {
        let d = scratch("over");
        let file = d.join(NAME);
        let (pc, phone) = (Mutex::default(), Mutex::default());
        write(&pc, "A", "pc", "pc");
        exchange(&file, &pc).unwrap();
        let before = fs::read(&file).unwrap();
        write(&phone, "A", "phone", "phone");
        exchange(&file, &phone).unwrap();
        // The storage kept the older upload.
        fs::write(&file, before).unwrap();
        exchange(&file, &phone).unwrap();
        exchange(&file, &pc).unwrap();
        let mut both = has(&pc, "A");
        both.sort();
        assert_eq!(both, ["pc", "phone"], "neither save is lost");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_copy_cut_short_is_written_anew() {
        let d = scratch("short");
        let file = d.join(NAME);
        let (pc, phone) = (Mutex::default(), Mutex::default());
        write(&pc, "A", "pc", "pc");
        exchange(&file, &pc).unwrap();
        let whole = fs::read(&file).unwrap();
        for n in [
            3,
            HEAD.len(),
            HEAD.len() + 1,
            whole.len() / 2,
            whole.len() - 1,
        ] {
            fs::write(&file, &whole[..n]).unwrap();
            exchange(&file, &pc).unwrap();
            assert_eq!(fs::read(&file).unwrap(), whole, "cut to {n}");
        }
        exchange(&file, &phone).unwrap();
        assert_eq!(has(&phone, "A"), ["pc"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn only_a_file_of_ours_is_read_or_written() {
        let d = scratch("other");
        let home = d.join("sync");
        let file = d.join("Letter.txt");
        fs::write(&file, "Dear all").unwrap();
        assert!(set(&home, Some(&file)).is_err());
        assert_eq!(path(&home), None);
        let pc = Mutex::default();
        write(&pc, "A", "pc", "pc");
        assert!(exchange(&file, &pc).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "Dear all");
        // The storage's folder is gone: not reached, rather than empty.
        assert!(exchange(&d.join("gone").join(NAME), &pc).is_err());
        // A document a phone has just made is empty.
        let new = d.join(NAME);
        fs::write(&new, "").unwrap();
        set(&home, Some(&new)).unwrap();
        assert_eq!(path(&home), Some(new.clone()));
        exchange(&new, &pc).unwrap();
        assert!(fs::metadata(&new).unwrap().len() > 8);
        set(&home, None).unwrap();
        set(&home, None).unwrap();
        assert_eq!(path(&home), None);
        assert!(new.exists(), "the copy stays");
        fs::remove_dir_all(&d).unwrap();
    }
}
