//! What is sent to the editor.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use gen_lsp_types::{
    ApplyWorkspaceEditRequest, CodeLensRefreshRequest, Diagnostic, InlayHintRefreshRequest,
    MessageActionItem, MessageType, Notification, ProgressNotification, ProgressParams,
    ProgressToken, PublishDiagnosticsNotification, PublishDiagnosticsParams, Request,
    SemanticTokensRefreshRequest, ShowMessageNotification, ShowMessageParams, ShowMessageRequest,
    ShowMessageRequestParams, Uri, WorkDoneProgressBegin, WorkDoneProgressCreateParams,
    WorkDoneProgressCreateRequest, WorkDoneProgressEnd, WorkDoneProgressReport,
};
use lsp_server::{Connection, ErrorCode, Message, RequestId, Response};
use serde::Serialize;
use serde_json::Value;

use crate::own;

const NO_CRASH: &str = "no thread stops here";

/// What the editor can do.
#[derive(Clone, Copy, Debug, Default)]
pub struct Abilities {
    /// It is a program that writes code, such as Claude Code. It never sees the messages, and believes an empty answer: it
    /// would rather wait, or have an error that says why there is no answer.
    pub is_agent: bool,
    /// It can show another place beside an error.
    pub has_other_places: bool,
    /// It shows how much of a long work is done.
    pub has_progress: bool,
    /// It takes the places of the parameters in a signature.
    pub has_offsets: bool,
    /// It can show again the parts of the files that are left out.
    pub can_dim: bool,
    /// The same, for what is in grey between the words.
    pub can_hint: bool,
    /// The same, for what is above the functions.
    pub can_count: bool,
    /// It can fill the places of a text: the inside of `push()`.
    pub has_snippets: bool,
    /// It has our plugin, that knows [`own`](crate::own).
    pub has_plugin: bool,
}

/// Several answers for one question: the user picks one of them.
#[derive(Clone, Debug)]
pub struct Choice {
    pub message: String,
    /// What is shown, and the answer. The best one is the first.
    pub options: Vec<(String, Value)>,
    pub then: Then,
}

/// What the server has to do with it.
pub enum Picked {
    Build(RequestId, String),
    Move(RequestId, Value),
}

/// What is done with what the user picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// It is the answer.
    Answer,
    /// It is the name of a build, that the server has to select.
    Select,
    /// It is a change of the code, that the editor has to make.
    Change,
    /// It is what the server has to ask itself: where a function goes.
    Move,
}

/// Every thread can use it. When the editor is gone, what is sent is lost: the server stops soon after.
pub struct Client {
    connection: Connection,
    /// The questions without an answer. Each one gets exactly one.
    waiting: Mutex<HashSet<RequestId>>,
    /// The questions whose answer is being picked by the user, by the number of our own request.
    picked: Mutex<HashMap<RequestId, (RequestId, Choice)>>,
    /// The number of the next request, or of the next progress.
    next: AtomicI32,
    pub abilities: Abilities,
}

/// Something long, shown by the editor until it is dropped.
pub struct Progress<'c> {
    client: &'c Client,
    token: ProgressToken,
}

fn json(value: impl Serialize) -> serde_json::Value {
    serde_json::to_value(value).expect("messages are plain data")
}

impl Client {
    pub fn new(connection: Connection, abilities: Abilities) -> Self {
        Self {
            connection,
            waiting: Mutex::default(),
            picked: Mutex::default(),
            next: AtomicI32::new(0),
            abilities,
        }
    }

    /// The next message of the editor. `None` when it is gone.
    pub fn receive(&self) -> Option<Message> {
        self.connection.receiver.recv().ok()
    }

    fn send(&self, message: impl Into<Message>) {
        let _ = self.connection.sender.send(message.into());
    }

    fn notify<N: Notification>(&self, params: N::Params) {
        let method = N::METHOD.to_string();
        self.send(lsp_server::Notification::new(method, json(params)));
    }

    /// Says which build is selected. `None` for all of them.
    pub fn tell_build(&self, name: Option<&str>) {
        if self.abilities.has_plugin {
            let params = serde_json::json!({ "name": name });
            self.send(lsp_server::Notification::new(own::BUILD.into(), params));
        }
    }

    /// Says whether the files are formatted when they are saved.
    pub fn tell_format_on_save(&self, is_on: bool) {
        if self.abilities.has_plugin {
            let params = serde_json::json!({ "isOn": is_on });
            let method = own::FORMAT_ON_SAVE.into();
            self.send(lsp_server::Notification::new(method, params));
        }
    }

    /// Replaces all that is shown as wrong in a file.
    pub fn show_diagnostics(&self, uri: Uri, diagnostics: Vec<Diagnostic>) {
        let params = PublishDiagnosticsParams::new(uri, None, diagnostics);
        self.notify::<PublishDiagnosticsNotification>(params);
    }

    /// Asks something whose answer is not needed.
    fn request<R: Request>(&self, params: R::Params) {
        let id = self.next.fetch_add(1, Ordering::Relaxed).into();
        let method = R::METHOD.to_string();
        self.send(lsp_server::Request::new(id, method, json(params)));
    }

    /// A question arrived.
    pub fn wait(&self, id: RequestId) {
        self.waiting.lock().expect(NO_CRASH).insert(id);
    }

    pub fn is_waiting(&self, id: &RequestId) -> bool {
        self.waiting.lock().expect(NO_CRASH).contains(id)
    }

    fn respond(&self, response: Response) {
        // Not when it is already answered, for example because the editor cancelled it.
        if self.waiting.lock().expect(NO_CRASH).remove(&response.id) {
            self.send(response);
        }
    }

    pub fn answer(&self, id: RequestId, result: impl Serialize) {
        self.give(id, json(result));
    }

    /// The same when it is already in JSON: with thousands of places, turning it into JSON again takes a second.
    pub fn give(&self, id: RequestId, result: Value) {
        self.respond(Response {
            id,
            response_result: Ok(result),
        });
    }

    pub fn fail(&self, id: RequestId, code: ErrorCode, error: impl Display) {
        self.respond(Response::new_err(id, code as i32, error.to_string()));
    }

    /// The user picks the answer in a list, and [`Self::pick`] sends it.
    pub fn offer(&self, id: RequestId, choice: Choice) {
        let own: RequestId = self.next.fetch_add(1, Ordering::Relaxed).into();
        let titles = choice.options.iter().map(|(title, _)| MessageActionItem {
            title: title.clone(),
            ..MessageActionItem::default()
        });
        let params = ShowMessageRequestParams {
            kind: MessageType::Info,
            message: choice.message.clone(),
            actions: Some(titles.collect()),
        };
        // Its answer can come at once.
        let mut picked = self.picked.lock().expect(NO_CRASH);
        picked.insert(own.clone(), (id, choice));
        drop(picked);
        let method = ShowMessageRequest::METHOD.to_string();
        self.send(lsp_server::Request::new(own, method, json(params)));
    }

    /// The editor has answered one of our requests. When the user has picked a build, gives the question and its name.
    pub fn pick(&self, response: Response) -> Option<Picked> {
        let picked = self.picked.lock().expect(NO_CRASH).remove(&response.id);
        let (id, choice) = picked?;
        let mut options = choice.options.into_iter();
        let answer = match response.response_result {
            // `null` when the user leaves the list.
            Ok(item) => options.find(|(title, _)| item["title"] == **title),
            // This editor can't show a list.
            Err(_) => options.next(),
        };
        let answer = answer.map(|(_, answer)| answer);
        match (choice.then, answer) {
            (Then::Select, Some(Value::String(name))) => return Some(Picked::Build(id, name)),
            (Then::Move, Some(asked)) => return Some(Picked::Move(id, asked)),
            (Then::Change, answer) => {
                if let Some(edit) = answer.filter(|edit| !edit.is_null()) {
                    let own: RequestId = self.next.fetch_add(1, Ordering::Relaxed).into();
                    let method = ApplyWorkspaceEditRequest::METHOD.to_string();
                    let params = serde_json::json!({ "edit": edit });
                    self.send(lsp_server::Request::new(own, method, params));
                }
                self.answer(id, None::<()>);
            }
            (_, answer) => self.answer(id, answer),
        }
        None
    }

    /// Asks the editor to show again what is in grey between the words.
    pub fn hint_again(&self) {
        if self.abilities.can_hint {
            self.request::<InlayHintRefreshRequest>(());
        }
    }

    /// Asks the editor to show again how many times the functions are used.
    pub fn count_again(&self) {
        if self.abilities.can_count {
            self.request::<CodeLensRefreshRequest>(());
        }
    }

    /// Asks the editor to show again the parts that are left out.
    pub fn dim_again(&self) {
        if self.abilities.can_dim {
            self.request::<SemanticTokensRefreshRequest>(());
        }
    }

    /// No answer, and why.
    pub fn refuse(&self, id: RequestId, kind: MessageType, reason: impl Display) {
        if self.abilities.is_agent {
            return self.fail(id, ErrorCode::RequestFailed, reason);
        }
        // The message is after the answer, or the editor hides it with its own one.
        self.answer(id, None::<()>);
        self.say(kind, reason);
    }

    /// Shows a message to the user.
    pub fn say(&self, kind: MessageType, message: impl Display) {
        self.notify::<ShowMessageNotification>(ShowMessageParams {
            kind,
            message: message.to_string(),
        });
    }

    pub fn start(&self, title: &str) -> Progress<'_> {
        let number = self.next.fetch_add(1, Ordering::Relaxed);
        let progress = Progress {
            client: self,
            token: format!("letoscope {number}").into(),
        };
        if self.abilities.has_progress {
            let token = progress.token.clone();
            self.request::<WorkDoneProgressCreateRequest>(WorkDoneProgressCreateParams { token });
        }
        progress.send(WorkDoneProgressBegin {
            title: title.to_owned(),
            percentage: Some(0),
            ..WorkDoneProgressBegin::default()
        });
        progress
    }
}

impl Progress<'_> {
    fn send(&self, value: impl Serialize) {
        if self.client.abilities.has_progress {
            let params = ProgressParams {
                token: self.token.clone(),
                value: json(value),
            };
            self.client.notify::<ProgressNotification>(params);
        }
    }

    pub fn report(&self, percentage: usize) {
        self.send(WorkDoneProgressReport {
            percentage: Some(percentage as u32),
            ..WorkDoneProgressReport::default()
        });
    }

    pub fn end(self, message: Option<String>) {
        self.send(WorkDoneProgressEnd { message });
    }
}
