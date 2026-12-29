//! The tools of a coding agent: it asks by name, and an answer has to be enough for its next step. So each place comes with its line
//! of code and its condition, a long list says how long it is, and what isn't known is said.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::io;
use std::sync::OnceLock;
use std::time::Instant;

use c_queries::{Call, Code, Named, NamedField};
use lsp_server::RequestId;

use c_project::{Stamp, untracked_files};

use super::{Asked, Owner, Question, Reply, Task, in_parallel, without_crash};
use crate::changes;
use crate::hover::quoted;
use crate::own::{Direction, ToolCall};

/// The most lines of a list.
const MOST_LINES: usize = 120;

/// The most functions of one level of a tree.
const MOST_CALLS: usize = 40;

const DEEPEST: usize = 5;

/// `Err` is a sentence for the agent.
type Answer = Result<String, String>;

fn count(number: usize, word: &str) -> String {
    let s = if number == 1 { "" } else { "s" };
    format!("{number} {word}{s}")
}

fn when(condition: Option<&String>) -> String {
    condition.map_or_else(String::new, |when| format!(", when {}", quoted(when)))
}

/// `a, b, c and 3 more`
fn some(names: &[String], most: usize) -> String {
    let shown = names.iter().take(most).map(|name| quoted(name));
    let shown = shown.collect::<Vec<_>>().join(", ");
    match names.len().saturating_sub(most) {
        0 => shown,
        left => format!("{shown} and {left} more"),
    }
}

/// A tree that is being written.
struct Tree {
    out: String,
    lines: usize,
    /// The functions that are already there.
    seen: HashSet<(String, usize)>,
}

impl Owner {
    pub(super) fn use_tool(&mut self, id: RequestId, call: ToolCall) {
        self.settle();
        self.look_at_files();
        self.follow();
        if self.is_agent() && !self.is_renewed() {
            return self.wait_with(Task::Tool(id, call));
        }
        let reply = without_crash(|| {
            Ok(match self.tool(&id, &call)? {
                Ok(text) => Reply::new(text),
                Err(reason) => Reply::refused(reason),
            })
        });
        self.send(id, reply);
    }

    /// An agent changes files without saying it, and asks just after: an answer can't be about the files of before.
    fn look_at_files(&mut self) {
        /// With more new files than this, they are not the work of an agent.
        const MOST_NEW: usize = 50;
        let old: Vec<_> = self.disk.stamps.iter().collect();
        let changed = in_parallel(&old, |&(path, old)| {
            let now = Stamp::of(&self.folder.join(path));
            Ok((now != *old).then(|| (path.clone(), now)))
        });
        let mut is_other_list = false;
        for (path, now) in changed.into_iter().flatten().flatten() {
            is_other_list |= now.is_none();
            self.disk.stamps.insert(path.clone(), now);
            self.options = OnceLock::new();
            self.changed.insert(path);
        }
        let mut new = untracked_files(&self.folder);
        new.retain(|path| {
            let is_code = path.ends_with(".c") || path.ends_with(".h");
            is_code && !self.disk.added.contains(path) && !self.disk.stamps.contains_key(path)
        });
        if !new.is_empty() && new.len() <= MOST_NEW {
            self.disk.added.append(&mut new);
            is_other_list = true;
        }
        if is_other_list {
            self.look();
        }
    }

    fn tool(&self, id: &RequestId, call: &ToolCall) -> io::Result<Answer> {
        let Some(project) = &self.project else {
            return Ok(Err("the project could not be read".into()));
        };
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        // `struct queue` and `src/a.c:push` are also names for an agent.
        let name = call.name.as_deref().unwrap_or_default().trim();
        let name = name
            .rsplit([' ', ':'])
            .next()
            .unwrap_or(name)
            .trim_end_matches("()");
        let path = call.path.as_deref();
        if name.is_empty() && matches!(&*call.tool, "find" | "call_tree" | "read" | "paths") {
            return Ok(Err("a name is needed".into()));
        }
        match &*call.tool {
            "find" => Ok(self.find_named(&code, id, name, path)),
            "call_tree" => self.call_tree(&code, id, name, path, call),
            "read" => Ok(self.read_named(&code, name, path)),
            "paths" => Ok(self.paths_to(&code, id, name, path)),
            "file_links" => Ok(self.links_of_file(&code, path)),
            "impact" if name.is_empty() => {
                let reply = self.changes(id)?;
                let text = reply.result.as_str().map(str::to_owned);
                Ok(text.ok_or_else(|| reply.refusal.unwrap_or_default()))
            }
            "impact" => Ok(self.impact(&code, id, name, path)),
            other => Ok(Err(format!("{other} is not a tool"))),
        }
    }

    fn line_of(&self, path: &str, offset: usize) -> usize {
        self.text(path).map_or(0, |text| {
            text.position(offset, self.editor.encoding).line as usize + 1
        })
    }

    fn place(&self, one: &Named) -> String {
        format!("{}:{}", one.path, self.line_of(&one.path, one.word.start))
    }

    /// All that has a name, or what to ask instead.
    fn all_named(&self, code: &Code, name: &str, path: Option<&str>) -> Result<Vec<Named>, String> {
        let found = c_queries::named(code, name, path);
        if !found.is_empty() {
            return Ok(found);
        }
        if let Some(path) = path
            && !c_queries::named(code, name, None).is_empty()
        {
            return Err(format!(
                "{} is not in {}, but elsewhere: ask without the path",
                quoted(name),
                quoted(path)
            ));
        }
        let search = c_queries::search(code, name);
        let parts: Vec<usize> = (0..search.parts()).collect();
        let near = in_parallel(&parts, |&part| Ok(search.in_part(part, 8)));
        let near = near.map(|near| search.best(near, 8)).unwrap_or_default();
        let mut names: Vec<String> = near.into_iter().map(|one| one.name).collect();
        names.dedup();
        let near = match names.is_empty() {
            true => String::new(),
            false => format!(". Close names: {}", some(&names, 8)),
        };
        Err(format!(
            "nothing is named {} in this project, outside of the functions{near}",
            quoted(name)
        ))
    }

    /// A question of an editor, about the name of something.
    fn question(&self, id: &RequestId, one: &Named) -> Option<Question> {
        self.question_at(id, &one.path, one.word.start)
    }

    fn question_at(&self, id: &RequestId, path: &str, offset: usize) -> Option<Question> {
        Some(Question {
            id: id.clone(),
            asked: Asked::Hover,
            path: path.to_owned(),
            text: self.text(path)?,
            offset,
            since: Instant::now(),
            is_described: false,
        })
    }

    fn find_named(&self, code: &Code, id: &RequestId, name: &str, path: Option<&str>) -> Answer {
        const MOST: usize = 30;
        if let Some(option) = crate::options::option_at(name.as_bytes(), name.len())
            && let Some(about) = self.about_option(&option)
        {
            let places = self.option_places(&option, false).len();
            return Ok(format!(
                "{about}\n\nIt is written at {}.",
                count(places, "place")
            ));
        }
        let fields = self.fields_named(code, name, path);
        let all = match (self.all_named(code, name, path), &fields) {
            (Ok(all), _) => all,
            (Err(_), Some(fields)) => return Ok(fields.clone()),
            (Err(reason), None) => return Err(reason),
        };
        let mut out = String::new();
        for one in all.iter().take(MOST) {
            let is = if one.is_defined {
                ""
            } else {
                "declaration of the "
            };
            let _ = writeln!(
                out,
                "{is}{}, {}{}",
                one.what,
                self.place(one),
                when(one.when.as_ref())
            );
            let _ = writeln!(out, "    {}", one.head);
        }
        if all.len() > MOST {
            let _ = writeln!(out, "and {} more", all.len() - MOST);
        }
        let question = all.first().and_then(|one| self.question(id, one));
        if let Some(summary) = question.and_then(|question| self.summary(code, &question)) {
            let _ = write!(out, "\n{summary}");
        }
        if let Some(fields) = fields {
            let _ = write!(out, "\n\n{fields}");
        }
        Ok(out)
    }

    /// The structures that have a field with this name.
    fn fields_of(&self, code: &Code, name: &str, path: Option<&str>) -> Vec<NamedField> {
        let files = c_queries::files_with_field(code, name, path);
        let found = in_parallel(&files, |&file| {
            Ok(c_queries::fields_named(code, name, file))
        });
        found.unwrap_or_default().into_iter().flatten().collect()
    }

    /// The structures that have this field, and the functions that each one can have there: what a call through it reaches.
    fn fields_named(&self, code: &Code, name: &str, path: Option<&str>) -> Option<String> {
        /// A common name such as `read` is in hundreds of structures.
        const MOST: usize = 12;
        const MOST_FILES: usize = 3000;
        let all = self.fields_of(code, name, path);
        if all.is_empty() {
            return None;
        }
        let mut out = String::new();
        for one in all.iter().take(MOST) {
            let line = self.line_of(&one.path, one.word.start);
            let condition = when(one.when.as_ref());
            let _ = write!(
                out,
                "field of {}, {}:{line}{condition}",
                quoted(&one.structure),
                one.path
            );
            let text = self.text(&one.path)?;
            let code_line = String::from_utf8_lossy(text.line_at(one.word.start))
                .trim()
                .to_owned();
            let _ = writeln!(out, ": {code_line}");
            if !one.can_be_function {
                continue;
            }
            let Some(search) = c_queries::stored(code, &one.path, text.bytes(), one.word.start)
            else {
                continue;
            };
            let files: Vec<usize> = (0..search.count().min(MOST_FILES)).collect();
            let found = in_parallel(&files, |&number| Ok(search.in_file(number).list)).ok()?;
            let found: HashSet<_> = found
                .into_iter()
                .flatten()
                .map(|one| one.function)
                .collect();
            let found = c_queries::as_definitions(code, name, found);
            let names = found.places.iter().map(|place| {
                let text = self.text(&place.path);
                let name = text.map(|text| {
                    let word = text.bytes().get(place.word.clone()).unwrap_or_default();
                    String::from_utf8_lossy(word).into_owned()
                });
                name.unwrap_or_default()
            });
            // The same one on both sides of an `#if`.
            let names: BTreeSet<String> = names.collect();
            let names: Vec<String> = names.into_iter().collect();
            if !names.is_empty() {
                let functions = count(names.len(), "function");
                let _ = writeln!(out, "    it can have {functions}: {}", some(&names, 40));
            }
        }
        if all.len() > MOST {
            let left = all.len() - MOST;
            let _ = writeln!(
                out,
                "and {left} other structures: give the path of one of them to see its functions"
            );
        }
        Some(out)
    }

    fn call_tree(
        &self,
        code: &Code,
        id: &RequestId,
        name: &str,
        path: Option<&str>,
        call: &ToolCall,
    ) -> io::Result<Answer> {
        let all = match self.all_named(code, name, path) {
            Ok(all) => all,
            Err(reason) => return Ok(Err(reason)),
        };
        let mut all: Vec<Named> = all
            .into_iter()
            .filter(|one| matches!(one.what, "function" | "macro"))
            .collect();
        if all.is_empty() {
            return Ok(Err(format!(
                "{} is not a function nor a macro",
                quoted(name)
            )));
        }
        if all[0].is_defined {
            all.retain(|one| one.is_defined);
        }
        let depth = call.depth.unwrap_or(1).clamp(1, DEEPEST);
        let mut tree = Tree {
            out: String::new(),
            lines: 0,
            seen: HashSet::new(),
        };
        let is_up = call.direction != Some(Direction::Callees);
        /// Many versions of a function have the same callers.
        const MOST: usize = 4;
        let shown = &all[..all.len().min(MOST)];
        let title = |one: &Named| {
            format!(
                "{}, {}{}",
                quoted(&one.name),
                self.place(one),
                when(one.when.as_ref())
            )
        };
        if is_up {
            // The callers of one version are nearly always the ones of the others.
            let titles: Vec<String> = shown.iter().map(title).collect();
            let _ = writeln!(tree.out, "what calls {}:", titles.join("; "));
            let start = tree.out.len();
            let mut calls: Vec<Call> = Vec::new();
            for one in shown {
                let own = (one.path.clone(), one.word.start);
                tree.seen.insert(own.clone());
                for call in self.calls_of(code, &mut tree, &own, (is_up, ""))? {
                    let is_same = |known: &&mut Call| known.other == call.other;
                    match calls.iter_mut().find(is_same) {
                        Some(known) => {
                            known.places.extend(call.places);
                            known.places.sort_by_key(|place| place.start);
                            known.places.dedup();
                        }
                        None => calls.push(call),
                    }
                }
            }
            if let Some(folder) = &call.folder {
                let folder = folder.trim_start_matches("./").trim_end_matches('/');
                let before = calls.len();
                calls.retain(|one| {
                    let rest = one.other.path.strip_prefix(folder);
                    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                });
                let _ = writeln!(
                    tree.out,
                    "{} of {} are in {folder}:",
                    calls.len(),
                    count(before, "function")
                );
            }
            self.add_level(code, &mut tree, ("", &calls), (is_up, 1, depth), id)?;
            let mut said = HashSet::new();
            for one in shown {
                let text = self.pointers_to(code, &(one.path.clone(), one.word.start), id)?;
                if said.insert(text.clone()) {
                    tree.out.push_str(&text);
                }
            }
            if tree.out.len() == start {
                tree.out.push_str("no call is found in this project\n");
            }
        } else {
            for one in shown {
                let _ = writeln!(tree.out, "what is called by {}:", title(one));
                let own = (one.path.clone(), one.word.start);
                tree.seen.insert(own.clone());
                let start = tree.out.len();
                let calls = self.calls_of(code, &mut tree, &own, (is_up, ""))?;
                self.add_level(code, &mut tree, (&own.0, &calls), (is_up, 1, depth), id)?;
                if tree.out.len() == start {
                    tree.out.push_str("no call is found\n");
                }
            }
        }
        if all.len() > MOST {
            let _ = writeln!(
                tree.out,
                "and {} other definitions: give a path to choose one",
                all.len() - MOST
            );
        }
        Ok(Ok(tree.out))
    }

    /// What calls a function, or what it calls. What isn't known is written in the tree.
    fn calls_of(
        &self,
        code: &Code,
        tree: &mut Tree,
        (path, start): &(String, usize),
        (is_up, indent): (bool, &str),
    ) -> io::Result<Vec<Call>> {
        let Some(text) = self.text(path) else {
            return Ok(Vec::new());
        };
        if is_up {
            let Some(callers) = c_queries::callers(code, path, text.bytes(), *start) else {
                return Ok(Vec::new());
            };
            let files: Vec<usize> = (0..callers.count()).collect();
            let found = in_parallel(&files, |&number| Ok(callers.in_file(number).calls))?;
            return Ok(found.concat());
        }
        let Some(found) = c_queries::calls(code, path, text.bytes(), *start) else {
            return Ok(Vec::new());
        };
        if found.through_pointers > 0 {
            let calls = count(found.through_pointers, "call");
            let _ = writeln!(
                tree.out,
                "{indent}- {calls} through a pointer: what they reach isn't known here"
            );
        }
        if !found.unknown.is_empty() {
            let _ = writeln!(
                tree.out,
                "{indent}- outside the project: {}",
                some(&found.unknown, 20)
            );
        }
        Ok(found.list)
    }

    /// One level of a tree, then the next ones. `path` is the file of the calls, when they are inside one function.
    fn add_level(
        &self,
        code: &Code,
        tree: &mut Tree,
        (path, calls): (&str, &[Call]),
        (is_up, level, depth): (bool, usize, usize),
        id: &RequestId,
    ) -> io::Result<()> {
        if !self.editor.client.is_waiting(id) {
            return Err(io::Error::other("cancelled by the agent"));
        }
        let indent = "  ".repeat(level - 1);
        if calls.len() > MOST_CALLS {
            let mut folders: BTreeMap<&str, usize> = BTreeMap::new();
            for call in calls {
                let folder = call
                    .other
                    .path
                    .rsplit_once('/')
                    .map_or(".", |(folder, _)| folder);
                *folders.entry(folder).or_default() += 1;
            }
            let mut folders: Vec<_> = folders.into_iter().collect();
            folders.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
            let folders: Vec<String> = folders
                .iter()
                .take(12)
                .map(|(folder, count)| format!("{folder} {count}"))
                .collect();
            let _ = writeln!(
                tree.out,
                "{indent}{} functions, the first {MOST_CALLS} are here. By folder: {}",
                calls.len(),
                folders.join(", ")
            );
        }
        for call in calls.iter().take(MOST_CALLS) {
            if tree.lines > MOST_LINES {
                let _ = writeln!(
                    tree.out,
                    "{indent}- ... too long: ask for less depth, or for one of these functions"
                );
                return Ok(());
            }
            self.add_call(code, tree, call, (is_up, &indent, path));
            let other = (call.other.path.clone(), call.other.word.start);
            // Going further from a doubtful link would give a lot of wrong answers.
            let goes_on =
                level < depth && call.other.kind.is_some() && call.sure < c_queries::Sure::Possible;
            if goes_on && tree.seen.insert(other.clone()) {
                let calls = self.calls_of(code, tree, &other, (is_up, &"  ".repeat(level)))?;
                self.add_level(
                    code,
                    tree,
                    (&other.0, &calls),
                    (is_up, level + 1, depth),
                    id,
                )?;
            }
        }
        Ok(())
    }

    /// `- `main`, src/main.c:12: push(1);`
    fn add_call(
        &self,
        code: &Code,
        tree: &mut Tree,
        call: &Call,
        (is_up, indent, own): (bool, &str, &str),
    ) {
        let Some(first) = call.places.first() else {
            return;
        };
        tree.lines += 1;
        // The calls are in the file of the one that calls.
        let from = if is_up { &*call.other.path } else { own };
        let name = quoted(&call.other.name);
        let _ = match is_up {
            true => write!(
                tree.out,
                "{indent}- {name}, {from}:{}",
                self.line_of(from, first.start)
            ),
            false => write!(
                tree.out,
                "{indent}- {name}, {}:{}, called at line {}",
                call.other.path,
                self.line_of(&call.other.path, call.other.word.start),
                self.line_of(from, first.start)
            ),
        };
        let about = c_queries::about_place(code, from, first.start);
        tree.out
            .push_str(&when(about.and_then(|about| about.when).as_ref()));
        if let Some(through) = &call.through {
            let _ = write!(tree.out, ", through {}", quoted(through));
        }
        match call.sure {
            // Everybody knows that a pointer isn't sure.
            c_queries::Sure::CantTell if call.is_possible => {}
            c_queries::Sure::CantTell => tree.out.push_str(", can't tell if it is this one"),
            // For the callers, the title has all the versions.
            c_queries::Sure::DependsOnBuild if !is_up => {
                tree.out.push_str(", depends on the build")
            }
            _ => {}
        }
        if let Some(text) = self.text(from).filter(|_| is_up) {
            let line = String::from_utf8_lossy(text.line_at(first.start))
                .trim()
                .to_owned();
            let _ = write!(tree.out, ": {line}");
        }
        if call.places.len() > 1 {
            let _ = write!(
                tree.out,
                " (and {} more in it)",
                count(call.places.len() - 1, "call")
            );
        }
        tree.out.push('\n');
    }

    /// The calls that can reach a function through a pointer.
    fn pointers_to(
        &self,
        code: &Code,
        (path, start): &(String, usize),
        id: &RequestId,
    ) -> io::Result<String> {
        /// More calls than this say nothing more.
        const MOST: usize = 15;
        const MOST_FILES: usize = 1000;
        let mut tree = Tree {
            out: String::new(),
            lines: 0,
            seen: HashSet::new(),
        };
        let Some(text) = self.text(path) else {
            return Ok(tree.out);
        };
        let Some(callers) = c_queries::callers(code, path, text.bytes(), *start) else {
            return Ok(tree.out);
        };
        let files: Vec<usize> = (0..callers.count()).collect();
        let mut addresses =
            in_parallel(&files, |&number| Ok(callers.in_file(number).addresses))?.concat();
        if addresses.is_empty() {
            return Ok(tree.out);
        }
        let total = addresses.len();
        addresses.truncate(super::MOST_ADDRESSES);
        let through = callers.through_pointers(&addresses);
        let names = through.names();
        let mut fields: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        fields.sort();
        if fields.is_empty() {
            let places = count(total, "place");
            let _ = writeln!(
                tree.out,
                "its address is taken at {places}: it can also be called through a pointer, from calls that are not known"
            );
            return Ok(tree.out);
        }
        let _ = writeln!(
            tree.out,
            "it can also be called through a pointer: {}",
            some(&fields, 8)
        );
        if through.count() > MOST_FILES {
            let _ = writeln!(
                tree.out,
                "{} files use these fields: they are not listed",
                through.count()
            );
            return Ok(tree.out);
        }
        let calls = self.through_pointers(through, id)?;
        for call in calls.iter().take(MOST) {
            self.add_call(code, &mut tree, call, (true, "", path));
        }
        if calls.len() > MOST {
            let _ = writeln!(
                tree.out,
                "and {} more functions that call one of them",
                calls.len() - MOST
            );
        }
        Ok(tree.out)
    }

    fn paths_to(&self, code: &Code, id: &RequestId, name: &str, path: Option<&str>) -> Answer {
        let all = self.all_named(code, name, path)?;
        let mut all = all
            .iter()
            .filter(|one| matches!(one.what, "function" | "macro"));
        let not_a_function = || format!("{} is not a function nor a macro", quoted(name));
        let one = all.next().ok_or_else(not_a_function)?;
        let text = self.text(&one.path).ok_or_else(not_a_function)?;
        let found = self.paths(code, id, &one.path, text.bytes(), one.word.start);
        found.ok_or_else(not_a_function)
    }

    fn read_named(&self, code: &Code, name: &str, path: Option<&str>) -> Answer {
        /// The most definitions, lines of code, and names that it needs.
        const MOST: usize = 3;
        const MOST_CODE: usize = 400;
        const MOST_NEEDED: usize = 60;
        let mut all = self.all_named(code, name, path)?;
        if all[0].is_defined {
            all.retain(|one| one.is_defined);
        }
        let mut out = String::new();
        for one in all.iter().take(MOST) {
            let Some(text) = self.text(&one.path) else {
                continue;
            };
            let range = one.range.start.min(one.word.start)..one.range.end.max(one.word.end);
            let part = String::from_utf8_lossy(text.bytes().get(range.clone()).unwrap_or_default())
                .into_owned();
            let (first, last) = (
                self.line_of(&one.path, range.start),
                self.line_of(&one.path, range.end),
            );
            let _ = writeln!(
                out,
                "{}, lines {first} to {last}{}\n```c",
                one.path,
                when(one.when.as_ref())
            );
            let lines: Vec<&str> = part.lines().collect();
            let _ = writeln!(
                out,
                "{}\n```",
                lines[..lines.len().min(MOST_CODE)].join("\n")
            );
            if lines.len() > MOST_CODE {
                let _ = writeln!(out, "... {} more lines", lines.len() - MOST_CODE);
            }
            let (needed, unknown) = c_queries::needed_by(code, &one.path, &range);
            if !needed.is_empty() {
                out.push_str("It needs:\n");
            }
            for need in needed.iter().take(MOST_NEEDED) {
                let _ = writeln!(
                    out,
                    "- {}, {}{}: {}",
                    need.what,
                    self.place(need),
                    when(need.when.as_ref()),
                    need.head
                );
            }
            if needed.len() > MOST_NEEDED {
                let _ = writeln!(out, "- and {} more", needed.len() - MOST_NEEDED);
            }
            if !unknown.is_empty() {
                let _ = writeln!(out, "- outside the project: {}", some(&unknown, 30));
            }
        }
        if all.len() > MOST {
            let others: Vec<String> = all[MOST..].iter().map(|one| self.place(one)).collect();
            let _ = writeln!(
                out,
                "Its other definitions: {}. Give a path to choose one.",
                some(&others, 20)
            );
        }
        Ok(out)
    }

    fn links_of_file(&self, code: &Code, path: Option<&str>) -> Answer {
        const MOST: usize = 30;
        let path = path
            .ok_or("the path of a file is needed")?
            .trim_start_matches("./");
        let links = c_queries::file_links(code, path);
        let links =
            links.ok_or_else(|| format!("{} is not a C file of this project", quoted(path)))?;
        let mut out = String::new();
        for (what, files) in [("uses", &links.uses), ("is used by", &links.used_by)] {
            let _ = writeln!(out, "{path} {what} {}:", count(files.len(), "file"));
            for one in files.iter().take(MOST) {
                let _ = writeln!(
                    out,
                    "- {}, {}: {}",
                    one.path,
                    count(one.names.len(), "name"),
                    some(&one.names, 6)
                );
            }
            if files.len() > MOST {
                let _ = writeln!(out, "- and {} more", files.len() - MOST);
            }
        }
        Ok(out)
    }

    /// The files that use a field. To find them, the types of all the files with this name are followed: without the path, only for a name
    /// that few structures have.
    fn impact_of_field(
        &self,
        code: &Code,
        id: &RequestId,
        name: &str,
        path: Option<&str>,
    ) -> Option<String> {
        const MOST: usize = 3;
        const MOST_FILES: usize = 60;
        let all = self.fields_of(code, name, path);
        if all.is_empty() {
            return None;
        }
        let mut out = String::new();
        if all.len() > MOST {
            let structures: Vec<String> = all
                .iter()
                .map(|one| format!("{} ({})", one.structure, one.path))
                .collect();
            let _ = writeln!(
                out,
                "{} have this field: {}",
                count(all.len(), "structure"),
                some(&structures, 20)
            );
            let _ = writeln!(
                out,
                "Give the path of one of them to know what uses its field."
            );
            return Some(out);
        }
        for one in &all {
            let line = self.line_of(&one.path, one.word.start);
            let _ = writeln!(
                out,
                "field of {}, {}:{line}{}",
                quoted(&one.structure),
                one.path,
                when(one.when.as_ref())
            );
            let question = self.question_at(id, &one.path, one.word.start)?;
            let search = c_queries::uses(code, &one.path, question.text.bytes(), one.word.start)?;
            let (places, found) = self.all_uses(&search, &question, false).ok()?;
            let mut files: BTreeMap<String, usize> = BTreeMap::new();
            for place in &places {
                let path = crate::uri::to_path(&place.uri)?;
                let path = path
                    .strip_prefix(&self.folder)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                *files.entry(path).or_default() += 1;
            }
            let _ = writeln!(
                out,
                "{} in {}:",
                count(places.len(), "use"),
                count(files.len(), "file")
            );
            for (path, number) in files.iter().take(MOST_FILES) {
                let _ = writeln!(out, "- {path} {number}");
            }
            if files.len() > MOST_FILES {
                let _ = writeln!(out, "and {} more files", files.len() - MOST_FILES);
            }
            if found.unknown > 0 {
                let _ = writeln!(
                    out,
                    "{} of the same name are in a structure that is not known",
                    count(found.unknown, "use")
                );
            }
            out.push('\n');
        }
        out.truncate(out.trim_end().len() + 1);
        Some(out)
    }

    fn impact(&self, code: &Code, id: &RequestId, name: &str, path: Option<&str>) -> Answer {
        const MOST: usize = 4;
        let mut out = String::new();
        let mut all = match self.all_named(code, name, path) {
            Ok(all) => all,
            // A field, or nothing.
            Err(reason) => return self.impact_of_field(code, id, name, path).ok_or(reason),
        };
        if all[0].is_defined {
            all.retain(|one| one.is_defined);
        }
        for one in all.iter().take(MOST) {
            let _ = writeln!(
                out,
                "{} {}, {}{}",
                one.what,
                quoted(&one.name),
                self.place(one),
                when(one.when.as_ref())
            );
            if one.is_static {
                let _ = writeln!(out, "it is static: only {} can use it", one.path);
            }
            let question = self.question(id, one);
            if let Some(summary) = question.and_then(|question| self.summary(code, &question)) {
                let _ = writeln!(out, "{summary}");
            }
            let reach = self
                .reach(code, &one.path, one.word.start, id)
                .unwrap_or_default();
            out.push_str(&changes::conditions(&reach));
            out.push('\n');
        }
        if all.len() > 1 {
            let _ = writeln!(
                out,
                "It has {} definitions: a change of one of them can be needed in the others.",
                all.len()
            );
        }
        if path.is_none() && !c_queries::files_with_field(code, name, path).is_empty() {
            let _ = writeln!(
                out,
                "It is also the name of fields: give the path of a structure to know what uses its one."
            );
        }
        Ok(out)
    }
}
