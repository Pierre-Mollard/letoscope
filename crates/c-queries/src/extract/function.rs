//! Some lines go to a function of their own, and a call takes their place.
//!
//! What they read becomes a parameter. What they change, and that is read after them, is given back: by the value of the call when there is
//! only one, and through pointers otherwise.

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use c_linker::Kind;
use c_parser::Condition;

use super::kinds::{Declared, declared_at};
use super::{Extracted, Selected};
use crate::Code;
use crate::versions::lines_of;

/// A local variable that the lines use.
#[derive(Debug, Default)]
struct Variable {
    /// Where it is declared, and the words that are it: inside the selection, then the others.
    declared: usize,
    inside: Vec<usize>,
    outside: Vec<usize>,
}

/// How a variable goes to the new function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// Its value is enough.
    Value,
    /// The function changes it, and gives it back.
    Given,
    /// The same, but the first thing that the lines do is to write it.
    New,
    /// The function has its address.
    Pointer,
    /// Nothing else uses it: it is declared in the function.
    Own,
}

/// What some code does with a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Use {
    Read,
    Written,
    /// Its address goes somewhere, or one of its fields is used: a copy isn't the same.
    Shared,
}

/// Puts the selected lines in a new function, just before the one that has them. `None` when the program could do something else.
pub fn extract_function(
    code: &Code,
    path: &str,
    text: &[u8],
    selected: Range<usize>,
) -> Option<Extracted> {
    let own = Selected::new(code, path, text, selected)?;
    let range = own.range.clone();
    let is_strange = own.has_directive(range.clone()) || own.is_strange(range.clone());
    if is_strange || !own.are_statements() || own.goes_out() || own.calls_itself() {
        return None;
    }
    let variables = own.variables()?;
    let mut found: Vec<(Way, Declared, &Variable)> = Vec::new();
    let mut declared_there: Option<(Declared, &Variable)> = None;
    let selected = own.words[range.start].0.start..own.words[range.end - 1].0.end;
    for one in variables.values().filter(|one| !one.inside.is_empty()) {
        let is_ours = selected.contains(&one.declared);
        if is_ours && one.outside.is_empty() {
            continue;
        }
        let word = own.words[one.inside[0]].0.clone();
        let declared = declared_at(code, path, text, word)?;
        if own.is_local_type(&declared) || declared.is_function || declared.kind.base == "va_list" {
            return None;
        }
        if is_ours {
            // `int a = f(); g(a);` is only possible for one of them, that is a plain value.
            let is_plain = !declared.is_strange
                && declared.arrays.is_empty()
                && own.is_first_level(one.inside[0]);
            if declared_there.replace((declared, one)).is_some() || !is_plain {
                return None;
            }
            continue;
        }
        let way = own.way(one, &declared)?;
        if matches!(way, Way::Own | Way::New) && own.is_hidden(&declared.kind) {
            return None;
        }
        found.push((way, declared, one));
    }
    // With several values to give back, all of them go through pointers.
    let given = found
        .iter()
        .filter(|(way, ..)| matches!(way, Way::Given | Way::New))
        .count();
    if given + usize::from(declared_there.is_some()) > 1 {
        for (way, ..) in &mut found {
            if matches!(way, Way::Given | Way::New) {
                *way = Way::Pointer;
            }
        }
    }
    let name = own.free_name();
    let mut writer = Writer {
        own: &own,
        name: &name,
        parameters: Vec::new(),
        arguments: Vec::new(),
        pointers: HashSet::new(),
        first: Vec::new(),
        removed: Vec::new(),
        given: None,
    };
    for (way, declared, one) in &found {
        writer.add(*way, declared, one)?;
    }
    if let Some((declared, one)) = &declared_there {
        writer.given = Some((
            declared.kind.clone(),
            own.word(one.inside[0]).to_owned(),
            true,
        ));
    }
    writer.write(selected)
}

impl Selected<'_, '_> {
    /// Whether the lines use the function around them, and nothing declares it before.
    fn calls_itself(&self) -> bool {
        let name = String::from_utf8_lossy(&self.text[self.function.word()]).into_owned();
        if !self.range.clone().any(|at| self.word(at) == name) {
            return false;
        }
        let project = self.code.project;
        let places = project
            .find_name(&name)
            .map_or(&[][..], |name| project.declared_as(name));
        let start = self.function.range().start;
        !places.iter().any(|&place| {
            let is_here = project.file(place.file).path() == self.path;
            let one = project.declared(place);
            one.kind == Kind::Function
                && (!is_here && !one.is_defined() || is_here && one.start() < start)
        })
    }

    /// The `#if`s that the new function needs around it, and their `#endif`s. `None` when it would never be compiled.
    fn guards(&self) -> Option<(String, String)> {
        let (mut before, mut after) = (String::new(), String::new());
        for condition in self.conditions.iter().rev() {
            let line = match condition {
                Condition::Always => continue,
                Condition::Never => return None,
                Condition::Defined(name) => format!("#ifdef {name}\n"),
                Condition::Not(inner) => match &**inner {
                    Condition::Defined(name) => format!("#ifndef {name}\n"),
                    _ => format!("#if {condition}\n"),
                },
                _ => format!("#if {condition}\n"),
            };
            before += &line;
            after += "#endif\n";
        }
        Some((before, after))
    }

    /// The attributes of the function that say where its code goes, or for which processor: `__init` in Linux.
    fn sections(&self, head: &[u8]) -> Option<String> {
        const NEEDED: [&str; 6] = [
            "target",
            "__target__",
            "section",
            "__section__",
            "__section",
            "noinstr",
        ];
        let source = c_parser::Source::new(head);
        let tokens = source.tokens();
        let words = super::kinds::words_in(&source, &tokens, &(0..head.len()));
        let mut found = String::new();
        let mut at = 0;
        while at < words.len() {
            let (word, text, _) = &words[at];
            at += 1;
            if text.starts_with("__attribute") {
                let mut depth = 0;
                let close = (at..words.len()).find(|&at| {
                    depth += match &*words[at].1 {
                        "(" => 1,
                        ")" => -1,
                        _ => 0,
                    };
                    depth == 0
                })?;
                if words[at..close]
                    .iter()
                    .any(|(_, word, _)| NEEDED.contains(&&**word))
                {
                    found += &String::from_utf8_lossy(&head[word.start..words[close].0.end]);
                    found.push(' ');
                }
                at = close + 1;
            } else if self.has_section(text, &["_Pragma"], 0) {
                // It holds until another macro, after the function.
                return None;
            } else if self.has_section(text, &NEEDED, 0) {
                found += text;
                found.push(' ');
            }
        }
        Some(found)
    }

    fn has_section(&self, name: &str, needed: &[&str], depth: usize) -> bool {
        const DEEPEST: usize = 5;
        needed.contains(&name)
            || depth < DEEPEST
                && self.macros(name).iter().any(|body| {
                    let mut words = body.words.iter();
                    words.any(|word| self.has_section(word, needed, depth + 1))
                })
    }

    /// The last word of the statement that starts at a word.
    fn end_of_statement(&self, at: usize) -> Option<usize> {
        let after_test = |at: usize| {
            let open = at + 1;
            (self.word(open) == "(").then(|| self.pair(open)).flatten()
        };
        match self.word(at) {
            "{" => self.pair(at),
            "if" => {
                let end = self.end_of_statement(after_test(at)? + 1)?;
                match self.word(end + 1) {
                    "else" => self.end_of_statement(end + 2),
                    _ => Some(end),
                }
            }
            "for" | "while" | "switch" => self.end_of_statement(after_test(at)? + 1),
            "do" => {
                let end = self.end_of_statement(at + 1)?;
                (self.word(end + 1) == "while").then_some(())?;
                let close = after_test(end + 1)?;
                (self.word(close + 1) == ";").then_some(close + 1)
            }
            "case" | "default" | "else" | "" | "}" | ")" => None,
            _ => {
                // `do COPY(a) while (b);`: the macro has its own `;`.
                if let Some(close) = after_test(at)
                    && self.word(close + 1) == "while"
                    && !self.is_control(at + 1)
                {
                    return Some(close);
                }
                // `list_for_each(a, b) { ... }`
                if let Some(close) = after_test(at)
                    && !matches!(
                        self.word(close + 1),
                        ";" | "," | "." | "->" | "=" | "[" | "(" | "?" | ":"
                    )
                    && super::variable::strength(self.word(close + 1)).is_none()
                    && !matches!(self.word(close + 1), "++" | "--")
                {
                    return self.end_of_statement(close + 1);
                }
                let mut at = at;
                loop {
                    match self.word(at) {
                        ";" => return Some(at),
                        "(" | "[" | "{" => at = self.pair(at)?,
                        "" | ")" | "]" | "}" => return None,
                        // A label.
                        ":" if !self.is_choice(at) => return None,
                        _ => {}
                    }
                    at += 1;
                }
            }
        }
    }

    /// Whether the selection is one or several whole statements.
    fn are_statements(&self) -> bool {
        let range = self.range.clone();
        let before = self.before(range.start);
        // Not the `;` after `= { 1, 2 }`, nor the last part of `a ? b : c`.
        let starts = matches!(before, ";" | "{" | "}" | "else" | "do" | ":" | ")")
            && self.word(range.start) != ";"
            && !self.is_end_of_do(range.start)
            && self.statement(range.start) == range.start;
        if !starts {
            return false;
        }
        let mut at = range.start;
        let mut count = 0;
        while at < range.end {
            let Some(end) = self.end_of_statement(at) else {
                return false;
            };
            at = end + 1;
            count += 1;
        }
        // `if (a) [[ b(); c(); ]]`: only the first one is under the `if`.
        let is_alone = matches!(before, ")" | "else" | "do");
        // The body of a `do` keeps its place, and the last brace of a block that is a value isn't there.
        at == range.end && (count == 1 || !is_alone) && !(before == "do" && count > 1)
    }

    /// Whether it is the `while` of `do { } while (a);`.
    fn is_end_of_do(&self, at: usize) -> bool {
        self.word(at) == "while"
            && (0..at).any(|before| {
                self.word(before) == "do"
                    && self
                        .end_of_statement(before + 1)
                        .is_some_and(|end| end + 1 == at)
            })
    }

    /// Whether the lines can go somewhere else than to the end: `return`, `goto`, a `break` for a loop around them, or a macro that
    /// does it.
    fn goes_out(&self) -> bool {
        let range = self.range.clone();
        let mut loops: Vec<(Range<usize>, bool)> = Vec::new();
        for at in range.clone() {
            let word = self.word(at);
            let is_loop = self.is_loop(at);
            if (is_loop || word == "switch")
                && let Some(end) = self.end_of_statement(at)
            {
                loops.push((at..end + 1, is_loop));
            }
            match word {
                "return" | "goto" | "__func__" | "__FUNCTION__" | "__LINE__" => return true,
                "break" if !loops.iter().any(|(range, _)| range.contains(&at)) => return true,
                "continue"
                    if !loops
                        .iter()
                        .any(|(range, is_loop)| *is_loop && range.contains(&at)) =>
                {
                    return true;
                }
                // A label can be the target of a `goto` that is elsewhere.
                ":" if !self.is_choice(at) => {
                    let is_label =
                        at > 0 && matches!(self.word(at.wrapping_sub(2)), ";" | "{" | "}");
                    if is_label && self.word(at - 1) != "default" {
                        return true;
                    }
                }
                _ => {}
            }
        }
        let names: HashSet<&str> = self
            .words
            .iter()
            .enumerate()
            .filter(|(at, _)| self.declared(*at).is_some())
            .map(|(_, (_, word, _))| &**word)
            .collect();
        let mut seen = HashSet::new();
        range
            .clone()
            .any(|at| self.is_macro(at) && self.macro_goes_out(self.word(at), &names, &mut seen))
    }

    /// Whether a macro leaves the function, or uses a local variable that isn't in its arguments.
    fn macro_goes_out(
        &self,
        name: &str,
        locals: &HashSet<&str>,
        seen: &mut HashSet<String>,
    ) -> bool {
        if !seen.insert(name.to_owned()) {
            return false;
        }
        for body in self.macros(name) {
            let has = |word: &str| body.words.iter().any(|one| one == word);
            if has("return") || has("goto") || has("__label__") {
                return true;
            }
            let has_loop = ["do", "while", "for", "switch"]
                .iter()
                .any(|word| has(word));
            if (has("break") || has("continue")) && !has_loop {
                return true;
            }
            let own = body
                .words
                .iter()
                .filter(|word| !body.parameters.contains(word));
            for word in own {
                if locals.contains(&**word) && !body.declares(word)
                    || self.macro_goes_out(word, locals, seen)
                {
                    return true;
                }
            }
        }
        false
    }

    /// The definitions of a macro.
    fn macros(&self, name: &str) -> Vec<Body> {
        let of = |project: &c_linker::Project| {
            let places = project
                .find_name(name)
                .map_or(&[][..], |name| project.declared_as(name));
            let places = places
                .iter()
                .filter(|&&place| project.declared(place).kind == Kind::Macro);
            let found = places.filter_map(|&place| {
                let path = project.file(place.file).path();
                let text = (self.code.read)(path)?;
                let one = project.declared(place);
                Body::read(text.get(one.word().end..one.range().end.max(one.word().end))?)
            });
            found.collect::<Vec<_>>()
        };
        let own = of(self.code.project);
        match self.code.system.filter(|_| own.is_empty()) {
            Some(system) => of(system.project),
            None => own,
        }
    }

    /// All the variables of the function, by the place of their declaration.
    fn variables(&self) -> Option<BTreeMap<usize, Variable>> {
        let mut found: BTreeMap<usize, Variable> = BTreeMap::new();
        for at in 0..self.words.len() {
            let Some(places) = self.declared(at) else {
                continue;
            };
            // `goto end` and `end:`
            let is_label = at > 0 && self.word(at - 1) == "goto" || self.is_label(at);
            if is_label {
                continue;
            }
            let is_inside = self.range.contains(&at);
            let [declared] = places[..] else {
                // Declared on several sides of an `#if`.
                if is_inside {
                    return None;
                }
                continue;
            };
            let one = found.entry(declared).or_insert_with(|| Variable {
                declared,
                ..Variable::default()
            });
            match is_inside {
                true => one.inside.push(at),
                false => one.outside.push(at),
            }
        }
        Some(found)
    }

    /// `for`, `while`, `do`, or a macro such as `list_for_each`.
    fn is_loop(&self, at: usize) -> bool {
        let word = self.word(at);
        matches!(word, "for" | "while" | "do")
            || !matches!(word, "if" | "switch")
                && self.word(at + 1) == "("
                && self.is_control(at + 1)
    }

    /// Whether the lines can run several times for the same variable: a loop is around them, and not around its declaration, or a `goto`
    /// can come back.
    fn is_again(&self, declared: usize) -> bool {
        let start = self.range.start;
        let first = self.number_of(declared);
        (first..start).any(|at| {
            let is_around =
                self.is_loop(at) && self.end_of_statement(at).is_some_and(|end| end >= start);
            is_around || self.is_label(at)
        })
    }

    /// The number of the word at an offset.
    fn number_of(&self, offset: usize) -> usize {
        let at = self.words.partition_point(|(word, ..)| word.start < offset);
        at.min(self.words.len() - 1)
    }

    /// `end:`
    fn is_label(&self, at: usize) -> bool {
        let before = self.word(at.wrapping_sub(1));
        self.word(at + 1) == ":"
            && matches!(before, ";" | "{" | "}" | ")" | "#" | ":")
            && self.word(at) != "default"
    }

    /// Whether the variable can already have a value before the lines.
    fn has_value(&self, one: &Variable) -> bool {
        let at = self.number_of(one.declared);
        let is_parameter = !(0..at).any(|at| self.word(at) == "{");
        let mut after = at + 1;
        while self.word(after) == "[" {
            match self.pair(after) {
                Some(close) => after = close + 1,
                None => return true,
            }
        }
        let first = self.word(self.statement(at));
        let is_kept =
            matches!(first, "static" | "extern") || !matches!(self.word(after), ";" | ",");
        let is_used = one
            .outside
            .iter()
            .any(|&other| other != at && other < self.range.start);
        is_parameter || is_kept || is_used || self.is_again(one.declared)
    }

    /// The line of the declaration at an offset, when it is only for this name.
    fn line_of(&self, declared: usize) -> Option<Range<usize>> {
        let at = self.number_of(declared);
        let first = self.statement(at);
        let last = self.end_of_statement(first)?;
        let is_alone = (first..last).all(|at| self.word(at) != ",")
            && matches!(self.before(first), ";" | "{" | "}");
        let start = self.line_start(self.words[first].0.start);
        let end = self.text[self.words[last].0.end..]
            .iter()
            .position(|byte| *byte == b'\n')?;
        let end = self.words[last].0.end + end + 1;
        // Nothing else is on the line, not even a comment.
        let own = &self.text[self.words[first].0.start..self.words[last].0.end];
        let is_whole = self.text[start..end].trim_ascii() == own;
        (is_alone && is_whole).then_some(start..end)
    }

    /// Whether a word is in a statement of the selection itself, and not in a block inside it.
    fn is_first_level(&self, at: usize) -> bool {
        let mut start = self.range.start;
        while let Some(end) = self
            .end_of_statement(start)
            .filter(|end| *end < self.range.end)
        {
            if (start..=end).contains(&at) {
                let first = self.word(start);
                return first != "{"
                    && !matches!(first, "if" | "for" | "while" | "do" | "switch")
                    && !self.is_control(start + 1);
            }
            start = end + 1;
        }
        false
    }

    /// Whether the type of a variable is only known inside the function.
    fn is_local_type(&self, declared: &Declared) -> bool {
        let last = declared.kind.base.rsplit(' ').next().unwrap_or_default();
        (1..self.words.len()).any(|at| {
            let is_it = self.word(at) == last;
            is_it
                && (self.word(at + 1) == "{"
                    || self.word(at + 1) == ";" && self.word(at - 1) == "}")
        })
    }

    /// How the function has a variable that is declared before the lines.
    fn way(&self, one: &Variable, declared: &Declared) -> Option<Way> {
        let end = self.range.end;
        let is_read_after = one.outside.iter().any(|&at| at >= end);
        let has_value = self.has_value(one);
        // `char name[size]`
        let is_sized_here = declared.arrays.iter().any(|size| {
            let words = size.split(|one: char| !one.is_alphanumeric() && one != '_');
            let mut words = words
                .filter(|word| word.starts_with(|one: char| one.is_alphabetic() || one == '_'));
            words.any(|word| {
                (0..self.words.len()).any(|at| self.word(at) == word && self.declared(at).is_some())
            })
        });
        if !has_value && !is_read_after && !is_sized_here {
            return Some(Way::Own);
        }
        if !declared.arrays.is_empty() {
            // Only its address goes there: the size of an array isn't the one of a pointer.
            let is_whole = one.inside.iter().any(|&at| {
                let before = self.word(at.wrapping_sub(1));
                before == "sizeof"
                    || self.has_address(at)
                    || before == "("
                        && matches!(
                            self.word(at.wrapping_sub(2)),
                            "sizeof" | "typeof" | "__typeof__"
                        )
                    || self.is_in_macro(at)
            });
            let has_name = declared.arrays[1..]
                .iter()
                .any(|size| size.contains(|one: char| one.is_alphabetic()));
            return (!is_whole && !has_name).then_some(Way::Value);
        }
        let mut inside = Use::Read;
        for &at in &one.inside {
            inside = inside.max(self.use_of(at)?);
        }
        let at = self.number_of(one.declared);
        let first = self.word(self.statement(at));
        // Something else can have its address, and change it.
        let is_shared = one.outside.iter().any(|&other| {
            other != at
                && self.use_of(other).unwrap_or(Use::Shared) == Use::Shared
                && self.word(other + 1) != "."
        });
        let is_pointer =
            inside == Use::Shared || is_shared || first == "static" && inside == Use::Written;
        if is_pointer {
            // Nothing has the address of a `register`.
            return (!declared.is_strange && first != "register").then_some(Way::Pointer);
        }
        let is_read_after = is_read_after || self.is_again(one.declared);
        if inside == Use::Read || !is_read_after {
            return Some(Way::Value);
        }
        if declared.is_strange {
            return None;
        }
        Some(match has_value && !self.is_first_written(one) {
            true => Way::Given,
            false => Way::New,
        })
    }

    /// Whether the address of the variable is taken: `&a`, or `&(a.b)`.
    fn has_address(&self, at: usize) -> bool {
        let mut before = at.wrapping_sub(1);
        while self.word(before) == "(" && !self.is_two_sided(before) {
            before = before.wrapping_sub(1);
        }
        self.word(before) == "&"
            && !self.is_two_sided(before)
            && !matches!(self.word(at + 1), "[" | "->")
    }

    /// Whether a `&` or a `*` is between two values.
    fn is_two_sided(&self, at: usize) -> bool {
        at.checked_sub(1).is_some_and(|before| {
            let word = self.word(before);
            let is_name = word.starts_with(|one: char| one.is_alphanumeric() || one == '_');
            matches!(word, ")" | "]")
                || is_name && !matches!(word, "return" | "case" | "else" | "do" | "sizeof")
        })
    }

    /// Whether the lines start by writing the variable, whatever its value is before.
    fn is_first_written(&self, one: &Variable) -> bool {
        let Some(&first) = one.inside.first() else {
            return false;
        };
        let is_start = self.statement(first) == first
            && self.is_first_level(first)
            && self.word(first + 1) == "=";
        let end = self.end_of_statement(first).unwrap_or(first);
        is_start && !one.inside[1..].iter().any(|&at| at <= end)
    }

    fn is_in_macro(&self, at: usize) -> bool {
        self.call_around(at)
            .is_some_and(|(name, _)| self.is_macro(name))
    }

    /// The word of the call around an argument, and the number of this argument.
    fn call_around(&self, at: usize) -> Option<(usize, usize)> {
        let mut depth = 0;
        let mut number = 0;
        for before in (0..at).rev() {
            match self.word(before) {
                ")" | "]" | "}" => depth += 1,
                "(" if depth == 0 => {
                    let name = before.checked_sub(1)?;
                    let is_name = self
                        .word(name)
                        .starts_with(|one: char| one.is_alphabetic() || one == '_');
                    return is_name.then_some((name, number));
                }
                "[" | "{" if depth == 0 => return None,
                "(" | "[" | "{" => depth -= 1,
                "," if depth == 0 => number += 1,
                ";" if depth == 0 => return None,
                _ => {}
            }
        }
        None
    }

    /// What the code does with the variable at a word. `None` when nothing says it.
    fn use_of(&self, at: usize) -> Option<Use> {
        let (before, after) = (self.word(at.wrapping_sub(1)), self.word(at + 1));
        // A field can be an array, and then `a.b` is an address.
        if after == "." || self.has_address(at) {
            return Some(Use::Shared);
        }
        if super::variable::strength(after) == Some(1)
            || matches!(after, "++" | "--")
            || matches!(before, "++" | "--")
        {
            return Some(Use::Written);
        }
        let Some((name, number)) = self
            .call_around(at)
            .filter(|(name, _)| self.is_macro(*name))
        else {
            return Some(Use::Read);
        };
        self.use_in_macro(self.word(name), number, &mut HashSet::new())
    }

    /// What a macro does with one of its arguments.
    fn use_in_macro(
        &self,
        name: &str,
        number: usize,
        seen: &mut HashSet<(String, usize)>,
    ) -> Option<Use> {
        let mut found = Use::Read;
        if !seen.insert((name.to_owned(), number)) {
            return Some(found);
        }
        for body in self.macros(name) {
            let last = body.parameters.len().saturating_sub(1);
            let Some(parameter) = body.parameters.get(number.min(last)) else {
                continue;
            };
            let is = |at: usize, all: &[&str]| {
                body.words
                    .get(at)
                    .is_some_and(|word| all.contains(&&**word))
            };
            for at in (0..body.words.len()).filter(|&at| body.words[at] == *parameter) {
                // `(a)`
                let (mut before, mut after) = (at.wrapping_sub(1), at + 1);
                while is(before, &["("]) && is(after, &[")"]) {
                    (before, after) = (before.wrapping_sub(1), after + 1);
                }
                if is(before, &["##"]) || is(after, &["##"]) {
                    return None;
                }
                let is_assigned = body
                    .words
                    .get(after)
                    .is_some_and(|word| super::variable::strength(word) == Some(1));
                found = found.max(if is(before, &["&"]) || is(after, &["."]) {
                    Use::Shared
                } else if is_assigned || is(before, &["++", "--"]) || is(after, &["++", "--"]) {
                    Use::Written
                } else {
                    Use::Read
                });
                if let Some((inner, inner_number)) = body.call_around(at)
                    && !self.macros(&inner).is_empty()
                {
                    found = found.max(self.use_in_macro(&inner, inner_number, seen)?);
                }
            }
        }
        Some(found)
    }
}

/// What a macro becomes, as words.
struct Body {
    parameters: Vec<String>,
    words: Vec<String>,
}

impl Body {
    /// From the text after its name.
    fn read(text: &[u8]) -> Option<Self> {
        let has_parameters = text.first() == Some(&b'(');
        let source = c_parser::Source::new(text);
        let tokens = source.tokens();
        let tokens = tokens.iter().filter(|token| token.kind.is_significant());
        let mut words: Vec<String> = tokens
            .map(|token| String::from_utf8_lossy(&source.text(token)).into_owned())
            .collect();
        let mut parameters = Vec::new();
        if has_parameters {
            let close = words.iter().position(|word| word == ")")?;
            let own = words
                .drain(..=close)
                .filter(|word| !matches!(&**word, "(" | ")" | ","));
            parameters = own
                .map(|word| {
                    if word == "..." {
                        "__VA_ARGS__".to_owned()
                    } else {
                        word
                    }
                })
                .collect();
        }
        Some(Self { parameters, words })
    }

    /// `int a = 1;` in it: it isn't the one of the function.
    fn declares(&self, name: &str) -> bool {
        let is_word = |word: &str| word.starts_with(|one: char| one.is_alphabetic() || one == '_');
        (1..self.words.len()).any(|at| {
            self.words[at] == name
                && (is_word(&self.words[at - 1]) || self.words[at - 1] == "*")
                && self
                    .words
                    .get(at + 1)
                    .is_some_and(|word| matches!(&**word, "=" | ";" | "," | "["))
        }) || (1..self.words.len())
            .any(|at| self.words[at] == name && matches!(&*self.words[at - 1], "." | "->"))
    }

    fn call_around(&self, at: usize) -> Option<(String, usize)> {
        let (mut depth, mut number) = (0, 0);
        for before in (0..at).rev() {
            match &*self.words[before] {
                ")" | "]" | "}" => depth += 1,
                "(" if depth == 0 => {
                    let name = &self.words[before.checked_sub(1)?];
                    let is_name = name.starts_with(|one: char| one.is_alphabetic() || one == '_');
                    // `f((a))`
                    if !is_name {
                        number = 0;
                        continue;
                    }
                    return Some((name.clone(), number));
                }
                "(" | "[" | "{" if depth > 0 => depth -= 1,
                "[" | "{" | ";" => return None,
                "," if depth == 0 => number += 1,
                _ => {}
            }
        }
        None
    }
}

struct Writer<'w, 's, 'p> {
    own: &'w Selected<'s, 'p>,
    name: &'w str,
    parameters: Vec<String>,
    arguments: Vec<String>,
    /// The words that are now behind a pointer.
    pointers: HashSet<usize>,
    /// The line that declares what the function gives back.
    first: Vec<String>,
    /// The declarations that nothing needs any more in the old function.
    removed: Vec<Range<usize>>,
    /// The type of the value that is given back, its name, and whether the lines declared it.
    given: Option<(super::kinds::Kind, String, bool)>,
}

impl Writer<'_, '_, '_> {
    fn add(&mut self, way: Way, declared: &Declared, one: &Variable) -> Option<()> {
        let name = self.own.word(one.inside[0]).to_owned();
        match way {
            Way::Pointer => {
                let mut kind = declared.kind.clone();
                kind.stars += 1;
                self.parameters.push(kind.declare(&name));
                self.arguments.push(format!("&{name}"));
                self.pointers.extend(&one.inside);
                return Some(());
            }
            Way::Own => {
                self.first.push(format!("{};", declared.text));
                self.removed.extend(self.own.line_of(one.declared));
                return Some(());
            }
            Way::New => {
                self.first
                    .push(format!("{};", declared.kind.declare(&name)));
                self.given = Some((declared.kind.clone(), name, false));
                return Some(());
            }
            Way::Given => self.given = Some((declared.kind.clone(), name.clone(), false)),
            Way::Value => {}
        }
        let parameter = match &declared.arrays[..] {
            [] if declared.is_strange => declared.text.clone(),
            [] => declared.kind.declare(&name),
            [_] if !declared.is_strange => {
                let mut kind = declared.kind.clone();
                kind.stars += 1;
                kind.declare(&name)
            }
            _ => declared.text.clone(),
        };
        self.parameters.push(parameter);
        self.arguments.push(name);
        Some(())
    }

    /// The lines, with `*a` for what is now behind a pointer.
    fn body(&self, selected: Range<usize>) -> String {
        let own = self.own;
        let mut out = String::new();
        let mut last = selected.start;
        for at in own.range.clone().filter(|at| self.pointers.contains(at)) {
            let word = &own.words[at].0;
            let before = own.word(at.wrapping_sub(1));
            // `&a` is only `a`.
            let has_address = before == "&"
                && !own.is_two_sided(at - 1)
                && !matches!(own.word(at + 1), "." | "[" | "->");
            let start = if has_address {
                own.words[at - 1].0.start
            } else {
                word.start
            };
            out += &String::from_utf8_lossy(&own.text[last..start]);
            let name = own.word(at);
            // `a.b`
            if own.word(at + 1) == "." && !own.is_in_macro(at) {
                out += &format!("{name}->");
                last = own.words[at + 1].0.end;
                continue;
            }
            let is_held =
                matches!(own.word(at + 1), "[" | "(" | "->" | "++" | "--") || own.is_in_macro(at);
            // `b/a` can't become `b/*a`.
            let is_stuck = own.text[..start].ends_with(b"/")
                || own.text[..start].ends_with(b"*") && own.is_two_sided(at - 1);
            out += &match (has_address, is_held || is_stuck) {
                (true, _) => name.to_owned(),
                (_, true) => format!("(*{name})"),
                _ => format!("*{name}"),
            };
            last = word.end;
        }
        out + &String::from_utf8_lossy(&own.text[last..selected.end])
    }

    fn write(self, selected: Range<usize>) -> Option<Extracted> {
        let own = self.own;
        let body = own.words.iter().position(|(_, word, _)| word == "{")?;
        let around = own.function;
        // The braces of a block are the ones of the function.
        let is_block = own.word(own.range.start) == "{"
            && own.pair(own.range.start) == Some(own.range.end - 1);
        let mut lines = selected.clone();
        if is_block {
            let inside = &own.text[selected.start + 1..selected.end - 1];
            lines.start = selected.end - 1 - inside.trim_ascii_start().len();
            lines.end = selected.start + 1 + inside.trim_ascii_end().len();
            if lines.is_empty() {
                return None;
            }
        }
        // One more level than the function, as its first line has it. A line of the preprocessor, or a label, has no spaces.
        let mut levels = own.words[body + 1..]
            .iter()
            .map(|(word, ..)| own.indent(word.start));
        let level = levels.find(|level| !level.is_empty());
        let level = level.unwrap_or_else(|| "    ".to_owned());
        // The code can start after a brace: `{ a();`.
        let old = &own.text[own.line_start(lines.start)..lines.start];
        let old: String = String::from_utf8_lossy(old)
            .chars()
            .map(|one| if one == '\t' { one } else { ' ' })
            .collect();
        let text = self.body(lines);
        let lines = text.split('\n').enumerate().map(|(number, line)| {
            let line = match number {
                0 => line.to_owned(),
                _ => without_indent(line, &old),
            };
            match line.trim().is_empty() {
                true => String::new(),
                false => format!("{level}{line}"),
            }
        });
        let mut inside: Vec<String> = Vec::new();
        inside.extend(self.first.iter().map(|line| format!("{level}{line}")));
        inside.extend(lines);
        if let Some((_, name, _)) = &self.given {
            inside.push(format!("{level}return {name};"));
        }
        let parameters = match self.parameters.is_empty() {
            true => "void".to_owned(),
            false => self.parameters.join(", "),
        };
        let head = own.text.get(around.range().start..around.word().start)?;
        let is_inline = c_linker::words::words(head, b"inline").next().is_some();
        let start = if is_inline {
            "static inline "
        } else {
            "static "
        };
        let declared = match &self.given {
            Some((kind, ..)) => kind.declare(self.name),
            None => format!("void {}", self.name),
        };
        let brace = own.words[body].0.start;
        let close = own.words[body - 1].0.end;
        let brace = if own.text.get(close..brace)?.contains(&b'\n') {
            "\n{"
        } else {
            " {"
        };
        let (before, after) = own.guards()?;
        let start = format!("{before}{}{start}", own.sections(head)?);
        let function = format!(
            "{start}{declared}({parameters}){brace}\n{}\n}}\n{after}\n",
            inside.join("\n")
        );
        let at = lines_of(own.path, own.text, around).start;
        let call = format!("{}({});", self.name, self.arguments.join(", "));
        let call = match &self.given {
            Some((kind, name, true)) => format!("{} = {call}", kind.declare(name)),
            Some((_, name, false)) => format!("{name} = {call}"),
            None => call,
        };
        let mut edits = vec![(at..at, function), (selected, call)];
        edits.extend(self.removed.into_iter().map(|line| (line, String::new())));
        edits.sort_by_key(|(range, _)| range.start);
        Some(Extracted {
            name: self.name.to_owned(),
            at: at + start.len() + declared.len() - self.name.len(),
            edits,
        })
    }
}

/// A line without the spaces that all of them have. Tabs and spaces can be mixed.
fn without_indent(line: &str, old: &str) -> String {
    const TAB: usize = 8;
    if let Some(line) = line.strip_prefix(old) {
        return line.to_owned();
    }
    let width = |spaces: &str| {
        spaces.chars().fold(0, |width, one| match one {
            '\t' => (width / TAB + 1) * TAB,
            _ => width + 1,
        })
    };
    let own = line.trim_start();
    let left = width(&line[..line.len() - own.len()]).saturating_sub(width(old));
    format!("{}{own}", " ".repeat(left))
}
