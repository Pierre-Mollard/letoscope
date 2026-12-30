//! The messages of the editor, in order. Nothing here is long: the work is for the thread of [`Worker`].

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use c_queries::files::is_elsewhere;
use gen_lsp_types::{
    CallHierarchyIncomingCallsParams, CallHierarchyIncomingCallsRequest, CallHierarchyItem,
    CallHierarchyOutgoingCallsParams, CallHierarchyOutgoingCallsRequest,
    CallHierarchyPrepareParams, CallHierarchyPrepareRequest, CancelNotification, CancelParams,
    CodeActionKind, CodeActionOptions, CodeActionParams, CodeActionRequest, CodeLensParams,
    CodeLensRequest, CodeLensResolveRequest, CompletionParams, CompletionRequest,
    CompletionResolveRequest, DeclarationParams, DeclarationRequest, DefinitionParams,
    DefinitionRequest, DidChangeTextDocumentNotification, DidChangeTextDocumentParams,
    DidCloseTextDocumentNotification, DidCloseTextDocumentParams, DidOpenTextDocumentNotification,
    DidOpenTextDocumentParams, DidSaveTextDocumentNotification, DidSaveTextDocumentParams,
    DocumentFormattingParams, DocumentFormattingRequest, DocumentHighlightParams,
    DocumentHighlightRequest, DocumentLinkOptions, DocumentLinkParams, DocumentLinkRequest,
    DocumentRangeFormattingParams, DocumentRangeFormattingRequest, DocumentSymbolParams,
    DocumentSymbolRequest, ExecuteCommandOptions, ExecuteCommandParams, ExecuteCommandRequest,
    ExitNotification, FoldingRangeParams, FoldingRangeRequest, HoverParams, HoverRequest, Id,
    ImplementationParams, ImplementationRequest, InitializeParams, InitializeResult,
    InlayHintParams, InlayHintRequest, MessageType, Notification, Position, PrepareRenameParams,
    PrepareRenameRequest, ReferenceParams, ReferencesRequest, RenameOptions, RenameParams,
    RenameRequest, Request, SelectionRangeParams, SelectionRangeRequest, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensParams, SemanticTokensRequest, ServerCapabilities,
    ServerInfo, ShutdownRequest, SignatureHelpParams, SignatureHelpRequest,
    TextDocumentContentChangeEvent as Change, TextDocumentIdentifier, TextDocumentPositionParams,
    TextDocumentSyncKind, TextDocumentSyncOptions, TypeDefinitionParams, TypeDefinitionRequest,
    Uri, WorkDoneProgressOptions, WorkspaceFolders, WorkspaceSymbolParams, WorkspaceSymbolRequest,
};
use lsp_server::{Connection, ErrorCode, Message, RequestId, Response};
use serde::de::DeserializeOwned;

use crate::calls;
use crate::client::{Abilities, Client, Picked};
use crate::completion;
use crate::hints;
use crate::lens;
use crate::own;
use crate::selected::{
    CHANGES, DELETE, KINDS, MARKS, MOVE, NAME, NEEDS, PARAMETERS, PATHS, SELECT, SETTLE, TARGETS,
};
use crate::signature;
use crate::text::{Encoding, Text};
use crate::uri;
use crate::worker::{Asked, Cause, First, Question, Shared, Wanted, Worker, without_crash};

/// A file that is open in the editor.
struct Document {
    /// From the folder of the project. It starts with `/` when the file is somewhere else, such as a header of the
    /// system.
    path: Option<String>,
    text: Arc<Text>,
}

/// A project that is read.
struct Work {
    folder: PathBuf,
    worker: Worker,
}

struct Server {
    client: Arc<Client>,
    encoding: Encoding,
    /// `None` when the editor doesn't say where the project is.
    work: Option<Work>,
    documents: HashMap<String, Document>,
}

/// The projects that are read, by their folders: several editors can use the same one.
#[derive(Default)]
pub struct Projects(Mutex<HashMap<PathBuf, Shared>>);

impl Projects {
    /// Talks with an editor until it leaves. Its project stays there for the next ones.
    pub fn serve(&self, connection: Connection) -> Result<(), String> {
        talk(connection, |folder, first| {
            let mut known = self.0.lock().expect("no thread stops here");
            let start = || Shared::start(folder.clone(), first.clone(), true);
            known.entry(folder.clone()).or_insert_with(start).clone()
        })
    }
}

/// The same as [`serve`], with stdin and stdout. All the messages are written in a file, when there is one.
pub fn alone(record: Option<&Path>) -> Result<(), String> {
    let (mut connection, _) = Connection::stdio();
    if let Some(path) = record {
        let recorded = crate::record::record(connection, path);
        connection = recorded.map_err(|error| format!("{}: {error}", path.display()))?;
    }
    serve(connection)
}

/// Talks with an editor until it leaves. The project is only for it.
pub fn serve(connection: Connection) -> Result<(), String> {
    talk(connection, |folder, first| {
        Shared::start(folder.clone(), first.clone(), false)
    })
}

fn talk(
    connection: Connection,
    project: impl FnOnce(&PathBuf, &First) -> Shared,
) -> Result<(), String> {
    let (id, params) = connection
        .initialize_start()
        .map_err(|error| error.to_string())?;
    let params: InitializeParams = match serde_json::from_value(params) {
        Ok(params) => params,
        Err(error) => {
            let code = ErrorCode::InvalidParams as i32;
            let response = Response::new_err(id, code, error.to_string());
            let _ = connection.sender.send(response.into());
            return Err(format!("the first message of the editor is wrong: {error}"));
        }
    };
    let general = params.capabilities.general.as_ref();
    let offered = general.and_then(|general| general.position_encodings.as_deref());
    let encoding = Encoding::choose(offered.unwrap_or_default());
    let window = params.capabilities.window.as_ref();
    let has_progress = window.and_then(|window| window.work_done_progress);
    let text = params.capabilities.text_document.as_ref();
    let help = text.and_then(|text| text.signature_help.as_ref()?.signature_information.as_ref());
    let completion = text.and_then(|text| text.completion.as_ref());
    let parameters = help.and_then(|help| help.parameter_information.as_ref());
    let options = params.initialization_options.as_ref();
    let is_agent = options.and_then(|options| options.get("agent")?.as_bool());
    let shown = text.and_then(|text| text.publish_diagnostics.as_ref());
    let shown = shown.and_then(|shown| shown.diagnostics_capabilities.related_information);
    let workspace = params.capabilities.workspace.as_ref();
    let tokens = workspace.and_then(|workspace| workspace.semantic_tokens.as_ref());
    let can_dim = tokens.and_then(|tokens| tokens.refresh_support);
    let inlay = workspace.and_then(|workspace| workspace.inlay_hint.as_ref());
    let lens = workspace.and_then(|workspace| workspace.code_lens.as_ref());
    let can_count = lens.and_then(|lens| lens.refresh_support);
    let can_hint = inlay.and_then(|inlay| inlay.refresh_support);
    let text_of = |name: &str| {
        options
            .and_then(|options| options.get(name)?.as_str())
            .map(str::to_owned)
    };
    let is_off =
        |name: &str| options.and_then(|options| options.get(name)?.as_bool()) == Some(false);
    let first = First {
        build: text_of("build"),
        index: text_of("index"),
        is_beside: text_of("beside").as_deref() == Some(OTHER),
        is_without_twins: is_off("twins"),
    };
    // Neovim warns when two servers of a file count in another way, and clangd often only has this one.
    let encoding = if first.is_beside {
        Encoding::Utf16
    } else {
        encoding
    };
    let abilities = Abilities {
        has_other_places: shown == Some(true),
        is_agent: is_agent == Some(true),
        has_progress: has_progress == Some(true),
        has_offsets: parameters.and_then(|one| one.label_offset_support) == Some(true),
        can_dim: can_dim == Some(true),
        can_hint: can_hint == Some(true),
        can_count: can_count == Some(true),
        has_snippets: completion.and_then(|one| one.completion_item.as_ref()?.snippet_support)
            == Some(true),
        has_plugin: options.and_then(|options| options.get("plugin")?.as_bool()) == Some(true),
    };
    let result = InitializeResult {
        capabilities: match first.is_beside {
            true => beside(capabilities(encoding), abilities.has_plugin),
            false => capabilities(encoding),
        },
        server_info: Some(ServerInfo {
            name: "letoscope".into(),
            version: Some(env!("CARGO_PKG_VERSION").into()),
        }),
    };
    let result = serde_json::to_value(result).expect("messages are plain data");
    connection
        .initialize_finish(id, result)
        .map_err(|error| error.to_string())?;
    let client = Arc::new(Client::new(connection, abilities));
    let folder = folder(&params);
    if folder.is_none() {
        client.say(MessageType::Warning, NO_FOLDER);
    }
    let work = folder.map(|folder| Work {
        worker: project(&folder, &first).join(client.clone(), encoding, first),
        folder,
    });
    let mut server = Server {
        client,
        encoding,
        work,
        documents: HashMap::new(),
    };
    server.run()
}

/// From a `.c` file to its header, and back. It isn't in LSP: this is the message of clangd, so that what is made for it
/// works here too.
const SWITCH: &str = "textDocument/switchSourceHeader";

/// The only server that this one can be beside.
const OTHER: &str = "clangd";

const NO_FOLDER: &str = "the editor doesn't say which folder is the project";

fn capabilities(encoding: Encoding) -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(encoding.kind()),
        text_document_sync: Some(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::Incremental),
                save: Some(true.into()),
                ..TextDocumentSyncOptions::default()
            }
            .into(),
        ),
        definition_provider: Some(true.into()),
        declaration_provider: Some(true.into()),
        call_hierarchy_provider: Some(true.into()),
        hover_provider: Some(true.into()),
        references_provider: Some(true.into()),
        document_highlight_provider: Some(true.into()),
        inlay_hint_provider: Some(true.into()),
        code_lens_provider: Some(lens::options()),
        folding_range_provider: Some(true.into()),
        selection_range_provider: Some(true.into()),
        document_link_provider: Some(DocumentLinkOptions::default()),
        document_formatting_provider: Some(true.into()),
        document_range_formatting_provider: Some(true.into()),
        implementation_provider: Some(true.into()),
        type_definition_provider: Some(true.into()),
        execute_command_provider: Some(ExecuteCommandOptions {
            commands: [
                SELECT, NEEDS, CHANGES, PATHS, PARAMETERS, SETTLE, DELETE, NAME, TARGETS,
            ]
            .map(str::to_owned)
            .to_vec(),
            ..ExecuteCommandOptions::default()
        }),
        semantic_tokens_provider: Some(
            SemanticTokensOptions {
                legend: SemanticTokensLegend::new(
                    KINDS.map(str::to_owned).to_vec(),
                    MARKS.map(str::to_owned).to_vec(),
                ),
                full: Some(true.into()),
                range: None,
                work_done_progress_options: WorkDoneProgressOptions::default(),
            }
            .into(),
        ),
        rename_provider: Some(
            RenameOptions {
                prepare_provider: Some(true),
                ..RenameOptions::default()
            }
            .into(),
        ),
        code_action_provider: Some(
            CodeActionOptions {
                code_action_kinds: Some(vec![
                    CodeActionKind::QuickFix,
                    CodeActionKind::RefactorExtract,
                    CodeActionKind::RefactorRewrite,
                ]),
                ..CodeActionOptions::default()
            }
            .into(),
        ),
        document_symbol_provider: Some(true.into()),
        workspace_symbol_provider: Some(true.into()),
        completion_provider: Some(completion::options()),
        signature_help_provider: Some(signature::options()),
        ..ServerCapabilities::default()
    }
}

/// Without what the other server does as well: the editor would show it twice, or do it twice.
/// With the plugin, it is clangd that doesn't format the C files.
fn beside(all: ServerCapabilities, has_plugin: bool) -> ServerCapabilities {
    ServerCapabilities {
        completion_provider: None,
        signature_help_provider: None,
        document_highlight_provider: None,
        inlay_hint_provider: None,
        folding_range_provider: None,
        selection_range_provider: None,
        document_link_provider: None,
        document_formatting_provider: all.document_formatting_provider.filter(|_| has_plugin),
        document_range_formatting_provider: all
            .document_range_formatting_provider
            .filter(|_| has_plugin),
        ..all
    }
}

/// The folder of the project, from the first message of an editor.
pub fn folder_of(message: &Message) -> Option<PathBuf> {
    let Message::Request(request) = message else {
        return None;
    };
    folder(&serde_json::from_value(request.params.clone()).ok()?)
}

/// The folder of the project. When there are several, only the first one is read.
fn folder(params: &InitializeParams) -> Option<PathBuf> {
    let folders = &params.workspace_folders_initialize_params.workspace_folders;
    let first = match folders {
        Some(WorkspaceFolders::WorkspaceFolderList(folders)) => folders.first(),
        _ => None,
    };
    #[expect(deprecated, reason = "older editors only give this one")]
    let uri = first.map(|folder| &folder.uri).or(params.root_uri.as_ref());
    uri::to_path(uri?)
}

/// The path of a file from the folder of the project, or its whole path when it isn't there. One of them can go through a
/// link.
fn inside(folder: &Path, file: &Path) -> Option<String> {
    let as_text = |path: &Path| path.to_str().map(str::to_owned);
    let goes_up = |path: &Path| path.components().any(|part| part == Component::ParentDir);
    if let Ok(path) = file.strip_prefix(folder)
        && !goes_up(path)
    {
        return as_text(path);
    }
    let (folder, real) = (folder.canonicalize().ok()?, file.canonicalize().ok()?);
    if let Ok(path) = real.strip_prefix(folder) {
        return as_text(path);
    }
    // `/usr/include/ncurses.h` can be a link to `curses.h`: the project knows the name that is included.
    as_text(if goes_up(file) { &real } else { file })
}

/// The content of a message, or what is wrong in it.
fn read<T: DeserializeOwned>(params: serde_json::Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|error| error.to_string())
}

impl Server {
    fn run(&mut self) -> Result<(), String> {
        let mut is_stopping = false;
        while let Some(message) = self.client.receive() {
            match message {
                Message::Request(request) => {
                    self.client.wait(request.id.clone());
                    if is_stopping {
                        let error = "the server is stopping";
                        self.client
                            .fail(request.id, ErrorCode::InvalidRequest, error);
                    } else if request.method == ShutdownRequest::METHOD.as_str() {
                        is_stopping = true;
                        self.client.answer(request.id, ());
                    } else {
                        self.request(request);
                    }
                }
                Message::Notification(message) => {
                    if message.method == ExitNotification::METHOD.as_str() {
                        let error = "the editor left without stopping the server";
                        return is_stopping.then_some(()).ok_or(error.into());
                    }
                    let method = message.method.clone();
                    if let Err(error) = self.notification(message) {
                        eprintln!("letoscope: {method}: {error}");
                    }
                }
                Message::Response(response) => match self.client.pick(response) {
                    Some(Picked::Build(id, name)) => self.select(id, Some(name)),
                    Some(Picked::Move(id, asked)) => {
                        self.change_all(id, read(asked).map(own::WholeChange::Move))
                    }
                    None => {}
                },
            }
        }
        Err("the editor is gone".into())
    }

    fn change_all(&self, id: RequestId, asked: Result<own::WholeChange, String>) {
        match (asked, &self.work) {
            (Ok(asked), Some(work)) => work.worker.change_all(id, asked),
            (Ok(_), None) => self.client.answer(id, None::<()>),
            (Err(error), _) => self.client.fail(id, ErrorCode::InvalidParams, error),
        }
    }

    fn request(&mut self, request: lsp_server::Request) {
        let (id, method) = (request.id, request.method);
        let asked = if method == DefinitionRequest::METHOD.as_str() {
            read(request.params).map(|params: DefinitionParams| {
                (Asked::Definition, params.text_document_position_params)
            })
        } else if method == DeclarationRequest::METHOD.as_str() {
            read(request.params).map(|params: DeclarationParams| {
                (Asked::Declaration, params.text_document_position_params)
            })
        } else if method == CallHierarchyPrepareRequest::METHOD.as_str() {
            read(request.params).map(|params: CallHierarchyPrepareParams| {
                (Asked::Callables, params.text_document_position_params)
            })
        } else if method == CallHierarchyIncomingCallsRequest::METHOD.as_str() {
            return match read(request.params) {
                Ok(CallHierarchyIncomingCallsParams { item, .. }) => {
                    self.ask_calls(id, &item, |name| Asked::Callers(Some(name)))
                }
                Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == CallHierarchyOutgoingCallsRequest::METHOD.as_str() {
            return match read(request.params) {
                Ok(CallHierarchyOutgoingCallsParams { item, .. }) => {
                    self.ask_calls(id, &item, Asked::Calls)
                }
                Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == HoverRequest::METHOD.as_str() {
            read(request.params)
                .map(|params: HoverParams| (Asked::Hover, params.text_document_position_params))
        } else if method == ReferencesRequest::METHOD.as_str() {
            read(request.params).map(|params: ReferenceParams| {
                let with_declarations = params.context.include_declaration;
                let asked = Asked::Uses { with_declarations };
                (asked, params.text_document_position_params)
            })
        } else if method == CompletionRequest::METHOD.as_str() {
            read(request.params).map(|params: CompletionParams| {
                let context = params.context;
                let is_after_character = context.is_some_and(|one| one.trigger_character.is_some());
                let asked = Asked::Completion { is_after_character };
                (asked, params.text_document_position_params)
            })
        } else if method == SignatureHelpRequest::METHOD.as_str() {
            read(request.params).map(|params: SignatureHelpParams| {
                (Asked::Signature, params.text_document_position_params)
            })
        } else if method == DocumentSymbolRequest::METHOD.as_str() {
            read(request.params).map(|params: DocumentSymbolParams| {
                let start = Position::default();
                let place = TextDocumentPositionParams::new(params.text_document, start);
                (Asked::Outline, place)
            })
        } else if method == DocumentHighlightRequest::METHOD.as_str() {
            read(request.params).map(|params: DocumentHighlightParams| {
                (Asked::Highlights, params.text_document_position_params)
            })
        } else if method == InlayHintRequest::METHOD.as_str() {
            read(request.params).map(|params: InlayHintParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, params.range.start);
                (Asked::Hints(params.range), place)
            })
        } else if method == DocumentLinkRequest::METHOD.as_str() {
            read(request.params).map(|params: DocumentLinkParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, Position::default());
                (Asked::Links, place)
            })
        } else if method == CodeLensRequest::METHOD.as_str() {
            read(request.params).map(|params: CodeLensParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, Position::default());
                (Asked::Functions, place)
            })
        } else if method == FoldingRangeRequest::METHOD.as_str() {
            return match read(request.params) {
                Ok(params) => self.fold(id, &params),
                Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == SelectionRangeRequest::METHOD.as_str() {
            return match read(request.params) {
                Ok(params) => self.around(id, &params),
                Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == CodeActionRequest::METHOD.as_str() {
            read(request.params).map(|params: CodeActionParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, params.range.start);
                let wanted = Wanted::new(params.context.only.as_deref());
                (Asked::Fixes(params.range.end, wanted), place)
            })
        } else if method == TypeDefinitionRequest::METHOD.as_str() {
            read(request.params).map(|params: TypeDefinitionParams| {
                (Asked::Type, params.text_document_position_params)
            })
        } else if method == ImplementationRequest::METHOD.as_str() {
            read(request.params).map(|params: ImplementationParams| {
                (Asked::Implementation, params.text_document_position_params)
            })
        } else if method == DocumentFormattingRequest::METHOD.as_str() {
            read(request.params).map(|params: DocumentFormattingParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, Position::default());
                (Asked::Format(None, Cause::Unknown), place)
            })
        } else if method == DocumentRangeFormattingRequest::METHOD.as_str() {
            read(request.params).map(|params: DocumentRangeFormattingParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, params.range.start);
                (Asked::Format(Some(params.range), Cause::Unknown), place)
            })
        } else if method == PrepareRenameRequest::METHOD.as_str() {
            read(request.params).map(|params: PrepareRenameParams| {
                (Asked::Renamable, params.text_document_position_params)
            })
        } else if method == RenameRequest::METHOD.as_str() {
            read(request.params).map(|params: RenameParams| {
                (
                    Asked::Rename(params.new_name),
                    params.text_document_position_params,
                )
            })
        } else if method == SemanticTokensRequest::METHOD.as_str() {
            read(request.params).map(|params: SemanticTokensParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, Position::default());
                (Asked::Dimmed, place)
            })
        } else if method == ExecuteCommandRequest::METHOD.as_str() {
            let params: ExecuteCommandParams = match read(request.params) {
                Ok(params) => params,
                Err(error) => return self.client.fail(id, ErrorCode::InvalidParams, error),
            };
            let argument = params.arguments.into_iter().flatten().next();
            match &*params.command {
                SELECT => {
                    let name = argument.as_ref().and_then(|name| name.as_str());
                    return self.select(id, name.map(str::to_owned));
                }
                CHANGES => {
                    return match &self.work {
                        Some(work) => work.worker.changes(id),
                        None => self.client.answer(id, None::<()>),
                    };
                }
                TARGETS => {
                    return match &self.work {
                        Some(work) => work.worker.targets(id),
                        None => self.client.answer(id, None::<()>),
                    };
                }
                NAME => return self.client.answer(id, None::<()>),
                SETTLE | DELETE | MOVE => {
                    let argument = argument.unwrap_or_default();
                    let asked = match &*params.command {
                        SETTLE => read(argument).map(own::WholeChange::Settle),
                        DELETE => read(argument).map(own::WholeChange::Delete),
                        _ => read(argument).map(own::WholeChange::Move),
                    };
                    return self.change_all(id, asked);
                }
                NEEDS => read(argument.unwrap_or_default())
                    .map(|place: TextDocumentPositionParams| (Asked::Needs, place)),
                PATHS => read(argument.unwrap_or_default())
                    .map(|place: TextDocumentPositionParams| (Asked::Paths, place)),
                PARAMETERS => {
                    read(argument.unwrap_or_default()).map(|one: own::ParametersParams| {
                        (Asked::Parameters(one.values.unwrap_or_default()), one.place)
                    })
                }
                other => Err(format!("{other} is not a command of letoscope")),
            }
        } else if method == SWITCH {
            read(request.params).map(|file: TextDocumentIdentifier| {
                let place = TextDocumentPositionParams::new(file, Position::default());
                (Asked::Partner, place)
            })
        } else if method == own::TOOL {
            return match (read(request.params), &self.work) {
                (Ok(call), Some(work)) => work.worker.use_tool(id, call),
                (Ok(_), None) => self.client.refuse(id, MessageType::Info, NO_FOLDER),
                (Err(error), _) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == own::FORMAT {
            read(request.params).map(|params: own::FormatParams| {
                let place =
                    TextDocumentPositionParams::new(params.text_document, Position::default());
                let cause = match params.is_save {
                    true => Cause::Save,
                    false => Cause::Key,
                };
                (Asked::Format(params.range, cause), place)
            })
        } else if method == own::MACRO {
            read(request.params).map(|place: TextDocumentPositionParams| (Asked::Macro, place))
        } else if method == own::VERSIONS {
            read(request.params).map(|place: TextDocumentPositionParams| (Asked::Versions, place))
        } else if method == own::PLACES {
            return match read(request.params) {
                Ok(own::PlacesParams {
                    text_document,
                    position,
                    what,
                }) => {
                    let asked = match what {
                        own::What::Definition => Asked::Definition,
                        own::What::Declaration => Asked::Declaration,
                        own::What::Type => Asked::Type,
                        own::What::Implementation => Asked::Implementation,
                        own::What::References => Asked::Uses {
                            with_declarations: true,
                        },
                        own::What::Callers => Asked::Callers(None),
                    };
                    let place = TextDocumentPositionParams::new(text_document, position);
                    self.ask_with(id, asked, &place, true);
                }
                Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == WorkspaceSymbolRequest::METHOD.as_str() {
            return match read(request.params) {
                Ok(params) => self.search(id, params),
                Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == CodeLensResolveRequest::METHOD.as_str() {
            return match (read(request.params), &self.work) {
                (Ok(lens), Some(work)) => work.worker.count(id, lens),
                (Ok(lens), None) => self.client.answer(id, lens),
                (Err(error), _) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else if method == CompletionResolveRequest::METHOD.as_str() {
            return match (read(request.params), &self.work) {
                (Ok(item), Some(work)) => work.worker.detail(id, item),
                (Ok(item), None) => self.client.answer(id, item),
                (Err(error), _) => self.client.fail(id, ErrorCode::InvalidParams, error),
            };
        } else {
            let error = format!("{method} is not known");
            return self.client.fail(id, ErrorCode::MethodNotFound, error);
        };
        match asked {
            Ok((asked, place)) => self.ask(id, asked, &place),
            Err(error) => self.client.fail(id, ErrorCode::InvalidParams, error),
        }
    }

    /// Asks about a function that is in a list of the editor. Its file can be closed.
    fn ask_calls(&self, id: RequestId, item: &CallHierarchyItem, asked: fn(String) -> Asked) {
        let folder = self.work.as_ref().map(|work| &*work.folder);
        let path = uri::to_path(&item.uri).and_then(|path| inside(folder?, &path));
        let (Some(work), Some(path), Some(name)) = (&self.work, path, calls::name_of(item)) else {
            // Nothing calls a file or a variable.
            return self.client.answer(id, None::<()>);
        };
        let text = match self.documents.get(&item.uri.0) {
            Some(document) => document.text.clone(),
            None => match std::fs::read(work.folder.join(&path)) {
                Ok(bytes) => Arc::new(Text::new(bytes)),
                Err(_) => return self.client.answer(id, None::<()>),
            },
        };
        let offset = text.offset(item.selection_range.start, self.encoding);
        work.worker.ask(Question {
            id,
            asked: asked(name),
            path,
            offset,
            text,
            since: Instant::now(),
            is_described: false,
        });
    }

    /// Shows which `#if` ends, far from it. It only needs the text, so it doesn't wait for the project.
    /// What can be folded only needs the text.
    fn fold(&self, id: RequestId, params: &FoldingRangeParams) {
        let Some(document) = self.documents.get(&params.text_document.uri.0) else {
            return self.client.answer(id, None::<()>);
        };
        let text = &document.text;
        let path = document.path.as_deref().unwrap_or_default();
        if is_elsewhere(path) {
            return self.client.answer(id, None::<()>);
        }
        let found = without_crash(|| Ok(c_queries::folds(path, text.bytes()))).unwrap_or_default();
        self.client
            .answer(id, hints::folds(&found, text, self.encoding));
    }

    fn around(&self, id: RequestId, params: &SelectionRangeParams) {
        let Some(document) = self.documents.get(&params.text_document.uri.0) else {
            return self.client.answer(id, None::<()>);
        };
        let text = &document.text;
        let path = document.path.as_deref().unwrap_or_default();
        if is_elsewhere(path) {
            return self.client.answer(id, None::<()>);
        }
        let found = params.positions.iter().map(|&position| {
            let offset = text.offset(position, self.encoding);
            let found = without_crash(|| Ok(c_queries::around(path, text.bytes(), offset)))
                .unwrap_or_default();
            hints::steps(&found, position, text, self.encoding)
        });
        self.client.answer(id, found.collect::<Vec<_>>());
    }

    fn search(&self, id: RequestId, params: WorkspaceSymbolParams) {
        let percentage = self.work.as_ref().map(|work| work.worker.percentage());
        let percentage = percentage
            .flatten()
            .filter(|_| !self.client.abilities.is_agent);
        let message = match (&self.work, percentage) {
            (None, _) => NO_FOLDER.to_owned(),
            (_, Some(percentage)) => format!("still reading the project: {percentage}%"),
            (Some(work), None) => return work.worker.search(id, params.query),
        };
        self.client.refuse(id, MessageType::Info, message);
    }

    /// Without a name, the user picks one.
    fn select(&self, id: RequestId, name: Option<String>) {
        let percentage = self.work.as_ref().map(|work| work.worker.percentage());
        let percentage = percentage
            .flatten()
            .filter(|_| !self.client.abilities.is_agent);
        let message = match (&self.work, percentage) {
            (None, _) => NO_FOLDER.to_owned(),
            (_, Some(percentage)) => format!("still reading the project: {percentage}%"),
            (Some(work), None) => return work.worker.select(id, name),
        };
        self.client.refuse(id, MessageType::Info, message);
    }

    /// Asks something about the name at a place.
    fn ask(&self, id: RequestId, asked: Asked, place: &TextDocumentPositionParams) {
        self.ask_with(id, asked, place, false);
    }

    /// With `is_described`, each place of the answer comes with what is there.
    fn ask_with(
        &self,
        id: RequestId,
        asked: Asked,
        place: &TextDocumentPositionParams,
        is_described: bool,
    ) {
        let is_agent = self.client.abilities.is_agent;
        let give_up = |id, message: &str| {
            if asked.is_quiet() && !is_agent {
                return self.client.answer(id, None::<()>);
            }
            self.client.refuse(id, MessageType::Info, message);
        };
        let Some(work) = &self.work else {
            return give_up(id, NO_FOLDER);
        };
        let Some(document) = self.documents.get(&place.text_document.uri.0) else {
            return self
                .client
                .fail(id, ErrorCode::InvalidParams, "this file is not open");
        };
        let Some(path) = &document.path else {
            return give_up(id, "this file is not on the disk");
        };
        let percentage = work.worker.percentage();
        if let Some(percentage) = percentage.filter(|_| !is_agent) {
            return give_up(id, &format!("still reading the project: {percentage}%"));
        }
        work.worker.ask(Question {
            id,
            asked,
            path: path.clone(),
            offset: document.text.offset(place.position, self.encoding),
            text: document.text.clone(),
            since: Instant::now(),
            is_described,
        });
    }

    fn notification(&mut self, message: lsp_server::Notification) -> Result<(), String> {
        let is = |method: &str| message.method == method;
        if is(DidOpenTextDocumentNotification::METHOD.as_str()) {
            let params: DidOpenTextDocumentParams = read(message.params)?;
            let file = params.text_document;
            let path = uri::to_path(&file.uri);
            let folder = self.work.as_ref().map(|work| &*work.folder);
            let document = Document {
                path: path.and_then(|path| inside(folder?, &path)),
                text: Arc::new(Text::new(file.text.into())),
            };
            self.tell(&file.uri, &document);
            self.documents.insert(file.uri.0, document);
        } else if is(DidChangeTextDocumentNotification::METHOD.as_str()) {
            let params: DidChangeTextDocumentParams = read(message.params)?;
            let uri = &params.text_document.text_document_identifier.uri;
            let mut document = self
                .documents
                .remove(&uri.0)
                .ok_or("the file is not open")?;
            for change in params.content_changes {
                let text = match change {
                    Change::TextDocumentContentChangePartial(change) => {
                        document
                            .text
                            .replaced(change.range, &change.text, self.encoding)
                    }
                    Change::TextDocumentContentChangeWholeDocument(change) => {
                        Text::new(change.text.into())
                    }
                };
                document.text = Arc::new(text);
            }
            self.tell(uri, &document);
            self.documents.insert(uri.0.clone(), document);
        } else if is(DidCloseTextDocumentNotification::METHOD.as_str()) {
            let params: DidCloseTextDocumentParams = read(message.params)?;
            let document = self.documents.remove(&params.text_document.uri.0);
            let path = document.and_then(|document| document.path);
            if let (Some(work), Some(path)) = (&self.work, path)
                && !is_elsewhere(&path)
            {
                work.worker.close(&path);
            }
        } else if is(DidSaveTextDocumentNotification::METHOD.as_str()) {
            let params: DidSaveTextDocumentParams = read(message.params)?;
            let document = self.documents.get(&params.text_document.uri.0);
            let path = document.and_then(|document| document.path.as_ref());
            if let (Some(work), Some(path)) = (&self.work, path) {
                work.worker.save(path);
            }
        } else if is(CancelNotification::METHOD.as_str()) {
            let params: CancelParams = read(message.params)?;
            let id = match params.id {
                Id::Int(id) => id.into(),
                Id::String(id) => id.into(),
            };
            let error = "cancelled by the editor";
            self.client.fail(id, ErrorCode::RequestCanceled, error);
        }
        // The others are optional.
        Ok(())
    }

    /// Gives the text of a file to the thread that has the project.
    fn tell(&self, uri: &Uri, document: &Document) {
        // The names of the other files are read from the disk.
        if let (Some(work), Some(path)) = (&self.work, &document.path)
            && !is_elsewhere(path)
        {
            work.worker.open(path, uri, document.text.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn paths_through_links() {
        let root = std::env::temp_dir().join(format!("lsp-links-{}", std::process::id()));
        fs::create_dir_all(root.join("project/src")).unwrap();
        fs::write(root.join("project/src/a.c"), "").unwrap();
        fs::write(root.join("curses.h"), "").unwrap();
        symlink(root.join("project"), root.join("link")).unwrap();
        symlink(root.join("curses.h"), root.join("ncurses.h")).unwrap();
        let path = |folder: &str, file: &str| {
            let found = inside(&root.join(folder), &root.join(file))?;
            Some(found.replace(root.to_str().unwrap(), "ROOT"))
        };
        assert_eq!(
            path("project", "project/src/a.c").as_deref(),
            Some("src/a.c")
        );
        assert_eq!(path("project", "link/src/a.c").as_deref(), Some("src/a.c"));
        assert_eq!(path("link", "project/src/a.c").as_deref(), Some("src/a.c"));
        assert_eq!(
            path("project", "project/src/../src/a.c").as_deref(),
            Some("src/a.c")
        );
        // Outside, it keeps its name.
        assert_eq!(
            path("project", "ncurses.h").as_deref(),
            Some("ROOT/ncurses.h")
        );
        assert_eq!(
            path("project", "project/../curses.h").as_deref(),
            Some("ROOT/curses.h")
        );
        assert_eq!(path("project", "nothing.h"), None);
        fs::remove_dir_all(root).unwrap();
    }
}
