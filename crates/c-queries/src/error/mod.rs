//! What is wrong in a file, while it is being written.
//!
//! Not all that a compiler says: only what is wrong on every computer, on all the `#if` sides.

mod attributes;
mod declared;
mod doubt;
mod escapes;
mod names;
mod scopes;
mod similar;
mod sure;
mod unused;
mod written;

use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use c_linker::{FileId, Kind, Place, Project, View};
use c_parser::{
    Condition, Directives, Mistake, MistakeKind, Mistakes, Problem, ProblemKind, Source, UseKind,
    is_header, is_template,
};

use crate::Code;
use crate::definition::shown_condition;
use crate::known::Known;
use crate::late::within;
pub use doubt::Before;
use names::Names;
use sure::Sure;
use written::Written;

/// Something to show under the code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The offsets of what is underlined, in bytes.
    pub range: Range<usize>,
    pub kind: DiagnosticKind,
    pub message: String,
    /// On all the `#if` sides. The message says when, if it isn't.
    pub is_always: bool,
    /// The other place to look at in the same file, and why.
    pub other: Option<(Range<usize>, String)>,
    pub fix: Option<Fix>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticKind {
    /// It isn't C.
    Syntax,
    /// An `#include` that leads nowhere.
    MissingFile,
    UnknownName,
    UnknownField,
    /// A call with too many arguments, or not enough.
    Arguments,
    /// It compiles, but the header is not protected against being read twice.
    BrokenGuard,
    /// It compiles, and does nothing.
    UselessInclude,
    /// The side of an `#if` that no build has.
    NeverTrue,
    /// A `static` function, a local variable or a label.
    Unused,
    /// A parameter of a function that only its file calls.
    UnusedParameter,
    /// Its attribute says that something else should be used.
    Old,
    /// The result of a function that must be used, and isn't.
    IgnoredResult,
    /// The same variable, label or `case` twice.
    Repeated,
    /// A `goto` that leads nowhere.
    UnknownLabel,
    /// A `break` outside of a loop, a `case` outside of a `switch`.
    Misplaced,
    /// The end of a function that must give a value.
    MissingReturn,
    /// A `return` without the value, or with one that nobody wants.
    ReturnValue,
    /// A variable that is read before it has a value.
    NoValue,
    /// `if (a = b)`
    AssignedTest,
    /// `if (a);`
    EmptyBody,
    /// A statement that looks as if it was in the `if` above.
    Indentation,
    /// `a == b;`
    DoesNothing,
    /// A function that isn't the same as its declaration.
    Different,
    /// A `switch` that forgets some values of its `enum`.
    MissingCase,
    /// The arguments of `printf` or of `scanf` aren't the ones that its text wants.
    Format,
    /// A structure for something else.
    WrongType,
    /// A pointer for a number, a number for a pointer, or a pointer to something else.
    WrongPointer,
    /// `a->b` on a structure, `a.b` on a pointer, `*a` on a number.
    NotAPointer,
    /// `5 = a`
    NotAPlace,
    /// A calculation on a structure.
    NotANumber,
    /// `a(1)`, when `a` is an `int`.
    NotAFunction,
    /// A pointer to something `const` that becomes one that can change it.
    ConstRemoved,
    ConstWritten,
    /// `a < b`, where only one of them has a sign.
    SignCompared,
    /// `unsigned char a = 300;`
    TooBig,
    /// An index after the end of an array.
    OutOfArray,
    DividedByZero,
    LongShift,
    /// `memset(a, 0, sizeof(a))`, where `a` is a pointer.
    PointerSize,
    /// The address of a local variable.
    ReturnedLocal,
    /// `"\q"`
    UnknownEscape,
    /// The value of something that gives none: a function that returns `void`.
    VoidValue,
    /// A variable in a `case`, or a call in the first value of a global variable.
    NotAConstant,
    /// `void a;`, `int a[];`
    WrongDeclaration,
    /// `a & 1 == 0`
    Order,
    /// `a != 1 || a != 2`
    AlwaysSame,
    /// `a == "b"`
    TextCompared,
    /// `a++ + a`
    NoOrder,
    /// `{ .a = 1, .a = 2 }`
    GivenTwice,
    MacroRedefined,
    /// A search took too long, and its answers are not there.
    NotChecked,
    /// `2147483647 + 1`.
    Overflow,
    /// `long c = a * b;`, with two `int`s.
    EarlyOverflow,
    /// `int a = 1.5;`, or 5 in 2 bits.
    LostValue,
    /// A value of an `enum` in another one.
    MixedEnums,
    /// A pointer with a number, or with another type of pointer.
    PointerCompared,
    /// `(int)pointer`.
    CutPointer,
    /// `abs(a)`, when `a` has no sign.
    UselessAbs,
    /// A `size_t` in a `short`.
    SizeLost,
    /// Every conversion that can lose something.
    LossyConversion,
    /// Every conversion that can change a sign.
    SignConversion,
    /// `char *` for `unsigned char *`.
    PointerSign,
    /// A cast that removes `const`.
    ConstCast,
    /// `(int *)text`.
    CastAlign,
}

impl DiagnosticKind {
    /// Whether it is shown when nobody asks for it. The others are there too often in code that works.
    pub fn is_usual(self) -> bool {
        !matches!(
            self,
            Self::SignCompared
                | Self::LossyConversion
                | Self::SignConversion
                | Self::PointerSign
                | Self::ConstCast
                | Self::CastAlign
        )
    }

    /// Whether the compiler refuses it. The others compile, and are only useless or dangerous.
    pub fn is_error(self) -> bool {
        match self {
            Self::Syntax
            | Self::MissingFile
            | Self::UnknownName
            | Self::UnknownField
            | Self::Arguments
            | Self::Repeated
            | Self::UnknownLabel
            | Self::Misplaced
            | Self::Different
            | Self::WrongType
            | Self::NotAPointer
            | Self::NotAPlace
            | Self::NotANumber
            | Self::NotAFunction
            | Self::VoidValue
            | Self::NotAConstant
            | Self::WrongDeclaration
            | Self::ConstWritten => true,
            Self::BrokenGuard
            | Self::UselessInclude
            | Self::NeverTrue
            | Self::Unused
            | Self::UnusedParameter
            | Self::Old
            | Self::IgnoredResult
            | Self::MissingReturn
            | Self::ReturnValue
            | Self::NoValue
            | Self::AssignedTest
            | Self::EmptyBody
            | Self::Indentation
            | Self::DoesNothing
            | Self::MissingCase
            | Self::Format
            | Self::WrongPointer
            | Self::ConstRemoved
            | Self::SignCompared
            | Self::TooBig
            | Self::OutOfArray
            | Self::DividedByZero
            | Self::LongShift
            | Self::PointerSize
            | Self::ReturnedLocal
            | Self::UnknownEscape
            | Self::Order
            | Self::AlwaysSame
            | Self::TextCompared
            | Self::NoOrder
            | Self::GivenTwice
            | Self::MacroRedefined
            | Self::NotChecked
            | Self::Overflow
            | Self::EarlyOverflow
            | Self::LostValue
            | Self::MixedEnums
            | Self::PointerCompared
            | Self::CutPointer
            | Self::UselessAbs
            | Self::SizeLost
            | Self::LossyConversion
            | Self::SignConversion
            | Self::PointerSign
            | Self::ConstCast
            | Self::CastAlign => false,
        }
    }
}

/// A change that repairs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    /// What replaces each part of the text.
    pub edits: Vec<(Range<usize>, String)>,
}

/// `text` is the one of the editor. In order, and nothing for a header of the system.
pub fn diagnostics(code: &Code, path: &str, text: &[u8]) -> Vec<Diagnostic> {
    diagnostics_since(code, path, text, None)
}

/// The same, with the text that the file had when it was opened: what was already there can be something that letoscope doesn't
/// understand, and what is new is probably a mistake.
pub fn diagnostics_since(
    code: &Code,
    path: &str,
    text: &[u8],
    before: Option<Before>,
) -> Vec<Diagnostic> {
    diagnostics_within(code, path, text, before, Some(LIMIT))
}

/// The same, with the longest time of each search, or `None` for no limit. What a search that is too long found isn't given, and
/// [`DiagnosticKind::NotChecked`] says it.
pub fn diagnostics_within(
    code: &Code,
    path: &str,
    text: &[u8],
    before: Option<Before>,
    limit: Option<Duration>,
) -> Vec<Diagnostic> {
    let Some(file) = code.project.find_file(path) else {
        return Vec::new();
    };
    let source = Source::of_file(path, text);
    let found = Mistakes::read(&source, path, code.project.macros());
    let is_strange = |one: &&Problem| one.kind == ProblemKind::NotUnderstood;
    let checker = Checker {
        code,
        file,
        text,
        can_be_strange: path.ends_with(".c")
            && found.problems.iter().filter(is_strange).count() <= 3,
    };
    let mistakes = found.list.iter().filter_map(|one| checker.mistake(one));
    let mut list: Vec<Diagnostic> = mistakes.collect();
    let is_of_braces = |one: &Problem| {
        use ProblemKind::*;
        matches!(
            one.kind,
            BraceNeverClosed | StatementOutsideFunction | UnexpectedClosing
        )
    };
    let brace = found
        .problems
        .iter()
        .any(is_of_braces)
        .then(|| wrong_brace(&source))
        .flatten();
    // The other ones come from it.
    let has_brace = brace.is_some();
    let problems = found.problems.iter();
    let problems = problems.filter(|one| !has_brace || !is_of_braces(one));
    let problems = problems.filter_map(|one| checker.problem(one)).chain(brace);
    for one in problems.collect::<Vec<_>>() {
        // The same thing, seen in another way.
        let is_near = |other: &Diagnostic| checker.is_same_line(other.range.start, one.range.start);
        if !list.iter().any(is_near) {
            list.push(one);
        }
    }
    // What comes after a mistake isn't read as it will be.
    let line = |at: usize| {
        text[..at]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |end| end + 1)
    };
    let end = list.iter().map(|one| line(one.range.start)).min();
    let known = Known::new(*code);
    let names = Names {
        known: &known,
        file,
        text,
        before,
    };
    // A line that isn't finished is not in the project.
    let (others, is_whole) = if code.project.has_text(file, text) {
        let directives = Directives::read(&source, &source.tokens());
        let sure = Sure {
            project: code.project,
            system: code.system,
            file,
            text,
            directives: &directives,
        };
        let project_when = &|at: usize| code.project.condition_at(file, at);
        let repeated = sure.repeated_includes();
        let written = Written::new(&names, &source, &directives);
        let includes = || {
            // They can take a long time in a header: `useless_in_header`.
            let found = (!is_header(path)).then(|| sure.includes(&|| false));
            let mut found = found.flatten().unwrap_or_default();
            found.retain(|one| !is_same_place(one, &repeated));
            found
        };
        together(
            limit,
            &[
                &|| names.includes(),
                &|| names.names(),
                &|| names.arguments(),
                &|| names.fields(),
                &includes,
                &|| repeated.clone(),
                &|| sure.guard().into_iter().collect(),
                &|| sure.never_true(),
                &|| sure.unused(),
                &|| unused::unused_locals(&known, file, text),
                &|| attributes::ignored(&known, file, text),
                &|| crate::ways::mistakes(&known, file, text),
                &|| crate::ways::wrong_types(&known, file, text, (0, 4)),
                &|| crate::ways::wrong_types(&known, file, text, (1, 4)),
                &|| crate::ways::wrong_types(&known, file, text, (2, 4)),
                &|| crate::ways::wrong_types(&known, file, text, (3, 4)),
                &|| escapes::unknown(project_when, text, &source, &directives),
                &|| declared::twice(&known, file, text),
                &|| declared::different(&known, file),
                &|| declared::missing_cases(&known, file, text),
                &|| declared::variables(&known, file, text),
                &|| written.all(),
                &|| crate::ways::wrong_tables(&known, file, text),
            ],
        )
    } else {
        (Vec::new(), true)
    };
    // `START { int a = f();`, when nobody knows that the macro starts a function.
    let is_outside = |one: &Problem| one.kind == ProblemKind::StatementOutsideFunction;
    let is_hidden = found.problems.iter().any(is_outside);
    let others = others.into_iter();
    let others = others.filter(|one| !is_hidden || one.kind != DiagnosticKind::NotAConstant);
    list.extend(others.filter(|one| end.is_none_or(|end| one.range.start < end)));
    if !is_whole {
        let first = text.iter().position(|byte| *byte == b'\n');
        list.push(Diagnostic {
            range: 0..first.unwrap_or(text.len()),
            kind: DiagnosticKind::NotChecked,
            message: "this file takes too long: some of its errors are not looked for".to_owned(),
            is_always: true,
            other: None,
            fix: None,
        });
    }
    list.sort_by_key(|one| (one.range.start, one.range.end));
    list
}

/// The code can be deep.
const STACK: usize = 8 << 20;

/// The longest time of one search, when nobody chooses another one. The slowest file of the projects that were tried needs half
/// of it.
pub const LIMIT: Duration = Duration::from_secs(10);

/// Does all the searches, with all the cores. What they find stays in order. `false` when one of them took too long.
fn together(
    limit: Option<Duration>,
    searches: &[&(dyn Fn() -> Vec<Diagnostic> + Sync)],
) -> (Vec<Diagnostic>, bool) {
    let next = AtomicUsize::new(0);
    let is_whole = AtomicBool::new(true);
    let work = || {
        let mut found = Vec::new();
        loop {
            let number = next.fetch_add(1, Ordering::Relaxed);
            let Some(search) = searches.get(number) else {
                return found;
            };
            match within(limit, search) {
                Some(list) => found.push((number, list)),
                None => is_whole.store(false, Ordering::Relaxed),
            }
        }
    };
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let mut all = thread::scope(|scope| {
        let others = (1..threads.min(searches.len())).filter_map(|_| {
            let builder = thread::Builder::new().stack_size(STACK);
            // Without room for a thread, the others do its work.
            builder.spawn_scoped(scope, work).ok()
        });
        let others: Vec<_> = others.collect();
        let mut all = work();
        for other in others {
            match other.join() {
                Ok(found) => all.extend(found),
                Err(crash) => std::panic::resume_unwind(crash),
            }
        }
        all
    });
    all.sort_by_key(|(number, _)| *number);
    let all = all.into_iter().flat_map(|(_, found)| found).collect();
    (all, is_whole.into_inner())
}

/// Whether one of the others is at the same place.
fn is_same_place(one: &Diagnostic, others: &[Diagnostic]) -> bool {
    others.iter().any(|other| other.range == one.range)
}

/// The `#include`s of a header that no file of the project needs. `others` is what [`diagnostics`] found. All the files that
/// include it are looked at: it can take seconds in Linux, so it stops with `None` once `is_cancelled`.
pub fn useless_in_header(
    code: &Code,
    path: &str,
    text: &[u8],
    others: &[Diagnostic],
    is_cancelled: &dyn Fn() -> bool,
) -> Option<Vec<Diagnostic>> {
    let file = code.project.find_file(path).filter(|_| is_header(path));
    let Some(file) = file.filter(|&file| code.project.has_text(file, text)) else {
        return Some(Vec::new());
    };
    let source = Source::of_file(path, text);
    let directives = Directives::read(&source, &source.tokens());
    let sure = Sure {
        project: code.project,
        system: code.system,
        file,
        text,
        directives: &directives,
    };
    let mut found = sure.includes(is_cancelled)?;
    // What comes after a mistake isn't read as it will be.
    let mistakes = others
        .iter()
        .filter(|one| one.kind == DiagnosticKind::Syntax);
    let end = mistakes.map(|one| one.range.start).min();
    found.retain(|one| end.is_none_or(|end| one.range.start < end) && !is_same_place(one, others));
    Some(found)
}

/// The brace that is probably wrong, when there are too many of one kind. The two of a pair are on lines with the same
/// indentation, so the first pair that isn't, in the function where the count is wrong, says where it is.
fn wrong_brace(source: &Source) -> Option<Diagnostic> {
    let bytes = source.bytes();
    let tokens = source.tokens();
    let directives = Directives::read(source, &tokens);
    let mut lines = directives.list.iter().peekable();
    let line_of = |offset: usize| {
        let end = bytes[..offset].iter().rposition(|byte| *byte == b'\n');
        end.map_or(0, |end| end + 1)
    };
    let indentation = |offset: usize| -> usize {
        let line = bytes[line_of(offset)..].iter();
        let spaces = line.take_while(|byte| matches!(byte, b' ' | b'\t'));
        spaces.map(|byte| if *byte == b'\t' { 8 } else { 1 }).sum()
    };
    let is_first = |at: usize| bytes[line_of(at)..at].iter().all(u8::is_ascii_whitespace);
    let diagnostic = |range: Range<usize>, message: &str| Diagnostic {
        range,
        kind: DiagnosticKind::Syntax,
        message: message.to_owned(),
        is_always: true,
        other: None,
        fix: None,
    };
    let mut open: Vec<usize> = Vec::new();
    // Since the end of the last function that is right.
    let mut wrong: Option<Diagnostic> = None;
    let mut last_end = 0;
    for token in &tokens {
        while lines.next_if(|line| line.end <= token.start()).is_some() {}
        let is_directive = lines.peek().is_some_and(|line| line.start <= token.start());
        if is_directive || !token.is_brace() {
            continue;
        }
        let at = token.start();
        match bytes[at] {
            b'{' => open.push(at),
            b'}' => {
                let Some(start) = open.pop() else {
                    return wrong.or_else(|| {
                        let head = head_without_brace(source, last_end..at);
                        let head = head.map(|head| diagnostic(head, "a `{` is missing after this"));
                        head.or_else(|| Some(diagnostic(at..at + 1, "this `}` closes nothing")))
                    });
                };
                if !is_first(at) || line_of(start) == line_of(at) {
                    continue;
                }
                let (first, last) = (indentation(start), indentation(at));
                if last < first {
                    let found = || diagnostic(start..start + 1, "this `{` is never closed");
                    wrong.get_or_insert_with(found);
                } else if last > first {
                    let message = "this `}` closes nothing: a `{` is missing before it";
                    wrong.get_or_insert_with(|| diagnostic(at..at + 1, message));
                } else if open.is_empty() {
                    wrong = None;
                    last_end = at + 1;
                }
            }
            _ => {}
        }
    }
    let last = open.pop()?;
    wrong.or_else(|| Some(diagnostic(last..last + 1, "this `{` is never closed")))
}

/// `int f(int a)`, before the code of the function. The code to look at ends with the brace that closes it.
fn head_without_brace(source: &Source, range: Range<usize>) -> Option<Range<usize>> {
    let bytes = source.bytes();
    let mut lines = bytes[range.clone()].split_inclusive(|byte| *byte == b'\n');
    let mut start = range.start;
    let mut head = None;
    for line in &mut lines {
        let text = line.trim_ascii_end();
        if text.ends_with(b")") && !text.starts_with(b"#") {
            head = Some(start + text.len() - 1..start + text.len());
        } else if text.first().is_some_and(u8::is_ascii_whitespace) && head.is_some() {
            return head;
        }
        start += line.len();
    }
    head
}

struct Checker<'a> {
    code: &'a Code<'a>,
    file: FileId,
    text: &'a [u8],
    /// Not the table of values that another file includes.
    can_be_strange: bool,
}

impl Checker<'_> {
    fn mistake(&self, found: &Mistake) -> Option<Diagnostic> {
        if !found
            .names
            .iter()
            .all(|&name| self.is_not_macro(name, name == found.at))
            || is_assembly(&found.when)
        {
            return None;
        }
        let what = match found.kind {
            MistakeKind::MissingSemicolon => "a `;` is missing",
            MistakeKind::MissingColon => "a `:` is missing",
            MistakeKind::MissingOperator => "a comma or an operator is missing",
            MistakeKind::MissingValue => "a value is missing",
            MistakeKind::MissingRound => "a `)` is missing",
            MistakeKind::MissingSquare => "a `]` is missing",
            MistakeKind::ExtraRound => "this `)` closes nothing",
            MistakeKind::MissingName => "a name is missing",
            MistakeKind::MissingOpen => "a `(` is missing",
            MistakeKind::MissingWhile => "the `while` of this `do` is missing",
            MistakeKind::LoneElse => "there is no `if` before this `else`",
            MistakeKind::ShortFor => "a `for` needs two `;`: one is missing",
            MistakeKind::LongFor => "a `for` needs two `;`: there are too many of them",
            MistakeKind::MissingParameter => "a parameter is missing",
            MistakeKind::MissingComma => "a `,` is missing",
            MistakeKind::CommaForSemicolon => "a `;` is needed here, and not a `,`",
            MistakeKind::SemicolonForComma => "a `,` is needed here, and not a `;`",
            MistakeKind::TwoTypes => "there is already a type before this one",
            MistakeKind::TwoStorages => "only one of `static`, `extern` and `typedef` can be there",
            MistakeKind::KeywordForName => "this is a word of C: it can't be a name",
            MistakeKind::NumberForName => "a name can't start with a digit",
        };
        let after = match found.kind {
            MistakeKind::ExtraRound
            | MistakeKind::LoneElse
            | MistakeKind::ShortFor
            | MistakeKind::LongFor
            | MistakeKind::CommaForSemicolon
            | MistakeKind::SemicolonForComma
            | MistakeKind::TwoTypes
            | MistakeKind::TwoStorages
            | MistakeKind::KeywordForName
            | MistakeKind::NumberForName => "",
            _ => " after this",
        };
        let end = found.range.end;
        let fix = match found.kind {
            MistakeKind::MissingSemicolon => Some(("add the `;`", end..end, ";")),
            MistakeKind::MissingComma => Some(("add the `,`", end..end, ",")),
            MistakeKind::CommaForSemicolon => Some(("write a `;`", found.range.clone(), ";")),
            MistakeKind::SemicolonForComma => Some(("write a `,`", found.range.clone(), ",")),
            _ => None,
        };
        let fix = fix.map(|(title, range, text)| Fix {
            title: title.into(),
            edits: vec![(range, text.into())],
        });
        let is_bracket = matches!(
            found.kind,
            MistakeKind::MissingRound | MistakeKind::MissingSquare
        );
        let other = found
            .open
            .filter(|_| is_bracket)
            .map(|open| (open..open + 1, "this one is not closed".to_owned()));
        Some(Diagnostic {
            range: found.range.clone(),
            kind: DiagnosticKind::Syntax,
            message: with_condition(format!("{what}{after}"), &found.when),
            is_always: found.when == Condition::Always,
            other,
            fix,
        })
    }

    fn problem(&self, found: &Problem) -> Option<Diagnostic> {
        use ProblemKind::*;
        let is_in_line = matches!(
            found.kind,
            UnknownDirective | MissingName | InvalidParameters | InvalidCondition
        );
        // In an `#if 0`, a line can have anything.
        let when = self.code.project.condition_at(self.file, found.offset);
        let path = self.code.project.file(self.file).path();
        if is_in_line && (*when == Condition::Never || is_template(path)) {
            return None;
        }
        // Some headers are for the assembly, where a `#` can start a comment.
        if found.kind == UnknownDirective && !path.ends_with(".c") {
            return None;
        }
        let message = match found.kind {
            ProblemKind::WithoutIf => "there is no `#if` before it",
            ProblemKind::AfterElse => "it comes after the `#else`",
            ProblemKind::IfNeverClosed => "its `#endif` is missing",
            ProblemKind::BraceNeverClosed => "this `{` is never closed",
            ProblemKind::StatementOutsideFunction => "this statement is outside the functions",
            ProblemKind::UnknownDirective => "nothing in C starts with this",
            ProblemKind::MissingName => "a name is missing in this line",
            ProblemKind::InvalidParameters => "these can't be the parameters of a macro",
            ProblemKind::InvalidCondition => "this isn't a test that an `#if` can read",
            ProblemKind::NotUnderstood
                if self.can_be_strange
                    && !matches!(self.text.get(found.offset), Some(b'{' | b'}')) =>
            {
                "this isn't a declaration in C"
            }
            ProblemKind::UnexpectedClosing if self.text.get(found.offset) == Some(&b'}') => {
                "this `}` closes nothing"
            }
            _ => return None,
        };
        let line = self.text[found.offset..]
            .split(|byte| *byte == b'\n')
            .next()?;
        let length = if matches!(line.first(), Some(b'{' | b'}')) {
            1
        } else {
            line.trim_ascii_end().len()
        };
        Some(Diagnostic {
            range: found.offset..found.offset + length,
            kind: DiagnosticKind::Syntax,
            message: message.to_owned(),
            is_always: true,
            other: None,
            fix: None,
        })
    }

    /// Whether the name at this offset is known, and not as a macro: a macro can make right what is around it. `is_after`
    /// tells that it is after what is missing: it can be the type of the next declaration.
    fn is_not_macro(&self, start: usize, is_after: bool) -> bool {
        const CONSTANTS: [&str; 9] = [
            "NULL", "EOF", "true", "false", "errno", "stdin", "stdout", "stderr", "SIZE_MAX",
        ];
        let name = self.name_at(start);
        let is_right = |kind: Kind| match kind {
            Kind::Function | Kind::Variable | Kind::EnumValue => true,
            Kind::Typedef => is_after,
            _ => false,
        };
        let kinds = |project: &Project, places: &[Place]| -> Vec<Kind> {
            places
                .iter()
                .map(|&place| project.declared(place).kind)
                .collect()
        };
        let project = self.code.project;
        let found = project.find_name(&name).map(|id| {
            let links = View::new(project, self.file).links_to(id, UseKind::Call);
            let seen: Vec<Place> = links.list.iter().map(|link| link.place).collect();
            let seen = kinds(project, &[&seen[..], &links.declared].concat());
            if seen.is_empty() {
                kinds(project, project.declared_as(id))
            } else {
                seen
            }
        });
        if let Some(kinds) = found.filter(|kinds| !kinds.is_empty()) {
            return kinds.into_iter().all(is_right);
        }
        let system = self.code.system.map(|system| system.project);
        let found = system.and_then(|project| Some((project, project.find_name(&name)?)));
        let found = found.map_or_else(Vec::new, |(project, id)| {
            kinds(project, project.declared_as(id))
        });
        let is_field = || {
            let id = project.find_name(&name);
            id.is_some_and(|id| !project.with_field(id).is_empty())
        };
        let is_limit = || name.ends_with("_MAX") || name.ends_with("_MIN");
        // `putc` is a function and a macro.
        found.into_iter().any(is_right) || CONSTANTS.contains(&&*name) || is_limit() || is_field()
    }

    fn name_at(&self, start: usize) -> String {
        let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || !byte.is_ascii();
        let length = self.text[start..]
            .iter()
            .take_while(|byte| is_word(byte))
            .count();
        String::from_utf8_lossy(&self.text[start..start + length]).into_owned()
    }

    fn is_same_line(&self, one: usize, other: usize) -> bool {
        let (first, last) = (one.min(other), one.max(other));
        !self.text[first..last].contains(&b'\n')
    }
}

/// Says when it is wrong, if it isn't always.
pub(crate) fn with_condition(message: String, when: &Condition) -> String {
    match shown_condition(when) {
        Some(when) => format!("{message}, when {when}"),
        None => message,
    }
}

/// The headers that assembly files include have code that isn't C.
fn is_assembly(when: &Condition) -> bool {
    let is_name = |name: &str| ["__ASSEMBLY__", "__ASSEMBLER__", "_ASMLANGUAGE"].contains(&name);
    match when {
        Condition::Defined(name) => is_name(name),
        Condition::All(parts) => parts.iter().any(is_assembly),
        _ => false,
    }
}
