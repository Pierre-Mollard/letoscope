//! Runs the parser on every C file of a folder, and prints the problems and the totals.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use c_parser::{CFile, DirectiveKind, Directives, Include, LineCounts, Problem, Source, TokenKind};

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

pub fn tokens(_: &Path, source: &Source) -> Report {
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

pub fn directives(_: &Path, source: &Source) -> Report {
    let mut report = Report::default();
    let directives = Directives::read(source, &source.tokens());
    for directive in &directives.list {
        report.count(
            match &directive.kind {
                DirectiveKind::Include(Include::Computed(_)) => "include from a macro",
                DirectiveKind::Include(_) => "include",
                DirectiveKind::Define(_) => "define",
                DirectiveKind::Undef(_) => "undef",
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

pub fn declarations(_: &Path, source: &Source) -> Report {
    let mut report = Report::default();
    let file = CFile::read(source);
    for declaration in &file.declarations.list {
        report.count(describe::kind(declaration), 1);
    }
    report.problems(source, &file.declarations.problems);
    report
}

pub fn coverage(_: &Path, source: &Source) -> Report {
    let mut report = Report::default();
    let info = CFile::read(source).info;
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
    report
}

pub fn info(path: &Path, source: &Source) -> Report {
    let mut report = Report::default();
    let info = CFile::read(source).info;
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
pub fn folder(folder: &Path, check: fn(&Path, &Source) -> Report) -> io::Result<ExitCode> {
    let mut files = Vec::new();
    find_c_files(folder, &mut files)?;
    files.sort();

    let next = AtomicUsize::new(0);
    let work = || -> io::Result<Vec<(usize, Report)>> {
        let mut reports = Vec::new();
        while let Some((at, path)) = {
            let at = next.fetch_add(1, Ordering::Relaxed);
            files.get(at).map(|path| (at, path))
        } {
            let bytes = with_path(path, fs::read(path))?;
            reports.push((at, check(path, &Source::new(&bytes))));
        }
        Ok(reports)
    };
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let mut reports = Vec::new();
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        for worker in workers {
            reports.extend(worker.join().expect("a check crashed")?);
        }
        io::Result::Ok(())
    })?;
    reports.sort_by_key(|(at, _)| *at);

    let mut out = BufWriter::new(io::stdout().lock());
    let mut total = Report::default();
    for (at, report) in reports {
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

/// Symbolic links are not followed: they could loop, or count a file twice.
fn find_c_files(folder: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in with_path(folder, fs::read_dir(folder))? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            find_c_files(&path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "c" || ext == "h") {
            files.push(path);
        }
    }
    Ok(())
}
