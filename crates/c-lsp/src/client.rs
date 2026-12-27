//! What is sent to the editor.

use std::collections::HashSet;
use std::fmt::Display;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

use gen_lsp_types::{
    MessageType, Notification, ProgressNotification, ProgressParams, ProgressToken, Request,
    ShowMessageNotification, ShowMessageParams, WorkDoneProgressBegin,
    WorkDoneProgressCreateParams, WorkDoneProgressCreateRequest, WorkDoneProgressEnd,
    WorkDoneProgressReport,
};
use lsp_server::{Connection, ErrorCode, Message, RequestId, Response};
use serde::Serialize;

const NO_CRASH: &str = "no thread stops here";

/// What the editor can do.
#[derive(Clone, Copy, Debug)]
pub struct Abilities {
    /// It shows how much of a long work is done.
    pub has_progress: bool,
    /// It takes the places of the parameters in a signature.
    pub has_offsets: bool,
}

/// Every thread can use it. When the editor is gone, what is sent is lost: the server stops soon after.
pub struct Client {
    connection: Connection,
    /// The questions without an answer. Each one gets exactly one.
    waiting: Mutex<HashSet<RequestId>>,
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
        self.respond(Response::new_ok(id, json(result)));
    }

    pub fn fail(&self, id: RequestId, code: ErrorCode, error: impl Display) {
        self.respond(Response::new_err(id, code as i32, error.to_string()));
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
