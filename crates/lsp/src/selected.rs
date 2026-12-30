//! What the editor shows of the build that is selected.

use std::ops::Range;

use c_queries::{NameKind, NameMarks, Needs, SeenName};
use gen_lsp_types::SemanticToken;

use crate::hover::{MOST_SHOWN, shortened};
use crate::text::{Encoding, Text};

/// To choose the build. With its name as argument, nothing is asked: an empty name is for all the builds.
pub const SELECT: &str = "letoscope.selectBuild";

/// To know what a line needs to be compiled. Its argument is a place, as for a definition.
pub const NEEDS: &str = "letoscope.needs";

/// What changed since the last commit, and what uses it. The answer is a text in Markdown.
pub const CHANGES: &str = "letoscope.changes";

/// How the program arrives at the function under the cursor.
pub const PATHS: &str = "letoscope.paths";

/// The command that lists everything that the project can build.
pub const TARGETS: &str = "letoscope.targets";

/// The calls and the declarations follow the parameters of a function.
pub const PARAMETERS: &str = "letoscope.parameters";

/// An option that is always on, or always off, goes away.
pub const SETTLE: &str = "letoscope.settle";

/// Deletes what nothing uses.
pub const DELETE: &str = "letoscope.delete";

/// Moves a function to another file.
pub const MOVE: &str = "letoscope.move";

/// Asks a better name for the one at a place. Only our plugin does something.
pub const NAME: &str = "letoscope.name";

/// The kinds of code that the editor can show in another way: the parts that are left out look like comments, as with clangd.
pub const KINDS: [&str; 8] = [
    "comment",
    "macro",
    "enumMember",
    "type",
    "parameter",
    "function",
    "variable",
    "property",
];

/// What else the editor can show of a name. Each one is a bit.
pub const MARKS: [&str; 4] = ["readonly", "static", "defaultLibrary", "deprecated"];

fn bits_of(marks: NameMarks) -> u32 {
    let all = [
        marks.is_constant,
        marks.is_static,
        marks.is_system,
        marks.is_old,
    ];
    let bits = all.iter().zip(0..).filter(|(is_there, _)| **is_there);
    bits.map(|(_, number)| 1 << number).sum()
}

fn number_of(kind: NameKind) -> u32 {
    match kind {
        NameKind::Macro => 1,
        NameKind::EnumValue => 2,
        NameKind::Type => 3,
        NameKind::Parameter => 4,
        NameKind::Function => 5,
        NameKind::Variable => 6,
        NameKind::Field => 7,
    }
}

/// One for each line of the parts that are left out, since many editors don't know the ones on several lines, and one for
/// each name that is not in them.
pub fn colors(
    parts: &[Range<usize>],
    names: &[SeenName],
    text: &Text,
    encoding: Encoding,
) -> Vec<SemanticToken> {
    let mut words = Vec::new();
    for part in parts {
        let mut start = part.start;
        for line in text.bytes()[part.clone()].split_inclusive(|byte| *byte == b'\n') {
            let inside = line.trim_ascii();
            let before = line.len() - line.trim_ascii_start().len();
            let word = start + before..start + before + inside.len();
            start += line.len();
            if inside.is_empty() {
                continue;
            }
            words.push((word, 0, 0));
        }
    }
    let is_out = |word: &Range<usize>| {
        let after = parts.partition_point(|part| part.start <= word.start);
        after
            .checked_sub(1)
            .is_some_and(|at| word.start < parts[at].end)
    };
    let names = names.iter().filter(|one| !is_out(&one.word));
    words.extend(names.map(|one| (one.word.clone(), number_of(one.kind), bits_of(one.marks))));
    words.sort_by_key(|(word, ..)| word.start);
    let (mut last_line, mut last_start) = (0, 0);
    let found = words
        .into_iter()
        .filter_map(|(word, token_type, token_modifiers_bitset)| {
            let range = text.range(&word, encoding);
            // A backslash cuts the word.
            if range.start.line != range.end.line {
                return None;
            }
            let line = range.start.line;
            let after = if line == last_line { last_start } else { 0 };
            let token = SemanticToken {
                delta_line: line - last_line,
                delta_start: range.start.character - after,
                length: range.end.character - range.start.character,
                token_type,
                token_modifiers_bitset,
            };
            (last_line, last_start) = (line, range.start.character);
            Some(token)
        });
    found.collect()
}

/// `needs CONFIG_SMP && !CONFIG_NET. Not in .config: CONFIG_SMP is false`. `built` is what the file itself needs.
pub fn explain(found: &Needs, build: Option<&str>, built: Option<&str>) -> String {
    let conditions = found.conditions.join(" && ");
    let mut parts = vec![match conditions.is_empty() {
        true => "this line is there each time its file is compiled".to_owned(),
        false => format!("this line needs {}", shortened(&conditions, MOST_SHOWN)),
    }];
    parts.extend(built.map(|when| format!("the file needs {}", shortened(when, MOST_SHOWN))));
    if let (Some(build), Some(are_true)) = (build, &found.are_true) {
        let with = |value: Option<bool>| {
            let all = found.conditions.iter().zip(are_true);
            let all = all.filter(|(_, is_true)| **is_true == value);
            all.map(|(one, _)| shortened(one, MOST_SHOWN))
                .collect::<Vec<_>>()
        };
        let (wrong, unknown) = (with(Some(false)), with(None));
        parts.push(if !wrong.is_empty() {
            format!("it is not in {build}, without {}", wrong.join(", "))
        } else if found.has_file == Some(false) {
            format!("{build} doesn't compile the file")
        } else if !unknown.is_empty() {
            format!("can't tell for {build}: {}", unknown.join(", "))
        } else if found.has_file.is_none() {
            format!("it is in {build}, if the file is compiled")
        } else {
            format!("it is in {build}")
        });
    }
    parts.join(". ")
}
