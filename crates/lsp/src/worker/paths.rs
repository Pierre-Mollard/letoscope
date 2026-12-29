//! How the program arrives at a function: a text for the editor, and for the agents.

use std::fmt::Write as _;
use std::io;
use std::ops::Range;

use c_queries::{Code, Path, Paths, Threads};
use gen_lsp_types::MessageType;
use lsp_server::RequestId;

use super::{Owner, Question, Reply, in_parallel};
use crate::hover::quoted;

/// All the threads, until the editor cancels.
struct UntilCancelled<'o> {
    owner: &'o Owner,
    id: &'o RequestId,
}

impl Threads for UntilCancelled<'_> {
    fn all<T: Send>(&self, count: usize, ask: &(dyn Fn(usize) -> T + Sync)) -> Option<Vec<T>> {
        let numbers: Vec<usize> = (0..count).collect();
        let found = in_parallel(&numbers, |&number| {
            if !self.owner.editor.client.is_waiting(self.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            Ok(ask(number))
        });
        found.ok()
    }
}

impl Owner {
    pub(super) fn arrive(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let found = self.paths(code, &question.id, &question.path, text, question.offset);
        match found {
            Some(text) => Reply::new(text),
            None => Reply::nothing(MessageType::Info, "there is no function nor macro here"),
        }
    }

    pub(super) fn paths(
        &self,
        code: &Code,
        id: &RequestId,
        path: &str,
        text: &[u8],
        offset: usize,
    ) -> Option<String> {
        let threads = UntilCancelled { owner: self, id };
        let found = c_queries::paths(code, path, text, offset, &threads)?;
        Some(self.write_paths(&found))
    }

    /// `src/a.c:12: run(1);`
    fn line_at(&self, path: &str, word: &Range<usize>) -> String {
        let Some(text) = self.text(path) else {
            return path.to_owned();
        };
        let line = text.position(word.start, self.editor.encoding).line + 1;
        let code = String::from_utf8_lossy(text.line_at(word.start))
            .trim()
            .to_owned();
        format!("{path}:{line}: {code}")
    }

    fn write_paths(&self, found: &Paths) -> String {
        let name = quoted(&found.name);
        let mut out = format!("How the program arrives at {name}\n");
        for path in &found.list {
            out.push('\n');
            self.write_path(&mut out, path, &name);
        }
        if found.left > 0 {
            let others = match found.left {
                1 => "1 other caller".to_owned(),
                left => format!("{left} other callers"),
            };
            let _ = writeln!(out, "\nand {others} of {name}, without their paths");
        }
        out
    }

    fn write_path(&self, out: &mut String, path: &Path, name: &str) {
        let first = path.steps.first().map(|step| quoted(&step.function.name));
        let start = first.as_deref().unwrap_or(name);
        let _ = match path.steps.len() {
            0 => write!(out, "nothing that calls {name} is found"),
            1 => write!(out, "From {start}, in 1 call"),
            count => write!(out, "From {start}, in {count} calls"),
        };
        let possible = path
            .steps
            .iter()
            .filter(|step| step.through.is_some())
            .count();
        if possible > 0 {
            let _ = write!(out, ", {possible} of them possible");
        }
        out.push_str(if path.is_cut {
            ". The search stopped there:\n"
        } else {
            ":\n"
        });
        for (place, word) in &path.given {
            let line = self.line_at(place, word);
            let _ = writeln!(out, "- {start} is given or stored there: {line}");
        }
        for step in &path.steps {
            let function = &step.function;
            let line = self.line_at(&function.path, &step.word);
            let _ = write!(out, "- {}, {line}", quoted(&function.name));
            if let Some(through) = &step.through {
                let _ = write!(out, " (possible, through {})", quoted(through));
            }
            if let Some(when) = &function.when {
                let _ = write!(out, " (when {})", quoted(when));
            }
            out.push('\n');
        }
    }
}
