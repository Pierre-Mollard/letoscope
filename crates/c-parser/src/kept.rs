//! The `#include`s that a comment says to keep, although nothing seems to need them:
//!
//! ```c
//! #include "hooks.h" // IWYU pragma: keep
//! ```
//!
//! These comments come from `include-what-you-use`, and other tools follow them too.

use std::ops::Range;

const PRAGMA: &[u8] = b"IWYU pragma:";

/// The parts of a file whose `#include`s have to stay: a line, or a block between two comments.
pub fn kept(code: &[u8]) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut block = None;
    let mut start = 0;
    for line in code.split_inclusive(|&byte| byte == b'\n') {
        let range = start..start + line.len();
        start = range.end;
        match pragma(line) {
            Some(b"keep" | b"export" | b"associated") => found.push(range),
            Some(b"begin_keep" | b"begin_exports") => block = Some(range.start),
            Some(b"end_keep" | b"end_exports") => {
                found.extend(block.take().map(|start| start..range.end));
            }
            _ => {}
        }
    }
    found.extend(block.map(|start| start..code.len()));
    found
}

/// The word after `IWYU pragma:`, at the start of a comment.
fn pragma(line: &[u8]) -> Option<&[u8]> {
    // Most lines are ruled out by their letters.
    let first = line.iter().position(|&byte| byte == b'I')?;
    let mut parts = line[first..].windows(PRAGMA.len());
    let at = first + parts.position(|part| part == PRAGMA)?;
    let before = line[..at].trim_ascii_end();
    let is_comment = before.ends_with(b"//") || before.ends_with(b"/*");
    let after = line[at + PRAGMA.len()..].trim_ascii_start();
    let is_letter = |byte: &u8| byte.is_ascii_alphabetic() || *byte == b'_';
    let end = after.iter().position(|byte| !is_letter(byte));
    is_comment.then_some(&after[..end.unwrap_or(after.len())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_blocks() {
        let code = b"#include \"a.h\" // IWYU pragma: keep
#include \"b.h\"
#include \"c.h\" /* IWYU pragma: export */
/* IWYU pragma: begin_exports */
#include \"d.h\"
// IWYU pragma: end_exports
#include \"e.h\" // IWYU pragma: friend \"x.h\"
const char *text = \"IWYU pragma: keep\";
// IWYU pragma: begin_keep
#include \"f.h\"
";
        let kept = kept(code);
        let name = |letter: char| format!("\"{letter}.h\"").into_bytes();
        let is_kept = |letter: char| {
            let at = code.windows(5).position(|part| part == name(letter));
            kept.iter().any(|range| range.contains(&at.unwrap()))
        };
        assert_eq!(
            ['a', 'b', 'c', 'd', 'e', 'f'].map(is_kept),
            [true, false, true, true, false, true]
        );
        assert_eq!(kept.len(), 4);
    }
}
