//! What a change touches, as a text.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use c_queries::{How, Touched};

use crate::hover::quoted;

/// How many files, conditions or fields are named for each thing.
const SHOWN: usize = 4;

/// How a thing is used.
#[derive(Debug, Default)]
pub struct Reach {
    /// How many uses there are in each file.
    pub files: BTreeMap<String, usize>,
    /// How many are only there under a condition.
    pub conditions: BTreeMap<String, usize>,
    /// The fields where a function is stored, and how many calls go through each one. `None` when there are too many to count.
    pub fields: BTreeMap<String, Option<usize>>,
    /// Too many files use it: only their number is known.
    pub is_far: Option<usize>,
    /// The first places, for something that is gone.
    pub places: Vec<String>,
    /// Something else with this name is still there.
    pub has_other: bool,
}

/// Something that a change touches, and where it is used.
pub struct One {
    pub touched: Touched,
    pub line: usize,
    pub reach: Reach,
}

fn count(number: usize, word: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {word}{s}")
}

/// `a, b, c and 3 more`
fn some(all: impl ExactSizeIterator<Item = String>) -> String {
    let left = all.len().saturating_sub(SHOWN);
    let mut named: Vec<String> = all.take(SHOWN).collect();
    if left > 0 {
        named.push(format!("{left} more"));
    }
    match named.split_last() {
        Some((last, before)) if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        _ => named.concat(),
    }
}

impl Reach {
    fn total(&self) -> usize {
        self.files.values().sum()
    }
}

/// How many uses are only there under some conditions, one for each line.
pub fn conditions(reach: &Reach) -> String {
    let mut all: Vec<_> = reach.conditions.iter().collect();
    all.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
    let left = all.len().saturating_sub(3 * SHOWN);
    let mut out = String::new();
    for (when, number) in all.into_iter().take(3 * SHOWN) {
        let _ = writeln!(
            out,
            "- {} only when {}",
            count(*number, "use"),
            quoted(when)
        );
    }
    if left > 0 {
        let _ = writeln!(out, "- and {left} other conditions");
    }
    out
}

/// `left` are the names that nothing uses any more, with their places.
pub fn to_markdown(all: &[One], left: &[(String, String)]) -> String {
    if all.is_empty() && left.is_empty() {
        return "Nothing has changed in the C code since the last commit.".into();
    }
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for one in all {
        *kinds.entry(one.touched.thing.kind_name()).or_default() += 1;
    }
    let kinds: Vec<String> = kinds
        .iter()
        .map(|(kind, number)| count(*number, kind))
        .collect();
    let total: usize = all.iter().map(|one| one.reach.total()).sum();
    let files = all.iter().flat_map(|one| one.reach.files.keys());
    let files = files.collect::<std::collections::BTreeSet<_>>().len();
    let mut out = String::new();
    if !all.is_empty() {
        let has_far = all.iter().any(|one| one.reach.is_far.is_some());
        let more = if has_far { "at least " } else { "" };
        let (places, files) = (count(total, "place"), count(files, "file"));
        let _ = writeln!(
            out,
            "Since the last commit: {}, used at {more}{places}, in {files}.",
            some(kinds.into_iter())
        );
    }
    let mut path = "";
    for one in all {
        if one.touched.path != path {
            path = &one.touched.path;
            let _ = writeln!(out, "\n{}", quoted(path));
        }
        add(&mut out, one);
    }
    if !left.is_empty() {
        out.push_str("\nNothing uses these any more:\n");
        for (name, place) in left {
            let _ = writeln!(out, "- {}, {}", quoted(name), quoted(place));
        }
    }
    out
}

fn add(out: &mut String, one: &One) {
    let (touched, reach) = (&one.touched, &one.reach);
    let name = quoted(&touched.thing.name);
    let what = match touched.how {
        How::Changed => format!(", line {}, changed", one.line),
        How::New => format!(", line {}, is new", one.line),
        How::Gone => " is gone".to_owned(),
    };
    let _ = write!(out, "- {name}{what}: ");
    let uses = count(reach.total(), "use");
    match touched.how {
        How::Gone if reach.has_other => out.push_str("another definition is still there"),
        How::Gone if reach.places.is_empty() => out.push_str("nothing uses it"),
        How::Gone => {
            let places = reach.places.iter().map(|place| quoted(place));
            let _ = write!(out, "still used in {}", some(places));
        }
        _ if reach.is_far.is_some() => {
            let _ = write!(
                out,
                "used in about {} files",
                reach.is_far.unwrap_or_default()
            );
        }
        _ if reach.files.is_empty() => out.push_str("no use found"),
        _ => {
            let files = reach.files.keys().map(|path| quoted(path));
            let _ = write!(out, "{uses} in {}", some(files));
        }
    }
    if !reach.conditions.is_empty() {
        let mut conditions: Vec<_> = reach.conditions.iter().collect();
        conditions.sort_by_key(|(_, count)| std::cmp::Reverse(**count));
        let conditions = conditions.into_iter();
        let conditions =
            conditions.map(|(when, count)| format!("{count} only when {}", quoted(when)));
        let _ = write!(out, "; {}", some(conditions));
    }
    if !reach.fields.is_empty() {
        let fields = reach.fields.iter().map(|(field, calls)| match calls {
            Some(calls) => format!("{} ({})", quoted(field), count(*calls, "call")),
            None => quoted(field),
        });
        let _ = write!(out, "; possibly called through {}", some(fields));
    }
    out.push('\n');
}
