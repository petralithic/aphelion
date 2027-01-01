//! Synthetic story-point saves for testing.
//!
//! One late plaintext `GAME.SAV` is rolled back to "just before the first visit to level L",
//! for a point in the story no public save covers (docs/save-format.md, "Script variables").
//!
//! The level scripts keep their progress in named variables (`moon2e_intro`, `GCB_SAVE_ID`,
//! `krell_complete` ...) that the save holds as one table: from `VARS`, entries of a
//! NUL-terminated name, a type byte and a value (1: a byte, 3: a big-endian f32, 4: a u32
//! length and that many bytes of text), with the table's byte length in the u32 at
//! `VARS_LEN`. The game writes a shorter table over a longer one without clearing the rest, so
//! only the length says where the table ends.
//!
//! A rollback keeps the variables of the levels before L and drops those of L and later, clears
//! the level records of L and later (collectibles, checkpoint, minutes), and sets the save
//! level to L. Story flags are not mapped to levels yet, so they stay as the late save has them;
//! neither do weapons, bolts and gear. The result is a test save, not one the game wrote: check
//! it by loading it.

use crate::acit::{LEVEL_COUNT, LEVEL_STRIDE, LEVELS, SAVE_LEVEL, put_u32, u32_at, validate};

/// The script variable table's first entry.
pub const VARS: usize = 0xE111;
/// The table's length in bytes, from `VARS` (u32).
pub const VARS_LEN: usize = 0x11D14;

/// One script variable's value, as the save stores it.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Type 1: a byte (the scripts' booleans).
    Byte(u8),
    /// Type 3: a number.
    Float(f32),
    /// Type 4: text (`last_level`, `auto_play_music`).
    Text(Vec<u8>),
}

/// One script variable.
#[derive(Clone, Debug, PartialEq)]
pub struct Var {
    pub name: String,
    pub value: Value,
}

fn take<'a>(b: &'a [u8], p: &mut usize, n: usize) -> Result<&'a [u8], String> {
    let s = b
        .get(*p..*p + n)
        .ok_or_else(|| format!("script variables run past the file at {p:#x}"))?;
    *p += n;
    Ok(s)
}

/// The script variables, in the order the save holds them.
///
/// # Errors
/// Not a mapped save, or a table that doesn't parse.
pub fn vars(b: &[u8]) -> Result<Vec<Var>, String> {
    validate(b).map_err(|e| e.to_string())?;
    let len = u32_at(b, VARS_LEN) as usize;
    let end = VARS + len;
    if end > VARS_LEN {
        return Err(format!(
            "script variable length {len:#x} runs past the table"
        ));
    }
    let mut p = VARS;
    let mut out = Vec::new();
    while p < end {
        let nul = b[p..end]
            .iter()
            .position(|&c| c == 0)
            .ok_or_else(|| format!("unterminated variable name at {p:#x}"))?;
        let name = std::str::from_utf8(&b[p..p + nul])
            .map_err(|_| format!("variable name at {p:#x} is not text"))?
            .to_owned();
        p += nul + 1;
        let value = match take(b, &mut p, 1)?[0] {
            1 => Value::Byte(take(b, &mut p, 1)?[0]),
            3 => Value::Float(f32::from_be_bytes(
                take(b, &mut p, 4)?.try_into().map_err(|_| "short f32")?,
            )),
            4 => {
                let n = u32::from_be_bytes(take(b, &mut p, 4)?.try_into().map_err(|_| "short")?);
                Value::Text(take(b, &mut p, n as usize)?.to_vec())
            }
            t => return Err(format!("variable {name}: unknown type {t}")),
        };
        out.push(Var { name, value });
    }
    if p != end {
        return Err(format!(
            "the last variable runs past the table's length ({p:#x})"
        ));
    }
    Ok(out)
}

/// Writes `vars` as the table, sets its length and clears the rest of the space.
///
/// # Errors
/// The table doesn't fit before `VARS_LEN`.
pub fn put_vars(b: &mut [u8], vars: &[Var]) -> Result<(), String> {
    let mut t = Vec::new();
    for v in vars {
        t.extend_from_slice(v.name.as_bytes());
        t.push(0);
        match &v.value {
            Value::Byte(x) => t.extend_from_slice(&[1, *x]),
            Value::Float(x) => {
                t.push(3);
                t.extend_from_slice(&x.to_be_bytes());
            }
            Value::Text(s) => {
                t.push(4);
                let n = u32::try_from(s.len()).map_err(|_| "text too long")?;
                t.extend_from_slice(&n.to_be_bytes());
                t.extend_from_slice(s);
            }
        }
    }
    if VARS + t.len() > VARS_LEN {
        return Err(format!("{} bytes of variables don't fit", t.len()));
    }
    b[VARS..VARS + t.len()].copy_from_slice(&t);
    b[VARS + t.len()..VARS_LEN].fill(0);
    put_u32(
        b,
        VARS_LEN,
        u32::try_from(t.len()).map_err(|_| "table too long")?,
    );
    Ok(())
}

/// Name prefixes and the level (enum value) whose scripts set them. Names that match none
/// (help prompts, music, `last_level`, the shared Vorselon fights) are kept by every rollback.
const AREAS: &[(&str, u32)] = &[
    ("GCA_", 1),
    ("ZOLAR_", 2),
    ("zolar", 2),
    ("ZF_", 2),
    ("bChild", 2),
    ("numChildSaved", 2),
    ("ss1_", 3),
    ("moon1", 3),
    ("GALACTON_", 4),
    ("VS1_", 4),
    ("vs1_", 4),
    ("vap", 4),
    ("VAP", 4),
    ("first_vorselon_dead", 4),
    ("GCB_", 5),
    ("ss2_", 6),
    ("moon2", 6),
    ("MF_", 7),
    ("molonoth_completed", 7),
    ("AC_", 8),
    ("axiom_completed", 8),
    ("GCC_", 9),
    ("ss3_", 10),
    ("moon3", 10),
    ("junk", 10),
    ("KRELL_", 11),
    ("krell", 11),
    ("agorian", 12),
    ("arena_", 12),
    ("Arena_", 12),
    ("seen_abp_", 12),
    ("finished_gold_cup", 12),
    ("finished_silver_cup", 12),
    ("finished_trill_cup", 12),
    ("just_finished_cup", 12),
    ("TOMBLI_", 13),
    ("TO_", 13),
    ("tombli", 13),
    ("GCD_", 14),
    ("ss4_", 15),
    ("moon4", 15),
    ("NS_", 17),
    ("nefarious_complete", 17),
    ("ss5_", 18),
    ("moon5", 18),
    ("GIMLICK_", 19),
    ("GV_", 19),
    ("gimlick_complete", 19),
    ("GCE_", 20),
    ("ROLLED_CREDITS", 21),
    ("museum_has_been_found", 21),
];

/// The level whose scripts set the variable `name`, if known.
#[must_use]
pub fn area_level(name: &str) -> Option<u32> {
    AREAS
        .iter()
        .find(|(p, _)| name.starts_with(p))
        .map(|&(_, l)| l)
}

/// Rolls `b` back to just before the first visit to `level` (2 to 21); returns what changed.
///
/// # Errors
/// Not a mapped save, a level out of range, or a table that doesn't parse.
pub fn rollback(b: &mut [u8], level: u32) -> Result<Vec<String>, String> {
    if !(2..=21).contains(&level) {
        return Err(format!("level {level}: a rollback goes to 2 to 21"));
    }
    let all = vars(b)?;
    let (kept, dropped): (Vec<Var>, Vec<Var>) = all
        .into_iter()
        .partition(|v| area_level(&v.name).is_none_or(|l| l < level));
    put_vars(b, &kept)?;
    let first = level as usize;
    for i in first..LEVEL_COUNT {
        let o = LEVELS + i * LEVEL_STRIDE;
        b[o..o + LEVEL_STRIDE].fill(0);
    }
    put_u32(b, SAVE_LEVEL, level);
    Ok(vec![
        format!(
            "kept {} script variables, dropped {}",
            kept.len(),
            dropped.len()
        ),
        format!("cleared level records {first} to {}", LEVEL_COUNT - 1),
        format!("save level {level}"),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acit::test_save;

    fn with(vars_: &[Var]) -> Vec<u8> {
        let mut b = test_save(0, 0);
        put_vars(&mut b, vars_).unwrap();
        b
    }

    fn byte(name: &str, x: u8) -> Var {
        Var {
            name: name.to_owned(),
            value: Value::Byte(x),
        }
    }

    #[test]
    fn the_table_round_trips() {
        let v = vec![
            byte("GCA_START", 1),
            Var {
                name: "GCB_SAVE_ID".into(),
                value: Value::Float(18.0),
            },
            Var {
                name: "last_level".into(),
                value: Value::Text(b"Zolar_Forest".to_vec()),
            },
        ];
        let b = with(&v);
        assert_eq!(vars(&b).unwrap(), v);
        assert_eq!(u32_at(&b, VARS_LEN), 10 + 2 + 12 + 5 + 11 + 5 + 12);
    }

    #[test]
    fn stale_bytes_past_the_length_are_ignored_and_cleared() {
        let mut b = with(&[byte("moon2e_intro", 1), byte("krell_complete", 1)]);
        put_vars(&mut b, &[byte("e", 1)]).unwrap();
        assert_eq!(vars(&b).unwrap(), vec![byte("e", 1)]);
        assert!(b[VARS + 4..VARS_LEN].iter().all(|&c| c == 0));
    }

    #[test]
    fn a_rollback_keeps_earlier_levels_and_unknown_names() {
        let mut b = with(&[
            byte("GCB_LEVEL_COMPLETE", 1),
            byte("moon2e_intro", 1),
            byte("MF_bMetTosser", 1),
            byte("kill_cam", 1),
            byte("ROLLED_CREDITS", 1),
        ]);
        b[LEVELS + 7 * LEVEL_STRIDE] = 9;
        b[LEVELS + 5 * LEVEL_STRIDE] = 9;
        rollback(&mut b, 6).unwrap();
        let names: Vec<String> = vars(&b).unwrap().into_iter().map(|v| v.name).collect();
        assert_eq!(names, ["GCB_LEVEL_COMPLETE", "kill_cam"]);
        assert_eq!(b[LEVELS + 7 * LEVEL_STRIDE], 0);
        assert_eq!(b[LEVELS + 5 * LEVEL_STRIDE], 9);
        assert_eq!(u32_at(&b, SAVE_LEVEL), 6);
    }

    #[test]
    fn a_bad_table_is_an_error_not_a_panic() {
        let mut b = test_save(0, 0);
        put_u32(&mut b, VARS_LEN, 0x10000);
        assert!(vars(&b).is_err());
        let mut b = with(&[byte("x", 1)]);
        b[VARS + 2] = 9;
        assert!(vars(&b).is_err());
        assert!(rollback(&mut test_save(0, 0), 1).is_err());
    }
}
