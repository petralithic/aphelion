//! Finds single values in the caller's text: byte arrays by name, and the program keys by kind
//! and revision. The text is untrusted, and a value that isn't exactly as long as it should be
//! counts as missing.

use zeroize::Zeroizing;

pub type Key<const N: usize> = Zeroizing<[u8; N]>;

/// Which list a program's key is in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Application,
    Network,
}

impl Kind {
    const fn name(self) -> &'static str {
        match self {
            Self::Application => "KEY_APP",
            Self::Network => "KEY_NPDRM",
        }
    }
}

/// The two values that open a certified file's root header.
pub struct Pair {
    pub key: Key<32>,
    pub iv: Key<16>,
}

/// Opens the update's package.
pub fn package(text: &str) -> Option<Key<16>> {
    array(text, "PKG_AES_KEY")
}

/// Opens the packages inside the system software.
pub fn system(text: &str) -> Option<Pair> {
    Some(Pair {
        key: array(text, "SCEPKG_ERK")?,
        iv: array(text, "SCEPKG_RIV")?,
    })
}

/// The licence every free download shares, and the key it is stored under.
pub fn free_licence(text: &str) -> Option<(Key<16>, Key<16>)> {
    Some((array(text, "NP_KLIC_FREE")?, array(text, "NP_KLIC_KEY")?))
}

/// The pair for programs of one kind and key revision.
pub fn program(text: &str, kind: Kind, revision: u16) -> Option<Pair> {
    text.split("emplace_back(").skip(1).find_map(|entry| {
        // version, version, revision, kind, key, iv, and more that isn't needed.
        let mut parts = entry.split(',').map(str::trim);
        let number = parts.nth(2)?.strip_prefix("0x")?;
        if u16::from_str_radix(number, 16).ok()? != revision || parts.next()? != kind.name() {
            return None;
        }
        Some(Pair {
            key: quoted(parts.next()?)?,
            iv: quoted(parts.next()?)?,
        })
    })
}

/// `text` has the values that stand alone, as the `.h` file lists them.
#[must_use]
pub fn has_constants(text: &str) -> bool {
    package(text).is_some() && system(text).is_some() && free_licence(text).is_some()
}

/// `text` has the program keys, as the `.cpp` file lists them: the update's and those of system
/// software 3.01's library.
#[must_use]
pub fn has_revisions(text: &str) -> bool {
    [Kind::Network, Kind::Application]
        .into_iter()
        .all(|kind| program(text, kind, REVISION).is_some())
}

/// `text` has all that [`super::update`] and [`super::library`] need: the `.h` and the `.cpp`
/// file, one after the other in either order.
#[must_use]
pub fn has_keys(text: &str) -> bool {
    has_constants(text) && has_revisions(text)
}

/// The key revision of both programs.
const REVISION: u16 = 1;

/// `NAME[...] = { 0x.., 0x.. }`, with comments.
fn array<const N: usize>(text: &str, name: &str) -> Option<Key<N>> {
    text.match_indices(name).find_map(|(at, _)| {
        let own_word = !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
        let rest = text[at + name.len()..].strip_prefix('[')?;
        let (size, rest) = rest.split_once(']')?;
        let body = rest.trim_start().strip_prefix('=')?;
        let body = body.trim_start().strip_prefix('{')?;
        if !own_word || size.len() > 32 {
            return None;
        }
        let body = body.split('}').next()?;
        let mut key = Key::new([0; N]);
        let mut count = 0;
        for line in body.lines() {
            let values = line.split("//").next()?.split(',').map(str::trim);
            for value in values.filter(|v| !v.is_empty()) {
                *key.get_mut(count)? = byte(value.strip_prefix("0x")?)?;
                count += 1;
            }
        }
        (count == N).then_some(key)
    })
}

/// `"00112233..."`.
fn quoted<const N: usize>(text: &str) -> Option<Key<N>> {
    let digits = text.strip_prefix('"')?.strip_suffix('"')?.as_bytes();
    if digits.len() != N * 2 {
        return None;
    }
    let mut key = Key::new([0; N]);
    for (to, two) in key.iter_mut().zip(digits.as_chunks::<2>().0) {
        *to = byte(std::str::from_utf8(two).ok()?)?;
    }
    Some(key)
}

/// One or two hex digits, without the sign `from_str_radix` would take.
fn byte(digits: &str) -> Option<u8> {
    let plain = matches!(digits.len(), 1 | 2) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    plain.then(|| u8::from_str_radix(digits, 16).ok())?
}
