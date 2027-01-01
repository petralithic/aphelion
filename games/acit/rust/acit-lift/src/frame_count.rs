//! `[frame_count]`: the loads that read a game's frame counter as time get a count that runs at
//! the console's frame rate instead (crates/engine/src/boot/frame_count.rs has the count).
//!
//! game.toml names each load by its address. It is found in the lifted code as the executable's
//! same load of the same function, and both must use the same registers. Such a load asks the
//! engine, which answers with the count when the address is the game clock's and with the word
//! itself otherwise. For a gate ("every N frames") the test `a == b` asks the engine too: whether
//! a count since the last frame made it true. Which test that is, and its N, is worked out here from the code: both sides are
//! computed for many counts, and the test must hold for every Nth of them and no other.

use crate::game::{FrameCount, Kind, Reader};
use crate::{Result, contains, func_head, insert_after_include, replace_first, splice};
use regex::Regex;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;

const DECLS: &str = "
/* aphelion: a steady count for code that reads the frame counter as time */
extern \"C\" void aph_frame_tick(uint32_t clk, uint32_t clock, uint32_t hz);
extern \"C\" uint32_t aph_frame_count(uint32_t clk);
extern \"C\" int aph_frame_gate(uint32_t clk, uint32_t a, uint32_t b, uint32_t every);
";
/// The comparison's result as the lifter writes it, and what a gate gets.
const ORDER: &str = "((a < b) ? 8 : (a > b) ? 4 : 2)";

/// Whether the line calls a function. A comparison's `PPU_SO(ctx);` only reads a flag.
fn calls(line: &str) -> bool {
    line.replace("PPU_SO(ctx);", "").contains("(ctx);")
}

/// Whether straight code ends at this line: a label, or a way out without a condition.
fn ends(line: &str) -> bool {
    let out = ["goto ", "return;", "{ g_trampoline_fn = "];
    line.ends_with(':') || out.iter().any(|o| line.starts_with(o))
}

fn re(s: &str) -> Regex {
    Regex::new(s).unwrap_or_else(|e| unreachable!("{e}"))
}

static LOAD: LazyLock<Regex> =
    LazyLock::new(|| re(r"^ctx->gpr\[(\d+)\] = vm_read32\(ctx->gpr\[(\d+)\] \+ 0xD0\);$"));
/// What a load becomes.
static DONE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^ctx->gpr\[(\d+)\] = aph_frame_count\((?:_fc\d+|\(uint32_t\)ctx->gpr\[(\d+)\])\);$")
});
static ASSIGN: LazyLock<Regex> = LazyLock::new(|| re(r"^ctx->gpr\[(\d+)\] = (.*);$"));
/// Sums and differences that also set the carry.
static SUM: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\{ uint64_t result = (ctx->gpr\[\d+\]) \+ (ctx->gpr\[\d+\]); .*ctx->gpr\[(\d+)\] = result; \}$",
    )
});
static DIFFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\{ uint64_t result = ~(ctx->gpr\[\d+\]) \+ (ctx->gpr\[\d+\]) \+ 1; .*ctx->gpr\[(\d+)\] = result; \}$",
    )
});
static RAISED: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\{ uint64_t _a = (ctx->gpr\[\d+\]); uint64_t _r = _a \+ \(uint64_t\)(\(int64_t\)\([^)]*\)); ctx->gpr\[(\d+)\] = _r; .*\}$",
    )
});
static WRITES: LazyLock<Regex> = LazyLock::new(|| re(r"ctx->gpr\[(\d+)\] [-+|&^]?= "));
static UP: LazyLock<Regex> =
    LazyLock::new(|| re(r"^ppc_rldicr\(ctx->gpr\[(\d+)\], (\d+), (\d+)\)$"));
static COMPARE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\{ u?int64_t a = ([^;]+); u?int64_t b = ([^;]+); uint32_t cr_val = .*\(cr_val << (\d+)\); \}$",
    )
});
/// The count saved on the stack, and loaded from there.
static SAVE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^vm_write32\(ctx->gpr\[1\] \+ (0x[0-9A-F]+), ctx->gpr\[(\d+)\]\);$"));
static RELOAD: LazyLock<Regex> =
    LazyLock::new(|| re(r"^ctx->gpr\[(\d+)\] = vm_read32\(ctx->gpr\[1\] \+ 0x[0-9A-F]+\);$"));
static STACK: LazyLock<Regex> =
    LazyLock::new(|| re(r"vm_(read|write)(\d+)\(ctx->gpr\[1\] \+ (0x[0-9A-F]+)"));
static GOTO: LazyLock<Regex> = LazyLock::new(|| re(r"goto (loc_[0-9A-F]+);"));
static CR_BIT: LazyLock<Regex> = LazyLock::new(|| re(r"ctx->cr >> (\d+)\) & 1"));
/// The same where the game joins two conditions into one, counted from the other end.
static CR_JOINED: LazyLock<Regex> = LazyLock::new(|| re(r"ctx->cr >> \(31 - (\d+)\)\) & 1"));
static CR_WHOLE: LazyLock<Regex> = LazyLock::new(|| re(r"\] = [^;]*ctx->cr(?:;| &)"));
static LOW: LazyLock<Regex> = LazyLock::new(|| re(r"^ppc_rldicl\(ctx->gpr\[(\d+)\], 0, 32\)$"));
static ROTATE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^ppc_rlw64\(ctx->gpr\[(\d+)\], (\d+), (\d+), (\d+), 0, 0\)$"));
static HIGH: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"^\(uint32_t\)\(\(\(uint64_t\)\(uint32_t\)ctx->gpr\[(\d+)\] \* \(uint64_t\)\(uint32_t\)ctx->gpr\[(\d+)\]\) >> 32\)$",
    )
});
static SHIFTED: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\(int64_t\)\(int32_t\)\(\(uint32_t\)(0x[0-9A-F]+|\d+) << 16\)$"));
static NUMBER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:\(u?int64_t\))?(?:\(int32_t\))?\(?(-?)(0x[0-9A-F]+|\d+)\)?$"));
static REGISTER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:\(u?int(?:32|64)_t\))*ctx->gpr\[(\d+)\]$"));
static TWO: LazyLock<Regex> = LazyLock::new(|| re(r"^(.+?) ([-+*|&]) (.+)$"));

/// The register a line writes, and what: the line itself in a form this doesn't know.
fn assignment(line: &str) -> Option<(u32, String)> {
    let register = |c: &regex::Captures<'_>, i: usize| c[i].parse().ok();
    if let Some(c) = ASSIGN.captures(line) {
        return Some((register(&c, 1)?, c[2].to_owned()));
    }
    if let Some(c) = SUM.captures(line).or_else(|| RAISED.captures(line)) {
        return Some((register(&c, 3)?, format!("{} + {}", &c[1], &c[2])));
    }
    if let Some(c) = DIFFERENCE.captures(line) {
        return Some((register(&c, 3)?, format!("{} - {}", &c[2], &c[1])));
    }
    let c = WRITES.captures(line)?;
    Some((register(&c, 1)?, line.to_owned()))
}

/// What a register holds, as far as the gate's test needs it (its low 32 bits).
#[derive(Debug)]
enum Value {
    /// The count, or the count plus something unknown; each such sum is another number.
    Count(u32),
    Number(u32),
    Unknown,
    Op(char, Rc<Value>, Rc<Value>),
    Rotate(Rc<Value>, u32, u32),
}

impl Value {
    /// The one count it depends on: None without any, an error for something unknown or two.
    fn count(&self) -> std::result::Result<Option<u32>, ()> {
        match self {
            Self::Count(id) => Ok(Some(*id)),
            Self::Number(_) => Ok(None),
            Self::Unknown => Err(()),
            Self::Rotate(v, ..) => v.count(),
            Self::Op(_, a, b) => match (a.count()?, b.count()?) {
                (Some(a), Some(b)) if a != b => Err(()),
                (a, b) => Ok(a.or(b)),
            },
        }
    }

    /// Whether the count is in it.
    fn counts(&self) -> bool {
        match self {
            Self::Count(_) => true,
            Self::Number(_) | Self::Unknown => false,
            Self::Rotate(v, ..) => v.counts(),
            Self::Op(_, a, b) => a.counts() || b.counts(),
        }
    }

    /// Its value when the count is `s`.
    fn at(&self, s: u32) -> u32 {
        match self {
            Self::Count(_) => s,
            Self::Number(n) => *n,
            Self::Unknown => unreachable!("count() refused it"),
            Self::Rotate(v, by, mask) => v.at(s).rotate_left(*by) & mask,
            Self::Op(op, a, b) => {
                let (a, b) = (a.at(s), b.at(s));
                match op {
                    '+' => a.wrapping_add(b),
                    '-' => a.wrapping_sub(b),
                    '*' => a.wrapping_mul(b),
                    '|' => a | b,
                    '&' => a & b,
                    // The high half of the product.
                    _ => u32::try_from((u64::from(a) * u64::from(b)) >> 32).unwrap_or_default(),
                }
            }
        }
    }
}

fn number(s: &str) -> Option<u32> {
    s.strip_prefix("0x")
        .map_or_else(|| s.parse().ok(), |h| u32::from_str_radix(h, 16).ok())
}

/// The registers at one point of a function, looked up backwards from there.
struct Registers<'a> {
    lines: &'a [&'a str],
    known: HashMap<u32, Rc<Value>>,
    /// Where `known` starts: a register not in it was last set before this line.
    start: usize,
    counts: u32,
}

impl Registers<'_> {
    /// The registers that hold something of the count.
    fn held(&self) -> Vec<u32> {
        let count = self.known.iter().filter(|(_, v)| v.counts());
        count.map(|(r, _)| *r).collect()
    }

    fn get(&self, r: u32) -> Rc<Value> {
        if let Some(v) = self.known.get(&r) {
            return v.clone();
        }
        self.constant(r, self.start, 0)
            .map_or_else(|| Rc::new(Value::Unknown), |n| Rc::new(Value::Number(n)))
    }

    /// The number the last write before line `end` gave register `r`, in one or two steps.
    fn constant(&self, r: u32, end: usize, depth: u32) -> Option<u32> {
        let mut found = None;
        for (i, line) in self.lines[..end].iter().enumerate().rev() {
            if let Some((to, text)) = assignment(line)
                && to == r
            {
                found = Some((i, text));
                break;
            }
            if r < 13 && calls(line) {
                break;
            }
        }
        let (at, text) = found?;
        if let Some(c) = SHIFTED.captures(&text) {
            return Some(number(&c[1])? << 16);
        }
        if let Some(c) = NUMBER.captures(&text) {
            let n = number(&c[2])?;
            return Some(if c[1].is_empty() { n } else { n.wrapping_neg() });
        }
        let c = TWO.captures(&text)?;
        let from = REGISTER.captures(&c[1])?[1].parse().ok()?;
        if &c[2] != "|" || depth > 0 {
            return None;
        }
        Some(self.constant(from, at, depth + 1)? | number(&c[3])?)
    }

    /// An operand: a register or a number.
    fn operand(&self, s: &str) -> Rc<Value> {
        let s = s.trim();
        if let Some(c) = REGISTER.captures(s) {
            return c[1]
                .parse()
                .map_or_else(|_| Rc::new(Value::Unknown), |r| self.get(r));
        }
        let n = NUMBER.captures(s).and_then(|c| {
            let n = number(&c[2])?;
            Some(if c[1].is_empty() { n } else { n.wrapping_neg() })
        });
        Rc::new(n.map_or(Value::Unknown, Value::Number))
    }

    fn value(&mut self, text: &str) -> Rc<Value> {
        let register = |c: &regex::Captures<'_>, i: usize| c[i].parse().unwrap_or(u32::MAX);
        if let Some(n) = SHIFTED.captures(text).and_then(|c| number(&c[1])) {
            return Rc::new(Value::Number(n << 16));
        }
        if let Some(c) = LOW.captures(text) {
            return self.get(register(&c, 1));
        }
        if let Some(c) = ROTATE.captures(text) {
            let (by, from, to) = (register(&c, 2), register(&c, 3), register(&c, 4));
            if by > 31 || from > to || to > 31 {
                return Rc::new(Value::Unknown);
            }
            let mask = (u32::MAX >> from) & (u32::MAX << (31 - to));
            return Rc::new(Value::Rotate(self.get(register(&c, 1)), by, mask));
        }
        if let Some(c) = UP.captures(text) {
            // Only the plain shift, whose low half comes from the low half.
            let (by, last) = (register(&c, 2), register(&c, 3));
            if by > 31 || last != 63 - by {
                return Rc::new(Value::Unknown);
            }
            return Rc::new(Value::Rotate(self.get(register(&c, 1)), by, u32::MAX << by));
        }
        if let Some(c) = HIGH.captures(text) {
            let (a, b) = (self.get(register(&c, 1)), self.get(register(&c, 2)));
            return Rc::new(Value::Op('h', a, b));
        }
        if let Some(c) = TWO.captures(text) {
            let (a, b) = (self.operand(&c[1]), self.operand(&c[3]));
            // An object's own number added to the count only shifts its turns.
            if &c[2] == "+"
                && matches!(
                    (&*a, &*b),
                    (Value::Count(_), Value::Unknown) | (Value::Unknown, Value::Count(_))
                )
            {
                self.counts += 1;
                return Rc::new(Value::Count(self.counts));
            }
            let op = c[2].chars().next().unwrap_or('?');
            // `r | r` is a copy.
            return if op == '|' && Rc::ptr_eq(&a, &b) {
                a
            } else {
                Rc::new(Value::Op(op, a, b))
            };
        }
        self.operand(text)
    }
}

/// Every how many counts `a == b`, and whether `a - b` is how many counts ago that last was.
/// None when the test isn't one of those.
fn turns(a: &Value, b: &Value) -> Option<(u32, bool)> {
    let one = match (a.count(), b.count()) {
        (Ok(None), Ok(None)) | (Err(()), _) | (_, Err(())) => false,
        (Ok(Some(a)), Ok(Some(b))) => a == b,
        _ => true,
    };
    if !one {
        return None;
    }
    let equal = |s: &u32| a.at(*s) == b.at(*s);
    let mut hits = (1..20_000u32).filter(equal);
    let first = hits.next()?;
    let every = hits.next()? - first;
    if every < 2 {
        return None;
    }
    let samples = || (0..20_000).chain((1..4_000).map(|i| i * 536_861));
    let since = |s: u32| (s % every + every - first % every) % every;
    if samples().any(|s| equal(&s) != (since(s) == 0)) {
        return None;
    }
    let apart = |s: u32| a.at(s).wrapping_sub(b.at(s));
    if samples().all(|s| apart(s) == since(s)) {
        return Some((every, true));
    }
    let signed = |s: u32| i64::from(apart(s).cast_signed()).rem_euclid(i64::from(every));
    samples()
        .all(|s| signed(s) == i64::from(since(s)))
        .then_some((every, false))
}

/// A gate's test.
struct Test {
    line: usize,
    /// What the engine needs for it, 0 for nothing.
    every: u32,
    /// The condition bit of "equal".
    bit: u32,
    /// The register compared with a number, and that number. After a turn the game may go on
    /// with the register as if it were the number, so a turn sets it.
    left: Option<(u32, u32)>,
}

/// The tests that the load on line `load` reaches: in the straight code after it and, when the
/// function saves the count on its stack, after each place that loads it from there. Every
/// comparison of the count must be a turn's, and nothing else may be done with it.
fn tests(lines: &[&str], load: usize, reader: &Reader) -> Result<Vec<Test>> {
    let Some(first) = LOAD.captures(lines[load]) else {
        return Ok(Vec::new());
    };
    let register = first[1].parse().map_err(|_| "a register's number")?;
    let mut walk = Walk {
        lines,
        reader,
        found: Vec::new(),
        saved: None,
    };
    walk.follow(load, register)?;
    let Some(slot) = walk.saved else {
        return Ok(walk.found);
    };
    for (i, line) in lines.iter().enumerate() {
        for c in STACK.captures_iter(line) {
            let bytes = c[2].parse::<i64>().unwrap_or(64) / 8;
            let Some(at) = number(&c[3]).map(i64::from) else {
                continue;
            };
            if at >= slot.1 + 4 || slot.1 >= at + bytes {
                continue;
            }
            if &c[1] == "write" && i == slot.0 {
                continue;
            }
            let reload = RELOAD.captures(line).filter(|_| at == slot.1);
            let Some(reload) = reload else {
                return Err("the count saved on the stack is used in an unknown way".into());
            };
            let before = walk.found.len();
            walk.follow(i, reload[1].parse().map_err(|_| "a register's number")?)?;
            if walk.found.len() == before {
                return Err("the count from the stack reaches no test".into());
            }
        }
    }
    Ok(walk.found)
}

struct Walk<'a> {
    lines: &'a [&'a str],
    reader: &'a Reader,
    found: Vec<Test>,
    /// Where the count is saved on the stack: the line, and the offset from r1.
    saved: Option<(usize, i64)>,
}

impl Walk<'_> {
    /// From line `start`, which loads the count into `register`, to the end of the straight code.
    fn follow(&mut self, start: usize, register: u32) -> Result<()> {
        let lines = self.lines;
        let mut now = Registers {
            lines,
            known: HashMap::from([(register, Rc::new(Value::Count(0)))]),
            start,
            counts: 0,
        };
        // Where the code goes on, with the registers that hold something of the count there.
        let mut onward = Vec::new();
        // The last test's condition bit, register and number, while they hold.
        let mut turn: Option<(u32, u32, u32)> = None;
        for (i, line) in lines.iter().enumerate().skip(start + 1) {
            if line.ends_with(':') {
                onward.push((i, now.held()));
                break;
            }
            let mut held = now.held();
            if let Some((bit, register, number)) = turn
                && line.starts_with("if (")
                && CR_BIT
                    .captures(line)
                    .is_some_and(|c| c[1].parse() == Ok(bit))
            {
                // On the turn's side the register is that number.
                if line.contains("(!((") {
                    now.known.insert(register, Rc::new(Value::Number(number)));
                } else {
                    held.retain(|r| *r != register);
                }
            }
            onward.extend(targets(lines, line).map(|t| (t, held.clone())));
            if ends(line) {
                break;
            }
            if let Some(c) = COMPARE.captures(line) {
                let (a, b) = (now.operand(&c[1]), now.operand(&c[2]));
                if a.counts() || b.counts() {
                    let register = REGISTER.captures(&c[1]).and_then(|c| c[1].parse().ok());
                    let left = register.zip(match *b {
                        Value::Number(n) => Some(n),
                        _ => None,
                    });
                    let test = self.test(i, &a, &b, &c[3], left)?;
                    turn = test.left.map(|(r, n)| (test.bit, r, n));
                    self.found.push(test);
                } else if turn.is_some_and(|t| c[3].parse() == Ok(t.0 - 1)) {
                    turn = None;
                }
            } else if let Some((to, text)) = assignment(line) {
                let mut value = now.value(&text);
                // Something unknown and a number make something unknown: an object's own number.
                if !value.counts() && value.count().is_err() {
                    value = Rc::new(Value::Unknown);
                }
                if !value.counts() && reads(&text, &now.held()) {
                    return Err(format!("a form this doesn't know: {line}"));
                }
                now.known.insert(to, value);
                turn = turn.filter(|t| t.1 != to);
            } else if let Some(c) = SAVE.captures(line)
                && matches!(
                    *now.operand(&format!("ctx->gpr[{}]", &c[2])),
                    Value::Count(0)
                )
                && self.saved.is_none()
            {
                self.saved = number(&c[1]).map(|at| (i, i64::from(at)));
            } else if reads(line, &now.held()) {
                return Err(format!("the count is used otherwise: {line}"));
            }
            if calls(line) {
                // What a call may change is unknown.
                for r in 0..13 {
                    now.known.insert(r, Rc::new(Value::Unknown));
                }
            }
        }
        unused(lines, onward)
    }

    /// The comparison on line `at`: a turn's, or the function isn't what the table says.
    fn test(
        &self,
        line: usize,
        a: &Value,
        b: &Value,
        shift: &str,
        left: Option<(u32, u32)>,
    ) -> Result<Test> {
        let Some((every, direct)) = turns(a, b) else {
            return Err("a comparison of the count that is no turn".into());
        };
        if self.reader.every.is_some_and(|e| e != every) {
            return Err(format!("a test for every {every}, not what game.toml says"));
        }
        if !direct && self.reader.every.is_none() {
            return Err(format!(
                "a test for another remainder than 0: it needs every = {every}"
            ));
        }
        let bit = only_equal(self.lines, line, shift)?;
        let every = if direct { 0 } else { every };
        Ok(Test {
            line,
            every,
            bit,
            left,
        })
    }
}

/// Whether `text` reads one of these registers' low halves.
fn reads(text: &str, registers: &[u32]) -> bool {
    let used = |r: &u32| {
        let name = format!("ctx->gpr[{r}]");
        text.contains(&name) && !text.contains(&format!("ppc_rldicl({name}, 32, 32)"))
    };
    registers.iter().any(used)
}

/// The lines of the labels that `line` may jump to.
fn targets<'a>(lines: &'a [&str], line: &'a str) -> impl Iterator<Item = usize> + 'a {
    let label = |c: regex::Captures<'_>| {
        let label = format!("{}:", &c[1]);
        lines.iter().position(|l| *l == label)
    };
    GOTO.captures_iter(line).filter_map(label)
}

/// Refuses a value of the count that is still read somewhere after the code that was followed:
/// it could be another test.
fn unused(lines: &[&str], mut onward: Vec<(usize, Vec<u32>)>) -> Result<()> {
    let mut seen: HashMap<usize, Vec<u32>> = HashMap::new();
    while let Some((mut i, mut held)) = onward.pop() {
        while i < lines.len() && !held.is_empty() {
            let line = lines[i];
            if line.ends_with(':') {
                let known = seen.entry(i).or_default();
                held.retain(|r| !known.contains(r));
                known.extend(&held);
                i += 1;
                continue;
            }
            let assign = assignment(line);
            if reads(assign.as_ref().map_or(line, |a| &a.1), &held) {
                return Err(format!("the count is used after a jump: {line}"));
            }
            if let Some((r, _)) = assign {
                held.retain(|h| *h != r);
            }
            if calls(line) {
                held.retain(|h| *h > 12);
            }
            onward.extend(targets(lines, line).map(|t| (t, held.clone())));
            if ends(line) {
                break;
            }
            i += 1;
        }
    }
    Ok(())
}

/// The condition bit of a test's "equal". Refuses one that is also used as "less" or "greater".
fn only_equal(lines: &[&str], test: usize, shift: &str) -> Result<u32> {
    let field: u32 = shift.parse().map_err(|_| "a condition field")?;
    let mut used = false;
    // Any later compare into the same field, of numbers or of floats.
    let written = format!("(cr_val << {shift});");
    for line in &lines[test + 1..] {
        if line.contains(&written) {
            break;
        }
        if CR_WHOLE.is_match(line) {
            return Err("a test whose result is kept with all the others".into());
        }
        let bits = CR_BIT.captures_iter(line).map(|c| (c, 0));
        for (c, end) in bits.chain(CR_JOINED.captures_iter(line).map(|c| (c, 31))) {
            let bit: u32 = c[1].parse().map_err(|_| "a condition bit")?;
            let bit = bit.abs_diff(end);
            if bit / 4 == field / 4 {
                if bit != field + 1 {
                    return Err("a test for more than \"equal\"".into());
                }
                used = true;
            }
        }
        if ends(line) {
            break;
        }
    }
    if used {
        Ok(field + 1)
    } else {
        Err("a test whose result isn't used right after it".into())
    }
}

/// The loads of one lifted function that the table names.
pub(crate) struct Function<'a> {
    name: String,
    /// Every integer load at the counter's offset, in order: its destination and base registers,
    /// and its entry.
    loads: Vec<(u32, u32, Option<&'a Reader>)>,
    /// One that begins earlier and may run into another's loads: the lifter gives a function
    /// with two starts its whole text twice. It does when its text has all these loads.
    may_cover: bool,
}

/// The table's loads by function: `starts` are the lifted functions' addresses in order, and
/// `word` reads the executable.
pub(crate) fn functions<'a>(
    table: &'a FrameCount,
    starts: &[u32],
    word: impl Fn(u32) -> Option<u32>,
) -> Result<Vec<Function<'a>>> {
    // lwz rD, 0xD0(rA)
    let load = |a: u32| {
        let w = word(a)?;
        (w >> 26 == 32 && w & 0xFFFF == 0xD0).then_some((w >> 21 & 31, w >> 16 & 31))
    };
    // The loads from `from` to `to`, with their readers.
    let loads = |from: u32, to: u32| -> Vec<_> {
        let all = (from..to).step_by(4).filter_map(|a| {
            let (to, base) = load(a)?;
            Some((to, base, table.readers.iter().find(|r| r.load == a)))
        });
        all.collect()
    };
    let mut out: std::collections::BTreeMap<u32, Function<'_>> = std::collections::BTreeMap::new();
    let mut earlier = Vec::new();
    for reader in &table.readers {
        let at = |e: &str| format!("frame_count.reader {:#X}: {e}", reader.load);
        if load(reader.load).is_none() {
            return Err(at("the executable has no integer load at +0xD0 there"));
        }
        let next = starts.partition_point(|&s| s <= reader.load);
        let (Some(&start), Some(&end)) = (starts[..next].last(), starts.get(next)) else {
            return Err(at("not in a lifted function"));
        };
        let function = |start: u32, may_cover| Function {
            name: format!("func_{start:08X}"),
            loads: loads(start, end),
            may_cover,
        };
        if out.contains_key(&start) {
            continue;
        }
        out.insert(start, function(start, false));
        let near = |s: &&u32| start - **s <= 0x10000;
        for &s in starts[..next - 1].iter().rev().take_while(near) {
            earlier.push(function(s, true));
        }
    }
    let mut out: Vec<_> = out.into_values().collect();
    out.append(&mut earlier);
    Ok(out)
}

impl Function<'_> {
    pub(crate) const fn may_cover(&self) -> bool {
        self.may_cover
    }

    /// The loads at the counter's offset in the text's lines: which line, and whether it is done.
    /// None when they aren't the executable's.
    fn lifted(&self, lines: &[&str]) -> Option<Vec<(usize, bool)>> {
        let mut out = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let done = DONE.captures(line);
            let Some(c) = done
                .as_ref()
                .map_or_else(|| LOAD.captures(line), |_| DONE.captures(line))
            else {
                continue;
            };
            let (to, base, _) = self.loads.get(out.len())?;
            let same = |i: usize, r: u32| c.get(i).is_none_or(|m| number(m.as_str()) == Some(r));
            if !same(1, *to) || !same(2, *base) {
                return None;
            }
            out.push((i, done.is_some()));
        }
        (out.len() == self.loads.len()).then_some(out)
    }

    /// The function's text with the count in place of the counter, None when it already has it.
    fn convert(&self, fun: &str) -> Result<Option<String>> {
        let at = |e: String| {
            format!(
                "{}: {e}: check game.toml's [[frame_count.reader]]",
                self.name
            )
        };
        let lines: Vec<&str> = fun.lines().map(str::trim).collect();
        let Some(loads) = self.lifted(&lines) else {
            return Err(at(
                "not the executable's loads at the counter's offset".into()
            ));
        };
        let done: Vec<bool> = loads.iter().map(|l| l.1).collect();
        if done.contains(&true) {
            let all = done
                .iter()
                .zip(&self.loads)
                .all(|(d, l)| *d == l.2.is_some());
            return if all {
                Ok(None)
            } else {
                Err(at("patched from another table: lift it again".into()))
            };
        }
        let mut turns = HashMap::new();
        let mut instead = HashMap::new();
        let mut names = String::new();
        for (n, ((line, ..), (to, base, reader))) in loads.iter().zip(&self.loads).enumerate() {
            let Some(reader) = reader else { continue };
            if reader.kind == Kind::Plain {
                let with = format!(
                    "        ctx->gpr[{to}] = aph_frame_count((uint32_t)ctx->gpr[{base}]);\n"
                );
                instead.insert(*line, with);
                continue;
            }
            let at = |e: String| at(format!("the load at {:#X}: {e}", reader.load));
            let found = tests(&lines, *line, reader).map_err(at)?;
            if found.is_empty() {
                return Err(at("it reaches no test".into()));
            }
            for test in found {
                if turns.insert(test.line, (n, test)).is_some() {
                    return Err(at("a test of two loads".into()));
                }
            }
            names += &format!("        uint32_t _fc{n} = 0;\n");
            let with = format!(
                "        _fc{n} = (uint32_t)ctx->gpr[{base}];\n        ctx->gpr[{to}] = aph_frame_count(_fc{n});\n"
            );
            instead.insert(*line, with);
        }
        let mut out = String::new();
        for (i, line) in fun.lines().enumerate() {
            if let Some(with) = instead.get(&i) {
                out += with;
                continue;
            }
            if let Some((n, test)) = turns.get(&i) {
                if line.matches(ORDER).count() != 1 {
                    return Err(at("a comparison in a form this doesn't know".into()));
                }
                let with = format!(
                    "(aph_frame_gate(_fc{n}, (uint32_t)a, (uint32_t)b, {}) ? 2 : (a < b) ? 8 : 4)",
                    test.every
                );
                out += &line.replacen(ORDER, &with, 1);
                if let Some((register, number)) = test.left {
                    out += &format!(
                        "\n        if (((ctx->cr >> {}) & 1)) ctx->gpr[{register}] = {number}u;",
                        test.bit
                    );
                }
            } else {
                out += line;
            }
            out.push('\n');
        }
        // At the function's head: a jump may not pass a declaration with a value.
        let head = func_head(out.as_bytes(), &self.name);
        Ok(Some(out.replacen(&head, &format!("{head}{names}"), 1)))
    }
}

/// Whether this file has the function and its text runs into the readers after it.
fn covers(src: &[u8], f: &Function<'_>) -> bool {
    let head = format!("void {}(", f.name);
    let Some(s) = crate::find(src, head.as_bytes()) else {
        return false;
    };
    let e = crate::find_from(src, b"\n}\n", s).unwrap_or(src.len());
    let Ok(text) = std::str::from_utf8(&src[s..e]) else {
        return false;
    };
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    f.lifted(&lines).is_some()
}

/// The table's part in one lifted file: how many of its functions are there, the tick included.
pub(crate) fn patch(
    src: &mut Vec<u8>,
    table: &FrameCount,
    functions: &[Function<'_>],
    find: impl Fn(&[u8], &str) -> Option<(usize, usize)>,
) -> Result<usize> {
    let mut here = 0;
    for f in functions {
        if f.may_cover && !covers(src, f) {
            continue;
        }
        let Some((s, e)) = find(src, &f.name) else {
            continue;
        };
        here += usize::from(!f.may_cover);
        let fun = std::str::from_utf8(&src[s..e]).map_err(|e| format!("{}: {e}", f.name))?;
        if let Some(fun) = f.convert(fun)? {
            *src = splice(src, s, e, fun.as_bytes());
        }
    }
    let tick = format!("func_{:08X}", table.tick);
    if let Some((s, e)) = find(src, &tick) {
        here += 1;
        if !contains(&src[s..e], b"aph_frame_tick(") {
            let head = func_head(&src[s..e], &tick);
            let call = format!(
                "{head}        aph_frame_tick((uint32_t)ctx->gpr[3], 0x{:08X}, {});\n",
                table.clock, table.hz
            );
            let fun = replace_first(&src[s..e], head.as_bytes(), call.as_bytes());
            *src = splice(src, s, e, &fun);
        }
    }
    // Also a file whose only changed functions run into a reader in another one: `here` leaves them out.
    if contains(src, b"aph_frame_") && !contains(src, b"extern \"C\" void aph_frame_tick(") {
        *src = insert_after_include(src, DECLS.as_bytes())?;
    }
    Ok(here)
}
