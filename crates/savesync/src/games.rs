//! What sync needs to know about one game (docs/save-sync.md, "Adding a game").
//!
//! The sync core is game-agnostic: it finds slots, hashes them, keeps backups and moves them
//! whole. A [`Game`] adds what only that game knows: which savedata folders are its slots, how
//! to read a slot's title, place and play time, whether a quiet copy of a slot is whole, and
//! optionally how to merge two copies field by field. [`game_for`] picks the game for a slot
//! by its title id; a title nobody registered gets [`Generic`]: whole-slot newest-wins, with
//! backups.

use std::fs;
use std::path::Path;

/// A slot's title, place and play time, as the game describes them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    /// The game's name for the save (`PARAM.SFO` `TITLE`).
    pub title: Option<String>,
    /// Where the save was made (`SUB_TITLE`, for example Zolar Forest).
    pub place: Option<String>,
    /// Minutes played (`DETAIL`, `H:MM Time Played`).
    pub play_minutes: Option<u32>,
}

/// Two copies of a slot merged field by field.
#[derive(Clone, Debug)]
pub struct FieldMerge {
    /// The copy whose other files (`PARAM.SFO`, the icon) the merged slot keeps: `true` for
    /// the second argument of [`Game::merge`].
    pub base_is_b: bool,
    /// The merged files, by name, written over the base's.
    pub files: Vec<(String, Vec<u8>)>,
    /// One line per field taken from the other copy, for the log.
    pub notes: Vec<String>,
}

/// One game's part of save sync. Everything has a default that suits any PS3 game, so a new
/// game needs only [`Game::name`] and [`Game::owns`] to sync whole slots.
pub trait Game: Sync {
    /// A short name for reports and the network manifest (`acit`).
    fn name(&self) -> &str;

    /// Whether the savedata folder `slot` (`BCUS98124_SAVE_3`) is one of this game's slots.
    fn owns(&self, slot: &str) -> bool;

    /// The slot's title, place and play time. The default reads `PARAM.SFO` (text or binary
    /// PSF), which every PS3 save has.
    fn meta(&self, slot_dir: &Path) -> Meta {
        let sfo = fs::read(slot_dir.join("PARAM.SFO")).map(|b| crate::sfo_text(&b));
        let Ok(sfo) = sfo else {
            return Meta::default();
        };
        Meta {
            title: crate::sfo_value(&sfo, "TITLE").map(str::to_owned),
            place: crate::sfo_value(&sfo, "SUB_TITLE").map(str::to_owned),
            play_minutes: crate::play_minutes(&sfo),
        }
    }

    /// Whether a quiet copy of a slot is whole enough to send (the watcher's last check
    /// against a write cut short). The default only asks for a `PARAM.SFO`.
    fn complete(&self, slot_dir: &Path) -> bool {
        slot_dir.join("PARAM.SFO").is_file()
    }

    /// Merges slot directories `a` and `b` field by field, or `None` when this game has no
    /// field merge or either copy isn't a layout it knows; the core then falls back to
    /// whole-slot newest-wins. The base must follow from the contents and the times they were saved alone:
    /// the other device calls this with `a` and `b` swapped, and has to come to the same slot.
    fn merge(&self, _a: &Path, _b: &Path) -> Option<FieldMerge> {
        None
    }

    /// Whether `theirs` is `ours` put back to an earlier place by an older Aphelion's merge, so
    /// that it must not replace it though only it changed.
    fn put_back(&self, _theirs: &Path, _ours: &Path) -> bool {
        false
    }
}

/// Any game nobody registered: whole slots, the newer play time wins, backups kept.
pub struct Generic;

impl Game for Generic {
    fn name(&self) -> &'static str {
        "generic"
    }

    fn owns(&self, slot: &str) -> bool {
        is_slot_name(slot)
    }
}

/// Ratchet & Clank Future: A Crack in Time ([`crate::acit`], docs/save-merge.md).
pub struct Acit;

/// A Crack in Time's save file.
const GAME_SAV: &str = "GAME.SAV";

impl Game for Acit {
    fn name(&self) -> &'static str {
        "acit"
    }

    fn owns(&self, slot: &str) -> bool {
        crate::acit::TITLE_IDS.iter().any(|t| slot.starts_with(t))
    }

    fn complete(&self, slot_dir: &Path) -> bool {
        fs::read(slot_dir.join(GAME_SAV)).is_ok_and(|g| crate::acit::validate(&g).is_ok())
    }

    fn merge(&self, a: &Path, b: &Path) -> Option<FieldMerge> {
        let (ga, gb) = (
            fs::read(a.join(GAME_SAV)).ok()?,
            fs::read(b.join(GAME_SAV)).ok()?,
        );
        let m = crate::acit::merge(&ga, &gb, crate::saved_order(b, a)).ok()?;
        // The same save with another icon or PARAM.SFO: the whole slot decides.
        let base_is_b = if ga == gb {
            crate::read_slot(b).ok()?.hash > crate::read_slot(a).ok()?.hash
        } else {
            m.base_is_theirs
        };
        Some(FieldMerge {
            base_is_b,
            files: vec![(GAME_SAV.to_owned(), m.bytes)],
            notes: m.notes,
        })
    }

    fn put_back(&self, theirs: &Path, ours: &Path) -> bool {
        let read = |d: &Path| fs::read(d.join(GAME_SAV)).unwrap_or_default();
        crate::acit::put_back(&read(theirs), &read(ours))
    }
}

/// Every game with its own rules, checked in order. Add a game here (docs/save-sync.md).
static GAMES: &[&dyn Game] = &[&Acit];

/// The game a slot belongs to: a registered one, or [`Generic`].
#[must_use]
pub fn game_for(slot: &str) -> &'static dyn Game {
    GAMES
        .iter()
        .copied()
        .find(|g| g.owns(slot))
        .unwrap_or(&Generic)
}

/// Whether the store settles versions of `slot` that devices saved apart.
///
/// It does so with a field merge or by the newer play time. Only A Crack in Time's: other games' saves give no way to choose, so every
/// version stays until a device saves the slot again ([`crate::one_game`]).
#[must_use]
pub fn settles(slot: &str) -> bool {
    is_under(aphelion_games::ACIT.save_ids, slot)
}

/// The title id a slot name starts with (`BCUS98124` of `BCUS98124_SAVE_3`).
#[must_use]
pub fn title_id(slot: &str) -> Option<&str> {
    let id = slot.get(..9)?;
    let b = id.as_bytes();
    (b[..4].iter().all(u8::is_ascii_uppercase) && b[4..].iter().all(u8::is_ascii_digit))
        .then_some(id)
}

/// Whether `slot` is one of the saves of the game that writes them under the title ids `ids`
/// (`aphelion_games::Game::save_ids`).
#[must_use]
pub fn is_under(ids: &[&str], slot: &str) -> bool {
    title_id(slot).is_some_and(|id| ids.contains(&id))
}

/// Whether a savedata folder name is a PS3 save slot.
///
/// A title id (four capital letters and five digits), then letters, digits, `_` or `-` (as
/// the PS3 allows). A name from another device is joined onto local paths, so nothing else
/// passes: no `/`, `\` or `..`.
#[must_use]
pub fn is_slot_name(name: &str) -> bool {
    title_id(name).is_some()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_game_by_title() {
        assert_eq!(game_for("BCUS98124_SAVE_3").name(), "acit");
        assert_eq!(game_for("BCUS98127SAVE00").name(), "generic");
        assert!(is_slot_name("NPUB30001-DATA"));
        assert!(!is_slot_name(".incoming-BCUS98124_SAVE_3"));
        assert!(!is_slot_name("bcus98124"));
        assert!(!is_slot_name("BCUS98124/../../Documents"));
        assert!(!is_slot_name("BCUS98124_SAVE_1\\..\\x"));
        assert_eq!(title_id("BCES00511_X"), Some("BCES00511"));
    }
}
