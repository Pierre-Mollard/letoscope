//! What is wrong in the types and the values of a function: a pointer for a number, a `printf` whose arguments aren't the ones
//! of its text, an index after the end of an array...
//!
//! The macros are replaced first, and each expression gets a type. As soon as something isn't known, it has none, and nothing
//! is said of what uses it.

mod bounds;
mod convert;
mod format;
mod limits;
mod names;
mod numbers;
mod value;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use c_linker::types::Spot;
use c_linker::words::word_around;
use c_linker::{FileId, Kind, Place};
use c_parser::{DirectiveKind, Directives, Source, TokenKind, UseKind};

use super::tree::{LoopKind, Statement};
use super::values::Use;
use super::{Function, Report};
use crate::attributes::Attributes;
use crate::error::DiagnosticKind;
use crate::expand::Piece;
use crate::known::Known;
use crate::late::is_late;
use crate::measure::{
    Base, Derived, Kept, Marks, Measurer, Reader, Target, Type, as_parameter, parts,
};
use convert::How;
use names::{Called, Global};
use value::{Expression, Operand};

/// Some code without its macros. `None` when it is too long.
type Unfolded = Option<Rc<[Piece]>>;

/// Its name, or where its first field is.
type StructurePlace = (String, usize);

/// With its number of bits, when it is only some of them.
type FieldType = (Type, Option<u64>);

/// What is known of the names of a file, for all its functions.
pub struct Types<'k, 'p> {
    known: &'k Known<'p>,
    file: Spot,
    measurer: Measurer<'k, 'p>,
    attributes: Attributes<'k, 'p>,
    functions: Kept<String, Option<Rc<Called>>>,
    globals: Kept<String, Option<Global>>,
    /// The statements without their macros, by their first and last offsets, and their number of words.
    statements: Kept<(usize, usize, usize), Unfolded>,
    /// The structures with their fields, by their place.
    structures: Kept<(Spot, StructurePlace), Option<Type>>,
    /// The type of each field, by the place of its structure, and its number of bits when it is only some of them.
    fields: Kept<(Spot, StructurePlace, String), Option<FieldType>>,
    /// What each `typedef` is.
    plain: Kept<(Spot, String), Option<Type>>,
    /// The macros that an `#undef` of the file removes, and where: they are something else after it.
    removed: HashMap<Vec<u8>, usize>,
    /// The user looks at one build: its sizes are known.
    has_build: bool,
    /// The code is for small processors, where a `size_t` is an `int`, and an `uint32_t` can be a `long`.
    is_small: bool,
}

impl<'k, 'p> Types<'k, 'p> {
    pub fn new(known: &'k Known<'p>, file: FileId, text: &[u8]) -> Self {
        let source = Source::new(text);
        let directives = Directives::read(&source, &source.tokens());
        let removed = directives.list.iter().filter_map(|line| match &line.kind {
            DirectiveKind::Undef(name) => {
                Some((text[name.start()..name.end()].to_vec(), line.start))
            }
            _ => None,
        });
        // What is only wrong on 32 bits isn't said, unless the user looks at a build that has them.
        let target = Target::all(known.code.build.map(|build| &**build))[0];
        Self {
            known,
            file: Spot::own(file),
            measurer: Measurer::new(known, target),
            attributes: Attributes::new(known),
            functions: RefCell::default(),
            globals: RefCell::default(),
            statements: RefCell::default(),
            structures: RefCell::default(),
            fields: RefCell::default(),
            plain: RefCell::default(),
            removed: removed.collect(),
            has_build: known.code.build.is_some_and(|build| build.bits.is_some()),
            is_small: target.bits == 32,
        }
    }
}

impl Types<'_, '_> {
    fn is_macro(&self, name: &str) -> bool {
        let project = self.known.code.project;
        let id = project.find_name(name);
        let mut all = id.map_or(&[][..], |id| project.declared_as(id)).iter();
        all.any(|&place| project.declared(place).kind == Kind::Macro)
    }

    /// Whether the macro at an offset has several definitions.
    fn has_several(&self, file: Spot, at: usize) -> bool {
        let Some(text) = self.known.text(file) else {
            return false;
        };
        let project = self.known.project_of(file);
        let word = word_around(&text, at).map(|word| String::from_utf8_lossy(&text[word]));
        let name = word.and_then(|word| project.find_name(&word));
        let all = name.map_or(&[][..], |name| project.declared_as(name));
        let is_macro = |place: &&Place| project.declared(**place).kind == Kind::Macro;
        all.iter().filter(is_macro).count() > 1
    }
}

/// A variable of the function.
#[derive(Clone)]
struct Local {
    kind: Type,
    /// It goes away with the function.
    is_short: bool,
}

/// A function in one build.
struct Walk<'w, 'k, 'p> {
    types: &'w Types<'k, 'p>,
    function: &'w Function<'w, 'w>,
    /// By the offset where they are declared.
    locals: RefCell<HashMap<usize, Local>>,
    /// The types that the function defines, and the names that a macro of it declares: another one can have the same name.
    hidden: RefCell<HashSet<String>>,
    /// All the local names.
    names: HashSet<String>,
    result: Option<Type>,
    /// In some code that never runs: nothing is wrong there.
    quiet: Cell<usize>,
    reports: RefCell<Vec<Report>>,
    /// The variables that only go up from their first number, or not.
    growing: RefCell<HashMap<usize, bool>>,
    /// What each `auto` is.
    guessed: RefCell<Vec<(usize, String)>>,
    /// It is a global variable, and not a function.
    is_outside: bool,
}

/// The first values of a global variable.
pub fn check_table(types: &Types, function: &Function, reports: &mut Vec<Report>) {
    let mut walk = Walk::new(types, function);
    walk.is_outside = true;
    /// A table that macros make: nobody writes its values by hand.
    const MOST: usize = 20_000;
    let code = walk.pieces(&(0..function.words.len() - 1));
    if let Some(code) = code.filter(|code| code.len() <= MOST) {
        walk.declaration(&code);
    }
    reports.append(&mut walk.reports.into_inner());
}

pub fn check(types: &Types, function: &Function, reports: &mut Vec<Report>) {
    let walk = Walk::new(types, function);
    walk.statement(&function.body);
    reports.append(&mut walk.reports.into_inner());
}

/// The type of each variable that is declared with `auto`, after its name.
pub fn guessed(types: &Types, function: &Function) -> Vec<(usize, String)> {
    let words = function.words;
    if !(0..words.len()).any(|at| words.is(at, &AUTO)) {
        return Vec::new();
    }
    let walk = Walk::new(types, function);
    walk.statement(&function.body);
    walk.guessed.into_inner()
}

const AUTO: [&str; 2] = ["auto", "__auto_type"];

impl<'w, 'k, 'p> Walk<'w, 'k, 'p> {
    fn new(types: &'w Types<'k, 'p>, function: &'w Function<'w, 'w>) -> Self {
        let words = function.words;
        let start = words.place(0).start;
        let end = words.place(words.len() - 1).end;
        let names = function.locals.names.iter();
        let names = names.filter(|one| (start..end).contains(&one.name.start()));
        let text = |one: Range<usize>| String::from_utf8_lossy(&words.text()[one]).into_owned();
        let mut walk = Self {
            types,
            function,
            locals: RefCell::default(),
            hidden: RefCell::default(),
            names: names
                .map(|one| text(one.name.start()..one.name.end()))
                .collect(),
            result: None,
            quiet: Cell::new(0),
            reports: RefCell::default(),
            growing: RefCell::default(),
            guessed: RefCell::default(),
            is_outside: false,
        };
        walk.tags();
        walk.head();
        walk
    }
}

impl Walk<'_, '_, '_> {
    /// `struct a { ... }` in the function.
    fn tags(&self) {
        let words = self.function.words;
        let is_tag =
            |at: &usize| words.is(*at, &["struct", "union", "enum"]) && words.is(at + 2, &["{"]);
        let names = (0..words.len())
            .filter(is_tag)
            .map(|at| words.string(at + 1));
        self.hidden.borrow_mut().extend(names);
    }

    /// Some words without their macros. The builds of a function have nearly all their statements in common.
    fn pieces(&self, range: &Range<usize>) -> Unfolded {
        if range.is_empty() {
            return None;
        }
        let words = self.function.words;
        let places = words.places(range);
        let key = (places.start, places.end, range.len());
        if let Some(known) = self.types.statements.borrow().get(&key) {
            return known.clone();
        }
        let found = self.replaced(range).map(Rc::from);
        self.types
            .statements
            .borrow_mut()
            .insert(key, found.clone());
        found
    }

    fn replaced(&self, range: &Range<usize>) -> Option<Vec<Piece>> {
        /// A table of values, that nobody writes by hand.
        const MOST: usize = 4000;
        if range.len() > MOST {
            return None;
        }
        self.types.measurer.start_again();
        let words = self.function.words;
        let is_removed = |at: usize| {
            let removed = self.types.removed.get(words.raw(at));
            removed.is_some_and(|line| *line < words.place(at).start)
        };
        if range.clone().any(is_removed) {
            return None;
        }
        let all = range.clone().map(|at| {
            let kind = words.kind(at).unwrap_or(TokenKind::Symbol);
            let piece = Piece::written(words.raw(at), kind, words.place(at).start);
            // A header for the assembly can have `#define v2 2`: a variable with this name says that it isn't there.
            let is_kept = self.function.variable(at).is_some();
            if is_kept || self.types.is_usual(words.raw(at)) {
                piece.kept()
            } else {
                piece
            }
        });
        let expander = self.types.measurer.expander(self.types.file);
        expander.replaced(all.collect())
    }

    /// The parameters, and what the function gives.
    fn head(&mut self) {
        let Some(code) = self.pieces(&self.function.head) else {
            return;
        };
        let name = self.function.words.string(self.function.name);
        let found = self
            .types
            .measurer
            .signature_of(self.types.file, &code, &name);
        let Ok(found) = found else {
            return;
        };
        self.result = Some(found.result);
        for (at, kind) in found.parameters.into_iter().flatten() {
            if let (Some(at), Ok(kind)) = (at, kind) {
                let is_short = true;
                self.locals
                    .borrow_mut()
                    .insert(at, Local { kind, is_short });
            }
        }
    }

    /// Whether a variable starts from a number and only goes up: `for (int i = 0; i < size; i++)`.
    fn only_grows(&self, declared: usize) -> bool {
        if let Some(known) = self.growing.borrow().get(&declared) {
            return *known;
        }
        let function = self.function;
        let words = function.words;
        let is_number = |at: usize| words.kind(at) == Some(TokenKind::Number);
        // Nobody knows where a parameter starts.
        let is_parameter = words
            .at(declared)
            .is_none_or(|at| function.head.contains(&at));
        // The expression around a word, without the `for` or the `if` that has it.
        let start_of = |at: usize| {
            let mut depth = 0;
            let found = (0..at).rev().find(|&before| {
                if words.is(before, &[")", "]"]) {
                    depth += 1;
                } else if words.is(before, &["(", "["]) {
                    if depth > 0 {
                        depth -= 1;
                        return false;
                    }
                    return words.is(before.wrapping_sub(1), &["for", "if", "while", "switch"]);
                }
                depth == 0 && words.is(before, &[";", "{", "}"])
            });
            found.map_or(0, |before| before + 1)
        };
        // Its first value comes before all the rest.
        let mut has_value = false;
        let whole = 0..words.len();
        let mut uses = whole
            .clone()
            .filter(|&at| function.variable(at) == Some(declared));
        let is_up = uses.all(|at| {
            // `*i`, or `-i`, only reads it.
            if words.is(at.wrapping_sub(1), &["--", "&"]) {
                return false;
            }
            let is_declared = words.place(at).start == declared;
            if !is_declared && !has_value && !words.is(at + 1, &["="]) {
                return false;
            }
            // A macro can change it.
            if !is_declared && function.use_at(at, &(start_of(at)..whole.end)) == Use::Given {
                return false;
            }
            match words.raw(at + 1) {
                b"=" => {
                    has_value = true;
                    is_number(at + 2) && words.is(at + 3, &[";", ",", ")"])
                }
                b"+=" => is_number(at + 2) && words.is(at + 3, &[";", ",", ")"]),
                b"--" | b"-=" | b"*=" | b"/=" | b"%=" | b"&=" | b"|=" | b"^=" | b"<<=" | b">>=" => {
                    false
                }
                _ => true,
            }
        });
        let found = !is_parameter && is_up && has_value;
        self.growing.borrow_mut().insert(declared, found);
        found
    }

    fn quietly<T>(&self, is_quiet: bool, work: impl FnOnce() -> T) -> T {
        let before = self.quiet.get();
        self.quiet.set(before + usize::from(is_quiet));
        let found = work();
        self.quiet.set(before);
        found
    }

    fn statement(&self, one: &Statement) {
        if is_late() {
            return;
        }
        match one {
            Statement::Block { list, .. } => list.iter().for_each(|one| self.statement(one)),
            Statement::If {
                at,
                test,
                then,
                other,
            } => {
                // `if_likely(a)` says more than its test.
                let is_plain = self.function.words.is(*at, &["if"]);
                let value = is_plain.then(|| self.test(test, false)).flatten();
                self.quietly(value == Some(0), || self.statement(then));
                if let Some((_, other)) = other {
                    self.quietly(value.is_some_and(|value| value != 0), || {
                        self.statement(other);
                    });
                }
            }
            Statement::Loop {
                kind, test, body, ..
            } => {
                let mut value = None;
                match kind {
                    LoopKind::While => value = self.test(test, false),
                    LoopKind::Do => _ = self.test(test, false),
                    LoopKind::For => {
                        let (first, test, next) = self.function.parts_of_for(test);
                        self.simple(&first);
                        value = self.test(&test, false);
                        self.simple(&next);
                    }
                    LoopKind::Macro => {}
                }
                self.quietly(value == Some(0), || self.statement(body));
            }
            Statement::Switch { value, body, .. } => {
                self.test(value, true);
                self.statement(body);
            }
            Statement::Case { value, .. } => self.case(value),
            Statement::Return(at, value) => self.returned(*at, value),
            Statement::Simple(range) => self.simple(range),
            _ => {}
        }
    }

    /// What decides an `if`, a loop or a `switch`.
    fn test(&self, range: &Range<usize>, is_switch: bool) -> Option<i128> {
        let code = self.pieces(range).filter(|code| !code.is_empty())?;
        let found = self.expression(&code, |expression, found| {
            expression.tested(&found, is_switch);
            found.value
        });
        found.flatten()
    }

    /// `case a:`, when `a` is a variable.
    fn case(&self, value: &Range<usize>) {
        let words = self.function.words;
        let declared = self.function.variable(value.start);
        let Some(declared) = declared.filter(|_| value.len() == 1) else {
            return;
        };
        let is_const = |local: &Local| local.kind.is_const();
        if self
            .locals
            .borrow()
            .get(&declared)
            .is_some_and(|local| !is_const(local))
        {
            let name = words.string(value.start);
            let message = format!("a `case` needs a constant, and `{name}` is a variable");
            let report = Report::new(words.places(value), DiagnosticKind::NotAConstant, message);
            self.reports.borrow_mut().push(report);
        }
    }

    /// Reads a whole expression. When it isn't understood until its end, what was said of it is forgotten.
    fn expression<T>(
        &self,
        code: &[Piece],
        then: impl FnOnce(&Expression, Operand) -> T,
    ) -> Option<T> {
        let before = self.reports.borrow().len();
        let mut expression = Expression::new(self, code);
        match expression.whole() {
            Some(found) => Some(then(&expression, found)),
            None => {
                self.reports.borrow_mut().truncate(before);
                None
            }
        }
    }

    fn returned(&self, at: usize, range: &Range<usize>) {
        let Some(code) = self.pieces(range).filter(|code| !code.is_empty()) else {
            return;
        };
        self.expression(&code, |expression, found| {
            let found = expression.decayed(found);
            if let Some(name) = &found.points {
                let message = format!("`{name}` goes away at the end of the function");
                expression.report(&found.span, DiagnosticKind::ReturnedLocal, message);
            }
            // `return` can come from a macro, that gives its value to something else.
            if self.function.words.is(at, &["return"])
                && let Some(result) = &self.result
            {
                expression.convert(&found, result, &How::Returned);
            }
        });
    }

    fn simple(&self, range: &Range<usize>) {
        let Some(code) = self.pieces(range).filter(|code| !code.is_empty()) else {
            return;
        };
        let words = self.function.words;
        let is_own = |at: usize| self.function.variable(at) == Some(words.place(at).start);
        if range.clone().any(is_own) {
            self.declaration(&code);
            return;
        }
        if !code.iter().any(|piece| piece.is(";") || piece.is("{")) {
            if !self.is_declaration(&code) {
                self.expression(&code, |_, _| ());
            }
            return;
        }
        // `do { printf(...); } while (0)`, from a macro.
        let mut start = 0;
        let mut depth = 0;
        for at in 0..=code.len() {
            match code.get(at).map(|piece| &*piece.text) {
                Some("(" | "[") => depth += 1,
                Some(")" | "]") => depth -= 1,
                Some(";" | "{" | "}") | None if depth == 0 => {
                    let is_there = self.hidden_statement(&code[start..at]);
                    start = at + 1;
                    if !is_there {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// A statement in a macro. `false` when what comes next never runs.
    fn hidden_statement(&self, mut code: &[Piece]) -> bool {
        while let Some(first) = code.first() {
            let mut reader = Reader { code, at: 1 };
            match &*first.text {
                "do" | "else" => code = &code[1..],
                "if" | "while" | "switch" => {
                    let Ok(inside) = reader.inside() else {
                        return false;
                    };
                    let value = self.expression(inside, |_, found| found.value).flatten();
                    if value == Some(0) && first.is("if") {
                        return false;
                    }
                    code = &code[reader.at..];
                }
                "for" | "return" | "goto" | "break" | "continue" | "case" | "asm" | "__asm__" => {
                    return !first.is("for");
                }
                _ => break,
            }
        }
        if code.is_empty() {
            return true;
        }
        if self.is_declaration(code) {
            let names = code.iter().filter(|piece| piece.kind == TokenKind::Word);
            let names = names.map(|piece| piece.text.clone());
            self.hidden.borrow_mut().extend(names);
        } else {
            self.expression(code, |_, _| ());
        }
        true
    }

    fn is_declaration(&self, code: &[Piece]) -> bool {
        let is_type = |code| {
            let reader = Reader::new(code);
            self.types.measurer.is_type(self.types.file, &reader)
        };
        let is_name = |at: usize| code.get(at).is_some_and(|one| one.kind == TokenKind::Word);
        is_type(code) || is_name(0) && is_name(1) && !code[0].is("sizeof")
    }

    /// `static int a = 1, *b;`
    fn declaration(&self, code: &[Piece]) {
        let has = |text: &str| code.iter().any(|piece| piece.is(text));
        if code.first().is_some_and(|first| first.is("typedef")) {
            let names = code.iter().filter(|piece| piece.kind == TokenKind::Word);
            let names = names.map(|piece| piece.text.clone());
            self.hidden.borrow_mut().extend(names);
            return;
        }
        // `STORAGE int a;`, where nothing says whether it is `static`.
        let is_loud = |piece: &Piece| {
            let is_lower = |byte: u8| byte.is_ascii_lowercase();
            piece.kind == TokenKind::Word && !piece.text.bytes().any(is_lower)
        };
        let is_known = !code
            .windows(2)
            .any(|pair| is_loud(&pair[0]) && pair[1].kind == TokenKind::Word);
        let is_short = is_known && !has("static") && !has("extern");
        let measurer = &self.types.measurer;
        let mut reader = Reader::new(code);
        let is_word = |at: usize| code.get(at).is_some_and(|one| one.kind == TokenKind::Word);
        // `auto a = 1;`
        while matches!(reader.text(), "const" | "static" | "register") {
            reader.at += 1;
        }
        if AUTO.contains(&reader.text())
            && is_word(reader.at + 1)
            && code.get(reader.at + 2).is_some_and(|one| one.is("="))
        {
            let name = &code[reader.at + 1];
            let kind = self.expression(&code[reader.at + 3..], |expression, found| {
                expression.decayed(found).kind
            });
            if let (Some(at), Some(Some(kind))) = (name.at, kind) {
                let kind = kind.without_const();
                let shown = (at + name.text.len(), convert::shown(&kind));
                self.guessed.borrow_mut().push(shown);
                self.locals
                    .borrow_mut()
                    .insert(at, Local { kind, is_short });
            }
            return;
        }
        reader.at = 0;
        // `int a[-1];`
        let head = code
            .iter()
            .position(|piece| piece.is("="))
            .unwrap_or(code.len());
        let negative = code[..head].windows(3).find(|three| {
            three[0].is("[") && three[1].is("-") && three[2].kind == TokenKind::Number
        });
        if let Some([_, sign, _]) = negative
            && let Some(at) = sign.at
        {
            let message = "an array can't have less than 0 values".to_owned();
            let report = Report::new(at..at + 1, DiagnosticKind::WrongDeclaration, message);
            self.reports.borrow_mut().push(report);
        }
        let Ok((base, marks)) = measurer.specifiers(self.types.file, &mut reader) else {
            return;
        };
        loop {
            let found = measurer.declarator(self.types.file, &mut reader);
            let Ok((Some(name), derived, own)) = found else {
                return;
            };
            let mut marks = marks;
            marks.add(own);
            let kind = measurer.with(&base, derived, &marks).ok();
            let Some(mut kind) = kind else {
                return;
            };
            let has_value = reader.text() == "=";
            self.wrong_declaration(name, &kind, has_value || !is_short);
            let mut value = None;
            if reader.take("=") {
                if kind.derived.first() == Some(&Derived::Array(None)) {
                    let mut inside = reader;
                    let count = measurer.count(&mut inside).ok();
                    // The size of what isn't counted stays unknown.
                    kind.derived[0] = Derived::Array(count);
                }
                value = Some(parts(&code[reader.at..])[0]);
            }
            if let Some(at) = name.at {
                let kind = kind.clone();
                self.locals
                    .borrow_mut()
                    .insert(at, Local { kind, is_short });
            }
            if let Some(value) = value {
                reader.at += value.len();
                match value.first() {
                    Some(first) if first.is("{") => self.list(value, Some(&kind)),
                    _ => {
                        self.expression(value, |expression, found| {
                            if matches!(kind.derived.first(), Some(Derived::Array(_))) {
                                expression.copied_array(&found);
                            } else {
                                let how = How::Assigned(name.text.clone());
                                expression.convert(&expression.decayed(found), &kind, &how);
                            }
                        });
                    }
                }
            }
            if !reader.take(",") {
                return;
            }
        }
    }

    /// `void a;`, and `int a[];`
    fn wrong_declaration(&self, name: &Piece, kind: &Type, has_size: bool) {
        let Some(at) = name.at.filter(|_| !self.is_outside) else {
            return;
        };
        let Some(plain) = self.plain(kind) else {
            return;
        };
        let message = match plain.derived.first() {
            None if matches!(plain.base, Base::Void) => {
                format!("`{}` can't be a `void`: nothing has this type", name.text)
            }
            Some(Derived::Array(None)) if !has_size => {
                format!("the size of `{}` is missing", name.text)
            }
            _ => return,
        };
        let range = at..at + name.text.len();
        let report = Report::new(range, DiagnosticKind::WrongDeclaration, message);
        self.reports.borrow_mut().push(report);
    }

    /// The names of the fields of a structure, in their order. Until the first one that has none.
    fn names_of(&self, kind: &Type) -> Option<Vec<String>> {
        let measurer = &self.types.measurer;
        let structure = measurer.structure(kind.clone()).ok()?;
        let Base::Body(body) = &structure.base else {
            return None;
        };
        if body.kind != UseKind::Struct {
            return None;
        }
        let layout = measurer.layout(&structure).ok()?;
        let all = layout.fields.iter().filter(|one| !one.is_inside);
        let named = all.take_while(|one| !one.name.is_empty() && !one.name.contains('.'));
        Some(named.map(|one| one.name.clone()).collect())
    }

    /// `{ 1, .a = 2, [3] = 4 }`
    fn list(&self, code: &[Piece], kind: Option<&Type>) {
        let Ok(inside) = Reader::new(code).inside() else {
            return;
        };
        let kind = kind.and_then(|kind| self.plain(kind));
        let element = kind.clone().and_then(|kind| {
            let is_array = matches!(kind.derived.first(), Some(Derived::Array(_)));
            kind.inside().ok().filter(|_| is_array)
        });
        let structure = kind.filter(|kind| {
            kind.derived.is_empty() && matches!(kind.base, Base::Tag(..) | Base::Body(_))
        });
        // The next field, when it is known.
        let mut names = None;
        let mut next = Some(0);
        for one in parts(inside) {
            let (value, name) = match one.first().map(|first| &*first.text) {
                None => continue,
                Some(sign @ ("." | "[")) => match one.iter().position(|piece| piece.is("=")) {
                    Some(2) if sign == "." => (&one[3..], Some(one[1].text.clone())),
                    Some(at) => {
                        let value = &one[at + 1..];
                        // `[1].a = 2`
                        let is_deep = sign == "." || !one[at - 1].is("]");
                        if is_deep {
                            next = None;
                            self.element(value, None, "");
                            continue;
                        }
                        (value, None)
                    }
                    None => continue,
                },
                _ => (one, None),
            };
            if let Some(element) = &element {
                if !self.element(value, Some(element), "") {
                    return;
                }
                continue;
            }
            let Some(structure) = &structure else {
                self.element(value, None, "");
                continue;
            };
            let name = match name {
                Some(name) => {
                    next = None;
                    Some(name)
                }
                None => {
                    let names = names.get_or_insert_with(|| self.names_of(structure));
                    let own = next.and_then(|at: usize| names.as_ref()?.get(at).cloned());
                    next = next.map(|at| at + 1).filter(|_| own.is_some());
                    own
                }
            };
            let field = name.as_ref().and_then(|name| self.field(structure, name));
            let field = field.and_then(|(kind, bits)| bits.is_none().then_some(kind));
            let name = name.unwrap_or_default();
            if !self.element(value, field.as_ref(), &name) {
                next = None;
            }
        }
    }

    /// One value of a list. `false` when it can be the first of several that go in the same place: `{ 1, 2 }` for
    /// `{ { 1, 2 } }`.
    fn element(&self, value: &[Piece], kind: Option<&Type>, name: &str) -> bool {
        if value.first().is_some_and(|first| first.is("{")) {
            self.list(value, kind);
            return true;
        }
        // `char a[] = { "b" };`
        let is_text = value
            .first()
            .is_some_and(|first| first.kind == TokenKind::String);
        let plain = kind.and_then(|kind| self.plain(kind));
        let is_number =
            |kind: &Type| kind.derived.is_empty() && matches!(kind.base, Base::Number(_));
        if is_text && name.is_empty() && plain.as_ref().is_some_and(is_number) {
            return false;
        }
        let is_large = plain.as_ref().is_some_and(|plain| {
            matches!(plain.derived.first(), Some(Derived::Array(_)))
                || plain.derived.is_empty()
                    && !matches!(plain.base, Base::Number(_) | Base::Void)
                    && !matches!(&plain.base, Base::Tag(UseKind::Enum, _))
                    && !matches!(&plain.base, Base::Body(body) if body.kind == UseKind::Enum)
        });
        self.expression(value, |expression, found| {
            // `NULL`, where a header for something else says that a type is an `int`.
            let is_nothing = found.value == Some(0);
            if let Some(kind) = kind.filter(|_| !is_large && !is_nothing) {
                let how = How::Assigned(name.to_owned());
                expression.convert(&expression.decayed(found), kind, &how);
            }
        });
        !is_large
    }

    /// The same type without its `typedef`s. `None` when it isn't known.
    fn plain(&self, kind: &Type) -> Option<Type> {
        let name = match &kind.base {
            Base::Tag(_, name) if self.hidden.borrow().contains(name) => return None,
            Base::Name(name) => name,
            _ => return Some(kind.clone()),
        };
        if self.hidden.borrow().contains(name) {
            return None;
        }
        let key = (kind.file, name.clone());
        let known = self.types.plain.borrow().get(&key).cloned();
        let base = known.unwrap_or_else(|| {
            let base = Type {
                derived: Vec::new(),
                consts: 0,
                align: None,
                ..kind.clone()
            };
            let found = self.types.measurer.plain(base).ok();
            self.types.plain.borrow_mut().insert(key, found.clone());
            found
        })?;
        let marks = Marks::of_consts(kind.known_consts());
        let measurer = &self.types.measurer;
        let mut found = measurer.with(&base, kind.derived.clone(), &marks).ok()?;
        found.takes = kind.takes.or(found.takes);
        Some(found)
    }

    /// The type of a field, and its number of bits when it is only some of them. 0 when they aren't known.
    fn field(&self, structure: &Type, name: &str) -> Option<(Type, Option<u64>)> {
        let structure = self.plain(structure)?;
        // Where the structure is: a structure without a name is only itself.
        let place = match &structure.base {
            Base::Tag(_, tag) => (tag.clone(), 0),
            Base::Body(body) => {
                let first = body.code.iter().find_map(|piece| piece.at);
                (String::new(), first?)
            }
            _ => return None,
        };
        let whole = (structure.file, place.clone());
        let key = (structure.file, place, name.to_owned());
        if let Some(known) = self.types.fields.borrow().get(&key) {
            return known.clone();
        }
        let known = self.types.structures.borrow().get(&whole).cloned();
        let structure = known.unwrap_or_else(|| {
            let found = self.types.measurer.structure(structure).ok();
            let mut all = self.types.structures.borrow_mut();
            all.insert(whole, found.clone());
            found
        });
        let found = structure.and_then(|structure| self.read_field(&structure, name));
        self.types.fields.borrow_mut().insert(key, found.clone());
        found
    }

    fn read_field(&self, structure: &Type, name: &str) -> Option<(Type, Option<u64>)> {
        let measurer = &self.types.measurer;
        let Base::Body(body) = &structure.base else {
            return None;
        };
        if body.kind == UseKind::Enum {
            return None;
        }
        let kind = measurer.field_type(structure.file, &body.code, name).ok()?;
        let at = body.code.iter().position(|piece| piece.is(name))?;
        // A macro of the header makes it, and another header can have its own: `#define ITEMS ITEM(a); ITEM(b)`.
        let before = body.code.get(at.checked_sub(1)?)?;
        if body.code[at].at.is_none()
            || before
                .from
                .is_some_and(|from| self.types.has_several(structure.file, from))
        {
            return None;
        }
        let is_bits = body.code.get(at + 1).is_some_and(|next| next.is(":"));
        let count = body
            .code
            .get(at + 2)
            .and_then(|count| count.text.parse().ok());
        Some((kind, is_bits.then_some(count.unwrap_or(0))))
    }
}

/// An array is a pointer to its first element, once it is used.
fn decayed(mut kind: Type) -> Type {
    kind.consts = kind.known_consts();
    if matches!(kind.derived.first(), Some(Derived::Array(_))) && kind.is_const() {
        // What is `const` is what it points to.
        kind = kind.with_const_elements();
    }
    as_parameter(&mut kind.derived);
    kind
}
