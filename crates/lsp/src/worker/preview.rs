//! A change of the code that the user looks at before it is made: every place, with its lines before and after.

use std::fmt::Write as _;
use std::ops::Range;

use super::{FileChange, NOT_KEPT, Owner, Reply, to_value};
use crate::client::{Choice, Then};
use crate::own;
use crate::text::Text;

/// A change that waits for the user.
#[derive(Debug, Default)]
pub(super) struct Preview {
    /// `change 41 calls and 3 declarations of push`
    pub title: String,
    /// The file where the user asks it, if there is one.
    pub from: String,
    pub sure: Vec<FileChange>,
    /// The others, and how many they are.
    pub unsure: Vec<FileChange>,
    pub unsure_count: usize,
    /// All of them. Nothing when they are all sure.
    pub all: Vec<FileChange>,
    /// What the user has to look at, since nothing changes it.
    pub left: Vec<String>,
    /// What nothing uses any more after it.
    pub unused: Vec<own::UnusedThing>,
}

/// Some lines that follow each other, before and after the change.
struct Hunk {
    /// The number of the first line, from 0.
    line: usize,
    old: String,
    new: String,
}

/// Some lines, and what changes in them.
type Lines<'p> = (Range<usize>, Vec<&'p (Range<usize>, String)>);

fn hunks(text: &Text, places: &[(Range<usize>, String)]) -> Vec<Hunk> {
    let bytes = text.bytes();
    let start_of = |at: usize| {
        let before = bytes[..at].iter().rposition(|byte| *byte == b'\n');
        before.map_or(0, |line| line + 1)
    };
    let end_of = |at: usize| {
        let after = bytes[at..].iter().position(|byte| *byte == b'\n');
        after.map_or(bytes.len(), |line| at + line)
    };
    let mut found: Vec<Lines> = Vec::new();
    for place in places {
        let start = start_of(place.0.start);
        // A change that takes whole lines doesn't touch the next one.
        let is_whole = place.0.end > place.0.start && bytes[place.0.end - 1] == b'\n';
        let end = end_of(place.0.end - usize::from(is_whole));
        match found.last_mut().filter(|(lines, _)| start <= lines.end + 1) {
            Some((lines, own)) => {
                lines.end = lines.end.max(end);
                own.push(place);
            }
            None => found.push((start..end, vec![place])),
        }
    }
    let show = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let mut line = 0;
    let mut last = 0;
    let hunks = found.into_iter().map(|(lines, own)| {
        line += bytes[last..lines.start]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        last = lines.start;
        let mut new = String::new();
        let mut at = lines.start;
        for (range, text) in own {
            new += &show(&bytes[at..range.start]);
            new += text;
            at = range.end;
        }
        if at < lines.end {
            new += &show(&bytes[at..lines.end]);
        }
        Hunk {
            line,
            old: show(&bytes[lines]),
            new,
        }
    });
    hunks.collect()
}

fn write_lines(out: &mut String, sign: char, text: &str) {
    if text.is_empty() {
        return;
    }
    for line in text.trim_end_matches('\n').split('\n') {
        let _ = writeln!(out, "{sign}{line}");
    }
}

impl Owner {
    /// Shows a change. Our plugin has a window for it, and the other editors a question.
    pub(super) fn show_change(&self, mut preview: Preview) -> Reply {
        let mut left = self.leave_second(&preview.from, &mut preview.sure);
        left.extend(self.leave_second(&preview.from, &mut preview.all));
        self.leave_second(&preview.from, &mut preview.unsure);
        left.sort();
        left.dedup();
        let left = left.iter().map(|path| format!("{path} ({NOT_KEPT})"));
        preview.left.extend(left);
        let shown = self.write_changes(&preview.sure);
        let unsure = self.write_changes(&preview.unsure);
        let sure_count: usize = preview.sure.iter().map(|(_, places)| places.len()).sum();
        let (edit, _) = match self.edit(preview.sure) {
            Ok(done) => done,
            Err(reason) => return Reply::refused(reason),
        };
        let all = match preview.unsure_count {
            0 => None,
            _ => match self.edit(preview.all) {
                Ok((edit, _)) => Some(edit),
                Err(reason) => return Reply::refused(reason),
            },
        };
        let mut left = String::new();
        if !preview.left.is_empty() {
            left.push_str("Not changed, to look at:\n");
            for line in &preview.left {
                let _ = writeln!(left, "  {line}");
            }
        }
        if self.editor.client.abilities.has_plugin {
            let parts = [
                (String::new(), shown),
                ("Not sure, they can be something else:\n".into(), unsure),
                (String::new(), left),
            ];
            let parts = parts.into_iter().filter(|(_, text)| !text.is_empty());
            let parts: Vec<String> = parts.map(|(title, text)| title + &text).collect();
            return Reply::new(own::Preview {
                title: preview.title,
                text: parts.join("\n"),
                has_sure: sure_count > 0,
                edit,
                all,
                unused: preview.unused,
            });
        }
        let mut options = Vec::new();
        if sure_count > 0 {
            options.push(("Change them".to_owned(), to_value(edit)));
        }
        if let Some(all) = all {
            let title = format!("Also the {} that are not sure", preview.unsure_count);
            options.push((title, to_value(all)));
        }
        options.push(("Change nothing".to_owned(), serde_json::Value::Null));
        let left = left.trim_end().replace("\n  ", "\n");
        let left = if left.is_empty() {
            left
        } else {
            format!("\n{left}")
        };
        let unused = match preview.unused.len() {
            0 => String::new(),
            count => format!(
                "\nNothing uses {count} names any more after it, such as `{}`",
                preview.unused[0].name
            ),
        };
        Reply::pick(Choice {
            message: format!("{}?{left}{unused}", preview.title),
            options,
            then: Then::Change,
        })
    }

    /// The lines before and after, as a `diff`.
    fn write_changes(&self, changes: &[FileChange]) -> String {
        /// A window with more places than this isn't read.
        const MOST: usize = 2000;
        let mut out = String::new();
        let mut count = 0;
        for (path, places) in changes {
            let Some(text) = self.text(path).filter(|_| !places.is_empty()) else {
                continue;
            };
            for hunk in hunks(&text, places) {
                count += 1;
                if count > MOST {
                    continue;
                }
                let _ = writeln!(out, "{path}:{}", hunk.line + 1);
                write_lines(&mut out, '-', &hunk.old);
                write_lines(&mut out, '+', &hunk.new);
            }
        }
        if count > MOST {
            let _ = writeln!(out, "and {} other places", count - MOST);
        }
        out
    }

    /// `src/a.c:12: ops.run = push;`
    pub(super) fn line_of_code(&self, path: &str, at: usize) -> String {
        let Some(text) = self.text(path) else {
            return path.to_owned();
        };
        let line = text.position(at, self.editor.encoding).line + 1;
        let code = String::from_utf8_lossy(text.line_at(at)).trim().to_owned();
        format!("{path}:{line}: {code}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_before_and_after() {
        let text = Text::new(b"one\ntwo three\nfour\nfive\n".to_vec());
        let places = [
            (4..7, "2".to_owned()),
            (8..13, "3".to_owned()),
            (19..24, String::new()),
        ];
        let found: Vec<_> = hunks(&text, &places)
            .into_iter()
            .map(|one| (one.line, one.old, one.new))
            .collect();
        let expected = [
            (1, "two three".to_owned(), "2 3".to_owned()),
            (3, "five".to_owned(), String::new()),
        ];
        assert_eq!(found, expected);
    }
}
