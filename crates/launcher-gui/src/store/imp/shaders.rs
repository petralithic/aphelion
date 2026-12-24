//! Shader caches (data/cache). Each build ships the caches it was played with:
//! shadercache.bin ("RSXSPV01", then records { u64 k1, u64 k2, u32 words, u32 words ^
//! 0x5350565A, u32 spirv[words] }) and pipelinelist.bin ("RSXPLS01", u32 record size, u32 0,
//! then records of that size). A build's entries are merged in once, tracked separately for the
//! disc and update variants. pipelinecache.bin is the graphics driver's own: copied only when
//! there is none. The shader prepare (Windows) writes shaders.state, shaders.stamp and
//! shaders.progress beside them.

use super::{CACHE_FILES, atoi};
use crate::store::{BuildInfo, ShaderStatus, Store};
use crate::util::{read_text, trim, write_text_atomic};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

const SPV_MAGIC: &[u8; 8] = b"RSXSPV01";
const PLIST_MAGIC: &[u8; 8] = b"RSXPLS01";

struct SpvRec {
    a: u64,
    b: u64,
    off: u64,
    n: u32,
}

/// The whole records of a shader cache, as the game reads it (it stops at the first bad one),
/// and where the last one ends. None: not a shader cache.
#[allow(clippy::many_single_char_names)] // the record's fields
fn spv_records(p: &Path) -> Option<(Vec<SpvRec>, u64)> {
    let mut f = File::open(p).ok()?;
    let size = f.metadata().ok()?.len();
    let mut m = [0u8; 8];
    f.read_exact(&mut m).ok()?;
    if &m != SPV_MAGIC {
        return None;
    }
    let mut out = Vec::new();
    let mut off = 8u64;
    let mut h = [0u8; 24];
    while off + 24 <= size && f.read_exact(&mut h).is_ok() {
        let a = u64::from_le_bytes(h[0..8].try_into().ok()?);
        let b = u64::from_le_bytes(h[8..16].try_into().ok()?);
        let n = u32::from_le_bytes(h[16..20].try_into().ok()?);
        let check = u32::from_le_bytes(h[20..24].try_into().ok()?);
        if check != (n ^ 0x5350_565A)
            || n == 0
            || n > (64 << 20) / 4
            || off + 24 + u64::from(n) * 4 > size
        {
            break;
        }
        out.push(SpvRec { a, b, off, n });
        off += 24 + u64::from(n) * 4;
        if f.seek(SeekFrom::Start(off)).is_err() {
            break;
        }
    }
    Some((out, off))
}

fn truncate(p: &Path, len: u64) -> bool {
    OpenOptions::new()
        .write(true)
        .open(p)
        .and_then(|f| f.set_len(len))
        .is_ok()
}

/// The records of `from` that `to` lacks, appended to it. False: nothing could be merged.
pub fn merge_shader_cache(from: &Path, to: &Path) -> bool {
    let Some((src, _)) = spv_records(from) else {
        return false;
    };
    let Some((dst, dst_end)) = spv_records(to) else {
        return fs::copy(from, to).is_ok();
    };
    // A torn tail (the game killed mid-write) would hide everything after it: cut it first.
    if fs::metadata(to).map_or(0, |m| m.len()) != dst_end && !truncate(to, dst_end) {
        return false;
    }
    let mut have: HashSet<(u64, u64)> = dst.iter().map(|r| (r.a, r.b)).collect();
    let (Ok(mut input), Ok(mut out)) = (File::open(from), OpenOptions::new().append(true).open(to))
    else {
        return false;
    };
    let mut buf = Vec::new();
    for r in &src {
        if !have.insert((r.a, r.b)) {
            continue;
        }
        buf.resize(24 + r.n as usize * 4, 0);
        if input.seek(SeekFrom::Start(r.off)).is_err()
            || input.read_exact(&mut buf).is_err()
            || out.write_all(&buf).is_err()
        {
            return false;
        }
    }
    out.flush().is_ok()
}

fn plist_rec_size(t: &[u8]) -> usize {
    if t.len() < 16 || !t.starts_with(PLIST_MAGIC) {
        return 0;
    }
    u32::from_le_bytes([t[8], t[9], t[10], t[11]]) as usize
}

/// The pipeline variants of `from` that `to` lacks, appended to it.
pub fn merge_pipeline_list(from: &Path, to: &Path) -> bool {
    let s = super::read_bytes(from, 1 << 28);
    let d = super::read_bytes(to, 1 << 28);
    let rs = plist_rec_size(&s);
    if rs == 0 {
        return false;
    }
    // Another record layout: the game would start a new list over this one anyway.
    if plist_rec_size(&d) != rs {
        return fs::copy(from, to).is_ok();
    }
    let whole = (d.len() - 16) / rs;
    if 16 + whole * rs != d.len() && !truncate(to, (16 + whole * rs) as u64) {
        return false; // a torn tail
    }
    let mut have: HashSet<&[u8]> = (0..whole)
        .map(|i| &d[16 + i * rs..16 + (i + 1) * rs])
        .collect();
    let Ok(mut out) = OpenOptions::new().append(true).open(to) else {
        return false;
    };
    let mut i = 0;
    while 16 + (i + 1) * rs <= s.len() {
        let r = &s[16 + i * rs..16 + (i + 1) * rs];
        if have.insert(r) && out.write_all(r).is_err() {
            return false;
        }
        i += 1;
    }
    out.flush().is_ok()
}

fn key_values(p: &Path) -> BTreeMap<String, String> {
    read_text(p, 1 << 16)
        .split('\n')
        .filter_map(|line| {
            let eq = line.find('=').filter(|&e| e > 0)?;
            Some((
                trim(&line[..eq]).to_string(),
                trim(&line[eq + 1..]).to_string(),
            ))
        })
        .collect()
}

impl Store {
    /// The build's shader and pipeline caches into data/cache: copied when there are none,
    /// else merged in once per build (launch does this).
    pub fn seed_caches(&self, b: &BuildInfo) {
        let mark = self.cache().join(if b.update120 {
            "seeded-u120.txt"
        } else {
            "seeded-disc.txt"
        });
        let merged = atoi(trim(&read_text(&mark, 64))) == b.version;
        let mut ok = true;
        let mut found_seed = false;
        for cf in CACHE_FILES {
            let (from, to) = (b.dir.join(cf), self.cache().join(cf));
            if !from.exists() {
                continue;
            }
            found_seed = true;
            if !to.exists() {
                ok = fs::copy(&from, &to).is_ok() && ok;
                continue;
            }
            if merged {
                continue;
            }
            if cf == "shadercache.bin" {
                ok = merge_shader_cache(&from, &to) && ok;
            } else if cf == "pipelinelist.bin" {
                ok = merge_pipeline_list(&from, &to) && ok;
            }
        }
        if !merged && found_seed && ok {
            write_text_atomic(&mark, &format!("{}\r\n", b.version));
        }
    }

    /// The pipeline variants recorded in pipelinelist.bin.
    pub fn shader_variants(&self) -> usize {
        let p = self.cache().join("pipelinelist.bin");
        let size = fs::metadata(&p).map_or(0, |m| m.len());
        let h = super::read_bytes(&p, 16);
        if size < 16 || h.len() < 16 || !h.starts_with(PLIST_MAGIC) {
            return 0;
        }
        let rec = u64::from(u32::from_le_bytes([h[8], h[9], h[10], h[11]]));
        (size - 16).checked_div(rec).unwrap_or(0) as usize
    }

    /// shaders.stamp: each prepare's build and driver, and its counts.
    pub fn shader_stamp(&self) -> BTreeMap<String, String> {
        key_values(&self.cache().join("shaders.stamp"))
    }

    /// shaders.state: what the game found at its last start (cache ok / empty / refused,
    /// the graphics driver).
    pub fn shader_state(&self) -> BTreeMap<String, String> {
        key_values(&self.cache().join("shaders.state"))
    }

    /// The build selected for Play.
    pub fn shader_build_tag(&self) -> String {
        let title_id = self.game().title_id;
        self.build_for_id(self.plays_update_for(&title_id), &title_id)
            .shader_tag()
    }

    pub fn shader_status(&self) -> ShaderStatus {
        if self.shader_variants() == 0 {
            return ShaderStatus::None;
        }
        let (stamp, state) = (self.shader_stamp(), self.shader_state());
        if stamp.is_empty() {
            return ShaderStatus::Never;
        }
        let refused = state.get("cache").is_some_and(|c| c == "refused");
        let driver_changed = state
            .get("driver")
            .is_some_and(|d| stamp.get("driver") != Some(d));
        if refused || driver_changed {
            return ShaderStatus::Driver;
        }
        if stamp.get("build") != Some(&self.shader_build_tag()) {
            return ShaderStatus::Build;
        }
        ShaderStatus::Ready
    }

    /// The prepare's "state done total failed absent" (state 0 starting, 1 reading, 2 building,
    /// 3 done, 4 failed, 5 updating shader text); None before it writes one.
    pub fn shader_progress(&self) -> Option<[i32; 5]> {
        let t = read_text(&self.cache().join("shaders.progress"), 256);
        let mut out = [0i32; 5];
        let mut it = t.split_whitespace();
        for v in &mut out {
            *v = it.next()?.parse().ok()?;
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spv(recs: &[(u64, u64, &[u32])]) -> Vec<u8> {
        let mut d = SPV_MAGIC.to_vec();
        for (a, b, words) in recs {
            let n = words.len() as u32;
            d.extend_from_slice(&a.to_le_bytes());
            d.extend_from_slice(&b.to_le_bytes());
            d.extend_from_slice(&n.to_le_bytes());
            d.extend_from_slice(&(n ^ 0x5350_565A).to_le_bytes());
            for w in *words {
                d.extend_from_slice(&w.to_le_bytes());
            }
        }
        d
    }

    fn plist(rs: u32, recs: &[&[u8]]) -> Vec<u8> {
        let mut d = PLIST_MAGIC.to_vec();
        d.extend_from_slice(&rs.to_le_bytes());
        d.extend_from_slice(&0u32.to_le_bytes());
        for r in recs {
            d.extend_from_slice(r);
        }
        d
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let t = std::env::temp_dir().join(format!("aph-shader-{name}-{}", std::process::id()));
        fs::create_dir_all(&t).unwrap();
        t
    }

    #[test]
    fn shader_cache_merge_adds_only_missing_records_and_cuts_a_torn_tail() {
        let t = dir("spv");
        let (from, to) = (t.join("from.bin"), t.join("to.bin"));
        fs::write(&from, spv(&[(1, 1, &[7]), (2, 2, &[8, 9])])).unwrap();
        let mut torn = spv(&[(1, 1, &[7])]);
        torn.extend_from_slice(&[0xAA; 10]);
        fs::write(&to, torn).unwrap();
        assert!(merge_shader_cache(&from, &to));
        assert_eq!(
            fs::read(&to).unwrap(),
            spv(&[(1, 1, &[7]), (2, 2, &[8, 9])])
        );
        assert!(merge_shader_cache(&from, &to));
        assert_eq!(spv_records(&to).unwrap().0.len(), 2);
        fs::write(&from, b"nope").unwrap();
        assert!(!merge_shader_cache(&from, &to));
        fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn pipeline_list_merge_dedups_records() {
        let t = dir("pls");
        let (from, to) = (t.join("from.bin"), t.join("to.bin"));
        fs::write(&from, plist(2, &[b"ab", b"cd", b"ab"])).unwrap();
        let mut torn = plist(2, &[b"cd"]);
        torn.push(b'x');
        fs::write(&to, torn).unwrap();
        assert!(merge_pipeline_list(&from, &to));
        assert_eq!(fs::read(&to).unwrap(), plist(2, &[b"cd", b"ab"]));
        // Another record size: replaced by the build's list.
        fs::write(&to, plist(3, &[b"xyz"])).unwrap();
        assert!(merge_pipeline_list(&from, &to));
        assert_eq!(fs::read(&to).unwrap(), fs::read(&from).unwrap());
        fs::remove_dir_all(&t).unwrap();
    }
}
