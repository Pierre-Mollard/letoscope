//! Moves a function to another file, with what it needs there and what its old file needs then.

mod needs;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use c_linker::{Declared, FileId, Kind, LinkKind, Place, Project, View};
use c_parser::{DirectiveKind, Directives, Source, UseKind, is_header};

use crate::include::AddedInclude;
use crate::known::Known;
use crate::pair::{declaration_at_the_end, function_at, head_of, with_condition};
use crate::versions::lines_of;
use crate::{Code, partners};
use needs::Sure;

/// The changes of the files, by path. The ranges are in order.
pub type Changes = Vec<(String, Vec<(Range<usize>, String)>)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub name: String,
    pub changes: Changes,
    /// Its lines in the old file, and in the new one after the change.
    pub lines: (Range<usize>, Range<usize>),
    /// What the user has to look at, or to do.
    pub left: Vec<String>,
}

/// The function whose first lines are at an offset, when it can go to another file, and where it could go: the files that use it the
/// most, then the others of its folder. `None` when there is no other one.
pub fn movable(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
) -> Option<(String, Vec<String>)> {
    const MOST: usize = 8;
    let project = code.project;
    let file = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text))?;
    let place = function_at(project, file, text, offset)?;
    let one = project.declared(place);
    if !one.is_defined() || is_header(path) {
        return None;
    }
    let folder = |path: &str| {
        path.rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_owned()
    };
    let own = folder(path);
    let is_source = |other: &FileId| *other != file && project.file(*other).path().ends_with(".c");
    let count = |other: &FileId| {
        let uses = project.file(*other).uses().iter();
        uses.filter(|used| used.name() == one.name() && !used.is_local())
            .count()
    };
    let users = project
        .used_in(one.name())
        .iter()
        .copied()
        .filter(is_source);
    let mut found: Vec<FileId> = users.collect();
    found.sort_by_key(|other| std::cmp::Reverse(count(other)));
    let beside = project.files().filter(is_source);
    let beside = beside
        .filter(|&other| folder(project.file(other).path()) == own && !found.contains(&other));
    let beside: Vec<FileId> = beside.collect();
    let found = found.into_iter().chain(beside).take(MOST);
    let paths: Vec<String> = found
        .map(|other| project.file(other).path().to_owned())
        .collect();
    (!paths.is_empty()).then(|| (project.name(one.name()).to_owned(), paths))
}

/// Moves the function whose first lines are at an offset to the end of another file. The error is a reason for the user.
pub fn move_function(
    code: &Code,
    path: &str,
    text: &[u8],
    offset: usize,
    target: &str,
) -> Result<Moved, String> {
    let project = code.project;
    let file = project
        .find_file(path)
        .filter(|&file| project.has_text(file, text));
    let file = file.ok_or("this file is being read")?;
    let place = function_at(project, file, text, offset);
    let place = place.filter(|&place| project.declared(place).is_defined());
    let place = place.ok_or("the cursor is not on the first lines of a function")?;
    let is_source = target.ends_with(".c") || is_header(target);
    let target_file = project.find_file(target).filter(|_| is_source);
    let target_file =
        target_file.ok_or_else(|| format!("{target} isn't a C file of this project"))?;
    if target_file == file {
        return Err("it is already in this file".into());
    }
    let target_text = (code.read)(target).ok_or_else(|| format!("{target} can't be read"))?;
    let one = project.declared(place);
    let known = Known::new(*code);
    let mover = Mover {
        project,
        known: &known,
        name: project.name(one.name()),
        one,
        old: Side { file, path, text },
        like: file,
        new: Side {
            file: target_file,
            path: target,
            text: &target_text,
        },
        lines: with_marks(text, project.name(one.name()), lines_of(path, text, one)),
        only_here: BTreeSet::new(),
        left: Vec::new(),
        includes: BTreeMap::new(),
        prepared: BTreeSet::new(),
        sure: Sure::default(),
    };
    mover.check()?;
    mover.run(code)
}

struct Side<'t> {
    file: FileId,
    path: &'t str,
    text: &'t [u8],
}

struct Mover<'m, 'p> {
    project: &'p Project,
    known: &'m Known<'p>,
    name: &'p str,
    one: &'p Declared,
    old: Side<'m>,
    /// The file that already has the names that are looked for: the old one, or one that includes the same header.
    like: FileId,
    new: Side<'m>,
    /// What moves: whole lines, with the comment.
    lines: Range<usize>,
    /// The names that the function uses and that only its file has.
    only_here: BTreeSet<String>,
    left: Vec<String>,
    /// The headers that a file needs now: each with its line, and what it is.
    includes: BTreeMap<FileId, Vec<(AddedInclude, Vec<FileId>)>>,
    prepared: BTreeSet<(FileId, FileId)>,
    /// What the old and the new file always see.
    sure: Sure,
}

fn names_of(names: &BTreeSet<String>) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match &names[..] {
        [one] => one.clone(),
        [all @ .., last] => format!("{} and {last}", all.join(", ")),
        [] => String::new(),
    }
}

impl<'p> Mover<'_, 'p> {
    /// Why it can't move at all.
    fn check(&self) -> Result<(), String> {
        let name = self.name;
        let after = &self.old.text[self.one.word().end..];
        let is_written = self.old.text.get(self.one.word()) == Some(name.as_bytes())
            && after.trim_ascii_start().starts_with(b"(");
        if !is_written {
            return Err(format!("a macro writes `{name}`"));
        }
        if name == "main" {
            return Err("`main` is the start of its program".into());
        }
        if is_header(self.old.path) {
            return Err("a function of a header can't move yet".into());
        }
        if is_header(self.new.path) && !(self.one.is_static() && self.has_word("inline")) {
            return Err(format!(
                "`{name}` isn't `static inline`: it can't be in a header"
            ));
        }
        let same = self.project.declared_as(self.one.name()).iter();
        let same = same.filter(|place| self.project.declared(**place).kind == Kind::Function);
        let defined = same.filter(|place| {
            place.file == self.old.file && self.project.declared(**place).is_defined()
        });
        if defined.count() > 1 {
            return Err(format!(
                "{} has several `{name}`, one for each side of an `#if`",
                self.old.path
            ));
        }
        // An `#if` that starts or ends inside it.
        let source = Source::of_file(self.old.path, self.old.text);
        let mut depth = 0;
        for one in Directives::read(&source, &source.tokens()).list {
            if !self.lines.contains(&one.start) {
                continue;
            }
            let word = String::from_utf8_lossy(&self.old.text[one.start..one.end]).into_owned();
            let word = word.trim_start_matches(['#', ' ', '\t']);
            match one.kind {
                DirectiveKind::Branch(_) if word.starts_with("if") => depth += 1,
                DirectiveKind::Endif => depth -= 1,
                DirectiveKind::Branch(_) if depth == 0 => depth = -1,
                _ => {}
            }
            if depth < 0 {
                break;
            }
        }
        if depth != 0 {
            return Err(format!("an `#if` starts or ends inside `{name}`"));
        }
        if self.is_used_outside()
            && self
                .project
                .are_never_together(self.old.file, self.new.file)
        {
            return Err(format!(
                "{} and {} are never in the same program",
                self.old.path, self.new.path
            ));
        }
        Ok(())
    }

    /// Whether a word is before the name of the function.
    fn has_word(&self, word: &str) -> bool {
        let head = &self.old.text[self.one.range().start..self.one.word().start];
        c_linker::words::words(head, word.as_bytes())
            .next()
            .is_some()
    }

    fn is_used_outside(&self) -> bool {
        !self.one.is_static() || self.is_used_by_old()
    }

    /// Whether the rest of its old file still uses it.
    fn is_used_by_old(&self) -> bool {
        let uses = self.project.file(self.old.file).uses().iter();
        let mut uses = uses.filter(|used| !used.is_local() && used.kind != UseKind::FieldCall);
        uses.any(|used| used.name() == self.one.name() && !self.lines.contains(&used.start()))
    }

    fn run(mut self, code: &Code) -> Result<Moved, String> {
        self.look_for_names(self.lines.clone());
        self.look_for_contents();
        self.look_for_fields(code);
        if !self.only_here.is_empty() {
            let more = if self.only_here.len() == 1 {
                ""
            } else {
                ": move them first, or put them in a header"
            };
            let names = names_of(&self.only_here);
            return Err(format!(
                "`{}` uses {names}, that only {} has{more}",
                self.name, self.old.path
            ));
        }
        self.look_for_others()?;
        let mut changes: BTreeMap<FileId, Vec<(Range<usize>, String)>> = BTreeMap::new();
        let is_still_used = self.is_used_by_old();
        let is_inline = is_header(self.new.path);
        let mut is_static = self.one.is_static();
        let own = changes.entry(self.old.file).or_default();
        own.push((self.gone(&self.lines), String::new()));
        // Its first declarations.
        let same = self.project.declared_as(self.one.name()).iter();
        let first = same.filter(|place| place.file == self.old.file);
        let first = first.map(|place| self.project.declared(*place));
        let mut has_own = false;
        for one in first.filter(|one| !one.is_defined() && one.kind == Kind::Function) {
            if one.is_static() {
                let lines = lines_of(self.old.path, self.old.text, one);
                own.push((self.gone(&lines), String::new()));
            } else {
                has_own = true;
            }
        }
        if is_inline {
            if is_still_used && !self.project.sees(self.old.file, self.new.file) {
                self.include_file(self.old.file, self.new.file);
            }
        } else if is_still_used && !has_own && !self.is_declared_for(self.old.file) {
            is_static = false;
            let (header, change) = self.declare(code)?;
            changes.entry(header).or_default().push(change);
            if !self.project.sees(self.old.file, header) {
                self.include_file(self.old.file, header);
            }
        }
        // Its declaration is somewhere else: the compiler can compare the two.
        if !is_static
            && let Some(header) = self.header_of_function()
            && !self.sees(self.new.file, header.file)
        {
            self.include(self.new.file, header);
        }
        let place = self.end_of_new();
        for file in self.includes.keys().copied().collect::<Vec<_>>() {
            self.look_for_statics(file);
        }
        for (file, includes) in std::mem::take(&mut self.includes) {
            let own = changes.entry(file).or_default();
            own.extend(
                self.needed_ones(includes)
                    .into_iter()
                    .map(|one| (one.at..one.at, one.text)),
            );
        }
        // After the `#include`s, when the file has nothing else.
        let text = self.text(is_static, place);
        let length = text.len();
        changes
            .entry(self.new.file)
            .or_default()
            .push((place..place, text));
        let path = |file: FileId| self.project.file(file).path().to_owned();
        let mut changes: Changes = changes
            .into_iter()
            .map(|(file, places)| (path(file), places))
            .collect();
        for (_, places) in &mut changes {
            places.sort_by_key(|(range, _)| (range.start, range.end));
        }
        // Where it goes comes first, and where it was.
        let rank = |path: &str| {
            if path == self.new.path {
                0
            } else {
                1 + usize::from(path != self.old.path)
            }
        };
        changes.sort_by_key(|(path, _)| rank(path));
        let own = changes.iter().find(|(path, _)| path == self.new.path);
        let before = own.into_iter().flat_map(|(_, places)| places);
        let before = before.take_while(|(range, new)| (range.start, new.len()) != (place, length));
        let start = before.fold(place, |at, (range, new)| at + new.len() - range.len());
        Ok(Moved {
            lines: (self.lines.clone(), start..start + length),
            name: self.name.to_owned(),
            changes,
            left: self.left,
        })
    }

    /// The new file can have something else with the same name.
    fn look_for_another(&mut self, name: &str, places: &[Place]) {
        let id = self.project.declared(places[0]).name();
        let all = self.project.declared_as(id).iter();
        let is_other = |place: &&Place| {
            let one = self.project.declared(**place);
            let is_own = one.is_static()
                || one.kind == Kind::Macro
                || !matches!(one.kind, Kind::Function | Kind::Variable);
            place.file == self.new.file && is_own && !places.contains(place)
        };
        if all.filter(is_other).count() > 0 {
            self.left
                .push(format!("{} has another `{name}`", self.new.path));
        }
    }

    /// Something else has the same name, where the function will be seen.
    fn look_for_others(&self) -> Result<(), String> {
        let project = self.project;
        let becomes_shared =
            self.one.is_static() && self.is_used_by_old() && !is_header(self.new.path);
        for &place in project.declared_as(self.one.name()) {
            let one = project.declared(place);
            let path = project.file(place.file).path();
            if place.file == self.old.file
                || matches!(one.kind, Kind::Struct | Kind::Union | Kind::Enum)
            {
                continue;
            }
            let is_half = one.kind == Kind::Function && !one.is_defined() && !one.is_static();
            if place.file == self.new.file && !is_half {
                return Err(format!("{path} already has `{}`", self.name));
            }
            let is_shared = one.is_defined() && !one.is_static();
            if becomes_shared && is_shared && !project.are_never_together(place.file, self.new.file)
            {
                return Err(format!(
                    "`{}` can't be shared: {path} also has it",
                    self.name
                ));
            }
        }
        Ok(())
    }

    /// A header that announces the function.
    fn header_of_function(&self) -> Option<Place> {
        let all = self.project.declared_as(self.one.name()).iter();
        let mut all = all.filter(|place| {
            let one = self.project.declared(**place);
            let is_header = is_header(self.project.file(place.file).path());
            is_header && one.kind == Kind::Function && !one.is_defined() && !one.is_static()
        });
        all.next().copied()
    }

    fn is_declared_for(&self, file: FileId) -> bool {
        let all = self.project.declared_as(self.one.name()).iter();
        !self.one.is_static()
            && all.filter(|place| place.file != file).any(|place| {
                let one = self.project.declared(*place);
                one.kind == Kind::Function
                    && !one.is_defined()
                    && self.project.sees(file, place.file)
            })
    }

    /// Its declaration, for its old file, in the header of the new one.
    fn declare(&mut self, code: &Code) -> Result<(FileId, (Range<usize>, String)), String> {
        let project = self.project;
        let start = format!("{} still uses `{}`, and ", self.old.path, self.name);
        let why = |more: &str| format!("{start}{more}");
        let headers = partners(code, self.new.path).into_iter();
        let mut headers = headers.filter_map(|path| project.find_file(&path));
        let header = headers.find(|&header| project.sees(self.new.file, header));
        let header =
            header.ok_or_else(|| why(&format!("{} has no header to declare it", self.new.path)))?;
        let path = project.file(header).path();
        let mut same = project.declared_as(self.one.name()).iter();
        let other = same.find(|place| {
            let is_other = ![self.old.file, self.new.file].contains(&place.file);
            is_other && project.declared(**place).is_static() && project.sees(place.file, header)
        });
        if let Some(other) = other {
            let other = project.file(other.file).path();
            return Err(why(&format!(
                "{other} has its own one, with the header where it would be"
            )));
        }
        let text = (code.read)(path).ok_or_else(|| format!("{path} can't be read"))?;
        let head =
            head_of(self.old.text, self.one).ok_or_else(|| why("its first lines are not clear"))?;
        let head = without_words(
            &String::from_utf8_lossy(head),
            &["static", "inline", "__inline", "__inline__"],
        );
        // The types of its parameters.
        let start = self.one.range().start;
        let first = start..start + head_of(self.old.text, self.one).map_or(0, <[u8]>::len);
        let view = View::new(project, self.old.file);
        let (mut announced, mut after) = (String::new(), 0);
        let mut seen = BTreeSet::new();
        for used in view
            .file()
            .uses()
            .iter()
            .filter(|used| first.contains(&used.start()) && !used.is_local())
        {
            let links = view.links(used).filter(|_| used.name() != self.one.name());
            // `struct item *` and `item *` don't need the same thing.
            let is_tag = matches!(used.kind, UseKind::Struct | UseKind::Union | UseKind::Enum);
            let Some(links) = links.filter(|_| seen.insert((used.name(), is_tag))) else {
                continue;
            };
            let places: Vec<Place> = links.list.iter().map(|link| link.place).collect();
            let name = project.name(used.name());
            if places.is_empty() {
                self.need_from_system(header, name, used.kind);
                continue;
            }
            let own = places.iter().filter(|place| place.file == header);
            if let Some(end) = own.map(|place| project.declared(*place).range().end).min() {
                after = after.max(end);
                continue;
            }
            if places.iter().any(|place| self.sees(header, place.file)) {
                continue;
            }
            match used.kind {
                UseKind::Struct => announced += &format!("struct {name};\n"),
                UseKind::Union => announced += &format!("union {name};\n"),
                // Some projects always include their headers in the same order.
                _ if self.is_read_before(&places, header) => {}
                _ => {
                    let count = self.left.len();
                    self.need(header, name, used.kind, &places);
                    if self.left.len() > count {
                        return Err(why(&format!(
                            "{path} can't declare it: it doesn't see `{name}`"
                        )));
                    }
                }
            }
        }
        let when = project.condition_at(self.old.file, self.one.start());
        let line = |more: Option<&str>| {
            let more = more
                .filter(|_| !head.starts_with("extern"))
                .unwrap_or_default();
            with_condition(when, &format!("{announced}{more}{head};\n"))
        };
        let found = declaration_at_the_end(project, self.new.file, (header, &text), after, line);
        let (at, line) = found.ok_or_else(|| why(&format!("{path} declares no function yet")))?;
        Ok((header, (at..at, line)))
    }

    /// Whether the files that read a header have already read one of these places.
    fn is_read_before(&self, places: &[Place], header: FileId) -> bool {
        const MOST: usize = 100;
        let project = self.project;
        let others = project
            .files()
            .filter(|&file| project.sees(file, header) && !is_header(project.file(file).path()));
        let mut files = [self.old.file, self.new.file]
            .into_iter()
            .chain(others.take(MOST));
        files.all(|file| {
            places
                .iter()
                .any(|place| project.reads_before(file, place.file, header))
        })
    }

    /// The lines that go away, with one of the empty lines around them, and the `#if` that has nothing else.
    fn gone(&self, lines: &Range<usize>) -> Range<usize> {
        let text = self.old.text;
        let mut range = lines.start..(lines.end + 1).min(text.len());
        let source = Source::of_file(self.old.path, text);
        let directives = Directives::read(&source, &source.tokens());
        let is_blank = |part: &[u8]| part.trim_ascii().is_empty();
        loop {
            let before = directives.list.iter().rfind(|one| one.end <= range.start);
            let after = directives.list.iter().find(|one| one.start >= range.end);
            let (Some(before), Some(after)) = (before, after) else {
                break;
            };
            let is_first =
                matches!(before.kind, DirectiveKind::Branch(id) if directives.branch(id).is_first);
            let is_alone = is_first && matches!(after.kind, DirectiveKind::Endif);
            if !is_alone
                || !is_blank(&text[before.end..range.start])
                || !is_blank(&text[range.end..after.start])
            {
                break;
            }
            let start = text[..before.start]
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1);
            let end = text[after.end..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(text.len(), |at| after.end + at + 1);
            range = start..end;
        }
        let is_after_empty = range.start == 0 || text[..range.start].ends_with(b"\n\n");
        if is_after_empty && text[range.end..].starts_with(b"\n") {
            range.end += 1;
        } else if range.end == text.len() && text[..range.start].ends_with(b"\n\n") {
            range.start -= 1;
        }
        range
    }

    /// The end of the new file, before the `#endif` that protects a header.
    fn end_of_new(&self) -> usize {
        let source = Source::of_file(self.new.path, self.new.text);
        let directives = Directives::read(&source, &source.tokens());
        let has_guard = directives.guards().next().is_some();
        let last = directives
            .list
            .iter()
            .rfind(|one| matches!(one.kind, DirectiveKind::Endif));
        match last.filter(|_| has_guard && is_header(self.new.path)) {
            Some(last) => self.new.text[..last.start]
                .iter()
                .rposition(|byte| *byte == b'\n')
                .map_or(0, |at| at + 1),
            None => self.new.text.len(),
        }
    }

    /// The function as it is written in its new file.
    fn text(&self, is_static: bool, place: usize) -> String {
        let own = |range: Range<usize>| String::from_utf8_lossy(&self.old.text[range]).into_owned();
        let start = self.one.range().start.min(self.one.word().start);
        let mut head = own(start..self.one.word().start);
        if !is_static {
            head = without_words(&head, &["static", "inline", "__inline", "__inline__"]);
        }
        let mut text = format!(
            "{}{head}{}\n",
            own(self.lines.start..start),
            own(self.one.word().start..self.lines.end)
        );
        let when = self.project.condition_at(self.old.file, self.one.start());
        text = with_condition(when, &text);
        let before = &self.new.text[..place];
        let gap = match (
            before.ends_with(b"\n\n") || before.is_empty(),
            before.ends_with(b"\n"),
        ) {
            (true, _) => "",
            (_, true) => "\n",
            _ => "\n\n",
        };
        let after = if place < self.new.text.len() {
            "\n"
        } else {
            ""
        };
        format!("{gap}{text}{after}")
    }
}

/// The lines just after a function that a macro makes with its name go with it: `EXPORT_SYMBOL(size);`.
fn with_marks(text: &[u8], name: &str, mut lines: Range<usize>) -> Range<usize> {
    while let Some(rest) = text.get(lines.end + 1..) {
        let line = rest.split(|byte| *byte == b'\n').next().unwrap_or_default();
        let shown = String::from_utf8_lossy(line);
        let shown = shown.trim_end();
        let Some((start, inside)) = shown
            .strip_suffix(");")
            .and_then(|line| line.split_once('('))
        else {
            break;
        };
        let is_name = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_';
        let is_macro = !start.is_empty() && start.bytes().all(is_name);
        if !is_macro || inside.split(',').next().map(str::trim) != Some(name) {
            break;
        }
        lines.end += 1 + line.len();
    }
    lines
}

/// `static int` becomes `int`.
pub(crate) fn without_words(text: &str, gone: &[&str]) -> String {
    let source = Source::new(text.as_bytes());
    let mut out = String::new();
    let mut is_after = false;
    for token in &source.tokens() {
        let word = String::from_utf8_lossy(&source.text(token)).into_owned();
        if gone.contains(&&*word) {
            is_after = true;
            continue;
        }
        if is_after && !token.kind.is_significant() && !word.starts_with('/') {
            // `static` can be alone on its line.
            continue;
        }
        is_after = false;
        out += &word;
    }
    out
}

/// What the names of a part of a file are, or of the rest of it: how sure, and in which files. To compare them once the project is
/// linked again.
pub type Meanings = BTreeMap<String, (LinkKind, BTreeSet<String>)>;

pub fn meanings(project: &Project, path: &str, part: &Range<usize>, is_inside: bool) -> Meanings {
    let mut found = Meanings::new();
    let Some(file) = project.find_file(path) else {
        return found;
    };
    let view = View::new(project, file);
    for used in view.file().uses() {
        let is_there = part.contains(&used.start()) == is_inside;
        if !is_there || used.is_local() || used.is_test() || used.kind == UseKind::FieldCall {
            continue;
        }
        let Some(links) = view.links(used) else {
            continue;
        };
        let paths = links
            .list
            .iter()
            .map(|link| project.file(link.place.file).path().to_owned());
        let one = found
            .entry(project.name(used.name()).to_owned())
            .or_insert((links.kind, BTreeSet::new()));
        one.0 = one.0.max(links.kind);
        one.1.extend(paths);
    }
    found
}

/// What the names of a part of a file became after a move: the lines to show when one isn't the same any more. `from` and `to` are the
/// files of the function.
pub fn differences(
    path: &str,
    before: &Meanings,
    after: &Meanings,
    (name, from, to): (&str, &str, &str),
) -> Vec<String> {
    let files = |paths: &BTreeSet<String>| match paths.len() {
        0 => "nothing".to_owned(),
        _ => paths
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", "),
    };
    let mut found = Vec::new();
    for (one, (_, paths)) in before {
        let is_it = one == name;
        let expected: BTreeSet<String> = paths
            .iter()
            .map(|path| if is_it && path == from { to } else { path }.to_owned())
            .collect();
        let now = after
            .get(one)
            .map(|(_, paths)| paths.clone())
            .unwrap_or_default();
        // One more side of an `#if` is not another thing.
        if !expected.is_empty() && now.is_disjoint(&expected) {
            found.push(format!(
                "in {path}, `{one}` would lead to {}, and not to {}",
                files(&now),
                files(&expected)
            ));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_the_same() {
        let all = |list: &[(&str, &[&str])]| -> Meanings {
            let one = |paths: &[&str]| paths.iter().map(|&path| path.to_owned()).collect();
            let list = list.iter();
            list.map(|&(name, paths)| (name.to_owned(), (LinkKind::Certain, one(paths))))
                .collect()
        };
        let before = all(&[
            ("own", &["a.c"]),
            ("size", &["size.c"]),
            ("log", &["log.h", "win.h"]),
            ("free", &[]),
        ]);
        let after = all(&[
            ("own", &["b.c"]),
            ("size", &["b.c"]),
            ("log", &["log.h"]),
            ("free", &["win.h"]),
        ]);
        let found = differences("b.c", &before, &after, ("own", "a.c", "b.c"));
        assert_eq!(
            found,
            ["in b.c, `size` would lead to b.c, and not to size.c"]
        );
    }
}
