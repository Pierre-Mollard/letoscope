//! Who calls a function, and what it calls.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io;

use c_linker::pointers::CalledPointer;
use c_linker::{FileId, Kind, LinkKind, NameId, Place, Reference, Targets, View};
use c_parser::{Condition, UseKind};

use crate::ask::{Asked, Subject, add_condition, count, declared_name, kind_name};
use crate::load::in_parallel;

/// The calls between two functions.
struct Call {
    /// The other function: the one that calls, or the one that is called. `None` when it is
    /// outside the project, or when the call is outside any function.
    place: Option<Place>,
    name: Option<NameId>,
    /// The file that contains the calls, and where they are.
    file: FileId,
    offsets: Vec<usize>,
    /// How sure it is.
    kind: LinkKind,
    /// How many functions it can be.
    possible: usize,
    is_through_field: bool,
    /// For a call through a pointer, the field and the functions that it can have.
    through: Option<CalledPointer>,
}

/// The calls around each function.
type Tree = HashMap<Place, Vec<Call>>;

/// Prints a tree, each function once.
struct Printer<'a> {
    asked: &'a Asked<'a>,
    tree: &'a Tree,
    printed: HashSet<Place>,
}

/// The functions and macros that call something, then those that call them.
pub fn callers(asked: &Asked, about: &str) -> io::Result<String> {
    answer(asked, about, |subject, depth, out| {
        let project = asked.project();
        // The calls to all its definitions are together.
        let mut first = Vec::new();
        let mut tree = Tree::new();
        let mut known: HashSet<Place> = subject.places.iter().copied().collect();
        let mut targets = asked.targets(subject);
        let aliases = project.aliases(subject.name);
        for &alias in &aliases {
            let (name, place) = (project.name_of(alias), asked.place(alias)?);
            let _ = writeln!(out, "It is also called {name}: {place}");
        }
        known.extend(&aliases);
        targets.add(project, aliases);
        // A call of `s_malloc` is one of `zmalloc` after `#define s_malloc zmalloc`.
        let others = targets.other_names(project);
        for &other in &others {
            let (name, place) = (project.name_of(other), asked.place(other)?);
            let _ = writeln!(out, "It is also called through {name}: {place}");
        }
        known.extend(&others);
        targets.add(project, others);
        for level in 0..depth {
            let uses = asked.uses_of(&targets)?;
            if level == 0 {
                add_addresses(asked, out, &uses)?;
            }
            let mut next = Vec::new();
            for one in uses.iter().filter(|one| one.is_call()) {
                let calls = match one.to {
                    Some(to) if level > 0 => tree.entry(to).or_default(),
                    _ => &mut first,
                };
                add_caller(calls, one);
                // Going further from a doubtful link would give a lot of wrong answers.
                let place = one.inside.filter(|_| one.kind != LinkKind::CantTell);
                next.extend(place.filter(|place| known.insert(*place)));
            }
            if next.is_empty() {
                break;
            }
            targets = Targets::new(project, next);
        }
        let own: HashSet<Place> = subject.places.iter().copied().collect();
        add_possible(asked, out, &own)?;
        let total = first.iter().map(|call| call.offsets.len()).sum();
        let (name, total) = (project.name(subject.name), count(total, "place"));
        let _ = writeln!(out, "{name} is called at {total}, in:");
        Printer::new(asked, &tree).print(out, &first, 1)
    })
}

fn add_caller(calls: &mut Vec<Call>, one: &Reference) {
    // The uses are in the order of the files.
    let mut same_file = calls
        .iter_mut()
        .rev()
        .take_while(|call| call.file == one.file);
    let known = same_file.find(|call| call.place.is_some() && call.place == one.inside);
    if let Some(call) = known {
        call.offsets.push(one.used.start());
        call.kind = call.kind.min(one.kind);
        return;
    }
    calls.push(Call {
        place: one.inside,
        name: None,
        file: one.file,
        offsets: vec![one.used.start()],
        kind: one.kind,
        possible: 1,
        is_through_field: false,
        through: None,
    });
}

/// The places where the function is stored or given: it can then be called through a pointer.
fn add_addresses(asked: &Asked, out: &mut String, uses: &[Reference]) -> io::Result<()> {
    let project = asked.project();
    // `#define s_malloc zmalloc` only gives it another name.
    let is_address = |one: &&Reference| {
        let to = one.to.map(|place| project.declared(place).kind);
        to == Some(Kind::Function) && one.used.kind == UseKind::Value && !one.used.is_whole_value()
    };
    let addresses: Vec<_> = uses.iter().filter(is_address).collect();
    if addresses.is_empty() {
        return Ok(());
    }
    let places = count(addresses.len(), "place");
    let _ = writeln!(
        out,
        "Its address is taken at {places}: it can be called through a pointer"
    );
    for one in addresses {
        let line = asked.text(one.file)?.position(one.used.start()).0;
        let _ = write!(out, "    {}:{line}", asked.path(one.file));
        if let Some(place) = one.inside {
            let _ = write!(out, "  in {}", project.name_of(place));
        }
        if let Some(field) = one.field {
            let _ = write!(out, ", for the field {}", project.name(field));
        }
        out.push('\n');
    }
    Ok(())
}

/// The calls through a pointer that can reach the function, for each field.
fn add_possible(asked: &Asked, out: &mut String, own: &HashSet<Place>) -> io::Result<()> {
    let project = asked.project();
    let calls = project.pointers().map(|pointers| pointers.calls_to(own));
    let mut fields: BTreeMap<&str, Vec<(FileId, u32)>> = BTreeMap::new();
    for (file, number, field) in calls.into_iter().flatten() {
        fields.entry(&field.name).or_default().push((file, number));
    }
    for (field, calls) in fields {
        let places = count(calls.len(), "place");
        let _ = writeln!(out, "It is possibly called through {field}, at {places}:");
        for (file, number) in calls {
            let used = &project.file(file).uses()[number as usize];
            let line = asked.text(file)?.position(used.start()).0;
            let _ = write!(out, "    {}:{line}", asked.path(file));
            if let Some(place) = View::new(project, file).around_use(used) {
                let _ = write!(out, "  in {}", project.name_of(place));
            }
            out.push('\n');
        }
    }
    Ok(())
}

/// What a function calls, then what these ones call.
pub fn calls(asked: &Asked, about: &str) -> io::Result<String> {
    answer(asked, about, |subject, depth, out| {
        let project = asked.project();
        let has_code = |place: &&Place| {
            let declared = project.declared(**place);
            declared.is_defined() && matches!(declared.kind, Kind::Function | Kind::Macro)
        };
        let functions: Vec<_> = subject.places.iter().filter(has_code).copied().collect();
        let mut tree = Tree::new();
        let mut known: HashSet<Place> = functions.iter().copied().collect();
        let mut level = functions.clone();
        for _ in 0..depth {
            if level.is_empty() {
                break;
            }
            let found = in_parallel(&level, |&place| Ok(calls_of(asked, place)))?;
            let mut next = Vec::new();
            for (place, (calls, others)) in level.into_iter().zip(found) {
                next.extend(others.into_iter().filter(|other| known.insert(*other)));
                tree.insert(place, calls);
            }
            level = next;
        }
        if functions.is_empty() {
            let name = project.name(subject.name);
            let _ = writeln!(out, "{name} is not a function defined in the project");
        }
        for place in functions {
            let calls = &tree[&place];
            let (path, line) = (asked.path(place.file), asked.line(place)?);
            let (name, total) = (project.name_of(place), count(calls.len(), "function"));
            let _ = writeln!(out, "{name}, {path}:{line}, calls {total}");
            let mut printer = Printer::new(asked, &tree);
            printer.printed.insert(place);
            printer.print(out, calls, 1)?;
        }
        Ok(())
    })
}

/// The calls inside a function, and the functions to look at next.
fn calls_of(asked: &Asked, function: Place) -> (Vec<Call>, Vec<Place>) {
    let project = asked.project();
    let view = View::new(project, function.file);
    let declared = project.declared(function);
    let is_macro = declared.kind == Kind::Macro;
    let uses = view.file().uses().iter().filter(|used| {
        let is_call = matches!(used.kind, UseKind::Call | UseKind::FieldCall);
        // A `#define` in a function is not a part of it.
        is_call && declared.range().contains(&used.start()) && used.is_in_macro() == is_macro
    });
    let pointers = project.pointers();
    let mut calls: Vec<Call> = Vec::new();
    let mut next = Vec::new();
    for used in uses {
        let Some(links) = view.links(used) else {
            continue;
        };
        let place = links.list.first().map(|link| link.place);
        let is_through_field = used.kind == UseKind::FieldCall;
        let same = calls.iter_mut().find(|call| {
            let is_same_name = call.name == Some(used.name()) && call.place == place;
            is_same_name && call.is_through_field == is_through_field
        });
        if let Some(same) = same {
            same.offsets.push(used.start());
            continue;
        }
        if !matches!(links.kind, LinkKind::Possible | LinkKind::CantTell) {
            next.extend(links.list.iter().map(|link| link.place));
        }
        calls.push(Call {
            place,
            name: Some(used.name()),
            file: function.file,
            offsets: vec![used.start()],
            kind: links.kind,
            possible: links.list.len(),
            is_through_field,
            through: pointers
                .and_then(|all| all.called(project, function.file, used))
                .cloned(),
        });
    }
    (calls, next)
}

impl<'a> Printer<'a> {
    fn new(asked: &'a Asked, tree: &'a Tree) -> Self {
        Self {
            asked,
            tree,
            printed: HashSet::new(),
        }
    }

    fn print(&mut self, out: &mut String, calls: &[Call], depth: usize) -> io::Result<()> {
        for call in calls {
            let _ = write!(out, "{:width$}", "", width = 4 * depth);
            self.add_call(out, call)?;
            let is_followed = !matches!(call.kind, LinkKind::Possible | LinkKind::CantTell);
            let inner = call.place.filter(|_| is_followed);
            let inner = inner.and_then(|place| Some((place, self.tree.get(&place)?)));
            match inner {
                Some((place, calls)) if self.printed.insert(place) => {
                    out.push('\n');
                    self.print(out, calls, depth + 1)?;
                }
                Some((_, calls)) if !calls.is_empty() => *out += "   (see above)\n",
                _ => out.push('\n'),
            }
        }
        Ok(())
    }

    /// `push  src/queue.c:12   depends on the build (2 possible)   lines 3, 8   when defined(A)`
    fn add_call(&self, out: &mut String, call: &Call) -> io::Result<()> {
        let (asked, project) = (self.asked, self.asked.project());
        let kind = call.place.map(|place| project.declared(place));
        if let Some(through) = &call.through {
            /// How many functions are printed.
            const SHOWN: usize = 5;
            let names = through.functions.iter().take(SHOWN);
            let names: Vec<_> = names.map(|&place| project.name_of(place)).collect();
            let (more, names) = (through.functions.len() > SHOWN, names.join(", "));
            let more = if more { ", ..." } else { "" };
            let _ = write!(out, "possibly, through {}: {names}{more}", through.name);
            return self.add_lines(out, call);
        }
        if call.is_through_field {
            *out += "field ";
        } else if let Some(declared) = kind.filter(|one| one.kind != Kind::Function) {
            let _ = write!(out, "{} ", declared_name(declared));
        }
        let own_name = call.place.map(|place| project.name_of(place));
        let name = call.name.map(|name| project.name(name)).or(own_name);
        *out += name.unwrap_or("outside any function");
        if let Some(place) = call.place.filter(|_| call.possible == 1) {
            let _ = write!(out, "  {}:{}", asked.path(place.file), asked.line(place)?);
        } else if call.place.is_none() && name.is_none() {
            let _ = write!(out, "  {}", asked.path(call.file));
        }
        // For a caller, it is what is asked that is outside.
        let is_known_outside = call.kind == LinkKind::Outside && call.name.is_none();
        if call.kind != LinkKind::Certain && !is_known_outside {
            let _ = write!(out, "   {}", kind_name(call.kind));
        }
        if call.possible > 1 {
            let _ = write!(out, " ({} possible)", call.possible);
        }
        self.add_lines(out, call)
    }

    /// Where the calls are, and when.
    fn add_lines(&self, out: &mut String, call: &Call) -> io::Result<()> {
        let (asked, project) = (self.asked, self.asked.project());
        let text = asked.text(call.file)?;
        let lines = call
            .offsets
            .iter()
            .map(|&at| text.position(at).0.to_string());
        let mut lines: Vec<_> = lines.collect();
        lines.dedup();
        let title = if lines.len() == 1 { "line" } else { "lines" };
        let _ = write!(out, "   {title} {}", lines.join(", "));
        let conditions = call.offsets.iter();
        let conditions = conditions.map(|&at| project.condition_at(call.file, at).clone());
        add_condition(out, &Condition::any(conditions));
        Ok(())
    }
}

/// `mutex_lock 3`: what is asked, and the depth.
fn read_depth(about: &str) -> (&str, usize) {
    let (what, depth) = about.rsplit_once(' ').unwrap_or((about, ""));
    match depth.parse() {
        Ok(depth) => (what.trim(), depth),
        Err(_) => (about, 1),
    }
}

/// Answers for each thing that the question is about.
fn answer(
    asked: &Asked,
    about: &str,
    find: impl Fn(&Subject, usize, &mut String) -> io::Result<()>,
) -> io::Result<String> {
    let (what, depth) = read_depth(about);
    let mut out = String::new();
    match asked.subjects(what)? {
        Ok(subjects) => {
            for subject in &subjects {
                find(subject, depth.max(1), &mut out)?;
            }
        }
        Err(error) => out = error,
    }
    Ok(out)
}
