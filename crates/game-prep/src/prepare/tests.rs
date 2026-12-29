//! Made-up files under made-up keys, sealed here the way the wiki pages describe.

#![allow(clippy::cast_possible_truncation, clippy::format_collect)]

use super::*;
use crate::scratch;
use aes::cipher::KeyInit as _;
use aes::{Aes128, Aes256};
use cbc::cipher::block_padding::NoPadding;
use cbc::cipher::{BlockModeEncrypt, KeyIvInit as _, StreamCipher as _};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use hmac::{Hmac, Mac as _};
use std::io::Write as _;

/// The real files, by hand only: `APH_PREP_PKG` is update 1.20's package, `APH_PREP_PUP` a
/// `PS3UPDAT.PUP`, and `APH_PREP_LOCKED` and `APH_PREP_UNLOCKED` that version's library hashes.
/// It asks for the key text the way the launcher does, and never writes it anywhere.
#[test]
#[ignore = "needs the player's own files and the network"]
fn the_real_update() {
    let keys = crate::keys::fetch(&mut |_| true).unwrap();
    let d = scratch("real-update");
    // As the player adds it.
    let theirs = std::env::var("APH_PREP_PKG").unwrap();
    let what = crate::download::UPDATE_120;
    crate::download::given(&what, &mut File::open(theirs).unwrap(), &d).unwrap();

    let started = std::time::Instant::now();
    update(&d.join(what.name), &keys, &d, &mut |_, _, _| true).unwrap();
    for (name, hash) in expected::UPDATE_FILES {
        assert!(crate::is(&d.join(name), hash), "{name}");
        println!("{name} {hash}");
    }
    assert!(crate::is(&d.join("USRDIR/EBOOT.elf"), expected::PROGRAM));
    println!("USRDIR/EBOOT.elf {}", expected::PROGRAM);
    // What it installs is enough too.
    fs::remove_file(d.join("USRDIR/EBOOT.elf")).unwrap();
    assert!(is_installed(&d));
    installed(&d, &keys, &d.join("again"), &mut |_, _, _| true).unwrap();
    assert!(crate::is(
        &d.join("again/USRDIR/EBOOT.elf"),
        expected::PROGRAM
    ));
    println!("update: {:?}", started.elapsed());
    fs::remove_dir_all(d).unwrap();
}

#[test]
#[ignore = "needs the player's own files and the network"]
fn the_real_library() {
    let keys = crate::keys::fetch(&mut |_| true).unwrap();
    let var = |name| std::env::var(name).unwrap();
    let d = scratch("real-library");
    let started = std::time::Instant::now();
    let pup = PathBuf::from(var("APH_PREP_PUP"));
    let hashes = [var("APH_PREP_LOCKED"), var("APH_PREP_UNLOCKED")];
    let mut ticks = 0;
    let made = library_like(
        &pup,
        &keys,
        &d,
        &mut |_, _, _| {
            ticks += 1;
            true
        },
        [&hashes[0], &hashes[1]],
    )
    .unwrap();
    assert!(crate::is(&made, &hashes[1]));
    println!("libsre.prx {}", hashes[1]);
    println!("library: {:?}, {ticks} ticks", started.elapsed());
    fs::remove_dir_all(d).unwrap();
}

/// A small random generator, the same on every run.
struct Dice(u64);
impl Dice {
    fn roll(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.roll() % n as u64) as usize
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.roll() as u8).collect()
    }
    /// Changes a few bytes, or cuts the end off.
    fn damage(&mut self, data: &mut Vec<u8>) {
        if self.below(8) == 0 {
            data.truncate(self.below(data.len()));
            return;
        }
        for _ in 0..=self.below(4) {
            let at = self.below(data.len());
            data[at] = match self.below(4) {
                0 => 0,
                1 => 0xff,
                2 => data[at] ^ (1 << self.below(8)),
                _ => self.roll() as u8,
            };
        }
    }
}

type Mangle<'a> = &'a mut dyn FnMut(&mut Vec<u8>);

struct MadeUp {
    package: [u8; 16],
    system: ([u8; 32], [u8; 16]),
    licence: [u8; 16],
    under: [u8; 16],
    application: ([u8; 32], [u8; 16]),
    network: ([u8; 32], [u8; 16]),
}

impl MadeUp {
    fn new() -> Self {
        let mut dice = Dice(0x5eed);
        let mut pair = || {
            (
                dice.bytes(32).try_into().unwrap(),
                dice.bytes(16).try_into().unwrap(),
            )
        };
        let (system, application, network) = (pair(), pair(), pair());
        let mut one = || dice.bytes(16).try_into().unwrap();
        Self {
            package: one(),
            licence: one(),
            under: one(),
            system,
            application,
            network,
        }
    }

    /// The two files, in the layout of the real ones.
    fn constants(&self) -> String {
        let array = |name: &str, bytes: &[u8]| {
            let rows: String = bytes
                .chunks(8)
                .map(|row| {
                    let row: Vec<String> = row.iter().map(|b| format!("0x{b:02X}")).collect();
                    format!("\t{}, // a note, 0x99\n", row.join(", "))
                })
                .collect();
            format!(
                "constexpr u8 {name}[0x{:X}] = {{\n{rows}}};\n\n",
                bytes.len()
            )
        };
        [
            array("PKG_AES_KEY_IDU", &[7; 16]),
            array("OLD_PKG_AES_KEY", &[8; 16]),
            array("PKG_AES_KEY", &self.package),
            array("SCEPKG_ERK", &self.system.0),
            array("SCEPKG_RIV", &self.system.1),
            array("NP_KLIC_FREE", &self.licence),
            array("NP_KLIC_KEY", &self.under),
        ]
        .concat()
    }

    fn revisions(&self) -> String {
        let entry = |kind: &str, revision: u16, (key, iv): &([u8; 32], [u8; 16])| {
            format!(
                "\tsk_arr.emplace_back(0x0000000000000000, 0x0000000000000000, 0x{revision:04X}, {kind},\n\t\t\"{}\",\n\t\t\"{}\",\n\t\t\"00\",\n\t\t\"00\",\n\t\t0x20);\n\n",
                hex(key).to_uppercase(),
                hex(iv),
            )
        };
        (0..=4)
            .map(|r| entry("KEY_APP", r, &self.application))
            .chain([
                entry("KEY_LV2", 1, &([9; 32], [9; 16])),
                entry("KEY_NPDRM", 1, &self.network),
            ])
            .collect()
    }

    fn text(&self) -> String {
        self.constants() + &self.revisions()
    }

    fn pkg(&self, files: &[(&str, Vec<u8>)], mangle: Mangle<'_>) -> Vec<u8> {
        let mut data = vec![0; files.len() * 32];
        for (n, (name, bytes)) in files.iter().enumerate() {
            let name_at = data.len();
            data.extend(name.as_bytes());
            data.resize(data.len().next_multiple_of(16), 0);
            let row = [
                (name_at as u64) << 32 | name.len() as u64,
                data.len() as u64,
                bytes.len() as u64,
                0x8000_0003 << 32,
            ];
            data.extend(bytes);
            data.resize(data.len().next_multiple_of(16), 0);
            let row: Vec<u8> = row.iter().flat_map(|v| v.to_be_bytes()).collect();
            data[n * 32..][..32].copy_from_slice(&row);
        }
        mangle(&mut data);
        let start = [0xff; 16];
        ctr::Ctr128BE::<Aes128>::new(&self.package.into(), &start.into())
            .apply_keystream(&mut data);
        let mut out = b"\x7fPKG\x80\0\0\x01".to_vec();
        out.resize(0x14, 0);
        out.extend((files.len() as u32).to_be_bytes());
        out.extend((0xc0 + data.len() as u64).to_be_bytes());
        out.extend(0xc0u64.to_be_bytes());
        out.extend((data.len() as u64).to_be_bytes());
        out.resize(0x70, 0);
        out.extend(start);
        out.resize(0xc0, 0);
        out.extend(data);
        out
    }

    /// A Certified File; `parts` are (kind, id, bytes, compressed), `extended` what lies between
    /// its header and its root header.
    fn seal(
        &self,
        (category, revision): (u16, u16),
        pair: &([u8; 32], [u8; 16]),
        licensed: bool,
        extended: &[u8],
        parts: &[(u32, u32, Vec<u8>, bool)],
        mangle: Mangle<'_>,
    ) -> Vec<u8> {
        let (key, iv) = ([0x31; 16], [0x32; 16]);
        let stream = |key: &[u8], iv: &[u8], data: &mut [u8]| {
            let mut c = ctr::Ctr128BE::<Aes128>::new_from_slices(key, iv).unwrap();
            c.apply_keystream(data);
        };
        let mut body = vec![0; 0x20];
        body[12..16].copy_from_slice(&(parts.len() as u32).to_be_bytes());
        body[16..20].copy_from_slice(&(parts.len() as u32 * 8).to_be_bytes());
        let first = 0x20 + extended.len() + 0x40 + 0x20 + parts.len() * (0x30 + 0x80);
        let (mut data, mut attributes) = (Vec::new(), Vec::new());
        for (n, (kind, id, bytes, compressed)) in parts.iter().enumerate() {
            let mut stored = if *compressed {
                zlib(bytes)
            } else {
                bytes.clone()
            };
            let mark = n as u8;
            let mut mac = <Hmac<sha1::Sha1>>::new_from_slice(&[mark; 64]).unwrap();
            mac.update(&stored);
            attributes.extend(mac.finalize().into_bytes());
            attributes.extend([0; 12]);
            attributes.extend([mark; 64]);
            attributes.extend([mark ^ 0x41; 16]);
            attributes.extend([mark ^ 0x42; 16]);
            stream(&[mark ^ 0x41; 16], &[mark ^ 0x42; 16], &mut stored);
            body.extend(((first + data.len()) as u64).to_be_bytes());
            body.extend((stored.len() as u64).to_be_bytes());
            let at = n as u32 * 8;
            let packing = if *compressed { 2 } else { 1 };
            for v in [*kind, *id, 2, at, 3, at + 6, at + 7, packing] {
                body.extend(v.to_be_bytes());
            }
            data.extend(stored);
        }
        body.extend(attributes);
        let size = body.len();
        mangle(&mut body);
        body.resize(size, 0);
        stream(&key, &iv, &mut body);

        let mut root = [key, [0; 16], iv, [0; 16]].concat();
        cbc::Encryptor::<Aes256>::new(&pair.0.into(), &pair.1.into())
            .encrypt_padded::<NoPadding>(&mut root, 64)
            .unwrap();
        if licensed {
            let mut layer = self.licence.into();
            aes::cipher::BlockCipherDecrypt::decrypt_block(
                &Aes128::new(&self.under.into()),
                &mut layer,
            );
            cbc::Encryptor::<Aes128>::new(&layer, &[0; 16].into())
                .encrypt_padded::<NoPadding>(&mut root, 64)
                .unwrap();
        }
        let mut out = b"SCE\0\0\0\0\x02".to_vec();
        out.extend(revision.to_be_bytes());
        out.extend(category.to_be_bytes());
        out.extend((extended.len() as u32).to_be_bytes());
        out.extend((first as u64).to_be_bytes());
        out.extend((data.len() as u64).to_be_bytes());
        out.extend(extended);
        out.extend(root);
        out.extend(body);
        assert_eq!(out.len(), first);
        out.extend(data);
        out
    }

    /// A signed program around [`plain_elf`].
    fn program(&self, network: Option<u32>, mangle: Mangle<'_>) -> Vec<u8> {
        let elf = plain_elf();
        let mut extended = vec![0; 0x50];
        for (n, at) in [3u64, 0x70, 0x90, 0xd0, 0x140, 0, 0, 0x180, 0xa0]
            .iter()
            .enumerate()
        {
            extended[n * 8..][..8].copy_from_slice(&at.to_be_bytes());
        }
        extended.resize(0x70, 0);
        extended[0x5f] = if network.is_some() { 8 } else { 4 };
        extended.extend(&elf[..0x40 + 0x70]);
        extended.extend(&elf[elf.len() - 0x40..]);
        // Two supplemental headers, the licence in the second.
        let mut extras = vec![0; 0xa0];
        extras[3] = 1;
        extras[7] = 0x10;
        extras[15] = 1;
        extras[0x13] = 3;
        extras[0x17] = 0x90;
        extras[0x20..0x24].copy_from_slice(b"NPD\0");
        extras[0x2b] = network.unwrap_or(0) as u8;
        extended.extend(extras);
        let pair = if network.is_some() {
            &self.network
        } else {
            &self.application
        };
        let parts = [
            (2, 0, elf[0x100..0x500].to_vec(), true),
            (2, 1, elf[0x600..0x700].to_vec(), false),
            (3, 1, vec![1; 16], false),
        ];
        self.seal((1, 1), pair, network.is_some(), &extended, &parts, mangle)
    }

    fn system_software(&self, library: &[u8], mangle: Mangle<'_>) -> Vec<u8> {
        let mut files = |list: &[(&str, &[u8])]| {
            let mut plain = tar(list);
            mangle(&mut plain);
            let headers = |id| (2, id, vec![0; 0x40], false);
            let parts = [headers(1), headers(2), (2, 3, plain, true)];
            self.seal((3, 0), &self.system, false, &[], &parts, &mut |_| {})
        };
        let one = files(&[("dev_flash/", b""), ("dev_flash/a", b"something else")]);
        let two = files(&[
            ("dev_flash/sys/external/libother.sprx", &[5; 700]),
            ("dev_flash/sys/external/libsre.sprx", library),
        ]);
        let all = tar(&[
            ("CORE_OS_PACKAGE.pkg", b"not looked at"),
            ("dev_flash3_024.tar.aa.2009", b"nor this"),
            ("dev_flash_000.tar.aa.2009", &one),
            ("dev_flash_010.tar.aa.2009", &two),
        ]);
        let mut out = b"SCEUF\0\0\x01".to_vec();
        out.resize(0x18, 0);
        for v in [2, 0x70, all.len() as u64 + 5] {
            out.extend(u64::to_be_bytes(v));
        }
        for v in [0x100, 0x70, 5, 0, 0x300, 0x75, all.len() as u64, 0] {
            out.extend(u64::to_be_bytes(v));
        }
        out.extend(b"3.01\n");
        out.extend(all);
        out
    }
}

fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::fast());
    z.write_all(bytes).unwrap();
    z.finish().unwrap()
}

fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, bytes) in files {
        let mut header = [0; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[124..135].copy_from_slice(format!("{:011o}", bytes.len()).as_bytes());
        out.extend(header);
        out.extend(*bytes);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
}

/// Two segments with a gap between them, and one section header at the end.
fn plain_elf() -> Vec<u8> {
    let mut elf = vec![0; 0x740];
    elf[..6].copy_from_slice(b"\x7fELF\x02\x02");
    elf[0x27] = 0x40;
    elf[0x2e..0x30].copy_from_slice(&[7, 0]);
    for (at, v) in [(0x36, 0x38), (0x38, 2), (0x3a, 0x40), (0x3c, 1)] {
        elf[at + 1] = v;
    }
    for (n, at, size) in [(0, 0x100u64, 0x400u64), (1, 0x600, 0x100)] {
        elf[0x40 + n * 0x38 + 8..][..8].copy_from_slice(&at.to_be_bytes());
        elf[0x40 + n * 0x38 + 0x20..][..8].copy_from_slice(&size.to_be_bytes());
        for (i, b) in elf[at as usize..][..size as usize].iter_mut().enumerate() {
            *b = (i % 251) as u8 ^ n as u8;
        }
    }
    elf[0x700..].fill(0x77);
    elf
}

fn with<T>(run: impl FnOnce(&mut Progress<'_, '_>) -> T) -> T {
    run(&mut Progress {
        step: Step::UnlockUpdate,
        done: 0,
        total: 1 << 20,
        tick: &mut |_, _, _| true,
    })
}

fn as_file(d: &Path, bytes: &[u8]) -> PathBuf {
    let path = d.join("PS3UPDAT.PUP");
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn keys_are_found_by_name_and_revision() {
    let made = MadeUp::new();
    let text = made.text();
    assert!(has_keys(&text));
    assert!(has_constants(&made.constants()) && !has_revisions(&made.constants()));
    assert!(has_revisions(&made.revisions()) && !has_constants(&made.revisions()));
    assert_eq!(*keys::package(&text).unwrap(), made.package);
    let pair = keys::program(&text, keys::Kind::Network, 1).unwrap();
    assert!(*pair.key == made.network.0 && *pair.iv == made.network.1);
    assert!(keys::program(&text, keys::Kind::Network, 2).is_none());
    for (from, to) in [
        ("PKG_AES_KEY[0x10] = {\n", "PKG_AES_KEY[0x10] = {\n0x01,\n"),
        (
            "PKG_AES_KEY[0x10] = {\n\t0x",
            "PKG_AES_KEY[0x10] = {\n\t0x+",
        ),
        ("PKG_AES_KEY[0x10] = {", "PKG_AES_KEY[0x10];"),
        ("KEY_NPDRM,\n\t\t\"", "KEY_NPDRM,\n\t\t\"00"),
        ("0x0001, KEY_APP", "0x0001, KEY_NEW"),
    ] {
        assert!(!has_keys(&text.replace(from, to)), "{from:?} to {to:?}");
    }
    assert!(!has_keys("") && !has_keys("PKG_AES_KEY[") && !has_keys("é PKG_AES_KEY[é"));
}

#[test]
fn a_package_gives_only_what_was_asked_for() {
    let made = MadeUp::new();
    let text = made.text();
    let list = [
        ("USRDIR", vec![]),
        ("../outside", b"no".to_vec()),
        ("USRDIR/EBOOT.BIN", vec![3; 5000]),
        ("PARAM.SFO", b"sfo".to_vec()),
    ];
    let pkg = made.pkg(&list, &mut |_| {});
    let get = |pkg: &[u8], names: &[&str]| with(|p| package::files(pkg, names, &text, p));
    assert_eq!(
        get(&pkg, &["PARAM.SFO", "USRDIR/EBOOT.BIN"]).unwrap(),
        [b"sfo".to_vec(), vec![3; 5000]]
    );
    assert!(get(&pkg, &["ICON0.PNG"]).is_err());
    let twice = [list[3].clone(), list[3].clone()];
    assert!(get(&made.pkg(&twice, &mut |_| {}), &["PARAM.SFO"]).is_err());
}

#[test]
fn a_program_comes_back_whole() {
    let made = MadeUp::new();
    let text = made.text();
    let elf = |file: &[u8], text: &str| with(|p| program::elf(file, text, p));
    for network in [None, Some(3)] {
        let file = made.program(network, &mut |_| {});
        assert!(elf(&file, &text).unwrap() == plain_elf(), "{network:?}");
        // One changed byte of a segment fails its signature.
        let mut bad = file.clone();
        *bad.last_mut().unwrap() ^= 1;
        let last = elf(&bad, &text);
        assert!(last.is_ok(), "the last segment isn't part of the program");
        let at = bad.len() - 100;
        bad[at] ^= 1;
        assert!(elf(&bad, &text).is_err());
        // Another key.
        let other = text
            .replace("KEY_LV2", "KEY_LV3")
            .replace("KEY_NPDRM", "KEY_LV2");
        assert_eq!(elf(&file, &other).is_ok(), network.is_none());
    }
    // Bought, not free.
    let bought = elf(&made.program(Some(2), &mut |_| {}), &text).unwrap_err();
    assert!(bought.to_string().contains("purchase"));
}

#[test]
fn a_folder_that_isnt_the_update_is_not_opened() {
    let d = scratch("installed");
    let (from, into) = (d.join("BCUS98124"), d.join("into"));
    let text = MadeUp::new().text();
    let go = || installed(&from, &text, &into, &mut |_, _, _| true);
    assert!(!is_installed(&from) && matches!(go(), Err(Error::Io(_))));
    fs::create_dir_all(from.join("USRDIR")).unwrap();
    for (name, _) in expected::UPDATE_FILES {
        fs::write(from.join(name), b"another").unwrap();
    }
    assert!(!is_installed(&from) && matches!(go(), Err(Error::WrongFile)));
    assert!(!into.exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn the_library_is_written_only_when_it_is_the_right_one() {
    let made = MadeUp::new();
    let text = made.text();
    let d = scratch("library");
    let into = d.join("into");
    let sprx = made.program(None, &mut |_| {});
    let pup = as_file(&d, &made.system_software(&sprx, &mut |_| {}));
    let hashes = [sha256(&sprx), sha256(&plain_elf())];
    let go = |keys: &str, hashes: [&str; 2], tick: &mut Tick<'_>| {
        library_like(&pup, keys, &into, tick, hashes)
    };
    let mut yes = |_, _, _| true;

    let refused = library(&pup, &text, &into, &mut yes).unwrap_err();
    assert!(refused.to_string().contains("3.01"), "{refused}");
    assert!(go(&text, [&hashes[0], "another"], &mut yes).is_err());
    assert!(go("", [&hashes[0], &hashes[1]], &mut yes).is_err());
    for stop in 0..5 {
        let mut left = stop;
        let r = go(&text, [&hashes[0], &hashes[1]], &mut |_, _, _| {
            left -= 1;
            left >= 0
        });
        assert!(matches!(r, Err(Error::Cancelled)), "{stop}");
    }
    assert!(!into.exists(), "nothing is written before it is checked");

    // The locked file alone, as it is in the PS3's own dev_flash.
    let alone = d.join("libsre.sprx");
    fs::write(&alone, &sprx).unwrap();
    let other = library(&alone, &text, &into, &mut yes).unwrap_err();
    assert!(other.to_string().contains("libsre.sprx"), "{other}");
    let by_itself = d.join("by-itself");
    let made_of = library_like(
        &alone,
        &text,
        &by_itself,
        &mut yes,
        [&hashes[0], &hashes[1]],
    );
    assert_eq!(fs::read(made_of.unwrap()).unwrap(), plain_elf());

    let mut last = (0, 0);
    let to = go(&text, [&hashes[0], &hashes[1]], &mut |step, done, of| {
        assert!(step == Step::UnlockLibrary && done >= last.0 && done <= of);
        last = (done, of);
        true
    });
    assert_eq!(last.0, last.1);
    let to = to.unwrap();
    assert_eq!(to, into.join("libsre.prx"));
    assert!(fs::read(to).unwrap() == plain_elf());
    assert_eq!(fs::read_dir(&into).unwrap().count(), 1);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn another_package_is_refused() {
    let made = MadeUp::new();
    let d = scratch("package");
    let pkg = as_file(&d, &made.pkg(&[("PARAM.SFO", vec![1])], &mut |_| {}));
    let r = update(&pkg, &made.text(), &d.join("into"), &mut |_, _, _| true);
    assert!(matches!(r, Err(Error::WrongFile)));
    assert!(!d.join("into").exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn files_are_written_together_or_not_at_all() {
    let d = scratch("together");
    // A folder in the second file's place.
    fs::create_dir_all(d.join("b")).unwrap();
    assert!(write_all(&d, &[("a", vec![1]), ("b", vec![2])]).is_err());
    assert!(!d.join("a").exists() && d.join("b").is_dir());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_half_copied_pup_is_named() {
    let said = broken_pup(damaged()).to_string();
    assert!(
        said.contains("PS3UPDAT.PUP") && said.contains("PS3_UPDATE folder"),
        "{said}"
    );
    // Any other trouble keeps its own words.
    let other = no_keys().to_string();
    assert_eq!(broken_pup(no_keys()).to_string(), other);
}

#[test]
fn an_error_says_nothing_about_the_keys() {
    let made = MadeUp::new();
    let text = made
        .text()
        .replace("0x0001, KEY_NPDRM", "0x0001, KEY_OTHER");
    let file = made.program(Some(3), &mut |_| {});
    let e = with(|p| program::elf(&file, &text, p)).unwrap_err();
    let said = format!("{e} {e:?}").to_lowercase();
    for key in [&made.network.0[..], &made.licence, &made.under] {
        assert!(!said.contains(&hex(key)[..8]));
    }
}

/// Damage on the outside, and damage put in before sealing, so that it gets past the signatures
/// to the tables inside. Any answer will do but a panic, or a program that isn't the right one
/// passing for it.
#[test]
fn damaged_files_never_panic() {
    const ROUNDS: usize = 200;
    let made = MadeUp::new();
    let text = made.text();
    let mut dice = Dice(0xdead_beef);
    let names = ["PARAM.SFO", "USRDIR/EBOOT.BIN"];
    let list = [(names[0], vec![1; 40]), (names[1], vec![2; 300])];
    let sprx = made.program(None, &mut |_| {});
    let whole = [
        made.pkg(&list, &mut |_| {}),
        made.program(Some(3), &mut |_| {}),
        made.system_software(&sprx, &mut |_| {}),
    ];
    let d = scratch("damage");
    let read = |which: usize, file: &[u8]| {
        with(|p| match which {
            0 => package::files(file, &names, &text, p).is_ok(),
            1 => program::elf(file, &text, p).is_ok(),
            _ => {
                let mut pup = File::open(as_file(&d, file)).unwrap();
                p.total = file.len() as u64;
                system_software::library(&mut pup, &text, p).is_ok()
            }
        })
    };
    for (which, file) in whole.iter().enumerate() {
        assert!(read(which, file));
        let mut refused = 0;
        for _ in 0..ROUNDS {
            let mut bad = file.clone();
            dice.damage(&mut bad);
            // Half the time only the headers, where the sizes and positions are.
            if dice.below(2) == 0 {
                bad.clone_from(file);
                let mut start = bad[..0x180].to_vec();
                dice.damage(&mut start);
                bad.splice(..0x180, start);
            }
            refused += usize::from(!read(which, &bad));
        }
        assert!(refused > ROUNDS / 5, "{which}: {refused}");
        for _ in 0..ROUNDS {
            let mut mangle = |plain: &mut Vec<u8>| {
                let mut start = plain[..plain.len().min(0x400)].to_vec();
                dice.damage(&mut start);
                plain.splice(..start.len().min(plain.len()), start);
            };
            let bad = match which {
                0 => made.pkg(&list, &mut mangle),
                1 => made.program(Some(3), &mut mangle),
                _ => made.system_software(&sprx, &mut mangle),
            };
            read(which, &bad);
        }
    }
    let mut bad = text.clone().into_bytes();
    for _ in 0..ROUNDS {
        dice.damage(&mut bad);
        let _ = has_keys(&String::from_utf8_lossy(&bad));
        if bad.len() < 100 {
            bad = text.clone().into_bytes();
        }
    }
    fs::remove_dir_all(d).unwrap();
}
