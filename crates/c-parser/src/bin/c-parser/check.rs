//! Runs the parser on every C file of a folder, and prints the problems and the totals.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use c_parser::{
    CFile, DirectiveKind, Directives, Headers, Include, IncludedFiles, LineCounts, Locals, Macros,
    Problem, ProblemKind, Source, TokenKind, is_template,
};

use crate::{describe, with_path};

const LINES_OF_CODE: &str = "lines of code";
const LINES_SKIPPED: &str = "lines of code skipped";

/// What a check found in one file, or in all of them.
#[derive(Default)]
pub struct Report {
    /// Without the name of the file.
    remarks: Vec<String>,
    counts: BTreeMap<String, usize>,
    failed: bool,
}

impl Report {
    fn count(&mut self, what: impl Into<String>, amount: usize) {
        *self.counts.entry(what.into()).or_default() += amount;
    }

    fn problems(&mut self, source: &Source, problems: &[Problem]) {
        for problem in problems {
            let line = source.position(problem.offset).line;
            let code = first_line(&source.bytes()[problem.offset..]);
            self.remarks
                .push(format!("{line}: {}: {code}", problem.kind));
            self.count(format!("problem: {}", problem.kind), 1);
        }
    }
}

fn first_line(code: &[u8]) -> String {
    let line = code.split(|&byte| byte == b'\n').next();
    let line = String::from_utf8_lossy(line.unwrap_or_default());
    line.trim_end().into()
}

pub fn tokens(_: &Path, source: &Source, _: &Project) -> Report {
    let mut report = Report::default();
    let mut rebuilt = Vec::with_capacity(source.bytes().len());
    let mut kinds = BTreeMap::new();
    for token in source.tokens() {
        rebuilt.extend_from_slice(source.raw_text(&token));
        *kinds.entry(token.kind).or_default() += 1;
        if token.kind == TokenKind::Unknown || !token.closed {
            report.remarks.push(describe::token(source, &token));
            report.count("problem: unknown or never closed", 1);
        }
    }
    for (kind, count) in kinds {
        report.count(format!("{kind:?}"), count);
    }
    if rebuilt != source.bytes() {
        report
            .remarks
            .push("the tokens don't give the file back".into());
        report.count("problem: file not given back", 1);
        report.failed = true;
    }
    report
}

/// What is known about all the files of a project.
#[derive(Default)]
pub struct Project {
    folder: PathBuf,
    macros: Macros,
}

pub fn directives(_: &Path, source: &Source, _: &Project) -> Report {
    let mut report = Report::default();
    let directives = Directives::read(source, &source.tokens());
    for directive in &directives.list {
        report.count(
            match &directive.kind {
                DirectiveKind::Include(Include::Computed(_)) => "include from a macro",
                DirectiveKind::Include(_) => "include",
                DirectiveKind::Define(_) => "define",
                DirectiveKind::Undef(_) => "undef",
                DirectiveKind::BuildDefine(_) => "define by the build",
                DirectiveKind::Branch(id) if directives.branch(*id).guard.is_some() => "guard",
                DirectiveKind::Branch(_) => "condition",
                DirectiveKind::Endif => "end",
                DirectiveKind::Error => "error",
                DirectiveKind::Other => "other",
                DirectiveKind::Invalid => "invalid",
            },
            1,
        );
    }
    report.problems(source, &directives.problems);
    report
}

pub fn declarations(path: &Path, source: &Source, project: &Project) -> Report {
    let mut report = Report::default();
    let file = project.read(path, source);
    for declaration in &file.declarations.list {
        report.count(describe::kind(declaration), 1);
        report.count("weak", declaration.is_weak.into());
        report.count("another name (alias)", declaration.alias.is_some().into());
    }
    report.problems(source, &file.declarations.problems);
    report
}

pub fn uses(path: &Path, source: &Source, project: &Project) -> Report {
    let mut report = Report::default();
    let uses = project.read(path, source).uses;
    for used in &uses.list {
        report.count(describe::use_kind(used), 1);
    }
    for used in &uses.in_macros {
        report.count(format!("in #define: {}", describe::use_kind(used)), 1);
    }
    report.problems(source, &uses.problems);
    report
}

pub fn coverage(path: &Path, source: &Source, project: &Project) -> Report {
    let mut report = Report::default();
    let file = project.read(path, source);
    let info = file.info;
    let LineCounts { code, skipped, .. } = info.lines;
    report.count(LINES_OF_CODE, code);
    report.count(LINES_SKIPPED, skipped);
    report.count("files with a skipped part", (skipped > 0).into());
    if skipped > 0 {
        let understood = describe::percentage(code, skipped);
        report.remarks.push(format!(
            " {understood} understood, {skipped} of {code} lines of code skipped"
        ));
    }
    for part in &info.skipped {
        let first = source.position(part.range.start).line;
        let last = source.position(part.range.end - 1).line;
        let code = first_line(&source.bytes()[part.range.start..]);
        report
            .remarks
            .push(format!("{first}-{last}: {}: {code}", part.kind));
    }
    // Nothing is skipped for them, but what they hide is missing.
    let problems = file.declarations.problems.iter().chain(&file.uses.problems);
    let is_macro = |problem: &&Problem| {
        matches!(
            problem.kind,
            ProblemKind::UnknownMacro | ProblemKind::MacroNotUnderstood
        )
    };
    let macros: Vec<_> = problems.filter(is_macro).cloned().collect();
    report.problems(source, &macros);
    report
}

pub fn info(path: &Path, source: &Source, project: &Project) -> Report {
    let mut report = Report::default();
    let info = project.read(path, source).info;
    report.count("lines: code", info.lines.code);
    report.count("lines: comment", info.lines.comment);
    report.count("lines: blank", info.lines.blank);
    report.count("generated", info.generated.into());
    report.count("with a license", info.license.is_some().into());
    report.count("with a description", info.description.is_some().into());
    report.count("with a main", info.has_main.into());
    report.count("with an assembly part", info.has_assembly_part.into());
    if path.extension().is_some_and(|extension| extension == "h") {
        report.count("header", 1);
        report.count("header with a guard", info.guard.is_some().into());
        report.count("header with pragma once", info.pragma_once.into());
        if let Some(broken) = &info.broken_guard {
            report.count("header with a broken guard", 1);
            report
                .remarks
                .push(format!(" broken guard: {}", describe::broken_guard(broken)));
        } else if !info.is_protected() {
            report.count("header without protection", 1);
            report
                .remarks
                .push(" no protection against double inclusion".into());
        }
    }
    report
}

/// Checks every C file, on all the processor cores, then prints the reports in a fixed order.
pub fn folder(
    folder: &Path,
    project: &Project,
    check: fn(&Path, &Source, &Project) -> Report,
) -> io::Result<ExitCode> {
    let mut files = find_files(folder)?;
    files.retain(|path| is_c_file(path));
    files.sort();

    let reports = in_parallel(&files, |path| {
        let bytes = with_path(path, fs::read(path))?;
        Ok(check(path, &Source::new(&bytes), project))
    })?;

    let mut out = BufWriter::new(io::stdout().lock());
    let mut total = Report::default();
    for (at, report) in reports.into_iter().enumerate() {
        for remark in report.remarks {
            writeln!(out, "{}:{remark}", files[at].display())?;
        }
        for (what, count) in report.counts {
            total.count(what, count);
        }
        total.failed |= report.failed;
    }
    writeln!(out, "\n{} files", files.len())?;
    for (what, count) in &total.counts {
        writeln!(out, "  {what:<36}{count:>12}")?;
    }
    if let Some(&lines) = total.counts.get(LINES_OF_CODE)
        && let Some(&skipped) = total.counts.get(LINES_SKIPPED)
    {
        let understood = describe::percentage(lines, skipped);
        writeln!(out, "  {:<36}{understood:>12}", "understood")?;
    }
    out.flush()?;
    Ok(if total.failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

impl Project {
    /// Reads the macros of all the headers of a folder, and of the other files that something
    /// includes.
    pub fn new(folder: &Path) -> io::Result<Self> {
        let folder = fs::canonicalize(folder)?;
        let files = find_files(&folder)?;
        let is_code = |path: &&PathBuf| is_c_file(path) || is_template(&path.to_string_lossy());
        let code: Vec<_> = files.iter().filter(is_code).collect();
        let found = in_parallel(&code, |path| {
            let mut included = IncludedFiles::default();
            let bytes = with_path(path, fs::read(path))?;
            included.add(&relative(&folder, path), &bytes);
            Ok(included)
        })?;
        let mut included = IncludedFiles::default();
        for found in found {
            included.join(found);
        }
        let headers = included.headers(files.iter().map(|path| relative(&folder, path)));
        let found = in_parallel(&headers, |header| {
            let path = folder.join(header);
            let bytes = with_path(&path, fs::read(&path))?;
            let mut macros = Macros::default();
            macros.add(header, &Source::of_file(header, &bytes));
            Ok(macros)
        })?;
        let mut macros = Macros::default();
        for found in found {
            macros.join(found);
        }
        Ok(Self { folder, macros })
    }

    pub fn headers(&self) -> &Headers {
        self.macros.headers()
    }

    pub fn read(&self, path: &Path, source: &Source) -> CFile {
        let path = fs::canonicalize(path).unwrap_or_default();
        CFile::read_with(source, &relative(&self.folder, &path), &self.macros)
    }

    pub fn locals(&self, path: &Path, source: &Source) -> Locals {
        let path = fs::canonicalize(path).unwrap_or_default();
        Locals::read(source, &relative(&self.folder, &path), &self.macros)
    }
}

/// The path from the folder of the project.
fn relative(folder: &Path, path: &Path) -> String {
    let path = path.strip_prefix(folder).unwrap_or(path);
    path.to_string_lossy().into_owned()
}

/// Does the same work on every item, on all the processor cores. The results are in the order of
/// the items.
fn in_parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> io::Result<R> + Sync,
) -> io::Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let one_thread = || {
        let mut results = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return io::Result::Ok(results);
            };
            results.push((at, work(item)?));
        }
    };
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let mut results = Vec::with_capacity(items.len());
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(one_thread)).collect();
        for worker in workers {
            results.extend(worker.join().expect("a thread crashed")?);
        }
        io::Result::Ok(())
    })?;
    results.sort_by_key(|(at, _)| *at);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

fn is_c_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "c" || ext == "h")
}

/// All the files of a folder. Symbolic links are not followed: they could loop, or count a file
/// twice.
fn find_files(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in with_path(&folder, fs::read_dir(&folder))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    Ok(files)
}
