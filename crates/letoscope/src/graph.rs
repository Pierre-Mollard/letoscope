//! Prints the graph of a project, to check it before there is a map.

use std::collections::HashMap;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

use c_project::{Modes, Reader, System, follow_pointers, read_project};
use model::{Graph, Link, Sureness};

/// How many names, and how many conditions, are printed for each link.
const SHOWN: usize = 5;

/// A condition can take pages.
const LONGEST: usize = 200;

pub fn print(folder: &Path) -> Result<(), String> {
    let graph = read(folder).map_err(|error| error.to_string())?;
    let mut out = BufWriter::new(io::stdout().lock());
    match write(&graph, &mut out).and_then(|()| out.flush()) {
        // The reader stopped early, for example `| head`.
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => Err(error.to_string()),
        _ => Ok(()),
    }
}

fn read(folder: &Path) -> io::Result<Graph> {
    let start = Instant::now();
    let reader = Reader::new(folder);
    let mut found = read_project(&reader, Modes::default())?;
    let system = System::read(&found.project, found.system.clone())?;
    follow_pointers(&mut found.project, &reader, &system)?;
    let is_linked = start.elapsed();
    let built = found.built.as_ref();
    let graph = c_graph::graph(&found.project, |path| built?.when(path));
    eprintln!(
        "project read in {:.1} s, graph made in {:.1} s",
        is_linked.as_secs_f32(),
        (start.elapsed() - is_linked).as_secs_f32()
    );
    Ok(graph)
}

/// What can be searched with `grep`: one line for each file, each link and each include.
fn write(graph: &Graph, out: &mut impl Write) -> io::Result<()> {
    let uses: usize = graph.links().iter().map(Link::count).sum();
    writeln!(out, "{} files", graph.files().len())?;
    writeln!(out, "{} links, for {uses} uses", graph.links().len())?;
    for sureness in [
        Sureness::Certain,
        Sureness::DependsOnBuild,
        Sureness::Possible,
        Sureness::CantTell,
    ] {
        let links = graph.links().iter();
        let links = links.filter(|link| link.sureness == sureness).count();
        writeln!(out, "  {links:>9}  {}", name(sureness))?;
    }
    writeln!(out, "{} includes", graph.includes().len())?;
    writeln!(out)?;
    for file in graph.files() {
        write!(out, "file {}", file.path)?;
        write_when(out, file.when.as_deref().as_slice())?;
    }
    writeln!(out)?;
    for link in graph.links() {
        let (from, to) = (graph.path(link.from), graph.path(link.to));
        let (count, kind) = (link.count(), name(link.sureness));
        let plural = if count == 1 { "" } else { "s" };
        let names = names(graph, link);
        write!(
            out,
            "link {from} -> {to}   {count} use{plural}: {names}   {kind}"
        )?;
        write_when(out, &graph.conditions(link))?;
    }
    writeln!(out)?;
    for include in graph.includes() {
        let (from, to) = (graph.path(include.from), graph.path(include.to));
        write!(out, "include {from} -> {to}   {}", name(include.sureness))?;
        write_when(out, graph.include_condition(include).as_slice())?;
    }
    Ok(())
}

/// `push x3, pop`, the most used first.
fn names(graph: &Graph, link: &Link) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for one in graph.uses(link) {
        *counts.entry(graph.name(one)).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|&(name, count)| (std::cmp::Reverse(count), name));
    let shown = counts.iter().take(SHOWN).map(|(name, count)| match count {
        1 => (*name).to_owned(),
        _ => format!("{name} x{count}"),
    });
    let shown = shown.collect::<Vec<_>>().join(", ");
    match counts.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Ends the line.
fn write_when(out: &mut impl Write, conditions: &[&str]) -> io::Result<()> {
    for (number, condition) in conditions.iter().take(SHOWN).enumerate() {
        let before = if number == 0 { "   when " } else { ", or " };
        let short: String = condition.chars().take(LONGEST).collect();
        let cut = if short.len() < condition.len() {
            "..."
        } else {
            ""
        };
        write!(out, "{before}{short}{cut}")?;
    }
    match conditions.len().saturating_sub(SHOWN) {
        0 => writeln!(out),
        more => writeln!(out, ", or {more} more"),
    }
}

fn name(sureness: Sureness) -> &'static str {
    match sureness {
        Sureness::Certain => "certain",
        Sureness::DependsOnBuild => "depends on the build",
        Sureness::Possible => "possible",
        Sureness::CantTell => "can't tell",
    }
}
