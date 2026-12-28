//! What a name refers to at a place, and where it is used.

use std::fmt::Write as _;
use std::io;

use c_linker::{Kind, Link, LinkKind, Links, Place, Reference, Targets, Used, View};
use c_parser::UseKind;

use crate::ask::{Asked, SHOWN, add_condition, add_rest, count, declared_name, kind_name};

fn use_name(used: &Used) -> &'static str {
    match used.kind {
        UseKind::Call => "call",
        UseKind::PointerCall => "call through a pointer",
        UseKind::FieldCall => "call through a field",
        UseKind::Value => "value",
        UseKind::Type => "type",
        UseKind::Struct => "struct",
        UseKind::Union => "union",
        UseKind::Enum => "enum",
        UseKind::Macro if used.is_test() => "test",
        UseKind::Macro => "macro",
        UseKind::ValueOrType => "value or type",
    }
}

/// `src/a.c:12` or `src/a.c:12:4`: what the names at this place refer to.
pub fn name(asked: &Asked, place: &str) -> io::Result<String> {
    let (id, line, column) = match asked.read_place(place) {
        Ok(place) => place,
        Err(error) => return Ok(error),
    };
    let project = asked.project();
    let text = asked.text(id)?;
    let view = View::new(project, id);
    let mut answers = Vec::new();
    // `12:4  push, call`, when it is asked.
    let title = |word: std::ops::Range<usize>, name, what| {
        let (own_line, start) = text.position(word.start);
        let is_asked = own_line == line
            && column.is_none_or(|column| (start..start + word.len()).contains(&column));
        is_asked.then(|| format!("{line}:{start}  {}, {what}", project.name(name)))
    };
    for used in view.file().uses() {
        if let Some(mut out) = title(used.word(), used.name(), use_name(used)) {
            match view.links(used) {
                Some(links) => add_links(asked, &mut out, &links)?,
                None => out += ": a local variable\n",
            }
            answers.push((used.start(), out));
        }
    }
    for declared in view.file().declared() {
        if let Some(mut out) = title(declared.word(), declared.name(), declared_name(declared)) {
            if declared.is_defined() {
                out += " defined here\n";
            } else {
                out += " declared here";
                add_links(asked, &mut out, &view.links_of(declared))?;
            }
            answers.push((declared.start(), out));
        }
    }
    for include in view.file().includes() {
        if text.position(include.start).0 == line
            && let Some((kind, files)) = view.include_at(include.start)
        {
            let mut out = format!("{line}  #include {}: {}\n", include.path, kind_name(kind));
            for (file, when) in files.iter().take(SHOWN) {
                let _ = write!(out, "    {}", asked.path(*file));
                add_condition(&mut out, when);
                out.push('\n');
            }
            add_rest(&mut out, files.len());
            answers.push((include.start, out));
        }
    }
    answers.sort();
    answers.dedup();
    if answers.is_empty() {
        return Ok("no name of the project here\n".into());
    }
    Ok(answers.into_iter().map(|(_, answer)| answer).collect())
}

fn add_links(asked: &Asked, out: &mut String, links: &Links) -> io::Result<()> {
    let kind = asked.with_build(|selected| selected.links(links).kind);
    let _ = writeln!(out, ": {}", kind_name(kind.unwrap_or(links.kind)));
    if links.is_given {
        let _ = writeln!(out, "    given by the build files, with -D");
    }
    let list = links.list.iter();
    asked.definitions(out, list.map(|link| (link.place, &link.condition)))?;
    if links.kind == LinkKind::DependsOnBuild {
        let mut files: Vec<_> = links.list.iter().map(|link| link.place.file).collect();
        files.dedup();
        for file in files.into_iter().take(SHOWN) {
            if let Some(when) = asked.built_when(file) {
                let _ = writeln!(
                    out,
                    "    {} is built when {}",
                    asked.path(file),
                    shortened(&when)
                );
            }
        }
    }
    // `lockdep_is_held` is a macro in some builds, and only declared in the others.
    let is_macro = |link: &Link| asked.project().declared(link.place).kind == Kind::Macro;
    let are_macros = links.kind != LinkKind::Certain && links.list.iter().all(is_macro);
    if are_macros {
        for place in links.declared.iter().take(SHOWN) {
            let _ = writeln!(out, "    declared in {}", asked.place(*place)?);
        }
        add_rest(out, links.declared.len());
    }
    Ok(())
}

/// The options of a file can take pages.
fn shortened(text: &str) -> String {
    const MOST: usize = 300;
    let mut short: String = text.chars().take(MOST).collect();
    if short.len() < text.len() {
        short += "...";
    }
    short
}

/// The lines that the selected build doesn't compile, then those that nobody can tell.
pub fn left_out(asked: &Asked, path: &str) -> io::Result<String> {
    let file = match asked.file(path) {
        Ok(file) => file,
        Err(error) => return Ok(error),
    };
    let text = asked.text(file)?;
    let project = asked.project();
    let found = asked.with_build(|selected| {
        let mut out = match selected.has_file(file) {
            Some(false) => "this build doesn't compile the file\n".to_owned(),
            _ => String::new(),
        };
        for (range, condition) in project.zones(file) {
            let is_there = selected.is_true_at(file, range.start);
            let what = match is_there {
                Some(true) => continue,
                Some(false) => "left out",
                None => "can't tell",
            };
            // Without the lines of the `#if` and of what ends it.
            let line = |offset: usize| text.position(offset).0;
            let (first, last) = (line(range.start) + 1, line(range.end) - 1);
            if first > last {
                continue;
            }
            let _ = write!(out, "{first}-{last}  {what}");
            add_condition(&mut out, condition);
            out.push('\n');
        }
        out
    });
    Ok(found.unwrap_or_else(|| "which build? Select one with --build\n".into()))
}

/// Where something is defined, declared and used.
pub fn find(asked: &Asked, about: &str) -> io::Result<String> {
    let subjects = match asked.subjects(about)? {
        Ok(subjects) => subjects,
        Err(error) => return Ok(error),
    };
    let project = asked.project();
    let mut out = String::new();
    for subject in subjects {
        let is_defined = |place| project.declared(place).is_defined();
        let places = subject.places.iter().copied();
        let (defined, declared): (Vec<Place>, Vec<Place>) =
            places.partition(|&place| is_defined(place));
        for (mut places, title) in [(defined, "defined"), (declared, "declared")] {
            // A macro can make it `static` or not: this is still one place.
            places.dedup_by_key(|place| (place.file, project.declared(*place).start()));
            let name = project.name(subject.name);
            let _ = writeln!(out, "{name} is {title} at {}", count(places.len(), "place"));
            let places = places.into_iter();
            let places: Vec<_> = places
                .map(|place| (place, project.condition(place)))
                .collect();
            let places = places
                .iter()
                .map(|(place, condition)| (*place, &**condition));
            asked.definitions(&mut out, places)?;
        }
        let uses = asked.uses_of(&asked.targets(&subject))?;
        let mut files: Vec<_> = uses.iter().map(|one| one.file).collect();
        files.dedup();
        let name = project.name(subject.name);
        let (places, files) = (count(uses.len(), "place"), count(files.len(), "file"));
        let _ = writeln!(out, "{name} is used at {places} of {files}");
        add_uses(asked, &mut out, &uses, subject.places.is_empty())?;
        // A name of the system is searched as it is written.
        for other in asked.targets(&subject).other_names(project) {
            let targets = Targets::new(project, [other]);
            let uses = asked.uses_of(&targets)?;
            let (through, places) = (project.name_of(other), count(uses.len(), "place"));
            let place = asked.place(other)?;
            let _ = writeln!(out, "{name} is used at {places} through {through}, {place}");
            add_uses(asked, &mut out, &uses, false)?;
        }
    }
    Ok(out)
}

fn add_uses(
    asked: &Asked,
    out: &mut String,
    uses: &[Reference],
    is_outside: bool,
) -> io::Result<()> {
    let project = asked.project();
    for one in uses {
        let (line, column) = asked.text(one.file)?.position(one.used.start());
        let path = asked.path(one.file);
        let _ = write!(out, "    {path}:{line}:{column}  {}", use_name(&one.used));
        if let Some(place) = one.inside {
            let what = match project.declared(place).kind {
                Kind::Function => "",
                _ => declared_name(project.declared(place)),
            };
            let space = if what.is_empty() { "" } else { " " };
            let _ = write!(out, " in {what}{space}{}", project.name_of(place));
        }
        // Nothing to say when all of them are outside.
        let is_known = one.kind == LinkKind::Outside && is_outside;
        if one.kind != LinkKind::Certain && !is_known {
            let _ = write!(out, "   {}", kind_name(one.kind));
        }
        add_condition(out, project.condition_at(one.file, one.used.start()));
        out.push('\n');
    }
    Ok(())
}
