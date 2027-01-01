//! Moves a function to another file. The project is linked with the change, to say what isn't the same any more, before the user sees it.

use std::collections::HashMap;
use std::io;

use c_project::{Reader, update};
use c_queries::{Code, Meanings, Moved, differences, meanings, movable, move_function};
use gen_lsp_types::{
    CodeAction, CodeActionKind, Command, TextDocumentIdentifier, TextDocumentPositionParams,
};

use super::preview::Preview;
use super::{Owner, Question, Reply, to_value};
use crate::client::{Choice, Then};
use crate::own;
use crate::selected::MOVE;

/// The files that use the function are looked at too, but not all of them when it is everywhere.
const MOST_USERS: usize = 100;

impl Owner {
    /// Offers to move the function whose first lines are there.
    pub(super) fn offer_move(&self, code: &Code, question: &Question) -> Option<CodeAction> {
        let (name, files) = movable(code, &question.path, question.text.bytes(), question.offset)?;
        let opened = self.editor.open.get(&question.path)?;
        let place = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: opened.uri.clone(),
            },
            position: question
                .text
                .position(question.offset, self.editor.encoding),
        };
        let title = format!("move `{name}` to another file");
        let argument = own::MoveParams {
            place,
            name: Some(name),
            to: None,
            files,
        };
        Some(CodeAction {
            title: title.clone(),
            kind: Some(CodeActionKind::RefactorRewrite),
            command: Some(Command {
                title,
                command: MOVE.to_owned(),
                arguments: Some(vec![to_value(argument)]),
                ..Command::default()
            }),
            ..CodeAction::default()
        })
    }

    pub(super) fn move_function(&mut self, asked: &own::MoveParams) -> io::Result<Reply> {
        let Some(project) = &self.project else {
            return Ok(Reply::refused("the project could not be read".into()));
        };
        let mut open = self.editor.open.iter();
        let own = open.find(|(_, opened)| opened.uri == asked.place.text_document.uri);
        let Some((path, opened)) = own else {
            return Ok(Reply::refused(
                "the file of the function is not open".into(),
            ));
        };
        let Some(to) = &asked.to else {
            let options = asked.files.iter().map(|file| {
                let asked = own::MoveParams {
                    to: Some(file.clone()),
                    files: Vec::new(),
                    ..asked.clone()
                };
                (file.clone(), to_value(asked))
            });
            let message = match &asked.name {
                Some(name) => format!("Move `{name}` to:"),
                None => "Move this function to:".into(),
            };
            return Ok(Reply::pick(Choice {
                message,
                options: options.collect(),
                then: Then::Move,
            }));
        };
        let (path, text) = (path.clone(), opened.text.clone());
        let to = to.trim().trim_start_matches("./").to_owned();
        let offset = text.offset(asked.place.position, self.editor.encoding);
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        let moved = match move_function(&code, &path, text.bytes(), offset, &to) {
            Ok(moved) => moved,
            Err(reason) => return Ok(Reply::refused(reason)),
        };
        let mut left = moved.left.clone();
        left.extend(self.check_move(&moved, &path, &to)?);
        let count: usize = moved.changes.iter().map(|(_, places)| places.len()).sum();
        let title = format!(
            "move `{}` to {to}: {count} places in {} files",
            moved.name,
            moved.changes.len()
        );
        Ok(self.show_change(Preview {
            title,
            from: path,
            sure: moved.changes,
            left,
            ..Preview::default()
        }))
    }

    /// Links the project with the change, and says which names are not the same any more. Then the project is as it was.
    fn check_move(&mut self, moved: &Moved, from: &str, to: &str) -> io::Result<Vec<String>> {
        let mut texts: HashMap<&str, Vec<u8>> = HashMap::new();
        for (path, places) in &moved.changes {
            let Some(text) = self.text(path) else {
                return Ok(vec![format!("{path} can't be read")]);
            };
            let mut new = text.bytes().to_vec();
            for (range, text) in places.iter().rev() {
                new.splice(range.clone(), text.bytes());
            }
            texts.insert(path, new);
        }
        let users = self.users_of(&moved.name, from, to);
        let (old, new) = &moved.lines;
        let before = (
            self.meanings_in(from, old, true),
            self.meanings_in(from, old, false),
            self.meanings_in(to, &(0..0), false),
            users
                .iter()
                .map(|user| self.meanings_in(user, &(0..0), false))
                .collect::<Vec<_>>(),
        );
        let is_done = self.link_with(&texts)?;
        let after = is_done.then(|| {
            (
                self.meanings_in(to, new, true),
                self.meanings_in(from, &(0..0), false),
                self.meanings_in(to, new, false),
                users
                    .iter()
                    .map(|user| self.meanings_in(user, &(0..0), false))
                    .collect::<Vec<_>>(),
            )
        });
        self.link_with(&texts.keys().map(|&path| (path, Vec::new())).collect())?;
        let Some(after) = after else {
            return Ok(vec!["the project can't be linked again with this change: nothing says if the names are the same".into()]);
        };
        let function = (&*moved.name, from, to);
        let mut found = differences(to, &before.0, &after.0, function);
        found.extend(differences(from, &before.1, &after.1, function));
        found.extend(differences(to, &before.2, &after.2, function));
        for ((user, before), after) in users.iter().zip(&before.3).zip(&after.3) {
            let only = |all: &Meanings| -> Meanings {
                let own = all.get_key_value(&moved.name).into_iter();
                own.map(|(name, one)| (name.clone(), one.clone())).collect()
            };
            found.extend(differences(user, &only(before), &only(after), function));
        }
        Ok(found)
    }

    fn users_of(&self, name: &str, from: &str, to: &str) -> Vec<String> {
        let Some(project) = &self.project else {
            return Vec::new();
        };
        let files = project
            .find_name(name)
            .map_or(&[][..], |name| project.used_in(name));
        let paths = files.iter().map(|&file| project.file(file).path());
        let paths = paths.filter(|path| ![from, to].contains(path));
        paths.take(MOST_USERS).map(str::to_owned).collect()
    }

    fn meanings_in(&self, path: &str, part: &std::ops::Range<usize>, is_inside: bool) -> Meanings {
        self.project
            .as_ref()
            .map(|project| meanings(project, path, part, is_inside))
            .unwrap_or_default()
    }

    /// Reads some files of the project again, with other texts. An empty one is for the text that the file really has. `false` when the
    /// project can't follow the change: the files before this one have it, and the others don't.
    fn link_with(&mut self, texts: &HashMap<&str, Vec<u8>>) -> io::Result<bool> {
        let Some(project) = &mut self.project else {
            return Ok(false);
        };
        let open = &self.editor.open;
        let reader = Reader {
            open: &|path| {
                let new = texts.get(path).filter(|text| !text.is_empty());
                new.cloned()
                    .or_else(|| Some(open.get(path)?.read().bytes().to_vec()))
            },
            ..Reader::new(&self.folder)
        };
        for path in texts.keys() {
            if update(project, &reader, path)?.is_none() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
