//! Assembly: the labels that the linker sees, and the calls. The instructions of each processor are not known, only those that
//! go to a name.

use std::collections::HashMap;
use std::ops::Range;

use super::{Kind, Name, lines, without_comments, words};

/// The macros that start a function in many projects.
const STARTS: [&str; 9] = [
    "ENTRY", "WEAK", "GLOBAL", "LEAF", "NESTED", "FEXPORT", "_GLOBAL", "ENTRY_NP", "PROC",
];

/// A word in the name of any other macro that does it: `SYM_FUNC_START`. With `END`, it is the end.
const START_WORDS: [&str; 7] = ["FUNC", "FUNCTION", "SYM", "ENTRY", "PROC", "START", "LABEL"];

const CALLS: [&str; 26] = [
    "call", "callq", "jmp", "jmpq", "bl", "b", "blx", "bsr", "bsr.l", "jal", "jalr", "jarl", "j",
    "tail", "bal", "brasl", "jg", "call0", "call4", "call8", "call12", "la", "ldr", "lea", "bra",
    "jbsr",
];

pub(crate) fn names(text: &str) -> Vec<Name> {
    let clean = without_comments(text, &["//"]);
    let mut found = Vec::new();
    let mut labels: HashMap<&str, Range<usize>> = HashMap::new();
    let mut globals: Vec<(&str, Range<usize>)> = Vec::new();
    let mut add = |(word, name): (Range<usize>, &str), is_definition: bool| {
        // A register, a number, or a local label such as `1f`.
        if name.len() > 1 && !name.starts_with(|one: char| one.is_ascii_digit()) {
            found.push(Name {
                kind: Kind::Symbol,
                text: name.into(),
                word,
                is_definition,
            });
        }
    };
    // A macro can have several lines: `b f; nop`.
    let parts = lines(&clean).flat_map(|(start, line)| {
        let mut at = start;
        line.split(';').map(move |part| {
            let own = at;
            at += part.len() + 1;
            (own, part)
        })
    });
    for (start, part) in parts {
        let line = part.trim_start();
        let start = start + part.len() - line.len();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut all = words(line, start);
        let Some((first_word, first)) = all.next() else {
            continue;
        };
        let after = line[first_word.end - start..].trim_start();
        let is_alone = first_word.start == start;
        if is_alone && after.starts_with(':') {
            labels.entry(first).or_insert(first_word.clone());
            // `f: call g`
            let rest = &line[first_word.end - start..];
            let mut rest = words(rest, first_word.end);
            if rest.next().is_some_and(|(_, word)| CALLS.contains(&word)) {
                rest.next().into_iter().for_each(|one| add(one, false));
            }
            continue;
        }
        if line.starts_with('.') {
            if matches!(first, "globl" | "global" | "weak") {
                globals.extend(all.map(|(word, name)| (name, word)));
            }
            continue;
        }
        if is_alone && after.starts_with('(') {
            let has = |wanted: &[&str]| first.split('_').any(|word| wanted.contains(&word));
            let is_alias = has(&["ALIAS"]);
            let is_start = has(&START_WORDS) && !first.contains("END") && !has(&["EXPORT"]);
            if is_start || STARTS.contains(&first) {
                all.next().into_iter().for_each(|one| add(one, true));
                if is_alias {
                    all.next().into_iter().for_each(|one| add(one, false));
                }
            } else if has(&["EXPORT"]) {
                all.next().into_iter().for_each(|one| add(one, false));
            }
            continue;
        }
        if is_alone && CALLS.contains(&first) {
            // The register before the address: `brasl %r14,f`.
            let target = all.last();
            target.into_iter().for_each(|one| add(one, false));
        }
    }
    // `.globl f`, then `f:`
    for (name, word) in globals {
        match labels.get(name) {
            Some(label) => add((label.clone(), name), true),
            None => add((word, name), false),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use crate::Language;
    use crate::tests::shown;

    #[test]
    fn functions() {
        let text = "\
/* call no */
#define A call no
SYM_FUNC_START(__memcpy)
\tcall\tmemset_orig
\tjmp 1f
\tbrasl\t%r14,do_it
SYM_FUNC_END(__memcpy)
EXPORT_SYMBOL(__memcpy)
SYM_FUNC_ALIAS(memcpy, __memcpy)
ENTRY(old)
\tbl\tstart ; nop
.globl _start, other
_start: b main
local: ret
";
        let expected = "+__memcpy -memset_orig -do_it -__memcpy +memcpy -__memcpy +old -start -other +_start -main";
        assert_eq!(shown(Language::Assembly, text), expected);
    }
}
