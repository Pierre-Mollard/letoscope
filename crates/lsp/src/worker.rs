//! The project, and the thread that owns it. It takes the changes and the questions one after the other, so each answer
//! is about the text that the editor had when it asked.

mod extract;
mod moving;
mod outline;
mod parameters;
mod paths;
mod preview;
mod settle;
mod tools;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::iter;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use build_files::{OptionIndex, OptionPlace, has_options, options_in};
use c_linker::{FileId, GivenBuild, OtherName, Project};
use c_project::{
    BuildChange, BuildFiles, Built, Dates, Difference, Explained, Folders, IndexFile, Leftovers,
    Modes, Old, Prepared, Reader, SelectedBuild, Settled, Stamp, Stamps, System, SystemFolders,
    UnreadBuild, Ways, build_change, builds, configurations, difference, in_parallel, other_file,
    read_old, read_project, read_with_index, update,
};
use c_queries::files::{is_code, is_elsewhere, is_unit};
use c_queries::options::{self, OptionChange};
use c_queries::{
    Cache, Call, Callable, Code, Definitions, DiagnosticKind, NotFormatted, ParameterName, Renamed,
    Renaming, Shown, Style, Sure, Written,
};
use gen_lsp_types::{
    self as lsp, CallHierarchyIncomingCall, CallHierarchyOutgoingCall, CodeAction, CodeActionKind,
    CodeLens, CompletionItem, CompletionList, Definition, DefinitionResponse, DocumentLink,
    Documentation, Location, MarkupContent, MarkupKind, MessageType, Position, SemanticTokens,
    SignatureHelp, TextEdit, Uri, WorkspaceEdit,
};
use lsp_server::{Connection, ErrorCode, RequestId};
use serde::Serialize;
use serde_json::Value;

use crate::calls;
use crate::client::{Abilities, Choice, Client, Then};
use crate::completion;
use crate::diagnostics;
use crate::hints;
use crate::hover::{self, MOST_SHOWN, quoted, shortened};
use crate::lens;
use crate::memory::give_memory_back;
use crate::own;
use crate::selected;
use crate::settings::{self, Settings};
use crate::signature;
use crate::symbols;
use crate::text::{Encoding, Text};
use crate::uri;

/// An answer with more places takes hundreds of megabytes.
const MANY_PLACES: usize = 20_000;

/// The index of a project is written when at least this number of C files were read, and this part of all of them. For less,
/// reading them again is quick enough.
const INDEXED: usize = 500;
const INDEXED_PART: usize = 50;

/// A change is taken into account after this time without any other message, or when a question comes.
const PAUSE: Duration = Duration::from_millis(300);

/// What takes longer is done after the rest, and stops when a message comes.
const SHORT: Duration = Duration::from_millis(50);

/// The files that use a changed macro are read again after this time without any message: there can be thousands of them,
/// and the user could still be changing it. Once a file is saved, they only wait for [`PAUSE`].
const LONG_PAUSE: Duration = Duration::from_secs(2);

/// They are read in groups of this many files, so that a message never waits for long.
const GROUP: usize = 32;

/// A question first reads those that contain its name, up to this number.
const MOST_NEEDED: usize = 200;

/// Why a file is never changed with the others.
const NOT_KEPT: &str = "a build made it, or a .gitignore names it";

/// The most names that a search gives.
const MOST_FOUND: usize = 200;

/// The most files to pick from, when several go with a header.
const MOST_PARTNERS: usize = 50;

const MOST_BUILDS: usize = 50;

/// How many of the places where a function is stored are looked at.
const MOST_ADDRESSES: usize = 500;

/// How often the file of the selected build is looked at.
const BUILD_TICK: Duration = Duration::from_secs(2);

/// How often the disk is looked at, when nothing else happens.
const TICK: Duration = Duration::from_secs(1);

/// The time between two looks at the files of the build, at least.
const BUILD_PAUSE: Duration = Duration::from_secs(2);

/// How long the first answers wait for the build files. When they take less time, nothing is read twice.
const PATIENCE: Duration = Duration::from_secs(1);

/// The time before the disk is looked at again, when it could not be read.
const LONGEST_WAIT: Duration = Duration::from_secs(10);

/// An answer that comes later than this could move the cursor when the user is doing something else.
const TOO_LATE: Duration = Duration::from_secs(2);

const NO_CRASH: &str = "no thread stops here";

const NO_BUILD_YET: &str = "the build files are still being read: ask again soon";

/// The one of the first thread, on Linux.
const STACK: usize = 8 << 20;

/// A project that several editors can use, each one with its own texts: what one of them doesn't save is not there for the
/// others.
#[derive(Clone)]
pub struct Shared {
    tasks: Sender<Message>,
    reading: Arc<Reading>,
    /// The number of the last editor.
    last: Arc<AtomicUsize>,
}

/// Answers the questions of one editor, in another thread.
pub struct Worker {
    number: usize,
    shared: Shared,
}

/// A task, and the number of the editor that it is for.
type Message = (usize, Task);

/// Whether the project is being read, and how much of it is.
#[derive(Default)]
struct Reading {
    is_on: AtomicBool,
    percentage: AtomicUsize,
}

/// The paths are from the folder of the project.
enum Task {
    Open(String, Uri, Arc<Text>),
    Close(String),
    Answer(Question),
    /// The details of a name that is proposed.
    Detail(RequestId, Box<CompletionItem>),
    Targets(RequestId),
    /// A change of the whole project.
    ChangeAll(RequestId, own::WholeChange),
    /// A tool of a coding agent.
    Tool(RequestId, own::ToolCall),
    /// What the map draws.
    Outline(RequestId),
    /// How many times a function is used.
    Count(RequestId, Box<CodeLens>),
    /// The names of the project with these letters.
    Search(RequestId, String),
    /// The build to look at. Without a name, the user picks one.
    Select(RequestId, Option<String>),
    Save(String),
    /// What another thread found on the disk.
    Renewal(Box<Renewal>),
    /// What Kbuild says is known.
    Settled,
    /// What was done beside the other questions is done.
    Done,
    Join(Box<Editor>),
    Leave,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.send(Task::Leave);
    }
}

/// A question about the name at a place.
pub struct Question {
    pub id: RequestId,
    pub asked: Asked,
    pub path: String,
    pub text: Arc<Text>,
    pub offset: usize,
    /// When it was asked.
    pub since: Instant,
    /// Each place of the answer comes with what is there.
    pub is_described: bool,
}

/// Why the code is formatted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The user asked for it.
    Key,
    Save,
    /// One or the other: LSP doesn't say it.
    Unknown,
}

pub enum Asked {
    Definition,
    /// Where it is announced.
    Declaration,
    /// Where its type is defined.
    Type,
    /// The functions that a field can have.
    Implementation,
    Hover,
    Uses {
        with_declarations: bool,
    },
    Completion {
        /// The editor asks because of a character such as `.`, and not of a letter.
        is_after_character: bool,
    },
    /// The parameters of the function that is being called.
    Signature,
    /// The other places of the name in the file.
    Highlights,
    /// Whether the name can be changed.
    Renamable,
    /// With the new name.
    Rename(String),
    /// What can repair the lines up to there, and what can be written.
    Fixes(Position, Wanted),
    /// The names to color, and the parts that the selected build leaves out.
    Dimmed,
    /// What is shown in grey between the words of these lines.
    Hints(lsp::Range),
    /// The files of the `#include`s.
    Links,
    /// The functions that the file defines, to show how many times they are used.
    Functions,
    /// What the line needs to be compiled.
    Needs,
    /// The spaces to change in these lines, or in all of them.
    Format(Option<lsp::Range>, Cause),
    /// What the file declares.
    Outline,
    /// The file that goes with this one: a header and its source file.
    Partner,
    /// The functions under the cursor, to ask then one of the next questions.
    Callables,
    /// Who calls the function with this name, that is there.
    Callers(Option<String>),
    /// What it calls.
    Calls(String),
    /// What the macro becomes, step by step.
    Macro,
    /// All its definitions, with their code.
    Versions,
    /// The calls from the start of the program to there.
    Paths,
    /// The calls and the declarations that have to follow the parameters of the function, with the values of the new ones.
    Parameters(Vec<String>),
}

/// The kinds of actions that the editor asks for. It can apply the only one that it gets when a file is saved.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    has_fixes: bool,
    has_extractions: bool,
    has_others: bool,
}

impl Wanted {
    /// Without any kind, all of them.
    pub fn new(only: Option<&[CodeActionKind]>) -> Self {
        // `refactor` also asks for `refactor.rewrite`.
        let has = |own: CodeActionKind| {
            let own = String::from(own);
            only.is_none_or(|only| {
                only.iter().any(|one| {
                    let rest = own.strip_prefix(&*String::from(one.clone()));
                    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
                })
            })
        };
        Self {
            has_fixes: has(CodeActionKind::QuickFix),
            has_extractions: has(CodeActionKind::RefactorExtract),
            has_others: has(CodeActionKind::RefactorRewrite),
        }
    }
}

impl Task {
    /// It changes nothing.
    fn is_question(&self) -> bool {
        matches!(
            self,
            Self::Answer(_)
                | Self::Detail(..)
                | Self::Targets(_)
                | Self::Tool(..)
                | Self::Outline(_)
                | Self::Count(..)
                | Self::Search(..)
        )
    }
}

impl Asked {
    /// The answer comes at once, whatever the project is: only a few files are looked at.
    fn is_short(&self) -> bool {
        matches!(
            self,
            Self::Definition
                | Self::Declaration
                | Self::Type
                | Self::Hover
                | Self::Highlights
                | Self::Renamable
                | Self::Outline
                | Self::Partner
                | Self::Needs
                | Self::Macro
        )
    }

    /// The editor asks it by itself, at each letter or each time that a file is opened: a message would be too much.
    pub fn is_quiet(&self) -> bool {
        matches!(
            self,
            Self::Completion { .. }
                | Self::Signature
                | Self::Highlights
                | Self::Fixes(..)
                | Self::Outline
                | Self::Dimmed
                | Self::Hints(_)
                | Self::Links
                | Self::Functions
        )
    }
}

/// A file that is open in the editor.
#[derive(Clone)]
struct Opened {
    /// How the editor names it.
    uri: Uri,
    text: Arc<Text>,
    /// The last text where nothing was half-written.
    finished: Arc<Text>,
    /// This text has to be read whole, even if it isn't finished.
    is_accepted: bool,
    /// What to read instead of the text, and the lines that are not in it: they hide the rest until they are finished.
    half: Option<(Arc<Text>, Range<usize>)>,
    /// For a header, the `#include`s that nothing needs, and the text where they are.
    useless: Option<(Arc<Text>, Vec<c_queries::Diagnostic>)>,
}

impl Opened {
    fn new(uri: Uri, text: Arc<Text>) -> Self {
        Self {
            uri,
            finished: text.clone(),
            is_accepted: false,
            text,
            half: None,
            useless: None,
        }
    }

    fn change(&mut self, text: Arc<Text>) {
        self.is_accepted &= self.text == text;
        self.text = text;
    }

    /// What the project has to read.
    fn read(&self) -> &Arc<Text> {
        self.half.as_ref().map_or(&self.text, |(text, _)| text)
    }

    /// Looks at what the user has written since the last time.
    fn check(&mut self, path: &str, project: &Project) {
        let (old, new) = (self.finished.bytes(), self.text.bytes());
        self.half = match c_queries::written(project, path, old, new) {
            Written::Finished => {
                self.finished = self.text.clone();
                None
            }
            Written::Half(half) if !self.is_accepted => {
                Some((Arc::new(Text::new(half.rest)), half.lines))
            }
            Written::Half(_) | Written::Open => None,
        };
    }
}

/// What was not known yet when the project was ready.
enum Later {
    Settled(Box<Settled>),
    /// The project was read again, with the build files and the texts of the editor at this moment.
    Read(
        io::Result<Box<c_project::Found>>,
        HashMap<String, Arc<Text>>,
    ),
}

/// What is known of the disk.
#[derive(Default)]
struct Disk {
    stamps: Stamps,
    /// The files that say how the project is built, and when to look at them.
    build: BuildFiles,
    next_look: Option<Instant>,
    /// They say something else now: the project has to be read again, but its answers are still good in the meantime.
    is_build_new: bool,
    /// What they say is the same, but not always on the same line.
    has_other_lines: bool,
    /// The files that are open and that are not in the project, even after looking for them.
    unknown: HashSet<String>,
    /// Its folders, when to look at them, and what their dates were just before now, since when.
    folders: Folders,
    next_dates: Option<Instant>,
    last: Option<(Dates, Instant)>,
    /// The builds whose files can be used: for the project, then for what another thread reads.
    leftovers: Leftovers,
    asked_leftovers: Leftovers,
    /// Another thread looks at the files.
    is_looking: bool,
    /// It is the one of this number: what the others find is too old.
    number: usize,
    /// They have to be looked at once more after that.
    is_asked_again: bool,
    /// The project can't follow a change without being read again: its answers could be wrong.
    is_behind: bool,
}

impl Disk {
    /// The files are looked at from now.
    fn start(&mut self) {
        self.number += 1;
    }

    /// Whether files were added, removed or replaced, and whoever does it is done.
    fn has_new_files(&mut self) -> bool {
        let start = Instant::now();
        if self.is_looking || self.next_dates.is_some_and(|next| start < next) {
            return false;
        }
        let now = self.folders.dates_now();
        let is_same = self.last.is_some_and(|(last, _)| last == now);
        if !is_same {
            self.last = Some((now, start));
        }
        // A build, or `git checkout`, changes them many times.
        let is_quiet = self.last.is_some_and(|(_, since)| since.elapsed() >= PAUSE);
        let has_other_dates = now != self.folders.dates();
        let is_new = has_other_dates && is_quiet && self.folders.have_changed(&self.stamps);
        // There can be thousands of folders: it must not cost anything when nothing happens.
        let pause = (start.elapsed() * 100).max(if has_other_dates { PAUSE } else { TICK });
        self.next_dates = Some(Instant::now() + pause);
        is_new
    }

    /// Whether something has changed how the project is built, such as `idf.py menuconfig`.
    fn has_new_build(&mut self, folder: &Path) -> bool {
        let start = Instant::now();
        if self.is_looking || self.next_look.is_some_and(|next| start < next) {
            return false;
        }
        let change = build_change(folder, &mut self.build);
        let is_new = change == BuildChange::Build;
        self.has_other_lines |= change == BuildChange::Comments;
        // There can be thousands of them: it must not cost anything when nothing happens.
        let pause = (start.elapsed() * 1000).max(BUILD_PAUSE);
        self.next_look = Some(Instant::now() + pause);
        self.is_build_new |= is_new;
        is_new
    }
}

/// What happened to some changes.
enum Update {
    Done,
    /// The project can't follow them. It is still the one of before.
    IsBehind,
    /// Something went wrong in the middle.
    IsBroken,
}

struct Renewal {
    /// See [`Disk::number`].
    number: usize,
    found: Result<Found, String>,
}

enum Found {
    /// Only the content of these files has changed.
    Code(Vec<String>, Stamps, Folders),
    /// The first part of a new reading, with the texts of the editor at this moment.
    More(Box<Prepared>, HashMap<String, Arc<Text>>),
}

/// What the configuration of the editor gives.
#[derive(Clone, Debug, Default)]
pub struct First {
    /// The build to select once the project is read.
    pub build: Option<String>,
    /// The folder of the index, or `none`.
    pub index: Option<String>,
    /// Another server answers for the same files: only what it can't say is shown.
    pub is_beside: bool,
    /// The longest time of each search of the errors, in seconds. 0 for no limit.
    pub error_limit: Option<f64>,
}

/// The build that is selected.
struct OneBuild {
    build: SelectedBuild,
    given: Arc<GivenBuild>,
    /// When its file was looked at.
    checked: Instant,
}

/// An editor that uses the project, with all that is only its own. The number 0 is for nobody.
struct Editor {
    number: usize,
    client: Arc<Client>,
    encoding: Encoding,
    /// The project was read once.
    has_started: bool,
    /// The user knows that the files stay as they are.
    has_said_no_style: bool,
    /// The build that the user looks at. Without it, all of them are there.
    selected: Option<OneBuild>,
    first: First,
    /// The settings of the style that are not followed are said once.
    has_said_style: bool,
    /// The files that are open in the editor.
    open: HashMap<String, Opened>,
    /// The open files whose errors have to be looked for again.
    unchecked: BTreeSet<String>,
    /// The functions whose uses are counted when no other question waits.
    uncounted: VecDeque<(RequestId, CodeLens)>,
    /// Something has changed since the editor asked for them.
    has_old_counts: bool,
    /// The headers whose `#include`s take too long to be looked at with the rest.
    unchecked_headers: BTreeSet<String>,
    /// Nothing has changed since a file was saved.
    is_saved: bool,
    /// The questions that wait until the project is read again.
    later: Mutex<Vec<Task>>,
    /// The project was read again since the build was selected.
    has_old_build: bool,
}

impl Editor {
    fn new(number: usize, client: Arc<Client>, encoding: Encoding, first: First) -> Self {
        Self {
            number,
            client,
            encoding,
            first,
            has_started: false,
            has_said_no_style: false,
            selected: None,
            has_said_style: false,
            open: HashMap::new(),
            unchecked: BTreeSet::new(),
            uncounted: VecDeque::new(),
            has_old_counts: false,
            unchecked_headers: BTreeSet::new(),
            is_saved: false,
            later: Mutex::default(),
            has_old_build: false,
        }
    }

    /// When every editor has left, the project waits for the next one. What is sent is lost.
    fn nobody() -> Self {
        let (connection, _) = Connection::memory();
        let client = Client::new(connection, Abilities::default());
        Self::new(0, Arc::new(client), Encoding::Utf8, First::default())
    }

    /// Something has to be done for it when no question waits.
    fn has_work(&self) -> bool {
        self.has_old_counts
            || !self.unchecked.is_empty()
            || !self.unchecked_headers.is_empty()
            || !self.uncounted.is_empty()
    }

    /// What it shows can be wrong now.
    fn show_again(&mut self) {
        self.unchecked.extend(self.open.keys().cloned());
        self.client.dim_again();
        self.client.hint_again();
        self.client.count_again();
    }
}

struct Owner {
    /// The one that asks now: the project has its texts.
    editor: Editor,
    others: Vec<Editor>,
    /// It waits for the next editor when the last one leaves.
    stays: bool,
    reading: Arc<Reading>,
    folder: PathBuf,
    /// What `letoscope.toml` says, and what it was the last time.
    settings: Settings,
    settings_file: Option<Stamp>,
    /// What is wrong in it since the start: there are no other settings to follow.
    wrong_settings: Option<String>,
    has_read_settings: bool,
    /// `None` when it can't be read.
    project: Option<Project>,
    /// `None` when it isn't known.
    system: Option<Headers>,
    /// What the build files say of each file.
    ways: Arc<Ways>,
    built: Option<Built>,
    /// The text that each file had when it was opened for the last time, even if it is closed since.
    before: HashMap<String, Arc<Text>>,
    /// What is on the disk for this project, out of its folder.
    index: Option<IndexFile>,
    /// Waits for it, when the project was read faster.
    late: Option<JoinHandle<Later>>,
    /// Whether the build files are being read: it can take a minute, so nothing waits for it in this thread.
    is_without_build: bool,
    /// The options of Kconfig, once something needs them.
    options: OnceLock<OptionIndex>,
    /// What the last questions have read.
    cache: Cache,
    /// When all of it was read.
    ready: Instant,
    /// The files that are open, or that were: what the project knows of them.
    known: HashMap<String, Arc<Text>>,
    /// Those that can be different from what the project knows.
    changed: BTreeSet<String>,
    /// The same, for those that an answer has read since then.
    stale: Mutex<BTreeSet<String>>,
    /// When the last message of an editor came.
    last: Instant,
    disk: Disk,
    /// To send tasks to itself, from another thread.
    tasks: Sender<Message>,
    inbox: Inbox,
}

/// The tasks that come.
struct Inbox {
    receiver: Mutex<Receiver<Message>>,
    /// Those that came while something long was done, and that wait for its end.
    waiting: Mutex<VecDeque<Message>>,
}

impl Inbox {
    fn receive(&self, pause: Duration) -> Result<Message, RecvTimeoutError> {
        if let Some(first) = self.waiting.lock().expect(NO_CRASH).pop_front() {
            return Ok(first);
        }
        self.receiver.lock().expect(NO_CRASH).recv_timeout(pause)
    }

    fn keep(&self, message: Message) {
        self.waiting.lock().expect(NO_CRASH).push_back(message);
    }

    fn has_waiting(&self) -> bool {
        !self.waiting.lock().expect(NO_CRASH).is_empty()
    }
}

impl Shared {
    /// Starts to read a project.
    pub fn start(folder: PathBuf, first: First, stays: bool) -> Self {
        let (tasks, receiver) = mpsc::channel();
        let reading = Arc::new(Reading::default());
        reading.is_on.store(true, Ordering::Relaxed);
        let mut editor = Editor::nobody();
        editor.first.index = first.index;
        let owner = Owner {
            editor,
            others: Vec::new(),
            stays,
            reading: reading.clone(),
            settings: Settings::default(),
            settings_file: None,
            wrong_settings: None,
            has_read_settings: false,
            folder,
            project: None,
            system: None,
            ways: Arc::default(),
            built: None,
            before: HashMap::new(),
            index: None,
            late: None,
            is_without_build: false,
            options: OnceLock::new(),
            cache: Cache::default(),
            ready: Instant::now(),
            known: HashMap::new(),
            changed: BTreeSet::new(),
            stale: Mutex::default(),
            last: Instant::now(),
            disk: Disk::default(),
            tasks: tasks.clone(),
            inbox: Inbox {
                receiver: Mutex::new(receiver),
                waiting: Mutex::default(),
            },
        };
        let thread = thread::Builder::new().stack_size(STACK);
        let started = thread.spawn(move || owner.run());
        started.expect("the computer has room for a thread");
        Self {
            tasks,
            reading,
            last: Arc::default(),
        }
    }

    /// One more editor for this project.
    pub fn join(&self, client: Arc<Client>, encoding: Encoding, first: First) -> Worker {
        let number = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let worker = Worker {
            number,
            shared: self.clone(),
        };
        let editor = Editor::new(number, client, encoding, first);
        worker.send(Task::Join(Box::new(editor)));
        worker
    }
}

impl Worker {
    /// How much of the project is read, out of 100. `None` when it is all there.
    pub fn percentage(&self) -> Option<usize> {
        let is_on = self.shared.reading.is_on.load(Ordering::Relaxed);
        is_on.then(|| self.shared.reading.percentage.load(Ordering::Relaxed))
    }

    fn send(&self, task: Task) {
        // It only stops with the server.
        let _ = self.shared.tasks.send((self.number, task));
    }

    /// A file is open in the editor, with this text now.
    pub fn open(&self, path: &str, uri: &Uri, text: Arc<Text>) {
        self.send(Task::Open(path.to_owned(), uri.clone(), text));
    }

    pub fn close(&self, path: &str) {
        self.send(Task::Close(path.to_owned()));
    }

    /// The file has the text of the editor on the disk now.
    pub fn save(&self, path: &str) {
        self.send(Task::Save(path.to_owned()));
    }

    pub fn ask(&self, question: Question) {
        self.send(Task::Answer(question));
    }

    pub fn search(&self, id: RequestId, typed: String) {
        self.send(Task::Search(id, typed));
    }

    pub fn select(&self, id: RequestId, name: Option<String>) {
        self.send(Task::Select(id, name));
    }

    pub fn detail(&self, id: RequestId, item: CompletionItem) {
        self.send(Task::Detail(id, Box::new(item)));
    }

    pub fn use_tool(&self, id: RequestId, call: own::ToolCall) {
        self.send(Task::Tool(id, call));
    }

    pub fn outline(&self, id: RequestId) {
        self.send(Task::Outline(id));
    }

    pub fn targets(&self, id: RequestId) {
        self.send(Task::Targets(id));
    }

    pub fn change_all(&self, id: RequestId, asked: own::WholeChange) {
        self.send(Task::ChangeAll(id, asked));
    }

    pub fn count(&self, id: RequestId, lens: CodeLens) {
        self.send(Task::Count(id, Box::new(lens)));
    }
}

impl Owner {
    fn run(mut self) {
        // The first editor sees how much is read.
        let first = self.inbox.receiver.get_mut().expect(NO_CRASH).recv().ok();
        match first {
            Some((_, Task::Join(editor))) => self.editor = *editor,
            Some(other) => self.inbox.keep(other),
            None => {}
        }
        self.read_settings();
        self.read();
        loop {
            self.read_settings();
            let message = self.inbox.receive(self.pause());
            let is_own = matches!(
                message,
                Ok((_, Task::Renewal(_) | Task::Settled | Task::Done))
            );
            let task = message.map(|(number, task)| {
                if !is_own && !matches!(task, Task::Join(_) | Task::Leave) {
                    self.turn_to(number);
                }
                (number, task)
            });
            if !is_own && task.is_ok() {
                self.last = Instant::now();
            }
            let (number, task) = match task {
                Ok((number, task)) => (number, Ok(task)),
                Err(error) => (0, Err(error)),
            };
            match task {
                Ok(Task::Open(path, uri, text)) => {
                    self.editor.is_saved = false;
                    self.open(path, uri, text);
                }
                Ok(Task::Close(path)) => {
                    if let Some(opened) = self.editor.open.remove(&path) {
                        self.editor.client.show_diagnostics(opened.uri, Vec::new());
                    }
                    // What was not saved is lost.
                    self.changed.insert(path);
                }
                // At each letter, the editor cancels what it has asked for the text before.
                Ok(Task::Answer(question)) if !self.editor.client.is_waiting(&question.id) => {}
                Ok(Task::Answer(question)) if is_elsewhere(&question.path) => {
                    self.answer_elsewhere(question);
                }
                Ok(Task::Answer(question)) => match question.asked {
                    Asked::Completion { is_after_character } => {
                        self.complete(question, is_after_character);
                    }
                    Asked::Signature => self.help(question),
                    Asked::Dimmed => self.dim(question),
                    Asked::Hints(range) => self.hint(question, range),
                    Asked::Links => self.link(question),
                    Asked::Functions => self.list_functions(question),
                    Asked::Format(range, cause) => self.format(question, range, cause),
                    _ => self.answer(question),
                },
                Ok(Task::Detail(id, item)) => self.detail(id, *item),
                Ok(Task::Count(id, lens)) => self.editor.uncounted.push_back((id, *lens)),
                Err(RecvTimeoutError::Timeout) if !self.editor.uncounted.is_empty() => {
                    self.count_next()
                }
                Ok(Task::Search(id, typed)) => self.search(id, &typed),
                Ok(Task::Select(id, name)) => self.select(id, name),
                Ok(Task::Targets(id)) => self.list_targets(id),
                Ok(Task::ChangeAll(id, asked)) => self.change_all(id, asked),
                Ok(Task::Tool(id, call)) => self.use_tool(id, call),
                Ok(Task::Outline(id)) => self.give_outline(id),
                Ok(Task::Save(path)) if is_elsewhere(&path) => {
                    self.options = OnceLock::new();
                    if !has_options(&path) {
                        self.changed.insert(path);
                    }
                }
                Ok(Task::Save(path)) => {
                    self.editor.is_saved = true;
                    self.accept(&path);
                    // Its text is the one that is known: nobody has to look at the disk for it.
                    if let Some(stamp) = self.disk.stamps.get_mut(&path) {
                        *stamp = Stamp::of(&self.folder.join(&path));
                    }
                    self.disk.unknown.remove(&path);
                    self.add(path);
                    // It is there for the others now.
                    for editor in &mut self.others {
                        editor.unchecked.extend(editor.open.keys().cloned());
                        editor.has_old_counts = true;
                    }
                }
                Ok(Task::Renewal(renewal)) => self.renew(*renewal),
                // It came after the end was seen.
                Ok(Task::Done) => continue,
                Ok(Task::Settled) => {
                    // An older reading can end after a new one.
                    if self.late.as_ref().is_some_and(JoinHandle::is_finished) {
                        self.settle();
                    }
                }
                Err(RecvTimeoutError::Timeout) if self.changed.is_empty() => {
                    // The functions are not the same, or they are used elsewhere.
                    if self.editor.unchecked.is_empty()
                        && std::mem::take(&mut self.editor.has_old_counts)
                    {
                        self.editor.client.count_again();
                    } else if !self.check_one() && !self.turn_to_another() {
                        self.read_old();
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.follow(),
                Ok(Task::Join(editor)) => self.join(*editor),
                Ok(Task::Leave) => {
                    self.leave(number);
                    if !self.stays && self.editor.number == 0 {
                        return;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.has_stale();
            self.follow_build();
            if self.disk.has_new_files() || self.disk.has_new_build(&self.folder) {
                self.look();
            }
            if std::mem::take(&mut self.disk.has_other_lines) {
                self.options = OnceLock::new();
            }
            if !self.is_renewed() {
                continue;
            }
            for editor in self.others.iter_mut().chain([&mut self.editor]) {
                for task in std::mem::take(editor.later.get_mut().expect(NO_CRASH)) {
                    let _ = self.tasks.send((editor.number, task));
                }
            }
        }
    }

    /// Follows `letoscope.toml`.
    fn read_settings(&mut self) {
        let path = self.folder.join(settings::FILE);
        let now = Stamp::of(&path);
        let is_first = !std::mem::replace(&mut self.has_read_settings, true);
        if now == self.settings_file {
            return;
        }
        self.settings_file = now;
        let text = fs::read_to_string(&path).unwrap_or_default();
        match Settings::read(&text) {
            Ok(settings) => {
                self.wrong_settings = None;
                if settings == self.settings {
                    return;
                }
                let has_same_folders = settings.include() == self.settings.include();
                self.settings = settings;
                // The first time, nothing is read yet.
                if !is_first && !has_same_folders {
                    self.disk.is_build_new = true;
                    self.look();
                }
                for editor in self.others.iter().chain([&self.editor]) {
                    editor.client.tell_format_on_save(self.formats_on_save());
                }
                self.check_all();
            }
            // The last ones stay.
            Err(error) => {
                for editor in self.others.iter().chain([&self.editor]) {
                    editor.client.say(MessageType::Warning, error.clone());
                }
                if is_first || self.wrong_settings.is_some() {
                    self.wrong_settings = Some(error);
                }
            }
        }
    }

    /// The folders of headers that the project gives in its settings.
    fn include(&self) -> Vec<PathBuf> {
        let folders = self.settings.include().iter();
        let folders = folders.map(|folder| match folder.strip_prefix("~/") {
            Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
            // A whole path stays as it is.
            None => self.folder.join(folder),
        });
        folders.collect()
    }

    /// The path in the project of a file that people didn't write there, and what to say of it.
    fn made(&self, path: &str) -> Option<(String, &'static str)> {
        if self.is_second(path) {
            return Some((
                path.to_owned(),
                "made by a build, or left out by a .gitignore",
            ));
        }
        let Headers(system) = self.system.as_ref()?;
        Some((system.folders.made(path)?, "made by the build"))
    }

    fn formats_on_save(&self) -> bool {
        self.settings
            .format
            .as_ref()
            .is_some_and(|format| format.on_save)
    }

    /// One more editor.
    fn join(&mut self, mut editor: Editor) {
        editor.client.tell_format_on_save(self.formats_on_save());
        if let Some(error) = &self.wrong_settings {
            editor.client.say(MessageType::Warning, error);
        }
        if let Some(project) = &self.project {
            // It waits for this.
            let progress = editor.client.start("reading the project");
            let count = project.files().count();
            progress.end(Some(format!(
                "{count} files, already read for another editor"
            )));
        }
        editor.has_old_build = true;
        let number = editor.number;
        self.others.push(editor);
        self.turn_to(number);
    }

    fn leave(&mut self, number: usize) {
        if self.editor.number != number {
            return self.others.retain(|editor| editor.number != number);
        }
        let next = self.others.pop().unwrap_or_else(Editor::nobody);
        self.replace_editor(next);
    }

    /// The next questions are the ones of this editor.
    fn turn_to(&mut self, number: usize) {
        let at = self
            .others
            .iter()
            .position(|editor| editor.number == number);
        if let Some(at) = at {
            let next = self.others.swap_remove(at);
            let last = self.replace_editor(next);
            if last.number != 0 {
                self.others.push(last);
            }
        }
    }

    /// Does what waits for an editor that doesn't ask anything. `false` when there is none.
    fn turn_to_another(&mut self) -> bool {
        let mut others = self.others.iter();
        let number = others
            .find(|editor| editor.has_work())
            .map(|editor| editor.number);
        if let Some(number) = number.filter(|_| self.late.is_none()) {
            self.turn_to(number);
        }
        number.is_some() && self.late.is_none()
    }

    /// Gives to the project the texts of another editor. Nothing is read again when nobody has a file that isn't saved.
    fn replace_editor(&mut self, next: Editor) -> Editor {
        let last = std::mem::replace(&mut self.editor, next);
        let own = &self.editor.open;
        for path in own.keys() {
            if self.known.get(path) != Some(own[path].read()) {
                self.changed.insert(path.clone());
            }
        }
        let left = last.open.keys().filter(|path| !own.contains_key(*path));
        for path in left {
            let is_on_disk = |known: &Arc<Text>| {
                let disk = fs::read(self.folder.join(path));
                disk.is_ok_and(|disk| disk == known.bytes())
            };
            if !self.known.get(path).is_some_and(is_on_disk) {
                self.changed.insert(path.clone());
            }
        }
        // It is not a change of what this editor shows.
        self.apply_changes();
        if std::mem::take(&mut self.editor.has_old_build) {
            self.select_again();
        }
        last
    }

    /// Nobody has the build that they selected in the new project, except the one that asks.
    fn forget_builds(&mut self) {
        for editor in &mut self.others {
            editor.has_old_build = true;
        }
    }

    /// The project isn't the same: each editor has to show it again.
    fn show_again(&mut self) {
        self.editor.show_again();
        for editor in &mut self.others {
            editor.show_again();
        }
    }

    /// Whether the project has all that is known to have changed on the disk.
    fn is_renewed(&self) -> bool {
        !self.disk.is_behind && !self.disk.is_looking
    }

    /// How long to wait for a message before doing something else.
    fn pause(&self) -> Duration {
        if !self.editor.uncounted.is_empty() {
            return Duration::ZERO;
        }
        let is_checked = self.editor.unchecked.is_empty()
            && self.editor.unchecked_headers.is_empty()
            && !self.others.iter().any(Editor::has_work);
        if !self.changed.is_empty() || !is_checked && self.last.elapsed() < PAUSE {
            return PAUSE;
        }
        if !is_checked && self.project.is_some() && self.late.is_none() {
            return Duration::ZERO;
        }
        self.pause_of_old().map_or(TICK, |left| left.min(TICK))
    }

    /// Looks for what is wrong in one of the open files, after a change. `false` when there is nothing to do.
    fn check_one(&mut self) -> bool {
        // Without Kbuild, something right could look wrong.
        let Some(project) = self.project.as_ref().filter(|_| self.late.is_none()) else {
            return false;
        };
        let next = self.editor.unchecked.pop_first().map(|path| (path, false));
        let next = next.or_else(|| Some((self.editor.unchecked_headers.pop_first()?, true)));
        let Some((path, is_long)) = next else {
            return false;
        };
        // It can be a header of the system, or a file that is closed since.
        let Some(opened) = self
            .editor
            .open
            .get(&path)
            .filter(|_| project.find_file(&path).is_some())
        else {
            return true;
        };
        let place = diagnostics::Place {
            uri: &opened.uri,
            text: &opened.text,
            encoding: self.editor.encoding,
        };
        let has_others = self.editor.client.abilities.has_other_places;
        let look = || {
            let found = self.wrong_in(project, &path, &opened.text);
            let useless = match self.is_agent() {
                true => Some(Vec::new()),
                false => {
                    let start = Instant::now();
                    let is_late = || !is_long && start.elapsed() > SHORT;
                    self.useless_in(project, &path, &opened.text, &found, &|| {
                        is_late() || self.inbox.has_waiting()
                    })
                }
            };
            (found, useless)
        };
        let (mut found, useless) = self.beside(look);
        if useless.is_none() {
            self.editor.unchecked_headers.insert(path.clone());
            // The rest is already shown.
            if is_long {
                return true;
            }
        }
        found.extend(useless.iter().flatten().cloned());
        self.settings.keep(&path, opened.text.bytes(), &mut found);
        let found = found.iter();
        let found = found.filter(|one| match (self.editor.first.is_beside, self.is_agent()) {
            (true, _) => is_only_ours(one.kind),
            // It would change good code.
            (_, true) => one.kind.is_error(),
            _ => true,
        });
        let found = found.map(|one| place.diagnostic(one, has_others));
        self.editor
            .client
            .show_diagnostics(opened.uri.clone(), found.collect());
        let text = opened.text.clone();
        if let Some(opened) = self.editor.open.get_mut(&path) {
            opened.useless = useless.map(|useless| (text, useless));
        }
        true
    }

    /// The text that a file had when it was opened. `None` when nobody has opened it.
    fn before(&self, path: &str) -> Option<&Arc<Text>> {
        self.before.get(path)
    }

    /// Whether another file that was opened had a name, and doesn't have it any more: what still uses it is wrong.
    fn is_gone(&self, path: &str, name: &str) -> bool {
        let is_letter = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
        let has = |text: &[u8]| {
            let mut words = text.split(|byte| !is_letter(byte));
            words.any(|word| word == name.as_bytes())
        };
        let mut others = self.before.iter();
        others.any(|(one, old)| {
            one != path
                && is_code(one)
                && has(old.bytes())
                && !self.text(one).is_some_and(|new| has(new.bytes()))
        })
    }

    /// The `#include`s of a header that nothing needs. `None` once `is_cancelled`.
    fn useless_in(
        &self,
        project: &Project,
        path: &str,
        text: &Text,
        found: &[c_queries::Diagnostic],
        is_cancelled: &dyn Fn() -> bool,
    ) -> Option<Vec<c_queries::Diagnostic>> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        let find = || c_queries::useless_in_header(&code, path, text.bytes(), found, is_cancelled);
        without_crash(|| Ok(find())).unwrap_or_else(|error| {
            eprintln!("letoscope: the includes of {path}: {error}");
            Some(Vec::new())
        })
    }

    /// A change in one file can make another one wrong.
    fn check_all(&mut self) {
        for editor in self.others.iter_mut().chain([&mut self.editor]) {
            editor.unchecked.extend(editor.open.keys().cloned());
        }
    }

    fn wrong_in(&self, project: &Project, path: &str, text: &Text) -> Vec<c_queries::Diagnostic> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        let is_gone = |name: &str| self.is_gone(path, name);
        let before = self.before(path).map(|text| c_queries::Before {
            text: text.bytes(),
            is_gone: &is_gone,
        });
        let limit = self.settings.error_limit(self.editor.first.error_limit);
        let find = || c_queries::diagnostics_within(&code, path, text.bytes(), before, limit);
        let found = without_crash(|| Ok(find()));
        found.unwrap_or_else(|error| {
            eprintln!("letoscope: errors of {path}: {error}");
            Vec::new()
        })
    }

    /// What can repair the errors around the cursor.
    fn fixes(&self, project: &Project, question: &Question, end: Position) -> Vec<CodeAction> {
        let Some(opened) = self.editor.open.get(&question.path) else {
            return Vec::new();
        };
        let text = &question.text;
        let place = diagnostics::Place {
            uri: &opened.uri,
            text,
            encoding: self.editor.encoding,
        };
        // All the line of the cursor.
        let start = text.position(question.offset, self.editor.encoding).line;
        let is_there = |one: &c_queries::Diagnostic| {
            let first = text.position(one.range.start, self.editor.encoding).line;
            (start..=end.line).contains(&first)
        };
        let found = self.wrong_in(project, &question.path, text).into_iter();
        // They are already on the screen.
        let useless = opened
            .useless
            .iter()
            .filter(|(shown, _)| Arc::ptr_eq(shown, text));
        let useless = useless.flat_map(|(_, list)| list.iter().cloned());
        let mut found: Vec<_> = found.chain(useless).filter(is_there).collect();
        self.settings.keep(&question.path, text.bytes(), &mut found);
        found
            .into_iter()
            .filter_map(|one| place.action(&one))
            .collect()
    }

    /// Writes the declaration of the function of this line, or its empty definition.
    fn write_half(&self, code: &Code, question: &Question) -> Option<CodeAction> {
        let half =
            c_queries::missing_half(code, &question.path, question.text.bytes(), question.offset)?;
        let place = half.at..half.at;
        let (edit, _) = self
            .edit(vec![(half.path, vec![(place, half.text)])])
            .ok()?;
        Some(CodeAction {
            title: half.title,
            kind: Some(CodeActionKind::RefactorRewrite),
            edit: Some(edit),
            ..CodeAction::default()
        })
    }

    fn write_cases(&self, code: &Code, question: &Question) -> Option<CodeAction> {
        let path = &question.path;
        let added = c_queries::missing_cases(code, path, question.text.bytes(), question.offset)?;
        let place = added.at..added.at;
        let edits = vec![(path.clone(), vec![(place, added.text)])];
        let (edit, _) = self.edit(edits).ok()?;
        Some(CodeAction {
            title: match added.count {
                1 => "add the missing `case`".to_owned(),
                count => format!("add the {count} missing `case`s"),
            },
            kind: Some(CodeActionKind::RefactorRewrite),
            edit: Some(edit),
            ..CodeAction::default()
        })
    }

    /// The small changes of the code at the cursor.
    fn rewrite(&self, code: &Code, question: &Question) -> Vec<CodeAction> {
        let (path, text) = (&question.path, question.text.bytes());
        let found = c_queries::rewrites(code, path, text, question.offset).into_iter();
        let actions = found.filter_map(|one| {
            let (edit, _) = self.edit(one.changes).ok()?;
            Some(CodeAction {
                title: one.title,
                kind: Some(CodeActionKind::RefactorRewrite),
                edit: Some(edit),
                ..CodeAction::default()
            })
        });
        actions.collect()
    }

    /// The time left before reading the files that contain a macro that has changed. `None` when there are none.
    fn pause_of_old(&self) -> Option<Duration> {
        let project = self.project.as_ref().filter(|_| !self.disk.is_behind)?;
        let pause = if self.editor.is_saved {
            PAUSE
        } else {
            LONG_PAUSE
        };
        let left = pause.saturating_sub(self.last.elapsed());
        (project.old_files().len() > 0).then_some(left)
    }

    /// Reads some of the files that contain a macro that has changed, those that are open first.
    fn read_old(&mut self) {
        let is_time = self.pause_of_old() == Some(Duration::ZERO);
        let Some(project) = self.project.as_ref().filter(|_| is_time) else {
            return;
        };
        let open = self
            .editor
            .open
            .keys()
            .filter_map(|path| project.find_file(path));
        let open: HashSet<FileId> = open.collect();
        let mut files: Vec<_> = project.old_files().collect();
        files.sort_by_key(|file| !open.contains(file));
        files.truncate(GROUP);
        self.read_again(&files);
    }

    /// Reads some files again after a change of a macro.
    fn read_again(&mut self, files: &[FileId]) {
        let Some(project) = self.project.as_mut().filter(|_| !files.is_empty()) else {
            return;
        };
        let open = &self.editor.open;
        let reader = Reader {
            open: &|path| Some(open.get(path)?.read().bytes().to_vec()),
            ..Reader::new(&self.folder)
        };
        let others = match without_crash(|| Ok(read_old(project, &reader, files))) {
            Ok(others) => others,
            Err(error) => {
                eprintln!("letoscope: {error}");
                return self.read();
            }
        };
        let paths = files.iter().map(|&file| project.file(file).path());
        self.cache.forget_all(project, paths);
        // Another program has changed them.
        let others = others.into_iter().map(|file| project.file(file).path());
        self.changed.extend(others.map(str::to_owned));
    }

    /// Reads the whole project, with the text of the files that are open.
    fn read(&mut self) {
        // The memory of the old one is needed.
        (self.project, self.system) = (None, None);
        self.cache = Cache::default();
        self.reading.percentage.store(0, Ordering::Relaxed);
        self.reading.is_on.store(true, Ordering::Relaxed);
        self.changed = BTreeSet::new();
        let start = Instant::now();
        let client = self.editor.client.clone();
        let progress = client.start("reading the project");
        self.disk.start();
        self.disk.is_looking = false;
        self.is_without_build = false;
        (self.disk.is_behind, self.disk.is_build_new) = (false, false);
        let open = self.texts();
        let index = match self.editor.first.index.as_deref() {
            Some("none") => None,
            Some(folder) => IndexFile::in_folder(Path::new(folder), &self.folder),
            None => IndexFile::of(&self.folder),
        };
        self.index = index.clone();
        let include = self.include();
        let leftovers = self.first_leftovers(index.as_ref());
        let reader = Reader {
            include: &include,
            leftovers: &leftovers,
            folder: &self.folder,
            open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
            progress: &|percentage| {
                self.reading.percentage.store(percentage, Ordering::Relaxed);
                progress.report(percentage);
            },
            patience: Some(PATIENCE),
        };
        let found = without_crash(|| match &index {
            Some(index) => read_with_index(&reader, Modes::default(), index),
            None => read_project(&reader, Modes::default()),
        });
        self.late = None;
        let done = match found {
            Ok(found) => {
                let project = found.project;
                let system = thread::scope(|scope| {
                    // The first question would wait for it.
                    scope.spawn(|| self.cache.prepare(&project));
                    read_system(&project, found.system)
                });
                (self.disk.stamps, self.disk.build) = (found.stamps, found.build);
                self.disk.folders = found.folders;
                let count = project.files().count();
                let is_long =
                    found.is_index_old || found.count >= INDEXED.max(count / INDEXED_PART);
                // It is not the whole truth yet.
                match index.filter(|_| is_long && found.unread.is_none()) {
                    Some(index) => index.save(&project, found.for_index, give_memory_back),
                    None => give_memory_back(),
                }
                let time = start.elapsed().as_secs_f32();
                let done = format!("{count} files in {time:.1} s");
                (self.project, self.system) = (Some(project), system);
                self.options = OnceLock::new();
                (self.ways, self.built) = (found.ways, found.built);
                self.late = None;
                let late = found.late;
                let late =
                    late.map(|late| self.wait_for(move || Later::Settled(Box::new(late.wait()))));
                let unread = found.unread;
                self.late = late.or_else(|| Some(self.read_build(unread?, &open, &leftovers)));
                self.select_again();
                Some(done)
            }
            Err(error) => {
                let message = format!("the project can't be read: {error}");
                self.editor.client.say(MessageType::Error, message);
                None
            }
        };
        self.disk.leftovers = leftovers;
        self.known = open;
        self.ready = Instant::now();
        self.reading.is_on.store(false, Ordering::Relaxed);
        // The editor can ask as soon as it knows it.
        progress.end(done);
        // What was asked in the meantime had no answer.
        self.forget_builds();
        self.show_again();
    }

    fn wait_for(&self, work: impl FnOnce() -> Later + Send + 'static) -> JoinHandle<Later> {
        let tasks = self.tasks.clone();
        let thread = thread::Builder::new().stack_size(STACK).spawn(move || {
            let later = work();
            // Nobody listens when the server stops.
            let _ = tasks.send((0, Task::Settled));
            later
        });
        thread.expect("the computer has room for a thread")
    }

    /// Waits for the build files, when the project was read without them.
    fn read_build(
        &mut self,
        unread: UnreadBuild,
        open: &HashMap<String, Arc<Text>>,
        leftovers: &Leftovers,
    ) -> JoinHandle<Later> {
        // What changes on the disk is read after that.
        self.disk.is_looking = true;
        self.is_without_build = true;
        let (folder, include) = (self.folder.clone(), self.include());
        let (open, leftovers) = (open.clone(), leftovers.clone());
        let client = self.editor.client.clone();
        self.wait_for(move || {
            let progress = client.start("reading the build files");
            let reader = Reader {
                include: &include,
                leftovers: &leftovers,
                open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
                ..Reader::new(&folder)
            };
            // The first project is not used again: it has to answer in the meantime.
            let found = without_crash(|| {
                let prepared = unread.prepare(&reader, Modes::default())?;
                prepared.finish(&reader, Old::Nothing)
            });
            progress.end(None);
            Later::Read(found.map(Box::new), open)
        })
    }

    /// Takes the project that was read again with the build files.
    fn take_build(
        &mut self,
        found: io::Result<Box<c_project::Found>>,
        open: HashMap<String, Arc<Text>>,
    ) {
        self.disk.is_looking = false;
        match found {
            Ok(mut found) => {
                let others = std::mem::take(&mut found.for_index);
                if let Some(index) = self.index.clone() {
                    index.save(&found.project, others, give_memory_back);
                }
                let first = self.project.take();
                // It is long for a huge project, and nobody has to wait for it.
                let _ = thread::Builder::new().spawn(move || drop(first));
                self.take(*found, open);
            }
            Err(error) => {
                eprintln!("letoscope: the build files can't be read: {error}");
                self.check_all();
            }
        }
        if std::mem::take(&mut self.disk.is_asked_again) {
            self.look();
        }
        self.follow_leftovers();
    }

    /// Whether the build files are still being read, for the first time.
    fn waits_for_build(&self) -> bool {
        let late = self.late.as_ref();
        self.is_without_build && late.is_some_and(|late| !late.is_finished())
    }

    /// Gives to the project what the build files say, and waits for it if needed.
    fn settle(&mut self) {
        let Some(late) = self.late.take() else {
            return;
        };
        self.is_without_build = false;
        let settled = match late.join() {
            Ok(Later::Settled(settled)) => settled,
            Ok(Later::Read(found, open)) => return self.take_build(found, open),
            Err(_) => {
                eprintln!("letoscope: a mistake while reading the build files");
                return;
            }
        };
        let Some(project) = &mut self.project else {
            return;
        };
        let applied = settled.apply(project);
        (self.built, self.disk.build) = (applied.built, applied.files);
        if let Some(ways) = applied.ways {
            self.ways = ways;
            self.options = OnceLock::new();
        }
        // A compiler that was installed since the last time.
        let is_other = |folders: &SystemFolders| {
            let known = self.system.as_ref();
            known.is_some_and(|Headers(system)| system.folders != *folders)
        };
        if let Some(folders) = applied.system.filter(is_other) {
            self.system = read_system(project, folders);
        }
        self.cache = Cache::default();
        self.cache.prepare(project);
        give_memory_back();
        self.select_again();
        self.forget_builds();
        self.show_again();
    }

    fn open(&mut self, path: String, uri: Uri, text: Arc<Text>) {
        self.editor.unchecked.insert(path.clone());
        // Most files are the same as on the disk when they are opened.
        let project = self.project.as_ref();
        if project.is_some_and(|project| has_text(project, &path, &text)) {
            self.known.insert(path.clone(), text.clone());
        } else {
            self.changed.insert(path.clone());
        }
        match self.editor.open.get_mut(&path) {
            Some(opened) => opened.change(text),
            None => {
                self.before.insert(path.clone(), text.clone());
                self.editor
                    .open
                    .insert(path.clone(), Opened::new(uri, text));
            }
        }
        self.add(path);
    }

    /// Reads the whole text of a file, even if it isn't finished.
    fn accept(&mut self, path: &str) {
        let Some(opened) = self.editor.open.get_mut(path) else {
            return;
        };
        opened.is_accepted = true;
        if opened.half.is_some() {
            self.changed.insert(path.to_owned());
        }
    }

    /// The texts of the editor, as the project has to read them.
    fn texts(&self) -> HashMap<String, Arc<Text>> {
        let open = self.editor.open.iter();
        let texts = open.map(|(path, opened)| (path.clone(), opened.read().clone()));
        texts.collect()
    }

    /// Reads a C file that the user writes at once, when it is new on the disk.
    fn add(&mut self, path: String) {
        let is_known = |project: &Project| project.find_file(&path).is_some();
        if is_code(&path)
            && !path.starts_with('/')
            && !self.disk.unknown.contains(&path)
            && !self.project.as_ref().is_none_or(is_known)
            && self.folder.join(&path).is_file()
        {
            // Once is enough: it can be in a copy of the project, for example.
            self.disk.unknown.insert(path);
            self.look();
        }
    }

    /// Looks at the disk on another thread, and maybe reads what has changed there. The project can still answer.
    fn look(&mut self) {
        if self.disk.is_looking {
            self.disk.is_asked_again = true;
            return;
        }
        self.disk.start();
        self.disk.is_looking = true;
        self.check_all();
        let number = self.disk.number;
        let (folder, open) = (self.folder.clone(), self.texts());
        let stamps = self.disk.stamps.clone();
        let second = self.project.as_ref();
        let second = second.map(|project| project.macros().headers().second().clone());
        let second = second.unwrap_or_default();
        let (mut build, known) = (self.disk.build.clone(), self.known.clone());
        let (client, tasks) = (self.editor.client.clone(), self.tasks.clone());
        let needs_all = self.disk.is_behind || self.disk.is_build_new;
        let include = self.include();
        let leftovers = self.leftovers();
        self.disk.asked_leftovers = leftovers.clone();
        let work = move || {
            // Its text is already in the project.
            let is_known = |path: &str| {
                let known = known.get(path);
                known.is_some_and(|known| {
                    fs::read(folder.join(path)).is_ok_and(|now| now == known.bytes())
                })
            };
            let reader = Reader {
                include: &include,
                leftovers: &leftovers,
                open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
                ..Reader::new(&folder)
            };
            let found = difference(&reader, (&stamps, &second), &mut build, is_known);
            let found = found.map_err(|error| error.to_string())?;
            if let (Difference::Code(paths), stamps, folders) = found
                && !needs_all
            {
                return Ok(Found::Code(paths, stamps, folders));
            }
            let progress = client.start("reading what has changed");
            let prepared = Prepared::read(&reader, Modes::default()).map(Prepared::wait);
            progress.end(None);
            let prepared = prepared.map_err(|error| error.to_string())?;
            Ok(Found::More(Box::new(prepared), open))
        };
        let thread = thread::Builder::new().stack_size(STACK).spawn(move || {
            let found = catch_unwind(AssertUnwindSafe(work));
            let found = found.unwrap_or_else(|_| Err("a mistake in letoscope".into()));
            // Nobody listens when the server stops.
            let renewal = Renewal { number, found };
            let _ = tasks.send((0, Task::Renewal(Box::new(renewal))));
        });
        thread.expect("the computer has room for a thread");
    }

    /// Takes what another thread found on the disk.
    fn renew(&mut self, renewal: Renewal) {
        if renewal.number != self.disk.number {
            return;
        }
        self.disk.is_looking = false;
        match renewal.found {
            Ok(Found::Code(paths, stamps, folders)) => {
                (self.disk.stamps, self.disk.folders) = (stamps, folders);
                self.options = OnceLock::new();
                let others = paths
                    .into_iter()
                    .filter(|path| !self.editor.open.contains_key(path));
                self.changed.extend(others);
            }
            Ok(Found::More(prepared, open)) => {
                self.disk.leftovers = self.disk.asked_leftovers.clone();
                self.replace(*prepared, open);
            }
            Err(error) => {
                self.disk.leftovers = self.disk.asked_leftovers.clone();
                eprintln!("letoscope: the changes of the disk can't be read: {error}");
                // It would be the same at once.
                self.disk.next_dates = Some(Instant::now() + LONGEST_WAIT);
                if self.disk.is_behind {
                    self.read();
                }
            }
        }
        if std::mem::take(&mut self.disk.is_asked_again) {
            self.look();
        }
        // Another build was selected in the meantime.
        self.follow_leftovers();
    }

    /// Replaces the project by a new version. `open` are the texts of the editor that it has.
    fn replace(&mut self, prepared: Prepared, open: HashMap<String, Arc<Text>>) {
        let reader = Reader {
            open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
            ..Reader::new(&self.folder)
        };
        let old = self.project.take();
        let old = old.map_or(Old::Nothing, |old| Old::Project(old.into()));
        let found = match without_crash(|| prepared.finish(&reader, old)) {
            Ok(found) => found,
            Err(error) => {
                eprintln!("letoscope: the changes of the disk: {error}");
                return self.read();
            }
        };
        self.take(found, open);
    }

    /// Takes a new version of the project.
    fn take(&mut self, found: c_project::Found, open: HashMap<String, Arc<Text>>) {
        let is_right = |Headers(system): &Headers| {
            system.folders == found.system && !system.needs_other(&found.project)
        };
        if !self.system.as_ref().is_some_and(is_right) {
            self.system = read_system(&found.project, found.system);
        }
        self.cache = Cache::default();
        self.cache.prepare(&found.project);
        give_memory_back();
        self.project = Some(found.project);
        self.options = OnceLock::new();
        (self.ways, self.built) = (found.ways, found.built);
        self.select_again();
        self.forget_builds();
        (self.disk.stamps, self.disk.build) = (found.stamps, found.build);
        self.disk.folders = found.folders;
        (self.disk.is_behind, self.disk.is_build_new) = (false, false);
        // What was typed in the meantime.
        let is_newer = |(path, opened): &(&String, &Opened)| open.get(*path) != Some(opened.read());
        let newer = self.editor.open.iter().filter(is_newer);
        self.changed.extend(newer.map(|(path, _)| path.clone()));
        let closed = open
            .keys()
            .filter(|path| !self.editor.open.contains_key(*path));
        self.changed.extend(closed.cloned());
        self.known = open;
        self.check_all();
    }

    /// The builds whose files can be used. With several editors, those of all of them.
    fn leftovers(&self) -> Leftovers {
        let editors = iter::once(&self.editor).chain(&self.others);
        let editors = editors.filter(|editor| editor.number != 0);
        let all = editors.map(|editor| match &editor.selected {
            Some(one) => Leftovers::of_build(&self.folder, &one.build.name),
            None => Leftovers::ALL,
        });
        all.reduce(Leftovers::and).unwrap_or_default()
    }

    /// The same before the first reading: the build is selected after it.
    fn first_leftovers(&self, index: Option<&IndexFile>) -> Leftovers {
        let editor = &self.editor;
        if editor.selected.is_some() || editor.has_started || !self.others.is_empty() {
            return self.leftovers();
        }
        let last = || {
            let index = index.filter(|_| !self.is_agent());
            index.and_then(IndexFile::selected_build)
        };
        let name = editor.first.build.clone().or_else(last);
        name.map_or(Leftovers::ALL, |name| {
            Leftovers::of_build(&self.folder, &name)
        })
    }

    /// Reads the project again when a build is selected and the files of another one have said something. The old answers are
    /// there in the meantime.
    fn follow_leftovers(&mut self) {
        // What is being read is looked at once it is there.
        if self.disk.is_looking || self.project.is_none() || self.late.is_some() {
            return;
        }
        let left = &self.ways.left;
        if left.builds.is_empty() && left.choice.is_none() {
            return;
        }
        let wanted = self.leftovers();
        let now = &self.disk.leftovers;
        let is_other = |build: &String| wanted.has(build) != now.has(build);
        // `BOARD=uno`, when the Makefiles are read for one board at a time.
        let choice = left.choice.as_deref();
        let is_chosen = choice.is_some_and(|name| wanted.value(name) != now.value(name));
        if is_chosen || left.builds.iter().any(is_other) {
            self.disk.is_build_new = true;
            self.look();
        }
    }

    /// Whether an answer has read files that are not the ones that the project knows anymore: another program has changed
    /// them. They are then among the changes.
    fn has_stale(&mut self) -> bool {
        let stale = self.stale.get_mut().expect(NO_CRASH);
        let has_some = !stale.is_empty();
        self.changed.append(stale);
        has_some
    }

    /// Takes the changes of the files into account, or starts to read what they need.
    fn follow(&mut self) {
        if !self.changed.is_empty() {
            let open = self.editor.open.keys().cloned();
            self.editor.unchecked.extend(open);
            self.editor.has_old_counts = true;
        }
        self.apply_changes();
    }

    fn apply_changes(&mut self) {
        match self.update() {
            Update::Done => {}
            Update::IsBehind => {
                self.disk.is_behind = true;
                self.look();
            }
            Update::IsBroken => self.read(),
        }
    }

    fn update(&mut self) -> Update {
        let changed = std::mem::take(&mut self.changed);
        let Some(project) = &mut self.project else {
            return Update::Done;
        };
        for path in &changed {
            if let Some(opened) = self.editor.open.get_mut(path) {
                opened.check(path, project);
            }
        }
        let open = &self.editor.open;
        let reader = Reader {
            open: &|path| Some(open.get(path)?.read().bytes().to_vec()),
            ..Reader::new(&self.folder)
        };
        let mut needs_more = false;
        for path in changed {
            if project.find_file(&path).is_none() {
                continue;
            }
            let text = match open.get(&path) {
                Some(opened) => opened.read().clone(),
                None => match fs::read(self.folder.join(&path)) {
                    Ok(bytes) => Arc::new(Text::new(bytes)),
                    Err(_) => return Update::IsBehind,
                },
            };
            if has_text(project, &path, &text) {
                self.known.insert(path, text);
                continue;
            }
            match without_crash(|| update(project, &reader, &path)) {
                Ok(Some(count)) => {
                    let system = self.system.as_ref();
                    needs_more |=
                        system.is_some_and(|Headers(system)| system.needs_more(project, &path));
                    // Another file can include it, even a `.c`.
                    if count == 1 && is_unit(&path) {
                        self.cache.forget(project, &path);
                    } else {
                        self.cache.clear();
                    }
                    self.known.insert(path, text);
                }
                Ok(None) => return Update::IsBehind,
                Err(error) => {
                    eprintln!("letoscope: {path}: {error}");
                    return Update::IsBroken;
                }
            }
        }
        if let Some(Headers(system)) = self.system.as_ref().filter(|_| needs_more) {
            // The old one is still good for the rest.
            match without_crash(|| system.read_again(project)) {
                Ok(system) => {
                    self.system = Some(Headers(system));
                    self.cache.clear();
                }
                Err(error) => eprintln!("letoscope: the headers of the system: {error}"),
            }
        }
        Update::Done
    }

    fn answer(&mut self, mut question: Question) {
        if !self.editor.client.is_waiting(&question.id) {
            return;
        }
        let needs_build = matches!(question.asked, Asked::Rename(_) | Asked::Needs);
        if self.waits_for_build() {
            // An agent waits for the end below.
            if needs_build && !self.is_agent() {
                return self.give_up(question, NO_BUILD_YET);
            }
        } else if needs_build || self.is_agent() || self.editor.selected.is_some() {
            self.settle();
        }
        /// Another program can change files all the time.
        const MOST: usize = 3;
        self.follow();
        // What is not finished has to be read when the question is about it.
        let opened = self.editor.open.get(&question.path);
        let half = opened.and_then(|opened| opened.half.as_ref());
        match half {
            Some((_, lines)) if lines.contains(&question.offset) => {
                // This one comes by itself, when the cursor stops for a moment while the line is being written.
                if matches!(question.asked, Asked::Highlights) {
                    return self.editor.client.answer(question.id, None::<()>);
                }
                self.accept(&question.path);
            }
            Some((text, _)) => question.text = text.clone(),
            None => {}
        }
        if matches!(question.asked, Asked::Rename(_)) {
            let half = self
                .editor
                .open
                .iter()
                .filter(|(_, opened)| opened.half.is_some());
            let half: Vec<String> = half.map(|(path, _)| path.clone()).collect();
            half.iter().for_each(|path| self.accept(path));
        }
        for _ in 0..MOST {
            self.follow();
            if self.is_agent() && !self.is_renewed() {
                return self.wait_with(Task::Answer(question));
            }
            if self.disk.is_behind {
                let message = "the project is read again after a change: ask again soon";
                return self.give_up(question, message);
            }
            // The editor jumps when the answer comes, whatever the user does then: it can't come late.
            let is_late = question.since < self.ready || question.since.elapsed() > TOO_LATE;
            if is_late && !question.asked.is_quiet() && !self.is_agent() {
                let message = "it was busy with something long: ask again";
                return self.give_up(question, message);
            }
            let is_complete = self.read_needed(&question);
            if !self.changed.is_empty() {
                continue;
            }
            let reply = match question.asked.is_short() {
                true => self.whole_reply(&question),
                false => {
                    // With thousands of places, sending them takes a long time too.
                    let work = || {
                        let reply = self.whole_reply(&question);
                        let is_quiet = question.asked.is_quiet();
                        let has_stale = !self.stale.lock().expect(NO_CRASH).is_empty();
                        let is_nothing = reply.as_ref().is_ok_and(Reply::is_nothing);
                        if is_quiet || has_stale || is_nothing {
                            return Some(reply);
                        }
                        let reply = reply.map(|reply| self.with_old(reply, &question, is_complete));
                        self.send(question.id.clone(), reply);
                        None
                    };
                    match self.beside(work) {
                        Some(reply) => reply,
                        None => return,
                    }
                }
            };
            if question.asked.is_quiet() && !self.is_agent() {
                let reply = reply.unwrap_or_else(|error| {
                    eprintln!("letoscope: {}: {error}", question.path);
                    Reply::new(None::<()>)
                });
                return self.editor.client.answer(question.id, reply.result);
            }
            if reply.as_ref().is_ok_and(Reply::is_nothing) && self.read_rest() {
                continue;
            }
            if !self.has_stale() {
                let reply = reply.map(|reply| self.with_old(reply, &question, is_complete));
                return self.send(question.id, reply);
            }
        }
        let message = "the files change while they are read: ask again";
        self.give_up(question, message);
    }

    fn whole_reply(&self, question: &Question) -> io::Result<Reply> {
        let reply = self.reply(question);
        match question.is_described && !matches!(question.asked, Asked::Callers(_)) {
            true => reply.map(|reply| self.described(reply)),
            false => reply,
        }
    }

    /// Does something long in another thread. In the meantime, the questions that need nothing else are answered, and the others wait for
    /// the end: nothing changes in the project before.
    fn beside<T: Send>(&self, work: impl FnOnce() -> T + Send) -> T {
        thread::scope(|scope| {
            let thread = thread::Builder::new().stack_size(STACK);
            let worker = thread.spawn_scoped(scope, || {
                let found = work();
                let _ = self.tasks.send((self.editor.number, Task::Done));
                found
            });
            let worker = worker.expect("the computer has room for a thread");
            // A change that waits: the questions after it are about something else.
            let mut has_change = false;
            let mut give = |(number, task): Message| {
                if let Some(task) = self.serve(task, number == self.editor.number, has_change) {
                    has_change |= !task.is_question();
                    self.inbox.keep((number, task));
                }
            };
            // Those that waited for the end of something else.
            let first = std::mem::take(&mut *self.inbox.waiting.lock().expect(NO_CRASH));
            first.into_iter().for_each(&mut give);
            while !worker.is_finished() {
                let receiver = self.inbox.receiver.lock().expect(NO_CRASH);
                let message = receiver.recv_timeout(TICK);
                drop(receiver);
                match message {
                    Ok((_, Task::Done)) | Err(RecvTimeoutError::Timeout) => {}
                    Ok(message) => give(message),
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            match worker.join() {
                Ok(found) => found,
                Err(crash) => std::panic::resume_unwind(crash),
            }
        })
    }

    /// Answers a question while something long is done. Gives it back when it has to wait.
    fn serve(&self, task: Task, is_ours: bool, has_change: bool) -> Option<Task> {
        if !is_ours {
            return Some(task);
        }
        match task {
            // It is already cancelled.
            Task::Answer(question) if !self.editor.client.is_waiting(&question.id) => None,
            Task::Answer(question) if is_elsewhere(&question.path) => Some(Task::Answer(question)),
            // Their text comes with them: this is asked at each letter.
            Task::Answer(question) => {
                match question.asked {
                    Asked::Completion { is_after_character } => {
                        self.complete(question, is_after_character);
                    }
                    Asked::Signature => self.help(question),
                    Asked::Dimmed => self.dim(question),
                    Asked::Hints(range) => self.hint(question, range),
                    Asked::Links => self.link(question),
                    _ => return self.answer_now(question, has_change).map(Task::Answer),
                }
                None
            }
            Task::Detail(id, item) if !has_change => {
                self.detail(id, *item);
                None
            }
            _ => Some(task),
        }
    }

    /// Answers a short question, when the project already has all that it needs.
    fn answer_now(&self, question: Question, has_change: bool) -> Option<Question> {
        let opened = self.editor.open.get(&question.path);
        // It is about what Kbuild says.
        let needs_build = matches!(question.asked, Asked::Needs) || self.editor.selected.is_some();
        let is_known = !has_change
            && !(needs_build && self.late.is_some())
            && self.changed.is_empty()
            && self.is_renewed()
            && !self.is_agent()
            && opened.is_none_or(|opened| opened.half.is_none())
            && self.project.as_ref().is_some_and(|project| {
                let text = question.text.bytes();
                c_queries::needed(project, &question.path, text, question.offset).is_empty()
            });
        if !question.asked.is_short() || !is_known {
            return Some(question);
        }
        let reply = self.whole_reply(&question);
        // A file has changed on the disk, or the answer is in a file that has to be read again.
        let has_old = || {
            self.project
                .iter()
                .any(|one| one.old_files().next().is_some())
        };
        let is_nothing = reply.as_ref().is_ok_and(Reply::is_nothing);
        if !self.stale.lock().expect(NO_CRASH).is_empty() || is_nothing && has_old() {
            return Some(question);
        }
        if question.asked.is_quiet() {
            let reply = reply.unwrap_or_else(|error| {
                eprintln!("letoscope: {}: {error}", question.path);
                Reply::new(None::<()>)
            });
            self.editor.client.answer(question.id, reply.result);
            return None;
        }
        let reply = reply.map(|reply| self.with_old(reply, &question, true));
        self.send(question.id, reply);
        None
    }

    /// It can wait: see [`crate::client::Abilities`].
    fn is_agent(&self) -> bool {
        self.editor.client.abilities.is_agent
    }

    /// Keeps a question until the project is read again.
    fn wait_with(&mut self, task: Task) {
        self.editor.later.get_mut().expect(NO_CRASH).push(task);
    }

    /// The most files that a question can read again.
    fn most_needed(&self) -> usize {
        if self.is_agent() {
            usize::MAX
        } else {
            MOST_NEEDED
        }
    }

    /// Reads the files that contain a macro that has changed, when a question needs them. `false` when there are too many.
    fn read_needed(&mut self, question: &Question) -> bool {
        let Some(project) = &self.project else {
            return true;
        };
        let text = question.text.bytes();
        let mut files = c_queries::needed(project, &question.path, text, question.offset);
        if matches!(question.asked, Asked::Highlights) {
            files.retain(|file| project.file(*file).path() == question.path);
        }
        // Nothing can be forgotten.
        let is_change = matches!(question.asked, Asked::Rename(_));
        let most = if is_change {
            usize::MAX
        } else {
            self.most_needed()
        };
        self.read_again(&files[..files.len().min(most)]);
        files.len() <= most
    }

    /// Reads all the files that contain a macro that has changed, when nothing was found: one of them can make a name that
    /// is written nowhere. `false` when there are none, or too many.
    fn read_rest(&mut self) -> bool {
        let files = self.project.iter().flat_map(Project::old_files);
        let most = self.most_needed();
        let files: Vec<_> = files.take(most.saturating_add(1)).collect();
        let can_be_read = (1..=most).contains(&files.len());
        if can_be_read {
            self.read_again(&files);
        }
        can_be_read
    }

    /// Says when some files that the answer needs are still the ones of before.
    fn with_old(&self, reply: Reply, question: &Question, is_complete: bool) -> Reply {
        let is_list = matches!(question.asked, Asked::Uses { .. } | Asked::Callers(_));
        let is_right = !reply.is_nothing() && (is_complete || !is_list);
        let count = self.project.iter().flat_map(Project::old_files).count();
        if is_right || count == 0 {
            return reply;
        }
        let message = "are still being read again after the change of a macro: ask again soon";
        reply.with(Some(format!("{count} files {message}")))
    }

    fn send(&self, id: RequestId, reply: io::Result<Reply>) {
        // Nothing is said when the editor cancelled it.
        if !self.editor.client.is_waiting(&id) {
            return;
        }
        match reply {
            Ok(Reply {
                refusal: Some(reason),
                ..
            }) => self
                .editor
                .client
                .fail(id, ErrorCode::RequestFailed, reason),
            Ok(Reply {
                message: Some((kind, message)),
                choice: None,
                result: Value::Null,
                ..
            }) => self.editor.client.refuse(id, kind, message),
            // The message is after the answer, or the editor hides it with its own one.
            Ok(reply) => {
                match reply.choice {
                    Some(choice) => self.editor.client.offer(id, choice),
                    None => {
                        let places = reply.result.as_array().map_or(0, Vec::len);
                        self.editor.client.give(id, reply.result);
                        if places > MANY_PLACES {
                            give_memory_back();
                        }
                    }
                }
                if let Some((kind, message)) = reply.message {
                    self.editor.client.say(kind, message);
                }
            }
            Err(error) => {
                self.editor
                    .client
                    .fail(id, ErrorCode::InternalError, &error);
                let message = format!("no answer, because of a mistake in letoscope: {error}");
                self.editor.client.say(MessageType::Error, message);
            }
        }
    }

    fn reply(&self, question: &Question) -> io::Result<Reply> {
        let Some(project) = &self.project else {
            let message = "the project could not be read";
            return Ok(Reply::nothing(MessageType::Error, message));
        };
        let path = &question.path;
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        if !code.has_file(path) && self.disk.is_looking {
            let message = format!("{path} is new, and is still being read: ask again soon");
            return Ok(Reply::nothing(MessageType::Info, message));
        }
        if !code.has_file(path) {
            let help = if path.starts_with('/') {
                "nor a header that it needs from the system"
            } else {
                "yet: it has to be saved"
            };
            let message = format!("{path} is not a file of the project, {help}");
            return Ok(Reply::nothing(MessageType::Warning, message));
        }
        if path.starts_with('/') && self.text(path).is_none_or(|text| text != question.text) {
            let message = "the changes in a header of the system are not followed";
            return Ok(Reply::nothing(MessageType::Warning, message));
        }
        without_crash(|| match question.asked {
            Asked::Definition => Ok(self.define(&code, question)),
            Asked::Hover => Ok(self.describe(&code, question)),
            Asked::Completion { is_after_character } => {
                Ok(Reply::new(self.propose(question, is_after_character)))
            }
            Asked::Uses { with_declarations } => self.find_uses(&code, question, with_declarations),
            Asked::Signature => Ok(Reply::new(self.signatures(question))),
            Asked::Highlights => {
                let text = &question.text;
                let found = c_queries::highlights(&code, path, text.bytes(), question.offset);
                let found = found.iter().map(|one| lsp::DocumentHighlight {
                    range: text.range(&one.word, self.editor.encoding),
                    kind: one.access.map(|access| match access {
                        c_queries::Access::Read => lsp::DocumentHighlightKind::Read,
                        c_queries::Access::Write => lsp::DocumentHighlightKind::Write,
                    }),
                });
                Ok(Reply::new(found.collect::<Vec<_>>()))
            }
            Asked::Renamable
                if options::option_at(question.text.bytes(), question.offset).is_some() =>
            {
                let word = c_queries::word_around(question.text.bytes(), question.offset);
                Ok(Reply::new(word.map(|word| {
                    question.text.range(&word, self.editor.encoding)
                })))
            }
            Asked::Renamable => {
                let text = &question.text;
                let found = c_queries::renamable(&code, path, text.bytes(), question.offset);
                Ok(match found {
                    Ok(word) => Reply::new(text.range(&word, self.editor.encoding)),
                    Err(reason) => Reply::refused(reason),
                })
            }
            Asked::Rename(ref name) => self.rename(&code, question, name),
            Asked::Fixes(end, wanted) => {
                let mut found = match wanted.has_fixes {
                    true => self.fixes(project, question, end),
                    false => Vec::new(),
                };
                if wanted.has_extractions {
                    found.extend(self.offer_extractions(&code, question, end));
                }
                if wanted.has_others {
                    found.extend(self.write_half(&code, question));
                    found.extend(self.write_cases(&code, question));
                    found.extend(self.offer_parameters(&code, question));
                    found.extend(self.offer_move(&code, question));
                    found.extend(self.offer_settling(question));
                    found.extend(self.rewrite(&code, question));
                }
                Ok(Reply::new(found))
            }
            Asked::Needs => Ok(self.explain(&code, question)),
            Asked::Dimmed
            | Asked::Hints(_)
            | Asked::Links
            | Asked::Functions
            | Asked::Format(..) => Ok(Reply::new(None::<()>)),
            Asked::Outline => Ok(self.outline(&code, question)),
            Asked::Declaration => Ok(self.declare(&code, question)),
            Asked::Type => Ok(self.define_type(&code, question)),
            Asked::Implementation => self.find_stored(&code, question),
            Asked::Partner => Ok(self.partner(&code, question)),
            Asked::Macro => Ok(self.unfold(&code, question)),
            Asked::Versions => Ok(self.versions(&code, question)),
            Asked::Paths => Ok(self.arrive(&code, question)),
            Asked::Parameters(ref values) => self.follow_parameters(&code, question, values),
            Asked::Callables => {
                let found = callables(&code, question);
                Ok(Reply::new(found.map(|found| self.places().choice(found))))
            }
            Asked::Callers(ref name) => self.find_callers(&code, question, name.as_deref()),
            Asked::Calls(ref name) => Ok(self.find_calls(&code, question, name)),
        })
    }

    fn code<'a>(&'a self, project: &'a Project, read: c_queries::Read<'a>) -> Code<'a> {
        Code {
            project,
            system: self.system.as_ref().map(Headers::system),
            read,
            build: self.editor.selected.as_ref().map(|one| &one.given),
            cache: Some(&self.cache),
        }
    }

    /// Changes the build that is looked at. An empty name is for all of them, and without any, the user picks one.
    fn select(&mut self, id: RequestId, name: Option<String>) {
        if self.waits_for_build() {
            if self.is_agent() {
                return self.wait_with(Task::Select(id, name));
            }
            let client = &self.editor.client;
            return client.refuse(id, MessageType::Info, NO_BUILD_YET);
        }
        self.settle();
        if self.is_agent() && self.project.is_none() {
            return self
                .editor
                .client
                .refuse(id, MessageType::Info, "the project can't be read");
        }
        let Some(name) = name else {
            return self.offer_builds(id);
        };
        match self.set_build(&name) {
            Ok(()) => {
                self.editor.client.answer(id, None::<()>);
                self.remember_build();
                self.follow_leftovers();
                let message = match &self.editor.selected {
                    Some(one) => format!("looking at the build of {}", one.build.title()),
                    None => "looking at all the builds".into(),
                };
                self.editor.client.say(MessageType::Info, message);
            }
            Err(error) => self.editor.client.refuse(id, MessageType::Error, error),
        }
    }

    fn offer_builds(&self, id: RequestId) {
        let found = builds(&self.folder).into_iter();
        let mut found: Vec<_> = found
            .filter_map(|name| SelectedBuild::read(&self.folder, &name).ok())
            .collect();
        let listed = configurations(&self.folder);
        if found.is_empty() && listed.is_empty() && self.editor.selected.is_none() {
            let message = "no build is found in this project: there is no .config, config.mak, compile_commands.json, defconfig or CMakePresets.json";
            return self.editor.client.refuse(id, MessageType::Info, message);
        }
        found.truncate(MOST_BUILDS);
        let options = found
            .iter()
            .map(|one| (one.title(), one.name.clone().into()));
        let mut options: Vec<(String, Value)> = options.collect();
        // There can be a thousand of them: they come last.
        let listed = listed.into_iter();
        let listed = listed.map(|name| (name.clone(), Value::from(name)));
        let listed: Vec<_> = listed.collect();
        options.push(("all the builds".into(), "".into()));
        options.extend(listed);
        let message = match &self.editor.selected {
            Some(one) => format!("Which build? Now: {}", one.build.name),
            None => "Which build? Now: all of them".into(),
        };
        self.editor.client.offer(
            id,
            Choice {
                message,
                options,
                then: Then::Select,
            },
        );
    }

    fn set_build(&mut self, name: &str) -> io::Result<()> {
        self.editor.selected = match (name, &self.project) {
            ("", _) | (_, None) => None,
            (_, Some(project)) => {
                let build = SelectedBuild::read(&self.folder, name)?;
                let given = build.given(&self.folder, project, &self.ways, self.built.as_ref());
                Some(OneBuild {
                    build,
                    given: Arc::new(given),
                    checked: Instant::now(),
                })
            }
        };
        self.editor.client.dim_again();
        let build = self.editor.selected.as_ref().map(|one| one.build.title());
        self.editor.client.tell_build(build.as_deref());
        Ok(())
    }

    /// After a new reading of the project.
    fn select_again(&mut self) {
        if self.late.is_some() {
            return;
        }
        let before = self.editor.selected.take().map(|one| one.build.name);
        let is_first = !std::mem::replace(&mut self.editor.has_started, true);
        let given = before.or_else(|| self.editor.first.build.take());
        // An agent doesn't see the messages: it would not know that the other builds are left out.
        let index = self.index.as_ref();
        let index = index.filter(|_| is_first && given.is_none() && !self.is_agent());
        let last = index.and_then(IndexFile::selected_build);
        let is_last = last.is_some();
        let Some(name) = given.or(last) else {
            return;
        };
        match self.set_build(&name) {
            Ok(()) if is_last => {
                let message = format!("looking at the build of {name}, as the last time");
                self.editor.client.say(MessageType::Info, message);
            }
            Ok(()) => {}
            Err(error) => {
                if is_last {
                    self.remember_build();
                }
                let message = format!("looking at all the builds: {error}");
                self.editor.client.say(MessageType::Warning, message);
            }
        }
    }

    /// The next start looks at the same build.
    fn remember_build(&self) {
        let name = self.editor.selected.as_ref().map(|one| &*one.build.name);
        let done = self.index.as_ref().map(|index| index.select_build(name));
        if let Some(Err(error)) = done {
            eprintln!("letoscope: the selected build is not remembered: {error}");
        }
    }

    /// Reads the file of the build again when it has changed: `make menuconfig`.
    fn follow_build(&mut self) {
        self.follow_leftovers();
        let Some(one) = self
            .editor
            .selected
            .as_mut()
            .filter(|one| one.checked.elapsed() > BUILD_TICK)
        else {
            return;
        };
        one.checked = Instant::now();
        // It can be there again a moment later.
        if one.build.has_changed(&self.folder) {
            self.select_again();
        }
    }

    fn dim(&self, question: Question) {
        let bytes = question.text.bytes();
        let path = &question.path;
        let known = self.known_text(&question);
        let (parts, names) = self.with_code(&question, |code| {
            let names = c_queries::kinds(code, path, known.bytes());
            // The other server has its colors.
            let names = if self.editor.first.is_beside {
                Vec::new()
            } else {
                names
            };
            (c_queries::left_out(code, path, bytes), names)
        });
        let moved = Moved::new(known.bytes(), bytes);
        let names = names.into_iter();
        let names = names.filter_map(|one| {
            let word = moved.range(one.word)?;
            Some(c_queries::SeenName { word, ..one })
        });
        let names: Vec<_> = names.collect();
        let tokens = SemanticTokens {
            result_id: None,
            data: selected::colors(&parts, &names, &question.text, self.editor.encoding),
        };
        self.editor.client.answer(question.id, tokens);
    }

    /// The text of the editor is formatted, even when it isn't in the project yet.
    fn format(&mut self, question: Question, range: Option<lsp::Range>, cause: Cause) {
        // They can have changed just before the question.
        self.read_settings();
        let id = question.id.clone();
        let is_wanted = match cause {
            Cause::Key => true,
            Cause::Save => self.formats_on_save(),
            Cause::Unknown => self.settings.format.is_some(),
        };
        let style = match &self.wrong_settings {
            Some(error) => Err(format!("not formatted: {error}")),
            None if is_wanted => self.style_of(&question, cause),
            None => Err("not formatted: there is no [format] in letoscope.toml".to_owned()),
        };
        let (style, unknown) = match style {
            Ok(found) => found,
            // Many editors ask it each time that a file is saved.
            Err(_) if self.editor.has_said_no_style && cause != Cause::Key => {
                return self.editor.client.answer(id, None::<()>);
            }
            Err(error) => {
                self.editor.has_said_no_style |= cause != Cause::Key;
                return self.editor.client.refuse(id, MessageType::Info, error);
            }
        };
        let text = &question.text;
        let bytes = text.bytes();
        let part = range.map_or(0..bytes.len(), |range| {
            // Whole lines.
            let (start, end) = (
                text.offset(range.start, self.editor.encoding),
                text.offset(range.end, self.editor.encoding),
            );
            let is_end = |byte: &u8| *byte == b'\n';
            let first = bytes[..start]
                .iter()
                .rposition(is_end)
                .map_or(0, |at| at + 1);
            let last = bytes[end.max(first)..]
                .iter()
                .position(is_end)
                .map_or(bytes.len(), |at| end + at);
            first..last
        });
        let found = without_crash(|| {
            let project = self
                .project
                .as_ref()
                .ok_or_else(|| io::Error::other("no project"))?;
            let read = |path: &str| Some(self.text(path)?.shared());
            let code = self.code(project, &read);
            Ok(c_queries::format_file(
                &code,
                &question.path,
                bytes,
                part,
                &style,
            ))
        });
        let changes = match found {
            Ok(Ok(changes)) => changes,
            Ok(Err(NotFormatted::Unfinished(at, message))) => {
                let line = text.position(at, self.editor.encoding).line + 1;
                let message = format!("not formatted, line {line}: {message}");
                return self.editor.client.refuse(id, MessageType::Info, message);
            }
            Ok(Err(NotFormatted::Wrong(error))) => {
                return self.editor.client.refuse(id, MessageType::Error, error);
            }
            Err(error) => return self.editor.client.refuse(id, MessageType::Error, error),
        };
        let edits = changes.into_iter().map(|(range, new_text)| TextEdit {
            range: text.range(&range, self.editor.encoding),
            new_text,
        });
        self.editor.client.answer(id, edits.collect::<Vec<_>>());
        if !unknown.is_empty() && !std::mem::replace(&mut self.editor.has_said_style, true) {
            let message = format!(
                "these settings of .clang-format are not followed: {}",
                unknown.join(", ")
            );
            self.editor.client.say(MessageType::Info, message);
        }
    }

    /// The style of a file, and the settings that are not followed. `Err` says why there is none.
    fn style_of(&self, question: &Question, cause: Cause) -> Result<(Style, Vec<String>), String> {
        let own = self.settings.format.as_ref();
        if let Some(style) = own.and_then(|format| format.style()) {
            return Ok((style, Vec::new()));
        }
        let path = self.folder.join(&question.path);
        for folder in path.ancestors().skip(1) {
            for name in c_queries::STYLE_FILES {
                if let Ok(text) = std::fs::read_to_string(folder.join(name)) {
                    return Ok(Style::read(&text));
                }
            }
        }
        // Nothing says how the project is written: nearly all the lines could change, so the user has to ask for it.
        match cause {
            Cause::Key => Ok((Style::of_file(question.text.bytes()), Vec::new())),
            Cause::Save | Cause::Unknown => {
                let message =
                    "not formatted: neither letoscope.toml nor a .clang-format gives a style";
                Err(message.to_owned())
            }
        }
    }

    /// The text of the file of a question, as the project knows it: the last change can be too new, or not finished.
    fn known_text(&self, question: &Question) -> Arc<Text> {
        let text = &question.text;
        let is_known = self
            .project
            .as_ref()
            .is_some_and(|project| has_text(project, &question.path, text));
        let known = (!is_known).then(|| self.text(&question.path)).flatten();
        known.unwrap_or_else(|| text.clone())
    }

    /// These are asked at each change: the text of the question is used, and nothing is read again.
    fn with_code<T: Default>(&self, question: &Question, ask: impl FnOnce(&Code) -> T) -> T {
        let found = without_crash(|| {
            let project = self
                .project
                .as_ref()
                .ok_or_else(|| io::Error::other("no project"))?;
            let read = |path: &str| Some(self.text(path)?.shared());
            Ok(ask(&self.code(project, &read)))
        });
        found.unwrap_or_else(|error| {
            eprintln!("letoscope: {}: {error}", question.path);
            T::default()
        })
    }

    fn hint(&self, question: Question, range: lsp::Range) {
        let text = &question.text;
        let (start, end) = (
            text.offset(range.start, self.editor.encoding),
            text.offset(range.end, self.editor.encoding),
        );
        let known = self.known_text(&question);
        let moved = Moved::new(known.bytes(), text.bytes());
        let (names, types) = self.with_code(&question, |code| {
            let part = moved.around(start..end);
            let (path, bytes) = (&question.path, known.bytes());
            (
                c_queries::parameter_names(code, path, bytes, part.clone()),
                c_queries::types_of_auto(code, path, bytes, part),
            )
        });
        let types = types.into_iter().filter_map(|(end, kind)| {
            let end = moved.range(end..end)?.start;
            Some((end, kind))
        });
        let types: Vec<_> = types.collect();
        let names = names.into_iter().filter_map(|one| {
            let start = moved.range(one.start..one.start)?.start;
            Some(ParameterName { start, ..one })
        });
        let names: Vec<_> = names.collect();
        let mut hints = hints::of_branches(&question.path, text, start..end, self.editor.encoding);
        hints.extend(hints::of_parameters(&names, text, self.editor.encoding));
        hints.extend(hints::of_types(&types, text, self.editor.encoding));
        self.editor.client.answer(question.id, hints);
    }

    fn link(&self, question: Question) {
        let text = &question.text;
        let found = self.with_code(&question, |code| {
            c_queries::includes(code, &question.path, text.bytes())
        });
        let links = found.into_iter().map(|(word, path)| DocumentLink {
            range: text.range(&word, self.editor.encoding),
            target: Some(self.uri_of(&path)),
            ..DocumentLink::default()
        });
        self.editor
            .client
            .answer(question.id, links.collect::<Vec<_>>());
    }

    fn list_functions(&self, question: Question) {
        let known = self.known_text(&question);
        let moved = Moved::new(known.bytes(), question.text.bytes());
        let found = self.with_code(&question, |code| {
            c_queries::functions(code, &question.path, known.bytes())
        });
        let found = found.into_iter().filter_map(|one| {
            let word = moved.range(one.word.clone())?;
            let data = lens::Data {
                path: question.path.clone(),
                name: one.name,
                start: word.start,
                place: question.text.range(&word, self.editor.encoding).start,
            };
            // From the start of the line, where the type is.
            let bytes = question.text.bytes();
            let line = bytes[..word.start].iter().rposition(|byte| *byte == b'\n');
            let line = line.map_or(0, |end| end + 1);
            let indent = bytes[line..word.start].iter();
            let indent = indent.take_while(|byte| byte.is_ascii_whitespace()).count();
            let range = line + indent..word.end;
            Some(lens::unknown(
                question.text.range(&range, self.editor.encoding),
                &data,
            ))
        });
        self.editor
            .client
            .answer(question.id, found.collect::<Vec<_>>());
    }

    /// Counts the uses of one of the functions that are on the screen.
    fn count_next(&mut self) {
        let Some((id, lens)) = self.editor.uncounted.pop_front() else {
            return;
        };
        if !self.editor.client.is_waiting(&id) {
            return;
        }
        let used = self.beside(|| without_crash(|| Ok(self.count_uses(&id, &lens))));
        match used {
            Ok(Some(used)) => self.editor.client.answer(id, lens::known(lens, used)),
            // The editor asks for the functions again.
            _ => {
                self.editor
                    .client
                    .fail(id, ErrorCode::ContentModified, "this function has changed")
            }
        }
    }

    fn count_uses(&self, id: &RequestId, lens: &CodeLens) -> Option<lens::Used> {
        /// Counting in more files than this is too long, for something that nobody asked: 1.5 s for `memcpy` in Linux.
        const MOST_FILES: usize = 500;
        let data: lens::Data = serde_json::from_value(lens.data.clone()?).ok()?;
        let project = self.project.as_ref()?;
        let text = self.text(&data.path)?;
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        let own = c_queries::functions(&code, &data.path, text.bytes()).into_iter();
        let own = own.filter(|one| one.name == data.name);
        let start = own
            .map(|one| one.word.start)
            .min_by_key(|start| start.abs_diff(data.start))?;
        let search = c_queries::uses(&code, &data.path, text.bytes(), start)?;
        if search.count() > MOST_FILES {
            return Some(lens::Used::InFiles(search.count()));
        }
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.editor.client.is_waiting(id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            let list = search.in_file(number).1.list;
            Ok(list.iter().filter(|one| !one.is_declaration).count())
        });
        Some(lens::Used::Times(found.ok()?.into_iter().sum()))
    }

    /// What isn't sure of how a C file is compiled.
    fn source_of(&self, path: &str) -> Option<String> {
        Some(match self.ways.explained(path, self.built.as_ref()) {
            Explained::ByProject => return None,
            Explained::ByBuild(by) => {
                let title = SelectedBuild::age(&by, &self.folder);
                format!("only {title}, says how the file is compiled: probably one configuration among others")
            }
            Explained::ByNothing => {
                "nothing says how the file is compiled: configure the project, or give a compile_commands.json".into()
            }
        })
    }

    fn explain(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let Some(found) = c_queries::needs(code, &question.path, text, question.offset) else {
            let message = "this file is not in the project";
            return Reply::nothing(MessageType::Info, message);
        };
        let build = self.editor.selected.as_ref().map(|one| &*one.build.name);
        let built = self
            .built
            .as_ref()
            .and_then(|built| built.when(&question.path));
        let mut message = selected::explain(&found, build, built.as_deref());
        if let Some(source) = self.source_of(&question.path) {
            message = format!("{message}. {source}");
        }
        // Our plugin has a window for it.
        let said = (!self.editor.client.abilities.has_plugin).then(|| message.clone());
        Reply::new(message).with(said)
    }

    /// The changes of the other files wait for a pause: this is asked at each letter, and the text of this file comes
    /// with the question. Nothing is said when there is no answer.
    fn complete(&self, question: Question, is_after_character: bool) {
        if !self.editor.client.is_waiting(&question.id) {
            return;
        }
        let list = without_crash(|| Ok(self.propose(&question, is_after_character)));
        let list = list.unwrap_or_else(|error| {
            eprintln!("letoscope: completion: {error}");
            None
        });
        self.editor.client.answer(question.id, list);
    }

    fn propose(&self, question: &Question, is_after_character: bool) -> Option<CompletionList> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(self.project.as_ref()?, &read);
        let text = &question.text;
        let found = c_queries::complete(&code, &question.path, text.bytes(), question.offset);
        let found = found.filter(|found| completion::is_useful(found, is_after_character))?;
        let range = text.range(&found.word, self.editor.encoding);
        let position = |offset| text.position(offset, self.editor.encoding);
        Some(completion::to_list(
            found,
            range,
            self.editor.client.abilities.has_snippets,
            &position,
        ))
    }

    /// The parameters of the call around the cursor, as quickly as [`Self::complete`].
    fn help(&self, question: Question) {
        if !self.editor.client.is_waiting(&question.id) {
            return;
        }
        let help = without_crash(|| Ok(self.signatures(&question)));
        let help = help.unwrap_or_else(|error| {
            eprintln!("letoscope: parameters: {error}");
            None
        });
        self.editor.client.answer(question.id, help);
    }

    fn signatures(&self, question: &Question) -> Option<SignatureHelp> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(self.project.as_ref()?, &read);
        let text = question.text.bytes();
        let found = c_queries::signatures(&code, &question.path, text, question.offset)?;
        Some(signature::to_help(
            found,
            self.editor.client.abilities.has_offsets,
        ))
    }

    /// Adds what `K` shows.
    fn detail(&self, id: RequestId, mut item: CompletionItem) {
        let data = item.data.clone();
        let data: Option<completion::Data> =
            data.and_then(|data| serde_json::from_value(data).ok());
        if let (Some(project), Some(data)) = (&self.project, data) {
            let read = |path: &str| Some(self.text(path)?.shared());
            let code = self.code(project, &read);
            let typed = self.editor.open.get(&data.path).filter(|_| data.is_typed);
            let text = typed
                .map(|opened| opened.text.clone())
                .or_else(|| self.text(&data.path));
            let found = text.and_then(|text| {
                let found = without_crash(|| {
                    Ok(c_queries::hover(
                        &code,
                        &data.path,
                        text.bytes(),
                        data.start,
                    ))
                });
                let found = found.ok().flatten()?;
                Some(hover::to_markdown(
                    &found,
                    |shown| self.line(shown),
                    |path| self.made(path),
                ))
            });
            if found.is_some() {
                // The same code would be there twice.
                item.detail = None;
            }
            item.documentation = found.map(|value| {
                Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value,
                })
            });
        }
        self.editor.client.answer(id, item);
    }

    fn line(&self, shown: &Shown) -> Option<usize> {
        let position = self
            .text(&shown.path)?
            .position(shown.start, self.editor.encoding);
        Some(position.line as usize + 1)
    }

    fn give_up(&self, question: Question, message: &str) {
        if question.asked.is_quiet() && !self.is_agent() {
            return self.editor.client.answer(question.id, None::<()>);
        }
        self.editor
            .client
            .refuse(question.id, MessageType::Info, message);
    }

    fn define(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        // An option is defined in Kconfig: the C code can only give a value by default.
        if let Some(name) = options::option_at(text, question.offset) {
            let places = self.option_places(&name, true);
            if !places.is_empty() {
                return Reply::new(self.locations(&places));
            }
        }
        let found = c_queries::definition(code, &question.path, text, question.offset);
        self.lead_to(found.as_ref())
    }

    fn declare(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let found = c_queries::declaration(code, &question.path, text, question.offset);
        self.lead_to(found.as_ref())
    }

    fn define_type(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let found = c_queries::type_definition(code, &question.path, text, question.offset);
        self.lead_to(found.as_ref())
    }

    fn lead_to(&self, found: Option<&Definitions>) -> Reply {
        let mut texts: HashMap<&str, Option<Arc<Text>>> = HashMap::new();
        let locations = found.map(|found| {
            let places = found.places.iter().filter_map(|place| {
                let text = texts.entry(&place.path);
                let text = text.or_insert_with(|| self.text(&place.path));
                Some(self.location(&place.path, text.as_ref()?, &place.word))
            });
            Definition::LocationList(places.collect())
        });
        let locations: Option<DefinitionResponse> = locations.map(Into::into);
        // The build can write it again: a change there is lost.
        let made = |found: &Definitions| match &found.places[..] {
            [place] => {
                let (path, why) = self.made(&place.path)?;
                Some(format!("{}: in {path}, {why}", found.name))
            }
            _ => None,
        };
        let message = found.and_then(|found| made(found).or_else(|| doubt(found)));
        Reply::new(locations).with(message)
    }

    fn rename(&self, code: &Code, question: &Question, name: &str) -> io::Result<Reply> {
        let text = question.text.bytes();
        if let Some(option) = options::option_at(text, question.offset) {
            return self.rename_option(code, &option, name);
        }
        self.rename_at(
            code,
            (&question.path, text, question.offset),
            name,
            question,
        )
    }

    /// Gives another name to what is at a place of the C code.
    fn rename_at(
        &self,
        code: &Code,
        (path, text, offset): (&str, &[u8], usize),
        name: &str,
        question: &Question,
    ) -> io::Result<Reply> {
        let renaming = match c_queries::rename(code, path, text, offset, name) {
            Ok(renaming) => renaming,
            Err(reason) => return Ok(Reply::refused(reason)),
        };
        // Only its uses would change.
        let defined = c_queries::definition(code, path, text, offset);
        let defined = defined.map(|found| found.places).unwrap_or_default();
        if !self.is_second(path)
            && let Some(first) = defined.first()
            && defined.iter().all(|place| self.is_second(&place.path))
        {
            return Ok(Reply::refused(format!(
                "its definition is in {}, that letoscope doesn't change: {NOT_KEPT}",
                first.path
            )));
        }
        let files: Vec<usize> = (0..renaming.count()).collect();
        // With those that are not sure, or without them.
        let find = |all: bool| {
            let found = in_parallel(&files, |&number| {
                if !self.editor.client.is_waiting(&question.id) {
                    return Err(io::Error::other("cancelled by the editor"));
                }
                Ok(renaming.in_file(number, all))
            })?;
            let found: Result<Vec<_>, String> = found.into_iter().collect();
            Ok::<_, io::Error>(found)
        };
        let found = match find(false)? {
            Ok(found) => found,
            Err(reason) => return Ok(Reply::refused(reason)),
        };
        let changes_of = |found: &[Renamed], is_sure: bool| {
            let changes = found.iter().map(|file| {
                let places = if is_sure { &file.places } else { &file.unsure };
                let places = places.iter().map(|word| (word.clone(), name.to_owned()));
                (file.path.clone(), places.collect())
            });
            changes.collect::<Vec<FileChange>>()
        };
        let mentions = match renaming.is_mentioned() {
            true => self.mentions(&renaming, name)?,
            false => Vec::new(),
        };
        let (sure, unsure) = (changes_of(&found, true), changes_of(&found, false));
        let sure = [sure, mentions.clone()].concat();
        if unsure.iter().all(|(_, places)| places.is_empty()) {
            return Ok(self.offer_change((path, name), sure, unsure, 0, None));
        }
        // The code must still mean the same thing with them.
        let all = find(true)?.ok();
        let all = all.map(|all| [changes_of(&all, true), mentions].concat());
        let in_comments = found.iter().map(|file| file.in_comments).sum();
        Ok(self.offer_change((path, name), sure, unsure, in_comments, all))
    }

    /// The comments of the files that don't use the name.
    fn mentions(&self, renaming: &Renaming, name: &str) -> io::Result<Vec<FileChange>> {
        let own: HashSet<&str> = renaming.paths().collect();
        let paths = self
            .disk
            .stamps
            .keys()
            .filter(|path| is_code(path) && !own.contains(&***path) && !self.is_second(path));
        let mut paths: Vec<&String> = paths.collect();
        paths.sort();
        let found = in_parallel(&paths, |path| {
            let text = self.text(path);
            let places = text.map_or_else(Vec::new, |text| renaming.mentions(text.bytes()));
            let places = places.into_iter().map(|word| (word, name.to_owned()));
            Ok(((*path).clone(), places.collect()))
        })?;
        Ok(found)
    }

    /// Whether a file only answers when nothing else does.
    fn is_second(&self, path: &str) -> bool {
        let project = self.project.as_ref();
        project.is_some_and(|project| project.macros().headers().is_second(path))
    }

    /// Leaves out what changes in the files that come second: a build writes them again, and a library has its own people.
    /// Gives these files. When the change starts from one of them, `from`, they are what the user works on.
    fn leave_second(&self, from: &str, changes: &mut Vec<FileChange>) -> Vec<String> {
        if self.is_second(from) {
            return Vec::new();
        }
        let is_left = |(path, places): &FileChange| !places.is_empty() && self.is_second(path);
        let left = changes.iter().filter(|change| is_left(change));
        let left = left.map(|(path, _)| path.clone()).collect();
        changes.retain(|change| !is_left(change));
        left
    }

    /// Changes everything at once when it is sure. Otherwise, the user picks, before anything changes. `from` is the file where
    /// the user asks it.
    fn offer_change(
        &self,
        (from, new): (&str, &str),
        mut sure: Vec<FileChange>,
        mut unsure: Vec<FileChange>,
        in_comments: usize,
        mut all: Option<Vec<FileChange>>,
    ) -> Reply {
        let mut left = self.leave_second(from, &mut sure);
        self.leave_second(from, &mut unsure);
        if let Some(all) = &mut all {
            left.extend(self.leave_second(from, all));
        }
        left.sort();
        left.dedup();
        let left = match &left[..] {
            [] => None,
            [only] => Some(format!("{only} is not changed: {NOT_KEPT}")),
            [first, others @ ..] => Some(format!(
                "{first} and {} others are not changed: {NOT_KEPT}",
                others.len()
            )),
        };
        const SHOWN: usize = 5;
        let count =
            |files: &[FileChange]| files.iter().map(|(_, places)| places.len()).sum::<usize>();
        let (sure_count, unsure_count) = (count(&sure), count(&unsure));
        let (edit, message) = match self.edit(sure) {
            Ok(done) => done,
            Err(reason) => return Reply::refused(reason),
        };
        let message = match (message, left) {
            (Some(message), Some(left)) => Some(format!("{message}. {left}")),
            (message, left) => message.or(left),
        };
        let place = |path: &str, word: &Range<usize>| {
            let line = self
                .text(path)?
                .position(word.start, self.editor.encoding)
                .line
                + 1;
            Some(format!("{path}:{line}"))
        };
        let shown = unsure
            .iter()
            .flat_map(|(path, places)| places.iter().map(move |(word, _)| (path, word)));
        let shown: Vec<String> = shown
            .take(SHOWN)
            .filter_map(|(path, word)| place(path, word))
            .collect();
        let shown = shown.join(", ");
        let more = if unsure_count > SHOWN { ", ..." } else { "" };
        let is = if unsure_count == 1 { "is" } else { "are" };
        let comments = match in_comments {
            0 => String::new(),
            count => format!(" ({count} in comments)"),
        };
        if unsure_count == 0 {
            return Reply::new(edit).with(message);
        }
        // An agent can't pick.
        if self.is_agent() {
            let left = format!(
                "{unsure_count} places{comments} {is} left, as they can be another thing: {shown}{more}"
            );
            let message =
                message.map_or_else(|| left.clone(), |message| format!("{message}. {left}"));
            return Reply::new(edit).with(Some(message));
        }
        let mut options = Vec::new();
        if sure_count > 0 {
            options.push((format!("Change the {sure_count} sure ones"), to_value(edit)));
        }
        if let Some(Ok((edit, _))) = all.map(|all| self.edit(all)) {
            let all = sure_count + unsure_count;
            options.push((format!("Change all of the {all}"), to_value(edit)));
        }
        Reply::pick(Choice {
            message: format!(
                "{new}: {sure_count} places are sure, and {unsure_count}{comments} {is} not, as they can be another thing: {shown}{more}"
            ),
            options,
            then: Then::Answer,
        })
    }

    /// Gives another name to an option of Kconfig: there, and everywhere in the project where `CONFIG_X` is written.
    fn rename_option(&self, code: &Code, old: &str, new: &str) -> io::Result<Reply> {
        let index = self.options();
        let old = match options::without_module(old) {
            Some(short) if index.definitions(old).is_empty() => short,
            _ => old,
        };
        let new = options::without_prefix(new);
        if index.definitions(old).is_empty() {
            return Ok(Reply::refused(format!(
                "`{old}` is not described in Kconfig"
            )));
        }
        if !options::is_name(new) {
            return Ok(Reply::refused(format!(
                "`{new}` can't be the name of an option"
            )));
        }
        let [new_name, new_module] = options::names_in_c(new);
        let is_known = |name: &String| {
            code.project
                .find_name(name)
                .is_some_and(|name| !code.project.used_in(name).is_empty())
        };
        let is_used = is_known(&new_name) || is_known(&new_module);
        if is_used || !index.definitions(new).is_empty() || !index.uses(new).is_empty() {
            return Ok(Reply::refused(format!("`{new}` already exists")));
        }
        let paths = self.disk.stamps.keys();
        let mut paths: Vec<&String> = paths.filter(|path| !self.is_second(path)).collect();
        paths.sort();
        let found = in_parallel(&paths, |path| {
            let text = self.text(path);
            let change = text.map(|text| OptionChange::new(path, text.bytes(), old, new));
            Ok(((*path).clone(), change.unwrap_or_default()))
        })?;
        let (mut sure, mut unsure, mut all) = (Vec::new(), Vec::new(), Vec::new());
        for (path, change) in found {
            let mut both = [&change.sure[..], &change.unsure].concat();
            both.sort_by_key(|(word, _)| word.start);
            all.push((path.clone(), both));
            sure.push((path.clone(), change.sure));
            unsure.push((path, change.unsure));
        }
        Ok(self.offer_change(("", new), sure, unsure, 0, Some(all)))
    }

    /// What the editor has to change, with a message when several files are touched.
    fn edit(
        &self,
        mut changes: Vec<FileChange>,
    ) -> Result<(WorkspaceEdit, Option<String>), String> {
        changes.retain(|(_, places)| !places.is_empty());
        let count: usize = changes.iter().map(|(_, places)| places.len()).sum();
        let files = changes.len();
        let mut found: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
        for (path, places) in changes {
            let text = self
                .text(&path)
                .ok_or_else(|| format!("{path} can't be read"))?;
            let edits = places.into_iter().map(|(word, new_text)| TextEdit {
                range: text.range(&word, self.editor.encoding),
                new_text,
            });
            found.insert(self.uri_of(&path), edits.collect());
        }
        let message =
            (files > 1).then(|| format!("{count} places in {files} files: they are not saved yet"));
        let edit = WorkspaceEdit {
            changes: Some(found),
            ..WorkspaceEdit::default()
        };
        Ok((edit, message))
    }

    /// As the editor names it when it is open.
    fn uri_of(&self, path: &str) -> Uri {
        let open = self.editor.open.get(path).map(|opened| opened.uri.clone());
        open.unwrap_or_else(|| uri::from_path(&self.folder.join(path)))
    }

    fn outline(&self, code: &Code, question: &Question) -> Reply {
        let to_lsp = |symbol| symbols::in_file(symbol, &question.text, self.editor.encoding);
        let found = c_queries::outline(code, &question.path);
        let found: Option<Vec<_>> = found.map(|found| found.into_iter().map(to_lsp).collect());
        Reply::new(found)
    }

    /// Says what is at each place of an answer.
    fn described(&self, reply: Reply) -> Reply {
        let Some(project) = &self.project else {
            return reply;
        };
        let locations: Vec<Location> = match reply.places {
            Some(places) => places,
            None => match serde_json::from_value(reply.result.clone()) {
                Ok(locations) => locations,
                Err(_) => return reply,
            },
        };
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        // Each file is only read once.
        let files: Vec<&[Location]> = locations
            .chunk_by(|one, next| one.uri == next.uri)
            .collect();
        let found = in_parallel(&files, |places| {
            let path = uri::to_path(&places[0].uri);
            let path = path.map(|path| {
                let own = path.strip_prefix(&self.folder).unwrap_or(&path);
                own.to_string_lossy().into_owned()
            });
            let file = path.and_then(|path| Some((self.text(&path)?, path)));
            let found = places.iter().map(|one| {
                let Some((text, path)) = &file else {
                    return to_value(own::Place::new(one.clone(), &[], None));
                };
                let start = text.offset(one.range.start, self.editor.encoding);
                let about = c_queries::about_place(&code, path, start);
                let mut place = own::Place::new(one.clone(), text.line_at(start), about);
                if !place.is_use() {
                    let end = text.offset(one.range.end, self.editor.encoding);
                    let name = text.bytes().get(start..end).unwrap_or_default();
                    place.name = Some(String::from_utf8_lossy(name).into_owned());
                }
                to_value(place)
            });
            Ok(found.collect::<Vec<Value>>())
        });
        let found = found.map(|found| found.into_iter().flatten().collect());
        Reply {
            result: found.map_or(Value::Null, Value::Array),
            places: None,
            ..reply
        }
    }

    /// What a macro becomes, step by step.
    fn unfold(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let Some((name, all)) = c_queries::macro_steps(code, &question.path, text, question.offset)
        else {
            return Reply::nothing(
                MessageType::Info,
                "there is no macro here, or it becomes nothing",
            );
        };
        let definitions = all.into_iter().map(|one| {
            let line = self.text(&one.path).map_or(0, |text| {
                text.position(one.start, self.editor.encoding).line + 1
            });
            own::Definition::new(format!("{}:{line}", one.path), one)
        });
        Reply::new(own::Macro {
            name,
            definitions: definitions.collect(),
        })
    }

    fn versions(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let nothing = |message| Reply::nothing(MessageType::Info, message);
        let Some(found) = c_queries::versions(code, &question.path, text, question.offset) else {
            return nothing("there is no function, macro nor type here".to_owned());
        };
        let name = &found.name;
        if found.all.len() < 2 {
            return nothing(match found.all.first() {
                Some(_) => format!("`{name}` has only one version"),
                None => format!("`{name}` is not defined in this project"),
            });
        }
        let versions = found.all.iter().filter_map(|one| {
            let text = self.text(&one.path)?;
            let line = |offset| text.position(offset, self.editor.encoding).line;
            Some(own::Version {
                place: format!("{}:{}", one.path, line(one.word.start) + 1),
                location: self.location(&one.path, &text, &one.word),
                when: one.when.clone(),
                text: String::from_utf8_lossy(text.bytes().get(one.range.clone())?).into_owned(),
                first_line: line(one.range.start),
            })
        });
        Reply::new(own::Versions {
            versions: versions.collect(),
            current: found.own,
            name: found.name,
        })
    }

    fn partner(&self, code: &Code, question: &Question) -> Reply {
        let path = &question.path;
        let found = c_queries::partners(code, path);
        let uri = |path: &str| uri::from_path(&self.folder.join(path));
        match &found[..] {
            [] => {
                let message = format!("no other file goes with {path}");
                Reply::nothing(MessageType::Info, message)
            }
            [one] => Reply::new(uri(one)),
            _ => {
                let count = found.len();
                let mut message = format!("{count} files go with {path}");
                if count > MOST_PARTNERS {
                    message += &format!(", here are the {MOST_PARTNERS} best ones");
                }
                let options = found.into_iter().take(MOST_PARTNERS);
                let options = options.map(|path| {
                    let answer = Reply::new(uri(&path)).result;
                    (path, answer)
                });
                let options = options.collect();
                Reply::pick(Choice {
                    message,
                    options,
                    then: Then::Answer,
                })
            }
        }
    }

    /// The names of the project with some letters, the best ones first.
    fn search(&mut self, id: RequestId, typed: &str) {
        if !self.editor.client.is_waiting(&id) {
            return;
        }
        self.follow();
        if self.is_agent() && !self.is_renewed() {
            return self.wait_with(Task::Search(id, typed.to_owned()));
        }
        let reply = self.beside(|| without_crash(|| self.names_with(&id, typed)));
        self.send(id, reply);
    }

    fn names_with(&self, id: &RequestId, typed: &str) -> io::Result<Reply> {
        let Some(project) = &self.project else {
            let message = "the project could not be read";
            return Ok(Reply::nothing(MessageType::Error, message));
        };
        let read = |path: &str| Some(self.text(path)?.shared());
        let search = c_queries::search(&self.code(project, &read), typed);
        let parts: Vec<usize> = (0..search.parts()).collect();
        let found = in_parallel(&parts, |&part| {
            // At each letter, the editor cancels the last question.
            if !self.editor.client.is_waiting(id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            Ok(search.in_part(part, MOST_FOUND))
        })?;
        let found = search.best(found, MOST_FOUND);
        let found = in_parallel(&found, |one| {
            let text = self.text(&one.path);
            let location = text.map(|text| self.location(&one.path, &text, &one.word));
            Ok(location.map(|location| symbols::in_project(one.clone(), location)))
        })?;
        let found: Vec<_> = found.into_iter().flatten().collect();
        Ok(Reply::new(found))
    }

    /// Everything that the project can build. The build files are read again, in another thread: it can take ten seconds, and
    /// the other questions don't wait.
    fn list_targets(&self, id: RequestId) {
        let client = self.editor.client.clone();
        let folder = self.folder.clone();
        let work = move || {
            let read = || c_project::targets(&folder);
            let found = catch_unwind(AssertUnwindSafe(read));
            match found {
                _ if !client.is_waiting(&id) => {}
                Ok(Ok(text)) => client.answer(id, text),
                Ok(Err(error)) => client.fail(id, ErrorCode::RequestFailed, error),
                Err(_) => client.fail(id, ErrorCode::InternalError, "a mistake in letoscope"),
            }
        };
        let thread = thread::Builder::new().stack_size(STACK).spawn(work);
        thread.expect("the computer has room for a thread");
    }

    /// How many uses of something are only there under each condition, from the place of its name.
    fn conditions_of(&self, code: &Code, path: &str, start: usize) -> BTreeMap<String, usize> {
        /// With more files than this, counting takes too long.
        const MOST_FILES: usize = 1000;
        let mut conditions = BTreeMap::new();
        let text = self.text(path);
        let search = text.and_then(|text| c_queries::reach(code, path, text.bytes(), start));
        let Some(search) = search.filter(|search| search.count() <= MOST_FILES) else {
            return conditions;
        };
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| Ok(search.in_file(number).conditions));
        for when in found.unwrap_or_default().into_iter().flatten() {
            *conditions.entry(when).or_default() += 1;
        }
        conditions
    }

    fn describe(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        if let Some(name) = options::option_at(text, question.offset)
            && let Some(value) = self.about_option(&name)
        {
            return Reply::new(hover_of(value));
        }
        let found = c_queries::hover(code, &question.path, text, question.offset);
        let hover = found.and_then(|found| {
            let line = |shown: &Shown| self.line(shown);
            let value = match self.editor.first.is_beside {
                true => hover::of_builds(&found, line)?,
                false => hover::to_markdown(&found, line, |path| self.made(path)),
            };
            let summary = self.is_agent().then(|| self.summary(code, question));
            let value = match summary.flatten() {
                Some(summary) => format!("{value}\n\n---\n\n{summary}"),
                None => value,
            };
            Some(lsp::Hover {
                range: Some(question.text.range(&found.word, self.editor.encoding)),
                ..hover_of(value)
            })
        });
        Reply::new(hover)
    }

    fn find_uses(
        &self,
        code: &Code,
        question: &Question,
        with_declarations: bool,
    ) -> io::Result<Reply> {
        let text = question.text.bytes();
        let Some(search) = c_queries::uses(code, &question.path, text, question.offset) else {
            let found = c_queries::uses_of_include(code, &question.path, text, question.offset);
            let places = found.as_ref().map(|found| {
                let places = found.places.iter();
                let places = places.map(|word| self.location(&question.path, &question.text, word));
                places.collect::<Vec<Location>>()
            });
            let is_empty = places.as_ref().is_some_and(Vec::is_empty);
            let message = found.filter(|_| is_empty).map(|found| {
                format!(
                    "nothing here uses `{}`, except maybe its fields",
                    found.path
                )
            });
            return Ok(Reply::new(places).with(message));
        };
        let (mut places, mut count) = self.all_uses(&search, question, with_declarations)?;
        if let Some(name) = options::option_at(text, question.offset) {
            let others = self.option_places(&name, false);
            if !others.is_empty() {
                // It is the same one everywhere.
                count.unsure = 0;
            }
            places.extend(self.locations(&others));
        }
        // The list can't show the doubt.
        let reply = match question.is_described {
            true => Reply {
                places: Some(places),
                ..Reply::new(None::<()>)
            },
            false => Reply::of_places(&places),
        };
        Ok(reply.with(count.doubt(&search.name)))
    }

    fn all_uses(
        &self,
        search: &c_queries::Search,
        question: &Question,
        with_declarations: bool,
    ) -> io::Result<(Vec<Location>, Count)> {
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.editor.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            let (path, mut found) = search.in_file(number);
            let list = &mut found.list;
            let text = (!list.is_empty()).then(|| self.text(path)).flatten();
            list.retain(|one| with_declarations || !one.is_declaration);
            let mut count = Count {
                unknown: found.unknown,
                ..Count::default()
            };
            let Some(text) = text else {
                return Ok((Vec::new(), count));
            };
            count.left_out = search.left_out(number, list);
            count.uses = list.iter().filter(|one| !one.is_declaration).count();
            count.unsure = list.iter().filter(|one| !one.is_sure).count();
            let through = list.iter().filter_map(|one| one.through.clone());
            count.through = through.collect();
            let uri = uri::from_path(&self.folder.join(path));
            let places = list.iter().map(|one| Location {
                uri: uri.clone(),
                range: text.range(&one.word, self.editor.encoding),
            });
            Ok((places.collect(), count))
        })?;
        let (mut places, mut count) = (Vec::new(), Count::default());
        for (own, one) in found {
            places.extend::<Vec<Location>>(own);
            count.uses += one.uses;
            count.unsure += one.unsure;
            count.unknown += one.unknown;
            count.left_out += one.left_out;
            count.through.extend(one.through);
        }
        Ok((places, count))
    }

    /// How a name is used: an agent doesn't see the doubts of a list, and a long one takes all its memory.
    fn summary(&self, code: &Code, question: &Question) -> Option<String> {
        /// Knowing the types of more files than this takes too long for a question of this kind.
        const MOST_FILES: usize = 2000;
        /// The most folders and fields that are named.
        const MOST: usize = 8;
        let text = question.text.bytes();
        let search = c_queries::uses(code, &question.path, text, question.offset)?;
        if search.is_field() && search.count() > MOST_FILES {
            return Some(format!(
                "its name is in {} files: the uses are not counted here",
                search.count()
            ));
        }
        let (places, count) = self.all_uses(&search, question, false).ok()?;
        let mut files: HashMap<&str, usize> = HashMap::new();
        for one in &places {
            *files.entry(&one.uri.0).or_default() += 1;
        }
        let mut folders: HashMap<String, usize> = HashMap::new();
        for (uri, count) in &files {
            let path = uri::to_path(&Uri((*uri).to_owned()))?;
            let path = path.strip_prefix(&self.folder).unwrap_or(&path);
            let folder = path.parent().map(Path::to_string_lossy);
            let folder = folder.filter(|folder| !folder.is_empty());
            *folders
                .entry(folder.map_or(".".into(), Into::into))
                .or_default() += count;
        }
        let mut folders: Vec<(String, usize)> = folders.into_iter().collect();
        folders.sort_by(|one, other| (other.1, &one.0).cmp(&(one.1, &other.0)));
        let named = folders.iter().take(MOST);
        let named = named.map(|(folder, count)| format!("{} {count}", quoted(folder)));
        let mut named: Vec<String> = named.collect();
        if folders.len() > MOST {
            named.push(format!("and {} other folders", folders.len() - MOST));
        }
        let mut lines = vec![match places.len() {
            0 => "no use found".to_owned(),
            all => {
                let s = |count| if count == 1 { "" } else { "s" };
                let (files, named) = (files.len(), named.join(", "));
                format!("{all} use{} in {files} file{}: {named}", s(all), s(files))
            }
        }];
        lines.extend(count.doubt(&search.name));
        if let Some(callers) = c_queries::callers(code, &question.path, text, question.offset) {
            let files: Vec<usize> = (0..callers.count()).collect();
            let found = in_parallel(&files, |&number| Ok(callers.in_file(number).addresses));
            let mut addresses = found.ok()?.concat();
            addresses.truncate(MOST_ADDRESSES);
            let fields = callers.through_pointers(&addresses);
            let mut fields: Vec<String> = fields.names().iter().map(|one| quoted(one)).collect();
            fields.sort();
            let left = fields.len().saturating_sub(MOST);
            fields.truncate(MOST);
            if left > 0 {
                fields.push(format!("and {left} others"));
            }
            if !fields.is_empty() {
                let fields = fields.join(", ");
                lines.push(format!("it can also be called through a pointer: {fields}"));
            } else if !addresses.is_empty() {
                lines.push("its address is taken: it can also be called through a pointer".into());
            }
        }
        Some(lines.join("\n\n"))
    }

    /// The options of Kconfig, once something needs them.
    fn options(&self) -> &OptionIndex {
        /// How many files each thread reads at once.
        const GROUP: usize = 64;
        self.options.get_or_init(|| {
            let files = self.disk.stamps.keys().filter(|path| has_options(path));
            let mut files: Vec<&String> = files.collect();
            files.sort();
            let groups: Vec<&[&String]> = files.chunks(GROUP).collect();
            let read = in_parallel(&groups, |group| {
                let mut index = OptionIndex::default();
                for path in *group {
                    // One that is gone has nothing.
                    let bytes = std::fs::read(self.folder.join(path)).unwrap_or_default();
                    index.add(path, &c_project::text_of(&bytes));
                }
                Ok(index)
            });
            let mut all = OptionIndex::default();
            for one in read.unwrap_or_default() {
                all.join(one);
            }
            all
        })
    }

    /// The definitions of an option in Kconfig, and maybe its uses there and in the Makefiles.
    fn option_places(&self, name: &str, only_definitions: bool) -> Vec<(String, Range<usize>)> {
        let index = self.options();
        let find = |name: &str| {
            let mut found = index.definitions(name);
            if !only_definitions {
                found.extend(index.uses(name));
            }
            found
        };
        let mut found = find(name);
        if found.is_empty() {
            found = options::without_module(name).map(find).unwrap_or_default();
        }
        // The other processors are not in the selected build.
        let outside = self
            .editor
            .selected
            .iter()
            .flat_map(|one| &one.given.outside);
        let outside: Vec<_> = outside.collect();
        let is_there = |one: &OptionPlace| {
            !outside
                .iter()
                .any(|folder| one.path.starts_with(&***folder))
        };
        let found = found.into_iter().filter(is_there);
        let places = found.map(|one| (one.path.to_owned(), one.start..one.start + one.length));
        places.collect()
    }

    fn locations(&self, places: &[(String, Range<usize>)]) -> Vec<Location> {
        let mut texts: HashMap<&str, Option<Arc<Text>>> = HashMap::new();
        let found = places.iter().filter_map(|(path, word)| {
            let text = texts.entry(path).or_insert_with(|| self.text(path));
            let text = text.clone()?;
            (word.end <= text.bytes().len()).then(|| self.location(path, &text, word))
        });
        found.collect()
    }

    fn about_option(&self, name: &str) -> Option<String> {
        let index = self.options();
        let mut found = index.definitions(name);
        let mut name = name;
        if found.is_empty() {
            name = options::without_module(name)?;
            found = index.definitions(name);
        }
        let about = found.into_iter().filter_map(|place| {
            let text = self.text(place.path)?;
            let line = text.position(place.start, self.editor.encoding).line + 1;
            Some((index.about(place)?, format!("{}:{line}", place.path)))
        });
        let about: Vec<_> = about.collect();
        (!about.is_empty()).then(|| hover::option_to_markdown(name, &about))
    }

    /// A question in a file that isn't C.
    fn answer_elsewhere(&self, question: Question) {
        let id = question.id.clone();
        let (path, bytes) = (&question.path, question.text.bytes());
        let is_there =
            |word: &Range<usize>| word.start <= question.offset && question.offset <= word.end;
        let asked = &question.asked;
        let is_definition = matches!(
            asked,
            Asked::Definition | Asked::Declaration | Asked::Implementation
        );
        let is_uses = matches!(asked, Asked::Uses { .. });
        let mut found = options_in(path, &c_project::text_of(bytes)).into_iter();
        let (name, reply) = if let Some(option) = found.find(|one| is_there(&one.word)) {
            let name = &option.name;
            let reply = match asked {
                Asked::Hover => self
                    .about_option(name)
                    .map(|value| Reply::new(hover_of(value))),
                _ if is_definition => {
                    Some(Reply::new(self.locations(&self.option_places(name, true))))
                }
                _ if is_uses => self.with_code(&question, |code| {
                    let mut found = self.locations(&self.option_places(name, false));
                    for name in options::names_in_c(name) {
                        let search = c_queries::uses_of_name(code, &name);
                        found.extend(
                            search
                                .map(|search| self.places_of(&search))
                                .unwrap_or_default(),
                        );
                    }
                    Some(Reply::new(found))
                }),
                Asked::Renamable => Some(Reply::new(
                    question.text.range(&option.word, self.editor.encoding),
                )),
                Asked::Rename(new) => self.with_code(&question, |code| {
                    Some(
                        self.rename_option(code, name, new)
                            .unwrap_or_else(|error| Reply::refused(error.to_string())),
                    )
                }),
                _ => None,
            };
            (option.name, reply)
        } else {
            let names = other_file(path, bytes)
                .map(|file| file.names)
                .unwrap_or_default();
            let Some(name) = names.into_iter().find(|one| is_there(&one.word())) else {
                return self.editor.client.answer(id, None::<()>);
            };
            let reply = self.with_code(&question, |code| {
                if is_definition {
                    let found = c_queries::definition_from(code, path, &name)
                        .places
                        .into_iter();
                    let places = found.map(|one| (one.path, one.word)).collect::<Vec<_>>();
                    return Some(Reply::new(self.locations(&places)));
                }
                match asked {
                    Asked::Renamable => Some(Reply::new(
                        question.text.range(&name.word(), self.editor.encoding),
                    )),
                    Asked::Rename(new) => Some(self.rename_from(code, &question, &name, new)),
                    _ => is_uses
                        .then(|| Reply::new(self.places_of(&c_queries::uses_from(code, &name)))),
                }
            });
            (name.name, reply)
        };
        match reply {
            Some(reply) if reply.is_nothing() && !question.asked.is_quiet() => {
                let message = format!("{name}: nothing else has it in this project");
                self.editor.client.refuse(id, MessageType::Info, message);
            }
            Some(reply) => self.send(id, Ok(reply)),
            None => self.editor.client.answer(id, None::<()>),
        }
    }

    /// Gives another name to a function from the assembly.
    fn rename_from(&self, code: &Code, question: &Question, name: &OtherName, new: &str) -> Reply {
        let Some((path, offset)) = c_queries::declaration_of(code, name) else {
            return Reply::refused(format!("`{}` is not declared in the C code", name.name));
        };
        let Some(text) = self.text(&path) else {
            return Reply::refused(format!("{path} can't be read"));
        };
        let done = self.rename_at(code, (&path, text.bytes(), offset), new, question);
        done.unwrap_or_else(|error| Reply::refused(error.to_string()))
    }

    /// All the places of a search, that nobody can cancel.
    fn places_of(&self, search: &c_queries::Search) -> Vec<Location> {
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            let (path, own) = search.in_file(number);
            let places = own.list.into_iter().map(|one| (path.to_owned(), one.word));
            Ok(self.locations(&places.collect::<Vec<_>>()))
        });
        found.unwrap_or_default().concat()
    }

    fn places(&self) -> calls::Places<'_, impl Fn(&str) -> Option<Arc<Text>>> {
        calls::Places {
            folder: &self.folder,
            encoding: self.editor.encoding,
            text: |path: &str| self.text(path),
        }
    }

    /// `name` is the function of a list that the editor has. Without it, the one at the place.
    fn find_callers(
        &self,
        code: &Code,
        question: &Question,
        name: Option<&str>,
    ) -> io::Result<Reply> {
        let text = question.text.bytes();
        if name.is_some_and(|name| !is_still(name, code, question)) {
            return Ok(Reply::nothing(MessageType::Info, CHANGED));
        }
        let search = c_queries::callers(code, &question.path, text, question.offset);
        let of_data = || c_queries::users(code, &question.path, text, question.offset);
        let Some(search) = search.or_else(of_data) else {
            return Ok(Reply::new(None::<()>));
        };
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.editor.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            Ok(search.in_file(number))
        })?;
        let mut total = calls::Count::default();
        let mut list: Vec<Call> = Vec::new();
        let mut addresses = Vec::new();
        for found in found {
            total.addresses += found.addresses.len();
            addresses.extend(found.addresses);
            for call in &found.calls {
                total.calls += call.places.len();
                let is_unsure = call.sure == Sure::CantTell;
                total.unsure += if is_unsure { call.places.len() } else { 0 };
            }
            list.extend(found.calls);
        }
        // The same function in a table of each driver: they say the same thing.
        addresses.truncate(MOST_ADDRESSES);
        let through = search.through_pointers(&addresses);
        let calls = self.through_pointers(through, &question.id)?;
        total.possible = calls.iter().map(|call| call.places.len()).sum();
        list.extend(calls);
        let called = || {
            let word = c_queries::word_around(text, question.offset);
            word.map(|word| String::from_utf8_lossy(&text[word]).into_owned())
        };
        let name = name.map(str::to_owned).or_else(called).unwrap_or_default();
        let doubt = total.doubt(&name);
        if question.is_described {
            let found = in_parallel(&list, |call| Ok(self.places_of_call(code, call)))?;
            let found: Vec<own::Place> = found.into_iter().flatten().collect();
            return Ok(Reply::new(found).with(doubt));
        }
        let calls = in_parallel(&list, |call| {
            let text = self.text(&call.other.path);
            Ok(text.and_then(|text| self.places().call(call.clone(), &text)))
        })?;
        let calls = calls.into_iter().flatten();
        let calls = calls.map(|(from, places)| CallHierarchyIncomingCall::new(from, places));
        Ok(Reply::new(calls.collect::<Vec<_>>()).with(doubt))
    }

    /// Each place of a call, with its line and its condition.
    fn places_of_call(&self, code: &Code, call: &Call) -> Vec<own::Place> {
        let path = &call.other.path;
        let Some(text) = self.text(path) else {
            return Vec::new();
        };
        let open = self.editor.open.get(path).map(|opened| opened.uri.clone());
        let uri = open.unwrap_or_else(|| uri::from_path(&self.folder.join(path)));
        let places = call.places.iter().map(|word| {
            let location = Location {
                uri: uri.clone(),
                range: text.range(word, self.editor.encoding),
            };
            let about = c_queries::about_place(code, path, word.start);
            let mut place = own::Place::new(location, text.line_at(word.start), about);
            place.doubt = calls::about(call);
            place
        });
        places.collect()
    }

    /// The calls that can reach a function through a pointer, also when a field is copied to another one.
    fn through_pointers(
        &self,
        mut search: c_queries::PointerSearch,
        id: &RequestId,
    ) -> io::Result<Vec<Call>> {
        let mut all: Vec<Call> = Vec::new();
        loop {
            let files: Vec<usize> = (0..search.count()).collect();
            let found = in_parallel(&files, |&number| {
                if !self.editor.client.is_waiting(id) {
                    return Err(io::Error::other("cancelled by the editor"));
                }
                Ok(search.in_file(number))
            })?;
            let mut copies = Vec::new();
            for one in found {
                all.extend(one.calls);
                copies.extend(one.copies);
            }
            match search.with_copies(copies) {
                Some(next) => search = next,
                None => break,
            }
        }
        // The same call can be found through a field and through a variable.
        let mut seen = HashSet::new();
        all.retain(|call| {
            let first = call.places.first().map(|place| place.start);
            seen.insert((call.other.path.clone(), first))
        });
        Ok(all)
    }

    /// The functions that a field or a called variable can have. For any other name, its definition.
    fn find_stored(&self, code: &Code, question: &Question) -> io::Result<Reply> {
        let text = question.text.bytes();
        let path = &question.path;
        let Some(mut search) = c_queries::stored(code, path, text, question.offset) else {
            let found = c_queries::with_same_name(code, path, question.offset);
            if found.is_empty() {
                return Ok(self.define(code, question));
            }
            return Ok(self.lead_by_name(code, found));
        };
        let name = search.name().to_owned();
        let mut functions = Vec::new();
        loop {
            let files: Vec<usize> = (0..search.count()).collect();
            let found = in_parallel(&files, |&number| {
                if !self.editor.client.is_waiting(&question.id) {
                    return Err(io::Error::other("cancelled by the editor"));
                }
                Ok(search.in_file(number))
            })?;
            let mut copies = Vec::new();
            for one in found {
                functions.extend(one.list.into_iter().map(|one| one.function));
                copies.extend(one.copies);
            }
            match search.with_copies(copies) {
                Some(next) => search = next,
                None => break,
            }
        }
        if functions.is_empty() {
            let found = c_queries::with_same_name(code, path, question.offset);
            if found.is_empty() {
                let message = format!("{name}: no function of the project is stored there");
                return Ok(Reply::nothing(MessageType::Info, message));
            }
            return Ok(self.lead_by_name(code, found));
        }
        let found = c_queries::as_definitions(code, &name, functions);
        let message = match &found.places[..] {
            [_] => Some(format!("{name}: the only function that is stored there")),
            _ => None,
        };
        Ok(self.lead_to(Some(&found)).with(message))
    }

    /// Nothing says which structure it is.
    fn lead_by_name(&self, code: &Code, found: Vec<c_linker::Place>) -> Reply {
        let found = c_queries::as_definitions(code, "", found);
        let message = "found by the name of the field only: they can be in other structures";
        self.lead_to(Some(&found)).with(Some(message.to_owned()))
    }

    fn find_calls(&self, code: &Code, question: &Question, name: &str) -> Reply {
        let text = question.text.bytes();
        if !is_still(name, code, question) {
            return Reply::nothing(MessageType::Info, CHANGED);
        }
        let Some(mut found) = c_queries::calls(code, &question.path, text, question.offset) else {
            let message = format!("{name}: its code is not in the project");
            return Reply::nothing(MessageType::Info, message);
        };
        let message = calls::not_shown(name, &found);
        let places = self.places();
        let calls = std::mem::take(&mut found.list).into_iter();
        let calls = calls.filter_map(|call| places.call(call, &question.text));
        let calls = calls.map(|(to, places)| CallHierarchyOutgoingCall::new(to, places));
        Reply::new(calls.collect::<Vec<_>>()).with(message)
    }

    /// The text of a file, as the project knows it.
    fn text(&self, path: &str) -> Option<Arc<Text>> {
        let known = self.known.get(path);
        if self.editor.open.contains_key(path) && known.is_some() {
            return known.cloned();
        }
        let bytes = fs::read(self.folder.join(path)).ok();
        let text = bytes.map(|bytes| Arc::new(Text::new(bytes)));
        let project = self.project.as_ref();
        let is_file = project.filter(|project| project.find_file(path).is_some());
        let is_same = |project| {
            let text = text.as_ref();
            text.is_some_and(|text| has_text(project, path, text))
        };
        if is_file.is_none_or(is_same) {
            return text;
        }
        let mut stale = self.stale.lock().expect(NO_CRASH);
        stale.insert(path.to_owned());
        known.cloned().or(text)
    }

    fn location(&self, path: &str, text: &Text, word: &Range<usize>) -> Location {
        Location {
            uri: uri::from_path(&self.folder.join(path)),
            range: text.range(word, self.editor.encoding),
        }
    }
}

const CHANGED: &str = "the code has changed since this list was made: ask again";

fn callables(code: &Code, question: &Question) -> Option<Vec<Callable>> {
    let text = question.text.bytes();
    c_queries::callables(code, &question.path, text, question.offset)
}

/// Whether the function of a list is still at the same place: the file can have changed since then.
fn is_still(name: &str, code: &Code, question: &Question) -> bool {
    let found = callables(code, question);
    found.is_some_and(|found| found.iter().any(|one| one.name == name))
}

fn to_value(one: impl Serialize) -> Value {
    serde_json::to_value(one).expect("messages are plain data")
}

/// The path of a file, and what replaces each part of it.
type FileChange = (String, Vec<(Range<usize>, String)>);

/// What to send to the editor.
struct Reply {
    result: Value,
    /// Instead of a result, when [`Owner::described`] has more to say of them.
    places: Option<Vec<Location>>,
    /// For the user.
    message: Option<(MessageType, String)>,
    /// The user picks the result.
    choice: Option<Choice>,
    /// Why it can't be done: the editor shows it as an error.
    refusal: Option<String>,
}

impl Reply {
    fn new(result: impl Serialize) -> Self {
        Self {
            result: to_value(result),
            places: None,
            message: None,
            choice: None,
            refusal: None,
        }
    }

    /// The same for a list that can be very long: several threads turn it into JSON.
    fn of_places(places: &[Location]) -> Self {
        const PART: usize = 2000;
        let parts: Vec<&[Location]> = places.chunks(PART).collect();
        let found = in_parallel(&parts, |part| {
            Ok(part.iter().map(to_value).collect::<Vec<Value>>())
        });
        let found = found.expect("no error is given").into_iter().flatten();
        Self::new(None::<()>).with_result(Value::Array(found.collect()))
    }

    fn with_result(self, result: Value) -> Self {
        Self { result, ..self }
    }

    fn refused(reason: String) -> Self {
        Self {
            refusal: Some(reason),
            ..Self::new(None::<()>)
        }
    }

    fn pick(choice: Choice) -> Self {
        Self {
            choice: Some(choice),
            ..Self::new(None::<()>)
        }
    }

    fn with(self, message: Option<String>) -> Self {
        Self {
            message: message.map(|message| (MessageType::Info, message)),
            ..self
        }
    }

    fn is_nothing(&self) -> bool {
        let is_empty = self.result.as_array().is_some_and(Vec::is_empty);
        let is_said = self.choice.is_some() || self.refusal.is_some();
        !is_said && (self.result.is_null() || is_empty)
    }

    /// No answer, and why.
    fn nothing(kind: MessageType, message: impl Into<String>) -> Self {
        Self {
            message: Some((kind, message.into())),
            ..Self::new(None::<()>)
        }
    }
}

/// Where the offsets of a text are in another one, that is a little different.
struct Moved {
    /// What comes before the change, and after it.
    start: usize,
    end: usize,
    sizes: (usize, usize),
}

impl Moved {
    fn new(old: &[u8], new: &[u8]) -> Self {
        let same = |pairs: &mut dyn Iterator<Item = (&u8, &u8)>| {
            pairs.take_while(|(one, other)| one == other).count()
        };
        let start = same(&mut old.iter().zip(new));
        let left = old.len().min(new.len()) - start;
        let end = same(&mut old.iter().rev().zip(new.iter().rev())).min(left);
        Self {
            start,
            end,
            sizes: (old.len(), new.len()),
        }
    }

    /// `None` when it is in the change.
    fn range(&self, range: Range<usize>) -> Option<Range<usize>> {
        let (old, new) = self.sizes;
        if range.end <= self.start {
            return Some(range);
        }
        (range.start >= old - self.end).then(|| {
            let from_end = |at: usize| new - (old - at);
            from_end(range.start)..from_end(range.end)
        })
    }

    /// The part of the old text that contains a part of the new one.
    fn around(&self, part: Range<usize>) -> Range<usize> {
        let (old, new) = self.sizes;
        let start = part.start.min(self.start);
        let end = match part.end {
            end if end <= self.start => end,
            end if end > new - self.end => old - (new - end),
            _ => old - self.end,
        };
        start..end.max(start)
    }
}

/// Whether a server that only reads one build can't find it.
fn is_only_ours(kind: DiagnosticKind) -> bool {
    matches!(
        kind,
        DiagnosticKind::BrokenGuard | DiagnosticKind::NeverTrue
    )
}

fn hover_of(value: String) -> lsp::Hover {
    lsp::Hover {
        contents: MarkupContent {
            kind: MarkupKind::Markdown,
            value,
        }
        .into(),
        range: None,
    }
}

/// Whether this is what the project knows of a file.
fn has_text(project: &Project, path: &str, text: &Text) -> bool {
    let file = project.find_file(path);
    file.is_some_and(|file| project.has_text(file, text.bytes()))
}

/// The headers that the project doesn't have.
struct Headers(System);

impl Headers {
    fn system(&self) -> c_queries::System<'_> {
        let Self(system) = self;
        c_queries::System {
            project: &system.project,
            main: System::MAIN,
            headers: &system.headers,
            installed: system.folders.installed_headers(),
        }
    }
}

/// Reads the headers of the system. Without them, the answers about the project are the same.
fn read_system(project: &Project, folders: SystemFolders) -> Option<Headers> {
    let found = without_crash(|| System::read(project, folders));
    let say = |error| eprintln!("letoscope: the headers of the system can't be read: {error}");
    found.map(Headers).map_err(say).ok()
}

/// How many uses were found.
#[derive(Default)]
struct Count {
    uses: usize,
    /// Those that can be the ones of something else.
    unsure: usize,
    /// The fields with the same name, in a structure that is not known. They are not in the list.
    unknown: usize,
    /// Those that the selected build doesn't compile.
    left_out: usize,
    /// The names of the macros that are written instead, once for each use: `s_malloc` for `zmalloc`.
    through: Vec<Arc<str>>,
}

impl Count {
    fn doubt(&self, name: &str) -> Option<String> {
        let mut doubts = Vec::new();
        if !self.through.is_empty() {
            let mut names = self.through.clone();
            names.sort();
            names.dedup();
            let names = shortened(&names.join(", "), MOST_SHOWN);
            doubts.push(format!(
                "{} of {} uses through {names}",
                self.through.len(),
                self.uses
            ));
        }
        if self.unsure > 0 {
            doubts.push(format!(
                "can't tell for {} of {} uses",
                self.unsure, self.uses
            ));
        }
        if self.left_out > 0 {
            doubts.push(format!(
                "{} places are not in the selected build",
                self.left_out
            ));
        }
        if self.unknown > 0 {
            let others = "other fields with this name, in a structure that is not known";
            doubts.push(format!("{} {others}", self.unknown));
        }
        (!doubts.is_empty()).then(|| format!("{name}: {}", doubts.join(", and ")))
    }
}

/// What the user has to know, when the editor jumps to a place that is not sure, or finds none. With several places,
/// the list already shows the doubt.
fn doubt(found: &Definitions) -> Option<String> {
    let name = &found.name;
    if found.is_left_out {
        return Some(format!("{name}: not in the selected build"));
    }
    match (found.sure, &found.places[..]) {
        (Sure::Certain, _)
        | (Sure::DependsOnBuild | Sure::Possible | Sure::CantTell, [_, _, ..]) => None,
        (Sure::DependsOnBuild, [place]) if let Some(when) = &place.when => {
            Some(format!("{name}: only when {}", shortened(when, MOST_SHOWN)))
        }
        (Sure::DependsOnBuild, [_]) => Some(format!("{name}: depends on the build")),
        (Sure::DependsOnBuild, []) => Some(format!(
            "{name}: depends on the build, and is not defined in the code"
        )),
        (Sure::Possible | Sure::CantTell, [_]) => {
            Some(format!("{name}: can't tell if it is the right one"))
        }
        (Sure::Possible | Sure::CantTell, []) => {
            Some(format!("{name}: can't tell where it is defined"))
        }
        (Sure::Outside, []) => Some(format!("{name}: outside the project")),
        (Sure::Outside, _) => Some(format!(
            "{name}: defined outside the project, only declared here"
        )),
    }
}

/// A mistake in one answer must not stop the server. The editor keeps the details in its log.
pub fn without_crash<T>(work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let found = catch_unwind(AssertUnwindSafe(work));
    found.unwrap_or_else(|_| Err(io::Error::other("it crashed, see the log of the editor")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_that_moved() {
        let moved = Moved::new(b"int a; int b;", b"int a; long c; int b;");
        assert_eq!(moved.range(4..5), Some(4..5));
        assert_eq!(moved.range(11..12), Some(19..20));
        assert_eq!(moved.around(8..10), 7..7);
        assert_eq!(moved.around(4..20), 4..12);
        let moved = Moved::new(b"int a; long c; int b;", b"int a; int b;");
        assert_eq!(moved.range(12..13), None);
        assert_eq!(moved.range(19..20), Some(11..12));
        let same = Moved::new(b"int a;", b"int a;");
        assert_eq!((same.range(4..5), same.around(1..3)), (Some(4..5), 1..3));
    }

    #[test]
    fn uses_that_are_not_sure() {
        let say = |uses, unsure, unknown| {
            let count = Count {
                uses,
                unsure,
                unknown,
                left_out: 0,
                through: Vec::new(),
            };
            count.doubt("run").unwrap_or_default()
        };
        let through = Count {
            uses: 5,
            through: ["s_run", "a_run", "s_run"].map(Arc::from).to_vec(),
            ..Count::default()
        };
        assert_eq!(
            through.doubt("run").unwrap(),
            "run: 3 of 5 uses through a_run, s_run"
        );
        assert_eq!(say(3, 0, 0), "");
        assert_eq!(say(3, 1, 0), "run: can't tell for 1 of 3 uses");
        assert!(say(3, 0, 2).starts_with("run: 2 other fields with this name"));
        assert!(say(3, 1, 2).contains("3 uses, and 2 other fields"));
    }

    #[test]
    fn crash_in_an_answer() {
        assert!(without_crash(|| -> io::Result<()> { panic!("for the test") }).is_err());
        assert_eq!(without_crash(|| Ok(1)).unwrap(), 1);
    }

    #[test]
    fn what_the_user_has_to_know() {
        let place = c_queries::Place {
            path: "a.c".into(),
            word: 0..1,
            when: None,
        };
        let say = |sure, places: &[c_queries::Place]| {
            doubt(&Definitions {
                name: "run".into(),
                sure,
                places: places.to_vec(),
                is_left_out: false,
            })
            .unwrap_or_default()
        };
        let one = std::slice::from_ref(&place);
        let two = [place.clone(), place.clone()];
        assert_eq!(say(Sure::Certain, one), "");
        assert_eq!(say(Sure::DependsOnBuild, &two), "");
        assert_eq!(say(Sure::CantTell, &two), "");
        let guess = "run: can't tell if it is the right one";
        assert_eq!(say(Sure::CantTell, one), guess);
        assert_eq!(say(Sure::DependsOnBuild, one), "run: depends on the build");
        assert_eq!(
            say(Sure::CantTell, &[]),
            "run: can't tell where it is defined"
        );
        assert!(say(Sure::DependsOnBuild, &[]).ends_with("not defined in the code"));
        assert_eq!(say(Sure::Outside, &[]), "run: outside the project");
        assert!(say(Sure::Outside, &two).ends_with("only declared here"));
        let with = |when: &str| {
            let place = c_queries::Place {
                when: Some(when.into()),
                ..place.clone()
            };
            say(Sure::DependsOnBuild, &[place])
        };
        assert_eq!(with("CHIP = esp32"), "run: only when CHIP = esp32");
        assert!(with(&"é".repeat(1000)).len() < 400);
    }
}
