//! Compares what clang and our parser say about each name of a file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::ops::Range;

use c_parser::{CFile, DeclarationKind, DirectiveKind, Macros, ProblemKind, Source, UseKind};

use crate::facts::{Fact, Seen};

/// Words of C, for our parser. Some projects define them: `bool` can be a type or a macro.
const WORDS_OF_C: &[&[u8]] = &[
    b"alignas",
    b"alignof",
    b"asm",
    b"asm_inline",
    b"auto",
    b"bool",
    b"const",
    b"float",
    b"inline",
    b"int",
    b"noreturn",
    b"signed",
    b"static_assert",
    b"thread_local",
    b"typeof",
    b"volatile",
    b"__inline",
    b"__inline__",
    b"__signed__",
    b"__volatile__",
    b"_Decimal32",
];

/// A macro that only the build defines, with the name of the module, in Linux.
const GIVEN_BY_BUILD: &str = "__KBUILD_MODNAME";

/// Something that is not the same for clang and for us, at one place.
pub struct Difference {
    pub offset: usize,
    pub name: String,
    pub clang: String,
    pub ours: String,
    /// `None` when it has to be looked at.
    pub why: Option<Why>,
}

/// The known reasons.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    PointerOfAnotherFile,
    MacroArgument,
    DeclaredByMacro,
    TypeOrValue,
    WordOfC,
    FunctionFromTypedef,
    ContentFromMacro,
    Attribute,
    MacroNamedLikeField,
    FieldNamedLikeMacro,
    StorageInMacro,
    NotUnderstood,
    NameOrMacro,
    Alias,
    IncludedInFunction,
    NumberedName,
    NameFromBuild,
    TypeOf,
    CompilerFunction,
    VectorType,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::PointerOfAnotherFile => {
                "called through a pointer that is defined in another file"
            }
            Self::MacroArgument => "argument of a macro, which changes it or doesn't use it",
            Self::DeclaredByMacro => "local variable declared by a macro",
            Self::TypeOrValue => "one file is not enough to choose, and our parser says so",
            Self::WordOfC => "a word of C that the project defines",
            Self::FunctionFromTypedef => "function declared with a typedef: `foo_t f;`",
            Self::ContentFromMacro => "the content of the type is written by a macro",
            Self::Attribute => "in an attribute: clang doesn't say what it uses",
            Self::StorageInMacro => "`static` or `extern` is written by a macro",
            Self::NotUnderstood => "in a part that our parser doesn't understand, and reports",
            Self::NameOrMacro => "one file is not enough to say which word is the name",
            Self::Alias => "another name for a variable, that clang calls a definition",
            Self::IncludedInFunction => "in a file that is included inside a function",
            Self::MacroNamedLikeField => "a macro with the name of a field, a variable or a label",
            Self::NumberedName => "a name with a number chosen by the compiler",
            Self::NameFromBuild => "a name with a part that only the build gives",
            Self::TypeOf => "`typeof(a) b`: one file is not enough to know what `a` is",
            Self::CompilerFunction => {
                "a function of the compiler, that clang replaces with another one"
            }
            Self::VectorType => "the type of the values of a vector: clang doesn't say it",
            Self::FieldNamedLikeMacro => "a field with a name that looks like a macro",
        })
    }
}

/// What our parser says about one name.
#[derive(Default)]
struct Ours {
    declarations: Vec<(DeclarationKind, bool, bool)>,
    used: Option<UseKind>,
    is_local: bool,
    /// The name of a macro used outside the functions.
    is_macro: bool,
}

impl Ours {
    fn is_nothing(&self) -> bool {
        self.declarations.is_empty() && self.used.is_none()
    }
}

#[derive(Default)]
pub struct Result {
    pub differences: Vec<Difference>,
    /// For each kind of name, how many clang sees, and how many are the same for us.
    pub counts: BTreeMap<&'static str, (usize, usize)>,
    /// The number of names we give in the code that clang compiled.
    pub checked_back: usize,
    pub in_macro_definitions: usize,
}

pub fn compare(text: &[u8], path: &str, macros: &Macros, seen: &Seen) -> Result {
    let source = Source::new(text);
    let file = CFile::read_with(&source, path, macros);
    let mut ours: BTreeMap<usize, Ours> = BTreeMap::new();
    let mut declared = HashSet::new();
    // The names made by macros.
    let mut made = Made::new();
    for declaration in &file.declarations.list {
        let Some(name) = &declaration.name else {
            continue;
        };
        if declaration.kind == DeclarationKind::MacroUse {
            // Compared only if clang sees a macro too: it is also in the uses when it isn't clear.
            if seen.macros.contains_key(&name.start()) {
                ours.entry(name.start()).or_default().is_macro = true;
            }
            continue;
        }
        let (kind, defined, is_static) =
            (declaration.kind, declaration.defined, declaration.is_static);
        if let Some(full_name) = &declaration.full_name {
            let made = made.entry(full_name.to_string()).or_default();
            made.push((name.start(), kind, defined, is_static));
            continue;
        }
        declared.insert(source.text(name).into_owned());
        let found = (kind, defined, is_static);
        ours.entry(name.start())
            .or_default()
            .declarations
            .push(found);
    }
    for used in &file.uses.list {
        if used.full_name.is_some() {
            continue;
        }
        let ours = ours.entry(used.name.start()).or_default();
        ours.used = Some(used.kind);
        ours.is_local = used.is_local;
    }
    let comparison = Comparison {
        text,
        seen,
        file: &file,
        declared,
    };
    let mut result = Result::default();
    comparison.check_clang(&ours, &mut result);
    comparison.check_ours(&ours, &mut result);
    comparison.check_made(&made, &mut result);
    result
}

/// The places of each name made by a macro, its kind, whether it is defined, and `static`.
type Made = HashMap<String, Vec<(usize, DeclarationKind, bool, bool)>>;

struct Comparison<'f> {
    text: &'f [u8],
    seen: &'f Seen,
    file: &'f CFile,
    /// The names declared outside the functions.
    declared: HashSet<Vec<u8>>,
}

/// `__builtin_expect`, `__sync_fetch_and_add`...
fn is_from_compiler(name: &[u8]) -> bool {
    [&b"__builtin_"[..], b"__sync_", b"__atomic_"]
        .iter()
        .any(|start| name.starts_with(start))
}

impl Comparison<'_> {
    /// Checks that we find everything that clang sees.
    fn check_clang(&self, ours: &BTreeMap<usize, Ours>, result: &mut Result) {
        let nothing = Ours::default();
        for (&offset, facts) in &self.seen.facts {
            // A name can be a macro, and the function that this macro calls.
            let is_macro = |fact: &&Fact| **fact == Fact::Macro;
            let is_also_macro = facts.contains(&Fact::Macro);
            let has_other = facts.iter().any(|fact| !is_macro(&fact));
            let mut facts = facts
                .iter()
                .filter(|fact| kind(fact).is_some() && !(has_other && is_macro(fact)))
                .peekable();
            let Some(first) = facts.peek().copied() else {
                continue;
            };
            if self.is_in_directive(offset) {
                result.in_macro_definitions += 1;
                continue;
            }
            let ours = ours.get(&offset).unwrap_or(&nothing);
            let count = result
                .counts
                .entry(kind(first).expect("filtered above"))
                .or_default();
            count.0 += 1;
            // `NAME(a)`, a macro that also uses a value called `NAME`.
            let is_called_macro = is_also_macro && ours.used == Some(UseKind::Call);
            if is_called_macro || facts.any(|fact| is_same(fact, ours)) {
                count.1 += 1;
                continue;
            }
            result
                .differences
                .push(self.difference(offset, Some(first), ours));
        }
    }

    /// Checks that clang sees everything that we find.
    fn check_ours(&self, ours: &BTreeMap<usize, Ours>, result: &mut Result) {
        for (&offset, ours) in ours {
            if !self.seen.is_compiled(offset) {
                continue;
            }
            result.checked_back += 1;
            let facts = self.seen.facts.get(&offset);
            // The others were compared above.
            if facts.is_some_and(|facts| facts.iter().any(|fact| kind(fact).is_some())) {
                continue;
            }
            let fact = facts.and_then(|facts| facts.first());
            result.differences.push(self.difference(offset, fact, ours));
        }
    }

    /// Checks the names that are made by macros, such as `sys_read` from `read`.
    fn check_made(&self, ours: &Made, result: &mut Result) {
        for (&offset, names) in &self.seen.made {
            let end = self.seen.macros.get(&offset).copied().unwrap_or_default();
            // Without the macro itself, there is nothing to look at.
            let Some(arguments) = self.text.get(offset..end) else {
                continue;
            };
            let arguments = String::from_utf8_lossy(arguments);
            for (name, fact) in names {
                // The definition of the macro gives the whole name: nothing in the file says it.
                let is_letter = |letter: char| letter.is_alphanumeric() || letter == '_';
                let mut words = arguments.split(|letter| !is_letter(letter)).skip(1);
                if !words.any(|word| is_part(name, word)) {
                    continue;
                }
                let (kind, defined, is_static, what) = match *fact {
                    Fact::Function { defined, is_static } => (
                        DeclarationKind::Function,
                        defined,
                        is_static,
                        "function made by a macro",
                    ),
                    Fact::Variable { defined, is_static } => (
                        DeclarationKind::Variable,
                        defined,
                        is_static,
                        "variable made by a macro",
                    ),
                    _ => continue,
                };
                let found = ours.get(name).into_iter().flatten();
                let mut found = found.filter(|(at, ..)| (offset..end).contains(at));
                let is_variable = found
                    .clone()
                    .any(|(_, kind, ..)| *kind == DeclarationKind::Variable);
                let is_same = found.any(|&(_, our_kind, our_defined, our_static)| {
                    // `extern int a; int a = 1;` in the same macro is only given once.
                    let is_defined = our_defined == defined || our_defined;
                    (our_kind, our_static) == (kind, is_static) && is_defined
                });
                let count = result.counts.entry(what).or_default();
                count.0 += 1;
                if is_same {
                    count.1 += 1;
                    continue;
                }
                result.differences.push(Difference {
                    offset,
                    name: name.clone(),
                    clang: format!("{what}, defined: {defined}, static: {is_static}"),
                    ours: match ours.get(name) {
                        Some(found) => format!("{found:?}"),
                        None => "nothing".into(),
                    },
                    why: self.why_made(name, offset..end, *fact, is_variable, ours),
                });
            }
        }
    }

    fn why_made(
        &self,
        name: &str,
        range: Range<usize>,
        fact: Fact,
        is_variable: bool,
        ours: &Made,
    ) -> Option<Why> {
        let mut here = ours.iter().flat_map(|(name, places)| {
            let places = places.iter().filter(|(at, ..)| range.contains(at));
            places.map(move |&(_, kind, defined, _)| (name, kind, defined))
        });
        let is_from_build = here.clone().any(|(ours, ..)| {
            let parts = ours.split_once(GIVEN_BY_BUILD);
            parts.is_some_and(|(start, end)| name.starts_with(start) && name.ends_with(end))
        });
        // `extern typeof(a) PREFIX_a __alias(a);`
        let is_alias = matches!(fact, Fact::Variable { defined: true, .. })
            && here.any(|(ours, kind, defined)| {
                ours == name && kind == DeclarationKind::Variable && !defined
            });
        let is_here = |offset: usize| range.contains(&offset);
        let uses = &self.file.uses;
        let mut used = uses.list.iter().filter(|used| is_here(used.name.start()));
        let mut problems = self.file.declarations.problems.iter().chain(&uses.problems);
        let number = name.rsplit('_').next().unwrap_or_default();
        let is_number = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
        let arguments = String::from_utf8_lossy(&self.text[range.clone()]);
        // `__LINE__`
        let before = &self.text[..range.start];
        let line = 1 + before.iter().filter(|byte| **byte == b'\n').count();
        let has_line = name.ends_with(&line.to_string());
        let is_letter = |letter: char| letter.is_alphanumeric() || letter == '_';
        let mut words = arguments.split(|letter| !is_letter(letter));
        if (is_number || has_line) && !words.any(|word| word.ends_with(number)) {
            Some(Why::NumberedName)
        } else if is_from_build {
            Some(Why::NameFromBuild)
        } else if is_alias {
            Some(Why::Alias)
        } else if (is_variable && matches!(fact, Fact::Function { defined: false, .. }))
            || used.any(|used| used.full_name.as_deref() == Some(name))
        {
            Some(Why::TypeOf)
        } else if problems.any(|problem| {
            problem.kind == ProblemKind::MacroNotUnderstood && is_here(problem.offset)
        }) {
            Some(Why::NotUnderstood)
        } else {
            None
        }
    }

    fn difference(&self, offset: usize, fact: Option<&Fact>, ours: &Ours) -> Difference {
        let name = self.name(offset);
        Difference {
            offset,
            name: String::from_utf8_lossy(name).into_owned(),
            clang: fact.map_or("nothing".into(), describe),
            ours: describe_ours(ours),
            why: self.why(offset, name, fact, ours),
        }
    }

    fn why(&self, offset: usize, name: &[u8], fact: Option<&Fact>, ours: &Ours) -> Option<Why> {
        let is_pointer = fact == Some(&Fact::PointerCall) && ours.used == Some(UseKind::Call);
        let is_after_field_access =
            self.text[..offset].ends_with(b".") || self.text[..offset].ends_with(b"->");
        // `struct a name;`: a word before it, and the end of the declaration after it.
        let is_declared_here = {
            let before = self.text[..offset].trim_ascii_end();
            let after = self.text[offset + name.len()..].trim_ascii_start();
            let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || b"_*}".contains(byte);
            let is_label =
                after.starts_with(b":") && before.last().is_some_and(|b| b";}".contains(b));
            is_label
                || (before.last().is_some_and(is_letter)
                    && after.first().is_some_and(|byte| b";,=[)".contains(byte)))
        };
        let is_not_understood = self.file.declarations.problems.iter().any(|problem| {
            let skipped = problem.skipped.as_ref();
            skipped.is_some_and(|skipped| skipped.contains(&offset))
        });
        if is_not_understood && ours.is_nothing() {
            Some(Why::NotUnderstood)
        } else if is_pointer && !self.declared.contains(name) {
            Some(Why::PointerOfAnotherFile)
        } else if matches!(fact, Some(Fact::Local { by_macro: true, .. })) {
            Some(Why::DeclaredByMacro)
        } else if matches!(
            fact,
            Some(Fact::Local {
                is_elsewhere: true,
                ..
            })
        ) {
            Some(Why::IncludedInFunction)
        } else if self.is_alias(offset, fact, ours) {
            Some(Why::Alias)
        } else if matches!(fact, Some(Fact::Variable { .. }))
            && ours.used == Some(UseKind::Macro)
            && name.starts_with(b"__")
        {
            Some(Why::NameOrMacro)
        } else if self.is_storage_in_macro(offset, fact) {
            Some(Why::StorageInMacro)
        } else if ours.used == Some(UseKind::ValueOrType) {
            Some(Why::TypeOrValue)
        } else if ours.is_nothing() && WORDS_OF_C.contains(&name) {
            Some(Why::WordOfC)
        } else if matches!(fact, Some(Fact::Function { defined: false, .. }))
            && ours
                .declarations
                .iter()
                .any(|(kind, ..)| *kind == DeclarationKind::Variable)
        {
            Some(Why::FunctionFromTypedef)
        } else if self.is_filled_by_macro(offset + name.len(), fact, ours) {
            Some(Why::ContentFromMacro)
        } else if fact.is_none() && self.is_in_attribute(offset) {
            Some(Why::Attribute)
        } else if fact.is_none() && ours.used == Some(UseKind::Call) && is_from_compiler(name) {
            Some(Why::CompilerFunction)
        } else if fact.is_none() && ours.used == Some(UseKind::Type) && self.is_vector(offset) {
            Some(Why::VectorType)
        } else if fact == Some(&Fact::Macro)
            && (is_after_field_access || (ours.is_nothing() && is_declared_here))
        {
            Some(Why::MacroNamedLikeField)
        } else if fact.is_none()
            && ours.used == Some(UseKind::Macro)
            && name.starts_with(b"__")
            && is_declared_here
        {
            Some(Why::FieldNamedLikeMacro)
        } else if self.seen.is_in_macro(offset) {
            Some(Why::MacroArgument)
        } else {
            None
        }
    }

    /// Whether the only difference is a `static` or an `extern` that isn't written.
    fn is_storage_in_macro(&self, offset: usize, fact: Option<&Fact>) -> bool {
        let list = &self.file.declarations.list;
        let mut here = list
            .iter()
            .filter(|found| found.name.is_some_and(|name| name.start() == offset));
        here.any(|found| {
            let before = String::from_utf8_lossy(&self.text[found.range.start..offset]);
            let is_letter = |letter: char| letter.is_alphanumeric() || letter == '_';
            let mut words = before.split(|letter| !is_letter(letter));
            let is_written = words.any(|word| word == "static" || word == "extern");
            let is_same_kind = match fact {
                Some(Fact::Function { defined, .. }) => {
                    found.kind == DeclarationKind::Function && found.defined == *defined
                }
                Some(Fact::Variable { .. }) => found.kind == DeclarationKind::Variable,
                _ => false,
            };
            is_same_kind && !is_written
        })
    }

    /// `struct a CONTENT(int);`
    fn is_filled_by_macro(&self, end: usize, fact: Option<&Fact>, ours: &Ours) -> bool {
        let is_defined = matches!(
            fact,
            Some(
                Fact::Struct { defined: true }
                    | Fact::Union { defined: true }
                    | Fact::Enum { defined: true }
            )
        );
        let is_used = matches!(
            ours.used,
            Some(UseKind::Struct | UseKind::Union | UseKind::Enum)
        );
        let after = &self.text[end..];
        let spaces = after.iter().take_while(|byte| byte.is_ascii_whitespace());
        is_defined && is_used && self.seen.macros.contains_key(&(end + spaces.count()))
    }

    /// `extern int a __alias(b);`
    fn is_alias(&self, offset: usize, fact: Option<&Fact>, ours: &Ours) -> bool {
        let is_defined = matches!(fact, Some(Fact::Variable { defined: true, .. }));
        let is_only_declared = ours
            .declarations
            .iter()
            .any(|&(kind, defined, _)| kind == DeclarationKind::Variable && !defined);
        let mut rest = self.text[offset..].split(|&byte| byte == b';');
        let rest = String::from_utf8_lossy(rest.next().unwrap_or_default());
        is_defined && is_only_declared && rest.contains("alias")
    }

    /// In a declaration with the attribute `vector_size`.
    fn is_vector(&self, offset: usize) -> bool {
        let is_end = |byte: &u8| b";{}".contains(byte);
        let before = self.text[..offset].iter().rposition(is_end);
        let after = self.text[offset..].iter().position(is_end);
        let end = after.map_or(self.text.len(), |after| offset + after);
        let declaration = String::from_utf8_lossy(&self.text[before.unwrap_or(0)..end]);
        declaration.contains("vector_size")
    }

    /// In the parentheses of an `__attribute__`, or of another word that clang only checks.
    fn is_in_attribute(&self, offset: usize) -> bool {
        let before = &self.text[offset.saturating_sub(300)..offset];
        let last = |word: &[u8]| before.windows(word.len()).rposition(|text| text == word);
        let words = [
            &b"__attribute__"[..],
            b"_Alignas",
            b"alignas",
            b"_Static_assert",
        ];
        let Some(at) = words.into_iter().filter_map(last).max() else {
            return false;
        };
        let count = |bracket| {
            let after = before[at..].iter();
            after.filter(|&&byte| byte == bracket).count()
        };
        count(b'(') > count(b')')
    }

    fn name(&self, offset: usize) -> &[u8] {
        let is_letter =
            |byte: &u8| byte.is_ascii_alphanumeric() || b"_\\".contains(byte) || !byte.is_ascii();
        let text = &self.text[offset..];
        &text[..text.iter().take_while(|byte| is_letter(byte)).count()]
    }

    /// In a `#define`, or in the condition of an `#if`.
    fn is_in_directive(&self, offset: usize) -> bool {
        let list = &self.file.directives.list;
        let after = list.partition_point(|directive| directive.start <= offset);
        after > 0
            && offset < list[after - 1].end
            && !matches!(list[after - 1].kind, DirectiveKind::Invalid)
    }
}

/// The names to compare. `None` for those that our parser doesn't give.
fn kind(fact: &Fact) -> Option<&'static str> {
    Some(match fact {
        Fact::Function { defined: true, .. } => "function",
        Fact::Function { .. } => "function declared",
        Fact::Variable { defined: true, .. } => "variable",
        Fact::Variable { .. } => "variable declared",
        Fact::Typedef => "typedef",
        Fact::Struct { .. } => "struct",
        Fact::Union { .. } => "union",
        Fact::Enum { .. } => "enum",
        Fact::EnumValue => "enum value",
        Fact::Call => "use: call",
        Fact::PointerCall => "use: call through a global pointer",
        Fact::LocalCall => "use: call through a local pointer",
        Fact::FieldCall => "use: call through a field",
        Fact::ValueUse => "use: value",
        Fact::TypeUse => "use: type",
        Fact::StructUse => "use: struct",
        Fact::UnionUse => "use: union",
        Fact::EnumUse => "use: enum",
        Fact::Macro => "use: macro",
        Fact::Field | Fact::Local { .. } => return None,
    })
}

fn describe(fact: &Fact) -> String {
    let is_static = matches!(
        fact,
        Fact::Function {
            is_static: true,
            ..
        } | Fact::Variable {
            is_static: true,
            ..
        }
    );
    let kind = kind(fact).unwrap_or(match fact {
        Fact::Field => "field",
        _ => "local name",
    });
    format!("{}{kind}", if is_static { "static " } else { "" })
}

fn describe_ours(ours: &Ours) -> String {
    let declarations = ours.declarations.iter().map(|(kind, defined, is_static)| {
        let is_static = if *is_static { "static " } else { "" };
        let declared = if *defined { "" } else { " declared" };
        format!("{is_static}{kind:?}{declared}").to_lowercase()
    });
    let used = ours.used.map(|kind| match kind {
        UseKind::PointerCall if ours.is_local => "use: local pointer call".into(),
        UseKind::PointerCall => "use: pointer call".into(),
        UseKind::FieldCall => "use: field call".into(),
        UseKind::ValueOrType => "use: value or type".into(),
        other => format!("use: {other:?}").to_lowercase(),
    });
    let mut all: Vec<_> = declarations.chain(used).collect();
    all.dedup();
    if all.is_empty() {
        "nothing".into()
    } else {
        all.join(", ")
    }
}

fn is_same(fact: &Fact, ours: &Ours) -> bool {
    use DeclarationKind as Kind;
    let declares =
        |kind, defined, is_static| ours.declarations.contains(&(kind, defined, is_static));
    let used = |kind| ours.used == Some(kind);
    // `struct a *b;` announces `struct a` when it was never seen before.
    let tag =
        |kind, defined, use_kind| declares(kind, defined, false) || (!defined && used(use_kind));
    match *fact {
        Fact::Function { defined, is_static } => declares(Kind::Function, defined, is_static),
        Fact::Variable { defined, is_static } => declares(Kind::Variable, defined, is_static),
        Fact::Typedef => ours
            .declarations
            .iter()
            .any(|(kind, ..)| *kind == Kind::Typedef),
        Fact::Struct { defined } => tag(Kind::Struct, defined, UseKind::Struct),
        Fact::Union { defined } => tag(Kind::Union, defined, UseKind::Union),
        Fact::Enum { defined } => tag(Kind::Enum, defined, UseKind::Enum),
        Fact::EnumValue => declares(Kind::EnumValue, true, false),
        Fact::Call => used(UseKind::Call),
        Fact::PointerCall => used(UseKind::PointerCall) && !ours.is_local,
        Fact::LocalCall => used(UseKind::PointerCall) && ours.is_local,
        Fact::FieldCall => used(UseKind::FieldCall),
        Fact::ValueUse => used(UseKind::Value),
        Fact::TypeUse => used(UseKind::Type),
        Fact::StructUse => used(UseKind::Struct) || declares(Kind::Struct, false, false),
        Fact::UnionUse => used(UseKind::Union) || declares(Kind::Union, false, false),
        Fact::EnumUse => used(UseKind::Enum) || declares(Kind::Enum, false, false),
        // A macro can be written anywhere, even as the name of something.
        Fact::Macro => ours.is_macro || ours.used.is_some() || !ours.declarations.is_empty(),
        Fact::Field | Fact::Local { .. } => false,
    }
}

/// Whether a name can be made with a word: `sys_read` with `read`.
fn is_part(name: &str, word: &str) -> bool {
    !word.is_empty()
        && (name.starts_with(word)
            || name.ends_with(word)
            || name.contains(&format!("_{word}_"))
            || name.contains(&format!("_{word}")) && word.len() > 2)
}
