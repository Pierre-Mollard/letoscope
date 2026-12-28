//! The sides of the `#if`s of a file.

use c_parser::{BranchId, Condition, DirectiveKind, Directives, Source};

/// An `#else` or an `#endif` that is far from its `#if`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FarBranch {
    /// The offset after its word, in bytes.
    pub end: usize,
    /// What the code below an `#else` needs, or the condition of the `#if` that an `#endif` ends: `CONFIG_SMP`. Those of the
    /// `#if`s around it are not in it.
    pub when: String,
}

/// The places of a file where the reader can wonder which `#if` this is. Those that already have a comment are left out, and
/// so is the end of the guard of a header.
pub fn far_branches(path: &str, text: &[u8]) -> Vec<FarBranch> {
    /// The lines from the `#if`: nearer, it is on the screen.
    const FAR: usize = 20;
    let source = Source::of_file(path, text);
    let directives = Directives::read(&source, &source.tokens());
    // The place and the first side of each `#if` that is open.
    let mut open: Vec<(usize, BranchId)> = Vec::new();
    let mut found = Vec::new();
    for directive in &directives.list {
        let (start, branch) = match directive.kind {
            DirectiveKind::Branch(branch) if directives.branch(branch).is_first => {
                open.push((directive.start, branch));
                continue;
            }
            DirectiveKind::Branch(branch) => match open.last() {
                Some(&(start, _)) => (start, branch),
                None => continue,
            },
            // After an `#else` too, most people name the `#if`.
            DirectiveKind::Endif => match open.pop() {
                Some(first) => first,
                None => continue,
            },
            _ => continue,
        };
        // An `#elif` says its condition, and so does a comment.
        let line = text[directive.start..].split(|byte| *byte == b'\n').next();
        let line = String::from_utf8_lossy(line.unwrap_or_default());
        let is_alone = ["else", "endif"].contains(&line.trim_start_matches('#').trim());
        let lines = text[start..directive.start].iter();
        let is_far = lines.filter(|byte| **byte == b'\n').count() >= FAR;
        let branch = directives.branch(branch);
        if is_alone && is_far && branch.guard.is_none() {
            found.push(FarBranch {
                end: directive.end,
                when: short(&branch.condition),
            });
        }
    }
    found
}

/// As in the comments that people write there: `CONFIG_SMP`, and not `defined(CONFIG_SMP)`.
pub(crate) fn short(when: &Condition) -> String {
    match when {
        Condition::Always => return "1".into(),
        Condition::Never => return "0".into(),
        _ => {}
    }
    let text = when.to_string();
    let mut parts = text.split("defined(");
    let mut short = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        short += &part.replacen(')', "", 1);
    }
    short
}
