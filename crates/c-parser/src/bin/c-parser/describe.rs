//! Prints what the parser found in one file.

use std::fmt::Write as _;
use std::ops::Range;

use c_parser::{
    BrokenGuard, BrokenGuardReason, CFile, Candidates, Condition, Declaration, DeclarationKind,
    Directive, DirectiveKind, Directives, Headers, Include, LineCounts, Locals, Problem, Source,
    Token, TokenKind, Use, UseKind,
};

pub fn tokens(source: &Source, file: &CFile, _: &Headers) -> String {
    let mut out = String::new();
    for token in &file.tokens {
        if !matches!(token.kind, TokenKind::Space | TokenKind::Newline) {
            out += &self::token(source, token);
            out.push('\n');
        }
    }
    out
}

pub fn token(source: &Source, token: &Token) -> String {
    let position = source.position(token.start());
    let place = format!("{}:{}", position.line, position.column);
    let kind = format!("{:?}", token.kind);
    let text = text(source, token).replace('\n', "\\n");
    let note = if token.closed {
        ""
    } else {
        "   (never closed)"
    };
    format!("{place:<10}{kind:<14}{text}{note}")
}

fn text(source: &Source, token: &Token) -> String {
    String::from_utf8_lossy(&source.text(token)).into_owned()
}

pub fn declarations(source: &Source, file: &CFile, _: &Headers) -> String {
    let mut out = String::new();
    for declaration in &file.declarations.list {
        let line = source.position(declaration.offset()).line;
        let _ = write!(out, "{line:<7}{:<21}", kind(declaration));
        if let Some(name) = &declaration.full_name {
            let _ = write!(out, "{name}   from ");
        }
        out += &declaration_text(source, &file.tokens, declaration);
        if let Some(body) = &declaration.body {
            let first = source.position(body.start).line;
            let last = source.position(body.end - 1).line;
            let _ = write!(out, "   (lines {first}-{last})");
        }
        if declaration.is_weak {
            out += "   weak";
        }
        if let Some(name) = &declaration.alias {
            let _ = write!(out, "   another name for {name}");
        }
        if declaration.condition != Condition::Always {
            let _ = write!(out, "   when {}", declaration.condition);
        }
        out.push('\n');
    }
    add_problems(&mut out, source, &file.declarations.problems);
    out
}

pub fn kind(declaration: &Declaration) -> &'static str {
    use DeclarationKind::*;
    match (declaration.kind, declaration.defined) {
        (Function, true) => "function",
        (Function, false) => "function declared",
        (Variable, true) => "variable",
        (Variable, false) => "variable declared",
        (Typedef, _) => "typedef",
        (Struct, true) => "struct",
        (Struct, false) => "struct declared",
        (Union, true) => "union",
        (Union, false) => "union declared",
        (Enum, true) => "enum",
        (Enum, false) => "enum declared",
        (EnumValue, _) => "enum value",
        (MacroUse, true) => "macro with code",
        (MacroUse, false) => "macro",
    }
}

/// What each function, type and variable uses. Only the outermost declarations are printed: what
/// is inside them is in their list.
pub fn uses(source: &Source, file: &CFile, _: &Headers) -> String {
    let mut out = String::new();
    let mut end = 0;
    for declaration in &file.declarations.list {
        if declaration.range.start < end {
            continue;
        }
        end = declaration.range.end;
        let used = file.uses.within(&declaration.range);
        if used.is_empty() {
            continue;
        }
        let line = source.position(declaration.offset()).line;
        let _ = writeln!(
            out,
            "{line:<7}{} {}",
            kind(declaration),
            name(source, declaration)
        );
        for used in used {
            add_use(&mut out, source, &file.directives, used);
        }
    }
    for directive in &file.directives.list {
        let used = file.uses.within_macro(&(directive.start..directive.end));
        if let DirectiveKind::Define(defined) = &directive.kind
            && !used.is_empty()
        {
            let line = source.position(directive.start).line;
            let _ = writeln!(out, "{line:<7}#define {}", text(source, &defined.name));
            for used in used {
                add_use(&mut out, source, &file.directives, used);
            }
        }
    }
    add_problems(&mut out, source, &file.uses.problems);
    out
}

/// Each local name where it is declared, then the lines where it is used.
pub fn locals(source: &Source, locals: &Locals) -> String {
    let mut out = String::new();
    for one in &locals.names {
        let start = one.name.start();
        // With several declarations, it is printed at the first one.
        let same = locals.same_as(one);
        if !one.declared.contains(&start) || same[0].name.start() != start {
            continue;
        }
        let line = |start: usize| source.position(start).line.to_string();
        let uses = same
            .iter()
            .filter(|other| !other.declared.contains(&other.name.start()));
        let mut lines: Vec<_> = uses.map(|other| line(other.name.start())).collect();
        lines.dedup();
        let (line, name) = (line(start), text(source, &one.name));
        let _ = writeln!(out, "{line:<7}{name}: {}", lines.join(" "));
    }
    out
}

fn name(source: &Source, declaration: &Declaration) -> String {
    match (&declaration.full_name, &declaration.name) {
        (Some(name), _) => name.to_string(),
        (None, Some(name)) => text(source, name),
        (None, None) => "(no name)".into(),
    }
}

fn add_use(out: &mut String, source: &Source, directives: &Directives, used: &Use) {
    let line = source.position(used.name.start()).line;
    let name = match &used.full_name {
        Some(name) => name.to_string(),
        None => text(source, &used.name),
    };
    let _ = write!(out, "  {line:<7}{:<15}{name}", use_kind(used));
    if let Some(field) = &used.field {
        let _ = write!(out, "   stored in .{}", text(source, field));
    }
    let condition = directives.condition_at(used.name.start());
    if condition != Condition::Always {
        let _ = write!(out, "   when {condition}");
    }
    out.push('\n');
}

pub fn use_kind(used: &Use) -> &'static str {
    match used.kind {
        UseKind::Call => "call",
        UseKind::PointerCall if used.is_local => "call by local",
        UseKind::PointerCall => "call by value",
        UseKind::FieldCall => "call by field",
        UseKind::Value => "value",
        UseKind::Type => "type",
        UseKind::Struct => "struct",
        UseKind::Union => "union",
        UseKind::Enum => "enum",
        UseKind::Macro => "macro",
        UseKind::ValueOrType => "value or type",
    }
}

fn add_problems(out: &mut String, source: &Source, problems: &[Problem]) {
    for problem in problems {
        let line = source.position(problem.offset).line;
        let _ = writeln!(out, "{line:<7}PROBLEM: {}", problem.kind);
    }
}

/// The declaration on one line, with the spaces of a usual C style.
fn declaration_text(source: &Source, tokens: &[Token], declaration: &Declaration) -> String {
    if declaration.name.is_none() {
        return "(no name)".into();
    }
    let mut out = String::new();
    let mut previous = String::new();
    for &index in &declaration.text {
        let now = text(source, &tokens[index]);
        let is_open = |text: &str| matches!(text, "" | "(" | "[" | "*" | "{");
        let glued = is_open(&previous)
            || matches!(now.as_str(), ")" | "]" | "," | "[" | ";" | "}")
            || (now == "(" && previous != ",");
        if !glued {
            out.push(' ');
        }
        out += &now;
        previous = now;
    }
    out
}

pub fn info(_: &Source, file: &CFile, _: &Headers) -> String {
    let info = &file.info;
    let yes_no = |value| if value { "yes" } else { "no" };
    let mut out = String::new();
    let mut line = |name: &str, value: &str| {
        let _ = writeln!(out, "{name:<16}{value}");
    };
    line("guard", info.guard.as_deref().unwrap_or("none"));
    if let Some(broken) = &info.broken_guard {
        line("broken guard", &broken_guard(broken));
    }
    line("pragma once", yes_no(info.pragma_once));
    let LineCounts {
        code,
        comment,
        blank,
        skipped,
    } = info.lines;
    let total = info.lines.total();
    line(
        "lines",
        &format!("{total}: {code} code, {comment} comment, {blank} blank"),
    );
    let understood = percentage(code, skipped);
    line(
        "understood",
        &match skipped {
            0 => understood,
            _ => format!("{understood}, {skipped} lines of code skipped"),
        },
    );
    line("generated", yes_no(info.generated));
    line("license", info.license.as_deref().unwrap_or("not given"));
    line("main", yes_no(info.has_main));
    line("assembly part", yes_no(info.has_assembly_part));
    let description = info.description.as_deref().unwrap_or("none");
    line(
        "description",
        &description.replace('\n', &format!("\n{:16}", "")),
    );
    out
}

pub fn broken_guard(broken: &BrokenGuard) -> String {
    let reason = match broken.reason {
        BrokenGuardReason::NeverDefined => "is never defined",
        BrokenGuardReason::CodeOutside => "doesn't cover all the code",
    };
    format!("{} {reason}", broken.name)
}

/// The share of the lines that were not skipped. Rounded down: 100% means that nothing was
/// skipped.
pub fn percentage(lines: usize, skipped: usize) -> String {
    if skipped == 0 {
        return "100%".into();
    }
    let hundredths = (lines - skipped) * 10_000 / lines;
    format!("{}.{:02}%", hundredths / 100, hundredths % 100)
}

/// One line per directive, moved to the right inside each `#if`. A condition is written in full,
/// with the lines it applies to.
pub fn directives(source: &Source, file: &CFile, headers: &Headers) -> String {
    let directives = &file.directives;
    let mut possible = headers.possible(&file.includes).into_iter();
    let mut out = String::new();
    for directive in &directives.list {
        let mut depth = 0;
        let mut around = directive.branch;
        while let Some(id) = around {
            depth += 1;
            around = directives.branch(id).parent;
        }
        let line = source.position(directive.start).line;
        let mut what = self::directive(source, file, directive);
        if matches!(
            directive.kind,
            DirectiveKind::Include(Include::System(_) | Include::Local(_))
        ) && !headers.is_empty()
        {
            what += &self::possible(headers, &possible.next().unwrap_or_default());
        }
        let _ = writeln!(out, "{line:<7}{}{what}", "  ".repeat(depth));
    }
    add_problems(&mut out, source, &file.directives.problems);
    out
}

/// The headers that an `#include` can be.
fn possible(headers: &Headers, possible: &Candidates) -> String {
    const SHOWN: usize = 3;
    let doubt = if possible.can_be_missing {
        ", or one that is not in the project"
    } else {
        ""
    };
    let possible = &possible.headers;
    let paths = possible.iter().take(SHOWN).map(|&id| headers.path(id));
    let paths = paths.collect::<Vec<_>>().join(" or ");
    match possible.len() {
        0 => "   not in the project".into(),
        1..=SHOWN => format!("   {paths}{doubt}"),
        count => format!("   {paths} or {} others{doubt}", count - SHOWN),
    }
}

fn directive(source: &Source, file: &CFile, directive: &Directive) -> String {
    let tokens = &file.tokens;
    match &directive.kind {
        DirectiveKind::Include(Include::System(name) | Include::Local(name)) => {
            format!("include {}", text(source, name))
        }
        DirectiveKind::Include(Include::Computed(name)) => {
            format!(
                "include {}   (from a macro)",
                one_line(source, tokens, name)
            )
        }
        DirectiveKind::Define(found) => {
            let mut out = format!("define {}", text(source, &found.name));
            if let Some(parameters) = &found.parameters {
                let names: Vec<_> = parameters.iter().map(|name| text(source, name)).collect();
                let dots = if found.variadic { " ..." } else { "" };
                let _ = write!(out, "({}{dots})", names.join(", "));
            }
            let body = one_line(source, tokens, &found.body);
            if !body.is_empty() {
                let _ = write!(out, " = {body}");
            }
            out
        }
        DirectiveKind::Undef(name) => format!("undef {}", text(source, name)),
        DirectiveKind::BuildDefine(name) => {
            format!("define {}, if the build does", text(source, name))
        }
        DirectiveKind::Branch(id) => {
            let branch = file.directives.branch(*id);
            if let Some(guard) = &branch.guard {
                return format!("guard {guard}");
            }
            let first = source.position(branch.content.start).line;
            // The content stops at the start of a line, or at the end of the file.
            let last = source.position(branch.content.end.saturating_sub(1)).line;
            let condition = file.directives.full_condition(Some(*id));
            if last < first || branch.content.is_empty() {
                format!("when {condition}   (empty)")
            } else {
                format!("when {condition}   (lines {first}-{last})")
            }
        }
        DirectiveKind::Endif => "end".into(),
        DirectiveKind::Error | DirectiveKind::Other => {
            let raw = &source.bytes()[directive.start..directive.end];
            format!(
                "other {}",
                String::from_utf8_lossy(raw).replace('\n', "\\n")
            )
        }
        DirectiveKind::Invalid => "invalid".into(),
    }
}

/// The code of these tokens on one line, without its comments.
fn one_line(source: &Source, tokens: &[Token], range: &Range<usize>) -> String {
    let mut out = String::new();
    for token in &tokens[range.clone()] {
        match token.kind {
            TokenKind::Space | TokenKind::BlockComment | TokenKind::LineComment => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            _ => out += &text(source, token),
        }
    }
    out
}
