//! The keys the player's two locked files need. Aphelion has none of them: they are read, when
//! they are needed, from the public source code of RPCS3 (<https://github.com/RPCS3/rpcs3>), two
//! text files on GitHub, as RPCS3 has them today. When those have moved or no longer read as
//! they did, the same two files at [`KNOWN`] are asked for. They are kept in memory only, and
//! what proves them right is that the files they open come out exactly as expected.

use crate::prepare::{has_constants, has_keys, has_revisions};
use crate::{Error, Result, text};
use std::time::Duration;
use zeroize::Zeroizing;

/// A commit whose two files are known to read right.
const KNOWN: &str = "717274790b958e4383e6311b86243d21d65ba390";
/// The two files are far smaller.
const CAP: usize = 1 << 20;

type Fits = fn(&str) -> bool;
const FILES: [(&str, Fits); 2] = [
    ("key_vault.h", has_constants),
    ("key_vault.cpp", has_revisions),
];

fn addresses(file: &str) -> [String; 2] {
    ["master", KNOWN]
        .map(|at| format!("https://raw.githubusercontent.com/RPCS3/rpcs3/{at}/rpcs3/Crypto/{file}"))
}

/// Both files, joined, for [`crate::prepare`]. `waiting` as in [`text::first`].
pub fn fetch(waiting: &mut dyn FnMut(Duration) -> bool) -> Result<Zeroizing<String>> {
    let mut both = Zeroizing::new(String::with_capacity(2 * CAP + 2));
    for (file, fits) in FILES {
        let at = addresses(file);
        let part = text::first(&[&at[0], &at[1]], CAP, &fits, waiting)?;
        both.push_str(&part);
        both.push('\n');
    }
    if has_keys(&both) {
        Ok(both)
    } else {
        Err(Error::WrongFile)
    }
}

/// Live, and it prints nothing of what it reads: both the current files and the known ones
/// (`cargo test -p aphelion-game-prep -- --ignored rpcs3`).
#[cfg(test)]
#[test]
#[ignore = "asks GitHub for two small files, twice"]
fn rpcs3_still_has_them_and_the_known_ones_read_right() {
    assert!(fetch(&mut |_| true).is_ok());
    for (file, fits) in FILES {
        let known = &addresses(file)[1];
        assert!(text::first(&[known], CAP, &fits, &mut |_| true).is_ok());
    }
}
