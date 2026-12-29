//! An option that is always on, or always off: it goes away from the whole project, then what only it used.

use std::collections::BTreeMap;
use std::io;
use std::ops::Range;

use build_files::{has_options, settle_option};
use c_project::files_with_word;
use c_queries::{Code, Settling, Unused, settle};
use gen_lsp_types::{CodeAction, CodeActionKind, Command};
use lsp_server::RequestId;

use super::preview::Preview;
use super::{FileChange, Owner, Question, Reply, Task, in_parallel, to_value, without_crash};
use crate::options::{names_in_c, option_at, without_prefix};
use crate::own;
use crate::selected::SETTLE;

/// Whether the preprocessor of C reads a file.
fn is_preprocessed(path: &str) -> bool {
    let end = path.rsplit('.').next().unwrap_or_default();
    matches!(
        end,
        "c" | "h" | "S" | "lds" | "dts" | "dtsi" | "def" | "inc" | "cpp" | "cc" | "hpp" | "in"
    ) && !path.ends_with("onfig.in")
}

/// Whether a file gives values to the options: `arm_defconfig`, `sdkconfig.defaults`.
fn has_values(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.ends_with("defconfig") || name.ends_with(".config") || name.starts_with("sdkconfig")
}

/// The most places of one kind that are listed.
const MOST_LEFT: usize = 100;

#[derive(Default)]
struct SettledFile {
    edits: Vec<(Range<usize>, String)>,
    gone: Vec<Range<usize>>,
    left: Vec<(usize, String)>,
    lines: usize,
}

impl Owner {
    /// Offers to settle the option under the cursor.
    pub(super) fn offer_settling(&self, question: &Question) -> Vec<CodeAction> {
        let text = question.text.bytes();
        let option = option_at(text, question.offset).map(|name| names_in_c(&name)[0].clone());
        let name =
            option.or_else(|| c_queries::tested_macro(&question.path, text, question.offset));
        let Some(name) = name else {
            return Vec::new();
        };
        let action = |is_on: bool| {
            let value = if is_on { "on" } else { "off" };
            let title = format!("remove `{name}`, always {value}");
            let argument = own::SettleParams {
                name: name.clone(),
                is_on,
            };
            CodeAction {
                title: title.clone(),
                kind: Some(CodeActionKind::RefactorRewrite),
                command: Some(Command {
                    title,
                    command: SETTLE.to_owned(),
                    arguments: Some(vec![to_value(argument)]),
                    ..Command::default()
                }),
                ..CodeAction::default()
            }
        };
        vec![action(true), action(false)]
    }

    /// Something that changes the code, and that is asked without any place. Nothing can be forgotten.
    pub(super) fn change_all(&mut self, id: RequestId, asked: own::WholeChange) {
        self.settle();
        self.follow();
        if self.is_agent() && !self.is_renewed() {
            return self.wait_with(Task::ChangeAll(id, asked));
        }
        let half = self
            .editor
            .open
            .iter()
            .filter(|(_, opened)| opened.half.is_some());
        let half: Vec<String> = half.map(|(path, _)| path.clone()).collect();
        half.iter().for_each(|path| self.accept(path));
        self.follow();
        if let own::WholeChange::Move(asked) = &asked {
            let reply = without_crash(|| self.move_function(asked));
            if reply.is_err() {
                // It can still have a part of the change.
                self.read();
            }
            return self.send(id, reply);
        }
        let reply = without_crash(|| {
            let Some(project) = &self.project else {
                return Ok(Reply::refused("the project could not be read".into()));
            };
            let read = |path: &str| Some(self.text(path)?.shared());
            let code = self.code(project, &read);
            match &asked {
                own::WholeChange::Settle(settle) => self.settle_everywhere(&code, settle, &id),
                own::WholeChange::Delete(things) => Ok(self.delete_things(&code, &things.things)),
                own::WholeChange::Move(_) => unreachable!("it is done before"),
            }
        });
        self.send(id, reply);
    }

    /// Settles an option in all the files that have its name.
    fn settle_everywhere(
        &self,
        code: &Code,
        asked: &own::SettleParams,
        id: &RequestId,
    ) -> io::Result<Reply> {
        let settling = Settling {
            name: asked.name.trim().to_owned(),
            is_on: asked.is_on,
        };
        let is_name = |name: &str| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        };
        if !is_name(&settling.name) {
            return Ok(Reply::refused(format!(
                "`{}` can't be the name of an option",
                settling.name
            )));
        }
        let short = without_prefix(&settling.name).to_owned();
        let is_option = short != settling.name;
        let all = || self.disk.stamps.keys().cloned().collect();
        let mut paths: Vec<String> =
            files_with_word(&self.folder, &settling.name).unwrap_or_else(all);
        // What is not saved yet.
        paths.extend(
            self.editor
                .open
                .keys()
                .filter(|path| !path.starts_with('/'))
                .cloned(),
        );
        // Kconfig writes it without `CONFIG_`.
        if is_option {
            paths.extend(
                self.disk
                    .stamps
                    .keys()
                    .filter(|path| has_options(path))
                    .cloned(),
            );
        }
        paths.sort();
        paths.dedup();
        let found = in_parallel(&paths, |path| {
            if !self.editor.client.is_waiting(id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            Ok(self.settle_file(path, &settling, is_option.then_some(&*short)))
        })?;
        let (mut changes, mut gone, mut left, mut lines) =
            (Vec::new(), BTreeMap::new(), Vec::new(), 0);
        for (path, one) in paths.into_iter().zip(found) {
            left.extend(
                one.left
                    .into_iter()
                    .map(|(at, why)| (path.clone(), at, why)),
            );
            lines += one.lines;
            if !one.gone.is_empty() {
                gone.insert(path.clone(), one.gone);
            }
            if !one.edits.is_empty() {
                changes.push((path, one.edits));
            }
        }
        // The documentation and the scripts come last.
        left.sort_by_key(|(path, ..)| !is_preprocessed(path) && !has_options(path));
        if changes.is_empty() && left.is_empty() {
            return Ok(Reply::refused(format!(
                "`{}` is nowhere in this project",
                settling.name
            )));
        }
        let places: usize = changes.iter().map(|(_, places)| places.len()).sum();
        let value = if settling.is_on { "on" } else { "off" };
        let title = format!(
            "remove `{}`, always {value}: {places} places in {} files, {lines} lines less",
            settling.name,
            changes.len()
        );
        Ok(self.show_removal(code, title, changes, &gone, left))
    }

    fn settle_file(&self, path: &str, settling: &Settling, short: Option<&str>) -> SettledFile {
        let mut out = SettledFile::default();
        let Some(text) = self.text(path) else {
            return out;
        };
        let bytes = text.bytes();
        if is_preprocessed(path) {
            let found = settle(path, bytes, settling);
            out.edits = found.edits;
            out.gone = found.gone;
            out.left = found
                .left
                .into_iter()
                .map(|(at, why)| (at, why.to_owned()))
                .collect();
        } else if let Some(short) = short.filter(|_| has_options(path) || has_values(path)) {
            let found = settle_option(path, &String::from_utf8_lossy(bytes), short, settling.is_on);
            out.edits = found.edits;
            out.left = found.left;
        } else {
            let mut places = c_queries::words(bytes, settling.name.as_bytes());
            out.left.extend(
                places
                    .next()
                    .map(|word| (word.start, "it is written there".to_owned())),
            );
        }
        let count = |text: &[u8]| text.iter().filter(|byte| **byte == b'\n').count();
        let before: usize = out
            .edits
            .iter()
            .map(|(range, _)| count(&bytes[range.clone()]))
            .sum();
        let after: usize = out.edits.iter().map(|(_, new)| count(new.as_bytes())).sum();
        out.lines = before.saturating_sub(after);
        out
    }

    /// Shows code that goes away, with what nothing uses any more then.
    fn show_removal(
        &self,
        code: &Code,
        title: String,
        changes: Vec<FileChange>,
        gone: &BTreeMap<String, Vec<Range<usize>>>,
        left: Vec<(String, usize, String)>,
    ) -> Reply {
        let count = left.len();
        let shown = left.into_iter().take(MOST_LEFT);
        let shown =
            shown.map(|(path, at, why)| format!("{} ({why})", self.line_of_code(&path, at)));
        let mut left: Vec<String> = shown.collect();
        if count > MOST_LEFT {
            left.push(format!("and {} other places", count - MOST_LEFT));
        }
        let unused = c_queries::unused_without(code, gone);
        self.show_change(Preview {
            title,
            sure: changes,
            left,
            unused: unused
                .into_iter()
                .map(|one| self.unused_thing(one))
                .collect(),
            ..Preview::default()
        })
    }

    fn unused_thing(&self, one: Unused) -> own::UnusedThing {
        own::UnusedThing {
            line: self.line_of_code(&one.path, one.start),
            name: one.name,
            what: one.what,
            path: one.path,
        }
    }

    /// Deletes what the user picked among the things that nothing uses.
    fn delete_things(&self, code: &Code, things: &[own::Thing]) -> Reply {
        let things: Vec<(String, String)> = things
            .iter()
            .map(|one| (one.name.clone(), one.path.clone()))
            .collect();
        let found = c_queries::delete(code, &things);
        let (mut changes, mut gone, mut left) = (Vec::new(), BTreeMap::new(), Vec::new());
        for (path, one) in found {
            left.extend(
                one.left
                    .into_iter()
                    .map(|(at, why)| (path.clone(), at, why.to_owned())),
            );
            if one.ranges.is_empty() {
                continue;
            }
            let edits = one
                .ranges
                .iter()
                .map(|range| (range.clone(), String::new()));
            changes.push((path.clone(), edits.collect()));
            gone.insert(path, one.ranges);
        }
        if changes.is_empty() {
            return Reply::refused(
                "nothing can be deleted: it is still used, or it is not there any more".into(),
            );
        }
        let s = if things.len() == 1 { "" } else { "s" };
        let title = format!("delete {} name{s}", things.len());
        self.show_removal(code, title, changes, &gone, left)
    }
}
