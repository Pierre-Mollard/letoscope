//! The project, and the thread that owns it. It takes the changes and the questions one after the other, so each answer
//! is about the text that the editor had when it asked.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use beyond_c::{Index, Kind, Language};
use c_ide::{
    Cache, Callable, Code, Definitions, DiagnosticKind, Framework, NotFormatted, ParameterName,
    Shown, Style, Sure, Written,
};
use c_linker::{FileId, GivenBuild, Project};
use c_linker_load::{
    BuildFiles, Built, Difference, IndexFile, Installed, Late, Modes, Old, Prepared, Reader,
    SelectedBuild, Settled, Stamp, Stamps, System, SystemFolders, Ways, builds, difference,
    in_parallel, index_of, is_built_otherwise, is_ignored, read_old, read_project, read_with_index,
    update,
};
use gen_lsp_types::{
    self as lsp, CallHierarchyIncomingCall, CallHierarchyOutgoingCall, CodeAction, CompletionItem,
    CompletionList, Definition, DefinitionResponse, DocumentLink, Documentation, Location,
    MarkupContent, MarkupKind, MessageType, Position, SemanticTokens, SignatureHelp, TextEdit, Uri,
    WorkspaceEdit,
};
use lsp_server::{ErrorCode, RequestId};
use serde::Serialize;
use serde_json::Value;

use crate::beyond;
use crate::calls;
use crate::client::{Choice, Client};
use crate::completion;
use crate::diagnostics;
use crate::hints;
use crate::hover::{self, MOST_SHOWN, quoted, shortened};
use crate::memory::give_memory_back;
use crate::selected;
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

/// The files that use a changed macro are read again after this time without any message: there can be thousands of them,
/// and the user could still be changing it. Once a file is saved, they only wait for [`PAUSE`].
const LONG_PAUSE: Duration = Duration::from_secs(2);

/// They are read in groups of this many files, so that a message never waits for long.
const GROUP: usize = 32;

/// A question first reads those that contain its name, up to this number.
const MOST_NEEDED: usize = 200;

/// The most names that a search gives.
const MOST_FOUND: usize = 200;

/// The most files to pick from, when several go with a header.
const MOST_PARTNERS: usize = 50;

const MOST_BUILDS: usize = 50;

/// How many of the places where a function is stored are looked at.
const MOST_ADDRESSES: usize = 500;

/// As `clangd` does.
const USUAL_STYLE: &str = "LLVM";

/// How often the file of the selected build is looked at.
const BUILD_TICK: Duration = Duration::from_secs(2);

/// How often the disk is looked at, when nothing else happens.
const TICK: Duration = Duration::from_secs(1);

/// The time between two looks at the files of the build, at least.
const BUILD_PAUSE: Duration = Duration::from_secs(2);

/// An answer that comes later than this could move the cursor when the user is doing something else.
const TOO_LATE: Duration = Duration::from_secs(2);

const NO_CRASH: &str = "no thread stops here";

/// The one of the first thread, on Linux.
const STACK: usize = 8 << 20;

/// The part that the other threads see.
pub struct Worker {
    tasks: Sender<Task>,
    reading: Arc<Reading>,
}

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
    /// The names of the project with these letters.
    Search(RequestId, String),
    /// The build to look at. Without a name, the user picks one.
    Select(RequestId, Option<String>),
    Save(String),
    /// What another thread found on the disk.
    Renewal(Box<Renewal>),
    /// What Kbuild says is known.
    Settled,
    Stop,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.send(Task::Stop);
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
}

pub enum Asked {
    Definition,
    /// Where it is announced.
    Declaration,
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
    /// What can repair the lines up to there.
    Fixes(Position),
    /// The names to color, and the parts that the selected build leaves out.
    Dimmed,
    /// What is shown in grey between the words of these lines.
    Hints(lsp::Range),
    /// The files of the `#include`s.
    Links,
    /// What the line needs to be compiled.
    Needs,
    /// The spaces to change in these lines, or in all of them.
    Format(Option<lsp::Range>),
    /// What the file declares.
    Outline,
    /// The file that goes with this one: a header and its source file.
    Partner,
    /// The functions under the cursor, to ask then one of the next questions.
    Callables,
    /// Who calls the function with this name, that is there.
    Callers(String),
    /// What it calls.
    Calls(String),
}

impl Asked {
    /// The editor asks it by itself, at each letter or each time that a file is opened: a message would be too much.
    pub fn is_quiet(&self) -> bool {
        matches!(
            self,
            Self::Completion { .. }
                | Self::Signature
                | Self::Highlights
                | Self::Fixes(_)
                | Self::Outline
                | Self::Dimmed
                | Self::Hints(_)
                | Self::Links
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
}

impl Opened {
    fn new(uri: Uri, text: Arc<Text>) -> Self {
        Self {
            uri,
            finished: text.clone(),
            is_accepted: false,
            text,
            half: None,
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
        self.half = match c_ide::written(project, path, old, new) {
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

/// What is known of the disk.
#[derive(Default)]
struct Disk {
    stamps: Stamps,
    /// The files that say how the project is built, and when to look at them.
    build: BuildFiles,
    next_look: Option<Instant>,
    /// They say something else now: the project has to be read again, but its answers are still good in the meantime.
    is_build_new: bool,
    /// The files that the user opened, and that git doesn't track.
    added: Vec<String>,
    /// Those that git leaves out.
    ignored: HashSet<String>,
    /// What git writes at each change. `None` when the project isn't in git.
    index: Option<PathBuf>,
    /// What it was the last time that all the files were looked at.
    seen: Option<Stamp>,
    /// What it was just before now, and since when.
    last: Option<(Option<Stamp>, Instant)>,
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
        self.seen = self.index.as_deref().and_then(Stamp::of);
    }

    /// Whether git has changed something, and is done.
    fn has_new_index(&mut self) -> bool {
        let Some(index) = &self.index else {
            return false;
        };
        let now = Stamp::of(index);
        let is_same = self.last.is_some_and(|(last, _)| last == now);
        if !is_same {
            self.last = Some((now, Instant::now()));
        }
        // A `git rebase` writes it many times.
        let is_quiet = self.last.is_some_and(|(_, since)| since.elapsed() >= PAUSE);
        now != self.seen && is_quiet && !index.with_extension("lock").exists()
    }

    /// Whether something has changed how the project is built, such as `idf.py menuconfig`.
    fn has_new_build(&mut self, folder: &Path) -> bool {
        let start = Instant::now();
        if self.is_looking || self.next_look.is_some_and(|next| start < next) {
            return false;
        }
        let is_new = is_built_otherwise(folder, &mut self.build);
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
    Code(Vec<String>, Stamps),
    /// The first part of a new reading, with the texts of the editor at this moment.
    More(Box<Prepared>, HashMap<String, Arc<Text>>),
}

/// What the configuration of the editor gives.
#[derive(Clone, Debug, Default)]
pub struct First {
    /// The build to select once the project is read.
    pub build: Option<String>,
    /// The style of the files without any `.clang-format`.
    pub style: Option<String>,
    /// The folder of the index, or `none`.
    pub index: Option<String>,
    /// Another server answers for the same files: only what it can't say is shown.
    pub is_beside: bool,
}

/// The build that is selected.
struct OneBuild {
    build: SelectedBuild,
    given: Arc<GivenBuild>,
    /// When its file was looked at.
    checked: Instant,
}

struct Owner {
    client: Arc<Client>,
    reading: Arc<Reading>,
    folder: PathBuf,
    encoding: Encoding,
    /// `None` when it can't be read.
    project: Option<Project>,
    /// `None` when it isn't known.
    system: Option<Headers>,
    /// What the build files say of each file.
    ways: Arc<Ways>,
    built: Option<Built>,
    /// Waits for it, when the project was read faster.
    late: Option<JoinHandle<Settled>>,
    /// The names of the files that are not C, once something needs them.
    beyond: OnceLock<Index>,
    /// The build that the user looks at. Without it, all of them are there.
    selected: Option<OneBuild>,
    first: First,
    /// The settings of the style that are not followed are said once.
    has_said_style: bool,
    /// What the last questions have read.
    cache: Cache,
    /// When all of it was read.
    ready: Instant,
    /// The files that are open in the editor.
    open: HashMap<String, Opened>,
    /// The files that are open, or that were: what the project knows of them.
    known: HashMap<String, Arc<Text>>,
    /// Those that can be different from what the project knows.
    changed: BTreeSet<String>,
    /// The open files whose errors have to be looked for again.
    unchecked: BTreeSet<String>,
    /// The same, for those that an answer has read since then.
    stale: Mutex<BTreeSet<String>>,
    /// When the last message of the editor came, and whether nothing has changed since a file was saved.
    last: Instant,
    is_saved: bool,
    disk: Disk,
    /// To send tasks to itself, from another thread.
    tasks: Sender<Task>,
    /// The questions that wait until the project is read again.
    later: Mutex<Vec<Task>>,
}

impl Worker {
    /// Starts to read a project.
    pub fn start(client: Arc<Client>, folder: PathBuf, encoding: Encoding, first: First) -> Self {
        let (tasks, receiver) = mpsc::channel();
        let reading = Arc::new(Reading::default());
        reading.is_on.store(true, Ordering::Relaxed);
        let owner = Owner {
            client,
            reading: reading.clone(),
            folder,
            encoding,
            project: None,
            system: None,
            ways: Arc::default(),
            built: None,
            late: None,
            beyond: OnceLock::new(),
            selected: None,
            first,
            has_said_style: false,
            cache: Cache::default(),
            ready: Instant::now(),
            open: HashMap::new(),
            known: HashMap::new(),
            changed: BTreeSet::new(),
            unchecked: BTreeSet::new(),
            stale: Mutex::default(),
            last: Instant::now(),
            is_saved: false,
            disk: Disk::default(),
            tasks: tasks.clone(),
            later: Mutex::default(),
        };
        let thread = thread::Builder::new().stack_size(STACK);
        let started = thread.spawn(move || owner.run(&receiver));
        started.expect("the computer has room for a thread");
        Self { tasks, reading }
    }

    /// How much of the project is read, out of 100. `None` when it is all there.
    pub fn percentage(&self) -> Option<usize> {
        let is_on = self.reading.is_on.load(Ordering::Relaxed);
        is_on.then(|| self.reading.percentage.load(Ordering::Relaxed))
    }

    fn send(&self, task: Task) {
        // It only stops with the server.
        let _ = self.tasks.send(task);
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
}

impl Owner {
    fn run(mut self, tasks: &Receiver<Task>) {
        self.disk.index = index_of(&self.folder);
        self.read();
        loop {
            let task = tasks.recv_timeout(self.pause());
            if !matches!(task, Ok(Task::Renewal(_) | Task::Settled) | Err(_)) {
                self.last = Instant::now();
            }
            match task {
                Ok(Task::Open(path, uri, text)) => {
                    self.is_saved = false;
                    self.open(path, uri, text);
                }
                Ok(Task::Close(path)) => {
                    if let Some(opened) = self.open.remove(&path) {
                        self.client.show_diagnostics(opened.uri, Vec::new());
                    }
                    // What was not saved is lost.
                    self.changed.insert(path);
                }
                Ok(Task::Answer(question))
                    if let Some(language) = beyond::language_of(&question.path) =>
                {
                    self.answer_beyond(question, language);
                }
                Ok(Task::Answer(question)) => match question.asked {
                    Asked::Completion { is_after_character } => {
                        self.complete(question, is_after_character);
                    }
                    Asked::Signature => self.help(question),
                    Asked::Dimmed => self.dim(question),
                    Asked::Hints(range) => self.hint(question, range),
                    Asked::Links => self.link(question),
                    Asked::Format(range) => self.format(question, range),
                    _ => self.answer(question),
                },
                Ok(Task::Detail(id, item)) => self.detail(id, *item),
                Ok(Task::Search(id, typed)) => self.search(id, &typed),
                Ok(Task::Select(id, name)) => self.select(id, name),
                Ok(Task::Save(path)) if beyond::language_of(&path).is_some() => {
                    self.beyond = OnceLock::new();
                }
                Ok(Task::Save(path)) => {
                    self.is_saved = true;
                    self.accept(&path);
                    self.disk.ignored.remove(&path);
                    self.add(path);
                }
                Ok(Task::Renewal(renewal)) => self.renew(*renewal),
                Ok(Task::Settled) => {
                    // An older reading can end after a new one.
                    if self.late.as_ref().is_some_and(JoinHandle::is_finished) {
                        self.settle();
                    }
                }
                Err(RecvTimeoutError::Timeout) if self.changed.is_empty() => {
                    if !self.check_one() {
                        self.read_old();
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.follow(),
                Ok(Task::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            }
            self.has_stale();
            self.follow_build();
            if self.disk.has_new_index() || self.disk.has_new_build(&self.folder) {
                self.look();
            }
            if !self.is_renewed() {
                continue;
            }
            for task in std::mem::take(self.later.get_mut().expect(NO_CRASH)) {
                let _ = self.tasks.send(task);
            }
        }
    }

    /// Whether the project has all that is known to have changed on the disk.
    fn is_renewed(&self) -> bool {
        !self.disk.is_behind && !self.disk.is_looking
    }

    /// How long to wait for a message before doing something else.
    fn pause(&self) -> Duration {
        if !self.changed.is_empty() || !self.unchecked.is_empty() && self.last.elapsed() < PAUSE {
            return PAUSE;
        }
        if !self.unchecked.is_empty() && self.project.is_some() && self.late.is_none() {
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
        let Some(path) = self.unchecked.pop_first() else {
            return false;
        };
        // It can be a header of the system, or a file that is closed since.
        let Some(opened) = self
            .open
            .get(&path)
            .filter(|_| project.find_file(&path).is_some())
        else {
            return true;
        };
        let place = diagnostics::Place {
            uri: &opened.uri,
            text: &opened.text,
            encoding: self.encoding,
        };
        let has_others = self.client.abilities.has_other_places;
        let found = self.wrong_in(project, &path, &opened.text);
        let found = found.iter();
        let found = found.filter(|one| match (self.first.is_beside, self.is_agent()) {
            (true, _) => is_only_ours(one.kind),
            // It would change good code.
            (_, true) => one.kind.is_error(),
            _ => true,
        });
        let found = found.map(|one| place.diagnostic(one, has_others));
        self.client
            .show_diagnostics(opened.uri.clone(), found.collect());
        true
    }

    /// A change in one file can make another one wrong.
    fn check_all(&mut self) {
        self.unchecked.extend(self.open.keys().cloned());
    }

    fn wrong_in(&self, project: &Project, path: &str, text: &Text) -> Vec<c_ide::Diagnostic> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        let found = without_crash(|| Ok(c_ide::diagnostics(&code, path, text.bytes())));
        found.unwrap_or_else(|error| {
            eprintln!("letoscope: errors of {path}: {error}");
            Vec::new()
        })
    }

    /// What can repair the errors around the cursor.
    fn fixes(&self, project: &Project, question: &Question, end: Position) -> Vec<CodeAction> {
        let Some(opened) = self.open.get(&question.path) else {
            return Vec::new();
        };
        let text = &question.text;
        let place = diagnostics::Place {
            uri: &opened.uri,
            text,
            encoding: self.encoding,
        };
        // All the line of the cursor.
        let start = text.position(question.offset, self.encoding).line;
        let is_there = |one: &c_ide::Diagnostic| {
            let first = text.position(one.range.start, self.encoding).line;
            (start..=end.line).contains(&first)
        };
        let found = self.wrong_in(project, &question.path, text).into_iter();
        found
            .filter(is_there)
            .filter_map(|one| place.action(&one))
            .collect()
    }

    /// The time left before reading the files that contain a macro that has changed. `None` when there are none.
    fn pause_of_old(&self) -> Option<Duration> {
        let project = self.project.as_ref().filter(|_| !self.disk.is_behind)?;
        let pause = if self.is_saved { PAUSE } else { LONG_PAUSE };
        let left = pause.saturating_sub(self.last.elapsed());
        (project.old_files().len() > 0).then_some(left)
    }

    /// Reads some of the files that contain a macro that has changed, those that are open first.
    fn read_old(&mut self) {
        let is_time = self.pause_of_old() == Some(Duration::ZERO);
        let Some(project) = self.project.as_ref().filter(|_| is_time) else {
            return;
        };
        let open = self.open.keys().filter_map(|path| project.find_file(path));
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
        let open = &self.open;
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
        let progress = self.client.start("reading the project");
        self.disk.start();
        self.disk.is_looking = false;
        (self.disk.is_behind, self.disk.is_build_new) = (false, false);
        let open = self.texts();
        let reader = Reader {
            added: &self.disk.added,
            folder: &self.folder,
            open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
            progress: &|percentage| {
                self.reading.percentage.store(percentage, Ordering::Relaxed);
                progress.report(percentage);
            },
        };
        let index = match self.first.index.as_deref() {
            Some("none") => None,
            Some(folder) => IndexFile::in_folder(Path::new(folder), &self.folder),
            None => IndexFile::of(&self.folder),
        };
        let found = without_crash(|| match &index {
            Some(index) => read_with_index(&reader, Modes::default(), index),
            None => read_project(&reader, Modes::default()),
        });
        self.late = None;
        match found {
            Ok(found) => {
                let project = found.project;
                let system = read_system(&project, found.system);
                let missing = found.missing;
                (self.disk.stamps, self.disk.build) = (found.stamps, found.build);
                // The first question would wait for it.
                self.cache.prepare(&project);
                let count = project.files().count();
                let is_long = found.count >= INDEXED.max(count / INDEXED_PART);
                match index.filter(|_| is_long) {
                    Some(index) => index.save(&project, give_memory_back),
                    None => give_memory_back(),
                }
                let time = start.elapsed().as_secs_f32();
                let framework = system
                    .as_ref()
                    .and_then(|Headers(system)| system.folders.framework());
                let with = framework.map_or_else(String::new, |one| {
                    format!(", with {} in {}", one.name, one.root.display())
                });
                progress.end(Some(format!("{count} files in {time:.1} s{with}")));
                if let Some(missing) = missing {
                    let message = format!(
                        "{} is not found, so its names are unknown: {} can say where it is",
                        missing.name, missing.variable
                    );
                    self.client.say(MessageType::Warning, message);
                }
                (self.project, self.system) = (Some(project), system);
                self.beyond = OnceLock::new();
                (self.ways, self.built) = (found.ways, found.built);
                self.late = None;
                self.late = found.late.map(|late| self.wait_for(late));
                self.select_again();
            }
            Err(error) => {
                progress.end(None);
                let message = format!("the project can't be read: {error}");
                self.client.say(MessageType::Error, message);
            }
        }
        self.known = open;
        self.ready = Instant::now();
        self.check_all();
        self.reading.is_on.store(false, Ordering::Relaxed);
        // What was asked in the meantime had no answer.
        self.client.dim_again();
        self.client.hint_again();
    }

    fn wait_for(&self, late: Late) -> JoinHandle<Settled> {
        let tasks = self.tasks.clone();
        thread::spawn(move || {
            let settled = late.wait();
            // Nobody listens when the server stops.
            let _ = tasks.send(Task::Settled);
            settled
        })
    }

    /// Gives to the project what Kbuild says, and waits for it if needed.
    fn settle(&mut self) {
        let (Some(late), Some(project)) = (self.late.take(), &mut self.project) else {
            return;
        };
        let Ok(settled) = late.join() else {
            eprintln!("letoscope: a mistake while reading Kbuild");
            return;
        };
        (self.built, self.disk.build) = settled.apply(project);
        self.cache = Cache::default();
        self.cache.prepare(project);
        give_memory_back();
        self.select_again();
        self.check_all();
        self.client.dim_again();
        self.client.hint_again();
    }

    fn open(&mut self, path: String, uri: Uri, text: Arc<Text>) {
        self.unchecked.insert(path.clone());
        // Most files are the same as on the disk when they are opened.
        let project = self.project.as_ref();
        if project.is_some_and(|project| has_text(project, &path, &text)) {
            self.known.insert(path.clone(), text.clone());
        } else {
            self.changed.insert(path.clone());
        }
        match self.open.get_mut(&path) {
            Some(opened) => opened.change(text),
            None => {
                self.open.insert(path.clone(), Opened::new(uri, text));
            }
        }
        self.add(path);
    }

    /// Reads the whole text of a file, even if it isn't finished.
    fn accept(&mut self, path: &str) {
        let Some(opened) = self.open.get_mut(path) else {
            return;
        };
        opened.is_accepted = true;
        if opened.half.is_some() {
            self.changed.insert(path.to_owned());
        }
    }

    /// The texts of the editor, as the project has to read them.
    fn texts(&self) -> HashMap<String, Arc<Text>> {
        let open = self.open.iter();
        let texts = open.map(|(path, opened)| (path.clone(), opened.read().clone()));
        texts.collect()
    }

    /// A C file that the user writes is one of the project before `git add`, once it is on the disk.
    fn add(&mut self, path: String) {
        let is_code = path.ends_with(".c") || path.ends_with(".h");
        let is_known = |project: &Project| project.find_file(&path).is_some();
        if !is_code
            || path.starts_with('/')
            || self.disk.added.contains(&path)
            || self.disk.ignored.contains(&path)
            || self.project.as_ref().is_none_or(is_known)
            || !self.folder.join(&path).is_file()
        {
            return;
        }
        if is_ignored(&self.folder, &path) {
            self.disk.ignored.insert(path);
            return;
        }
        self.disk.added.push(path);
        self.look();
    }

    /// Looks at the disk on another thread, and maybe reads what has changed there. The project can still answer.
    fn look(&mut self) {
        if self.disk.is_looking {
            self.disk.is_asked_again = true;
            return;
        }
        self.disk.start();
        self.disk.is_looking = true;
        let number = self.disk.number;
        let (folder, open) = (self.folder.clone(), self.texts());
        let (added, stamps) = (self.disk.added.clone(), self.disk.stamps.clone());
        let (mut build, known) = (self.disk.build.clone(), self.known.clone());
        let (client, tasks) = (self.client.clone(), self.tasks.clone());
        let needs_all = self.disk.is_behind || self.disk.is_build_new;
        let work = move || {
            // Its text is already in the project.
            let is_known = |path: &str| {
                let known = known.get(path);
                known.is_some_and(|known| {
                    fs::read(folder.join(path)).is_ok_and(|now| now == known.bytes())
                })
            };
            let modes = Modes::default();
            let found = difference(&folder, &added, modes, (&stamps, &mut build), is_known);
            let found = found.map_err(|error| error.to_string())?;
            if let (Difference::Code(paths), stamps) = found
                && !needs_all
            {
                return Ok(Found::Code(paths, stamps));
            }
            let progress = client.start("reading what has changed");
            let reader = Reader {
                added: &added,
                open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
                ..Reader::new(&folder)
            };
            let prepared = Prepared::read(&reader, modes).map(Prepared::wait);
            progress.end(None);
            let prepared = prepared.map_err(|error| error.to_string())?;
            Ok(Found::More(Box::new(prepared), open))
        };
        let thread = thread::Builder::new().stack_size(STACK).spawn(move || {
            let found = catch_unwind(AssertUnwindSafe(work));
            let found = found.unwrap_or_else(|_| Err("a mistake in letoscope".into()));
            // Nobody listens when the server stops.
            let renewal = Renewal { number, found };
            let _ = tasks.send(Task::Renewal(Box::new(renewal)));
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
            Ok(Found::Code(paths, stamps)) => {
                self.disk.stamps = stamps;
                self.beyond = OnceLock::new();
                let others = paths
                    .into_iter()
                    .filter(|path| !self.open.contains_key(path));
                self.changed.extend(others);
            }
            Ok(Found::More(prepared, open)) => self.replace(*prepared, open),
            Err(error) => {
                eprintln!("letoscope: the changes of the disk can't be read: {error}");
                if self.disk.is_behind {
                    self.read();
                }
            }
        }
        if std::mem::take(&mut self.disk.is_asked_again) {
            self.look();
        }
    }

    /// Replaces the project by a new version. `open` are the texts of the editor that it has.
    fn replace(&mut self, prepared: Prepared, open: HashMap<String, Arc<Text>>) {
        let reader = Reader {
            added: &self.disk.added,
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
        self.beyond = OnceLock::new();
        (self.ways, self.built) = (found.ways, found.built);
        self.select_again();
        (self.disk.stamps, self.disk.build) = (found.stamps, found.build);
        (self.disk.is_behind, self.disk.is_build_new) = (false, false);
        // What was typed in the meantime.
        let is_newer = |(path, opened): &(&String, &Opened)| open.get(*path) != Some(opened.read());
        let newer = self.open.iter().filter(is_newer);
        self.changed.extend(newer.map(|(path, _)| path.clone()));
        let closed = open.keys().filter(|path| !self.open.contains_key(*path));
        self.changed.extend(closed.cloned());
        self.known = open;
        self.check_all();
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
            self.check_all();
        }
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
            if let Some(opened) = self.open.get_mut(path) {
                opened.check(path, project);
            }
        }
        let open = &self.open;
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
                    if count == 1 && path.ends_with(".c") {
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
        if !self.client.is_waiting(&question.id) {
            return;
        }
        let needs_build = matches!(question.asked, Asked::Rename(_) | Asked::Needs);
        if needs_build || self.client.abilities.is_agent || self.selected.is_some() {
            self.settle();
        }
        /// Another program can change files all the time.
        const MOST: usize = 3;
        self.follow();
        // What is not finished has to be read when the question is about it.
        let opened = self.open.get(&question.path);
        let half = opened.and_then(|opened| opened.half.as_ref());
        match half {
            Some((_, lines)) if lines.contains(&question.offset) => {
                // This one comes by itself, when the cursor stops for a moment while the line is being written.
                if matches!(question.asked, Asked::Highlights) {
                    return self.client.answer(question.id, None::<()>);
                }
                self.accept(&question.path);
            }
            Some((text, _)) => question.text = text.clone(),
            None => {}
        }
        if matches!(question.asked, Asked::Rename(_)) {
            let half = self.open.iter().filter(|(_, opened)| opened.half.is_some());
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
            let reply = self.reply(&question);
            if question.asked.is_quiet() && !self.is_agent() {
                let reply = reply.unwrap_or_else(|error| {
                    eprintln!("letoscope: {}: {error}", question.path);
                    Reply::new(None::<()>)
                });
                return self.client.answer(question.id, reply.result);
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

    /// It can wait: see [`crate::client::Abilities`].
    fn is_agent(&self) -> bool {
        self.client.abilities.is_agent
    }

    /// Keeps a question until the project is read again.
    fn wait_with(&mut self, task: Task) {
        self.later.get_mut().expect(NO_CRASH).push(task);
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
        let mut files = c_ide::needed(project, &question.path, text, question.offset);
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
        if !self.client.is_waiting(&id) {
            return;
        }
        match reply {
            Ok(Reply {
                refusal: Some(reason),
                ..
            }) => self.client.fail(id, ErrorCode::RequestFailed, reason),
            Ok(Reply {
                message: Some((kind, message)),
                choice: None,
                result: Value::Null,
                ..
            }) => self.client.refuse(id, kind, message),
            // The message is after the answer, or the editor hides it with its own one.
            Ok(reply) => {
                match reply.choice {
                    Some(choice) => self.client.offer(id, choice),
                    None => {
                        let places = reply.result.as_array().map_or(0, Vec::len);
                        self.client.answer(id, reply.result);
                        if places > MANY_PLACES {
                            give_memory_back();
                        }
                    }
                }
                if let Some((kind, message)) = reply.message {
                    self.client.say(kind, message);
                }
            }
            Err(error) => {
                self.client.fail(id, ErrorCode::InternalError, &error);
                let message = format!("no answer, because of a mistake in letoscope: {error}");
                self.client.say(MessageType::Error, message);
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
        if !code.has_file(path) && self.disk.added.contains(path) {
            let message = format!("{path} is new, and is still being read: ask again soon");
            return Ok(Reply::nothing(MessageType::Info, message));
        }
        if !code.has_file(path) {
            let help = if path.starts_with('/') {
                "nor a header that it needs from the system"
            } else {
                "yet: it has to be saved, and not ignored by git"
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
                let found = c_ide::highlights(&code, path, text.bytes(), question.offset);
                let found = found.iter().map(|word| lsp::DocumentHighlight {
                    range: text.range(word, self.encoding),
                    kind: None,
                });
                Ok(Reply::new(found.collect::<Vec<_>>()))
            }
            Asked::Renamable => {
                let text = &question.text;
                let found = c_ide::renamable(&code, path, text.bytes(), question.offset);
                Ok(match found {
                    Ok(word) => Reply::new(text.range(&word, self.encoding)),
                    Err(reason) => Reply::refused(reason),
                })
            }
            Asked::Rename(ref name) => self.rename(&code, question, name),
            Asked::Fixes(end) => Ok(Reply::new(self.fixes(project, question, end))),
            Asked::Needs => Ok(self.explain(&code, question)),
            Asked::Dimmed | Asked::Hints(_) | Asked::Links | Asked::Format(_) => {
                Ok(Reply::new(None::<()>))
            }
            Asked::Outline => Ok(self.outline(&code, question)),
            Asked::Declaration => Ok(self.declare(&code, question)),
            Asked::Implementation => self.find_stored(&code, question),
            Asked::Partner => Ok(self.partner(&code, question)),
            Asked::Callables => {
                let found = callables(&code, question);
                Ok(Reply::new(found.map(|found| self.places().choice(found))))
            }
            Asked::Callers(ref name) => self.find_callers(&code, question, name),
            Asked::Calls(ref name) => Ok(self.find_calls(&code, question, name)),
        })
    }

    fn code<'a>(&'a self, project: &'a Project, read: c_ide::Read<'a>) -> Code<'a> {
        Code {
            project,
            system: self.system.as_ref().map(Headers::system),
            read,
            build: self.selected.as_ref().map(|one| &one.given),
            cache: Some(&self.cache),
        }
    }

    /// Changes the build that is looked at. An empty name is for all of them, and without any, the user picks one.
    fn select(&mut self, id: RequestId, name: Option<String>) {
        self.settle();
        if self.is_agent() && self.project.is_none() {
            return self
                .client
                .refuse(id, MessageType::Info, "the project can't be read");
        }
        let Some(name) = name else {
            return self.offer_builds(id);
        };
        match self.set_build(&name) {
            Ok(()) => {
                self.client.answer(id, None::<()>);
                let message = match &self.selected {
                    Some(one) => format!("looking at the build of {}", one.build.title()),
                    None => "looking at all the builds".into(),
                };
                self.client.say(MessageType::Info, message);
            }
            Err(error) => self.client.refuse(id, MessageType::Error, error),
        }
    }

    fn offer_builds(&self, id: RequestId) {
        let found = builds(&self.folder).into_iter();
        let mut found: Vec<_> = found
            .filter_map(|name| SelectedBuild::read(&self.folder, &name).ok())
            .collect();
        if found.is_empty() && self.selected.is_none() {
            let message = "no build is found in this project: there is no .config, sdkconfig or compile_commands.json";
            return self.client.refuse(id, MessageType::Info, message);
        }
        found.truncate(MOST_BUILDS);
        let options = found
            .iter()
            .map(|one| (one.title(), one.name.clone().into()));
        let mut options: Vec<(String, Value)> = options.collect();
        options.push(("all the builds".into(), "".into()));
        let message = match &self.selected {
            Some(one) => format!("Which build? Now: {}", one.build.name),
            None => "Which build? Now: all of them".into(),
        };
        self.client.offer(
            id,
            Choice {
                message,
                options,
                is_build: true,
            },
        );
    }

    fn set_build(&mut self, name: &str) -> io::Result<()> {
        self.selected = match (name, &self.project) {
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
        self.client.dim_again();
        Ok(())
    }

    /// After a new reading of the project.
    fn select_again(&mut self) {
        if self.late.is_some() {
            return;
        }
        let before = self.selected.take().map(|one| one.build.name);
        let Some(name) = before.or_else(|| self.first.build.take()) else {
            return;
        };
        if let Err(error) = self.set_build(&name) {
            let message = format!("looking at all the builds: {error}");
            self.client.say(MessageType::Warning, message);
        }
    }

    /// Reads the file of the build again when it has changed: `make menuconfig`.
    fn follow_build(&mut self) {
        let Some(one) = self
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
            let names = c_ide::kinds(code, path, known.bytes());
            // The other server has its colors.
            let names = if self.first.is_beside {
                Vec::new()
            } else {
                names
            };
            (c_ide::left_out(code, path, bytes), names)
        });
        let moved = Moved::new(known.bytes(), bytes);
        let names = names.into_iter();
        let names = names.filter_map(|(word, kind)| Some((moved.range(word)?, kind)));
        let names: Vec<_> = names.collect();
        let tokens = SemanticTokens {
            result_id: None,
            data: selected::colors(&parts, &names, &question.text, self.encoding),
        };
        self.client.answer(question.id, tokens);
    }

    /// The text of the editor is formatted, even when it isn't in the project yet.
    fn format(&mut self, question: Question, range: Option<lsp::Range>) {
        let id = question.id.clone();
        let (style, unknown) = match self.style_of(&question.path) {
            Ok(found) => found,
            Err(error) => return self.client.refuse(id, MessageType::Info, error),
        };
        let text = &question.text;
        let bytes = text.bytes();
        let part = range.map_or(0..bytes.len(), |range| {
            // Whole lines.
            let (start, end) = (
                text.offset(range.start, self.encoding),
                text.offset(range.end, self.encoding),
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
            Ok(c_ide::format_file(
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
                let line = text.position(at, self.encoding).line + 1;
                let message = format!("not formatted, line {line}: {message}");
                return self.client.refuse(id, MessageType::Info, message);
            }
            Ok(Err(NotFormatted::Wrong(error))) => {
                return self.client.refuse(id, MessageType::Error, error);
            }
            Err(error) => return self.client.refuse(id, MessageType::Error, error),
        };
        let edits = changes.into_iter().map(|(range, new_text)| TextEdit {
            range: text.range(&range, self.encoding),
            new_text,
        });
        self.client.answer(id, edits.collect::<Vec<_>>());
        if !unknown.is_empty() && !std::mem::replace(&mut self.has_said_style, true) {
            let message = format!(
                "the lines are not cut nor joined, so these settings of .clang-format are not followed: {}",
                unknown.join(", ")
            );
            self.client.say(MessageType::Info, message);
        }
    }

    /// The style of a file, and the settings that are not followed. `Err` says why there is none.
    fn style_of(&self, path: &str) -> Result<(Style, Vec<String>), String> {
        let path = self.folder.join(path);
        for folder in path.ancestors().skip(1) {
            for name in c_ide::STYLE_FILES {
                if let Ok(text) = std::fs::read_to_string(folder.join(name)) {
                    return Ok(Style::read(&text));
                }
            }
        }
        let name = self.first.style.as_deref().unwrap_or(USUAL_STYLE);
        let style = Style::of_name(name).ok_or("not formatted: there is no .clang-format")?;
        Ok((style, Vec::new()))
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
            text.offset(range.start, self.encoding),
            text.offset(range.end, self.encoding),
        );
        let known = self.known_text(&question);
        let moved = Moved::new(known.bytes(), text.bytes());
        let names = self.with_code(&question, |code| {
            let part = moved.around(start..end);
            c_ide::parameter_names(code, &question.path, known.bytes(), part)
        });
        let names = names.into_iter().filter_map(|one| {
            let start = moved.range(one.start..one.start)?.start;
            Some(ParameterName { start, ..one })
        });
        let names: Vec<_> = names.collect();
        let mut hints = hints::of_branches(&question.path, text, start..end, self.encoding);
        hints.extend(hints::of_parameters(&names, text, self.encoding));
        self.client.answer(question.id, hints);
    }

    fn link(&self, question: Question) {
        let text = &question.text;
        let found = self.with_code(&question, |code| {
            c_ide::includes(code, &question.path, text.bytes())
        });
        let links = found.into_iter().map(|(word, path)| DocumentLink {
            range: text.range(&word, self.encoding),
            target: Some(self.uri_of(&path)),
            ..DocumentLink::default()
        });
        self.client.answer(question.id, links.collect::<Vec<_>>());
    }

    fn explain(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let Some(found) = c_ide::needs(code, &question.path, text, question.offset) else {
            let message = "this file is not in the project";
            return Reply::nothing(MessageType::Info, message);
        };
        let build = self.selected.as_ref().map(|one| &*one.build.name);
        let built = self
            .built
            .as_ref()
            .and_then(|built| built.when(&question.path));
        let message = selected::explain(&found, build, built.as_deref());
        Reply::new(&message).with(Some(message))
    }

    /// The changes of the other files wait for a pause: this is asked at each letter, and the text of this file comes
    /// with the question. Nothing is said when there is no answer.
    fn complete(&self, question: Question, is_after_character: bool) {
        if !self.client.is_waiting(&question.id) {
            return;
        }
        let list = without_crash(|| Ok(self.propose(&question, is_after_character)));
        let list = list.unwrap_or_else(|error| {
            eprintln!("letoscope: completion: {error}");
            None
        });
        self.client.answer(question.id, list);
    }

    fn propose(&self, question: &Question, is_after_character: bool) -> Option<CompletionList> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(self.project.as_ref()?, &read);
        let text = &question.text;
        let found = c_ide::complete(&code, &question.path, text.bytes(), question.offset);
        let found = found.filter(|found| completion::is_useful(found, is_after_character))?;
        let range = text.range(&found.word, self.encoding);
        let position = |offset| text.position(offset, self.encoding);
        Some(completion::to_list(found, range, &position))
    }

    /// The parameters of the call around the cursor, as quickly as [`Self::complete`].
    fn help(&self, question: Question) {
        if !self.client.is_waiting(&question.id) {
            return;
        }
        let help = without_crash(|| Ok(self.signatures(&question)));
        let help = help.unwrap_or_else(|error| {
            eprintln!("letoscope: parameters: {error}");
            None
        });
        self.client.answer(question.id, help);
    }

    fn signatures(&self, question: &Question) -> Option<SignatureHelp> {
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(self.project.as_ref()?, &read);
        let text = question.text.bytes();
        let found = c_ide::signatures(&code, &question.path, text, question.offset)?;
        Some(signature::to_help(found, self.client.abilities.has_offsets))
    }

    /// Adds what `K` shows.
    fn detail(&self, id: RequestId, mut item: CompletionItem) {
        let data = item.data.clone();
        let data: Option<completion::Data> =
            data.and_then(|data| serde_json::from_value(data).ok());
        if let (Some(project), Some(data)) = (&self.project, data) {
            let read = |path: &str| Some(self.text(path)?.shared());
            let code = self.code(project, &read);
            let typed = self.open.get(&data.path).filter(|_| data.is_typed);
            let text = typed
                .map(|opened| opened.text.clone())
                .or_else(|| self.text(&data.path));
            let found = text.and_then(|text| {
                let found =
                    without_crash(|| Ok(c_ide::hover(&code, &data.path, text.bytes(), data.start)));
                let found = found.ok().flatten()?;
                Some(hover::to_markdown(&found, |shown| self.line(shown)))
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
        self.client.answer(id, item);
    }

    fn line(&self, shown: &Shown) -> Option<usize> {
        let position = self.text(&shown.path)?.position(shown.start, self.encoding);
        Some(position.line as usize + 1)
    }

    fn give_up(&self, question: Question, message: &str) {
        if question.asked.is_quiet() && !self.is_agent() {
            return self.client.answer(question.id, None::<()>);
        }
        self.client.refuse(question.id, MessageType::Info, message);
    }

    fn define(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let found = c_ide::definition(code, &question.path, text, question.offset);
        let shared = beyond::shared_at(text, question.offset);
        let shared =
            shared.filter(|(kind, name)| self.is_shared(code, *kind, name, found.as_ref()));
        let places = shared.map(|(kind, name)| {
            let places = self.beyond_places(kind, &name, true);
            (
                kind,
                beyond::same_processor(places, &question.path, |(path, _)| path),
            )
        });
        let Some((kind, places)) = places.filter(|(_, places)| !places.is_empty()) else {
            return self.lead_to(found.as_ref());
        };
        let mut list = self.locations(&places);
        // An option is defined in Kconfig: the C code can only give a value by default. A function can be written in C for some
        // processors, and in assembly for the others.
        let own = found.filter(|found| kind == Kind::Symbol && found.sure != Sure::Outside);
        if let Some(own) = own {
            if own.sure == Sure::Certain && self.selected.is_some() {
                return self.lead_to(Some(&own));
            }
            let own = own.places.into_iter().map(|one| (one.path, one.word));
            list.splice(0..0, self.locations(&own.collect::<Vec<_>>()));
        }
        Reply::new(list)
    }

    fn declare(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let found = c_ide::declaration(code, &question.path, text, question.offset);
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
        Reply::new(locations).with(found.and_then(doubt))
    }

    fn rename(&self, code: &Code, question: &Question, name: &str) -> io::Result<Reply> {
        let text = question.text.bytes();
        let renaming = c_ide::rename(code, &question.path, text, question.offset, name);
        let renaming = match renaming {
            Ok(renaming) => renaming,
            Err(reason) => return Ok(Reply::refused(reason)),
        };
        let files: Vec<usize> = (0..renaming.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            Ok(renaming.in_file(number))
        })?;
        let found: Result<Vec<_>, String> = found.into_iter().collect();
        let found = match found {
            Ok(found) => found,
            Err(reason) => return Ok(Reply::refused(reason)),
        };
        let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
        let mut left = Vec::new();
        let mut count = 0;
        for file in found.iter().filter(|file| !file.path.is_empty()) {
            let Some(text) = self.text(&file.path) else {
                return Ok(Reply::refused(format!("{} can't be read", file.path)));
            };
            let edits = file.places.iter().map(|word| TextEdit {
                range: text.range(word, self.encoding),
                new_text: name.to_owned(),
            });
            count += file.places.len();
            let edits: Vec<_> = edits.collect();
            if !edits.is_empty() {
                changes.insert(self.uri_of(&file.path), edits);
            }
            left.extend(file.unsure.iter().map(|word| {
                let line = text.position(word.start, self.encoding).line + 1;
                format!("{}:{line}", file.path)
            }));
        }
        let files = changes.len();
        let mut message =
            (files > 1).then(|| format!("{count} places in {files} files: they are not saved yet"));
        if !left.is_empty() {
            const SHOWN: usize = 5;
            let more = if left.len() > SHOWN { "..." } else { "" };
            let some = left[..left.len().min(SHOWN)].join(", ");
            let left = format!(
                "{} places are left, as they can be another thing: {some}{more}",
                left.len()
            );
            message =
                Some(message.map_or_else(|| left.clone(), |message| format!("{message}. {left}")));
        }
        let edit = WorkspaceEdit {
            changes: Some(changes),
            ..WorkspaceEdit::default()
        };
        Ok(Reply::new(edit).with(message))
    }

    /// As the editor names it when it is open.
    fn uri_of(&self, path: &str) -> Uri {
        let open = self.open.get(path).map(|opened| opened.uri.clone());
        open.unwrap_or_else(|| uri::from_path(&self.folder.join(path)))
    }

    fn outline(&self, code: &Code, question: &Question) -> Reply {
        let to_lsp = |symbol| symbols::in_file(symbol, &question.text, self.encoding);
        let found = c_ide::outline(code, &question.path);
        let found: Option<Vec<_>> = found.map(|found| found.into_iter().map(to_lsp).collect());
        Reply::new(found)
    }

    fn partner(&self, code: &Code, question: &Question) -> Reply {
        let path = &question.path;
        let found = c_ide::partners(code, path);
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
                    is_build: false,
                })
            }
        }
    }

    /// The names of the project with some letters, the best ones first.
    fn search(&mut self, id: RequestId, typed: &str) {
        if !self.client.is_waiting(&id) {
            return;
        }
        self.follow();
        if self.is_agent() && !self.is_renewed() {
            return self.wait_with(Task::Search(id, typed.to_owned()));
        }
        let reply = without_crash(|| self.names_with(&id, typed));
        self.send(id, reply);
    }

    fn names_with(&self, id: &RequestId, typed: &str) -> io::Result<Reply> {
        let Some(project) = &self.project else {
            let message = "the project could not be read";
            return Ok(Reply::nothing(MessageType::Error, message));
        };
        let read = |path: &str| Some(self.text(path)?.shared());
        let search = c_ide::search(&self.code(project, &read), typed);
        let parts: Vec<usize> = (0..search.parts()).collect();
        let found = in_parallel(&parts, |&part| {
            // At each letter, the editor cancels the last question.
            if !self.client.is_waiting(id) {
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

    fn describe(&self, code: &Code, question: &Question) -> Reply {
        let text = question.text.bytes();
        let shared = beyond::shared_at(text, question.offset);
        if let Some((Kind::Option, name)) = &shared
            && let Some(value) = self.about_option(name)
        {
            return Reply::new(hover_of(value));
        }
        let found = c_ide::hover(code, &question.path, text, question.offset);
        let hover = found.and_then(|found| {
            let line = |shown: &Shown| self.line(shown);
            let value = match self.first.is_beside {
                true => hover::of_builds(&found, line)?,
                false => hover::to_markdown(&found, line),
            };
            let summary = self.is_agent().then(|| self.summary(code, question));
            let value = match summary.flatten() {
                Some(summary) => format!("{value}\n\n---\n\n{summary}"),
                None => value,
            };
            Some(lsp::Hover {
                range: Some(question.text.range(&found.word, self.encoding)),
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
        let Some(search) = c_ide::uses(code, &question.path, text, question.offset) else {
            // The text of a device.
            let device =
                beyond::shared_at(text, question.offset).filter(|(kind, _)| *kind == Kind::Device);
            let places = device.map(|(_, name)| {
                let mut places = self.locations(&self.beyond_places(Kind::Device, &name, false));
                places.extend(self.drivers(code, &name));
                places
            });
            return Ok(Reply::new(places));
        };
        let (mut places, mut count) = self.all_uses(&search, question, with_declarations)?;
        if let Some((kind, name)) = beyond::shared_at(text, question.offset)
            && self.is_shared(code, kind, &name, None)
        {
            let others = self.beyond_places(kind, &name, false);
            if kind == Kind::Option && !others.is_empty() {
                // It is the same one everywhere.
                count.unsure = 0;
            }
            places.extend(self.locations(&others));
        }
        // The list can't show the doubt.
        Ok(Reply::new(places).with(count.doubt(&search.name)))
    }

    fn all_uses(
        &self,
        search: &c_ide::Search,
        question: &Question,
        with_declarations: bool,
    ) -> io::Result<(Vec<Location>, Count)> {
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.client.is_waiting(&question.id) {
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
            let places = list.iter();
            let places = places.map(|one| self.location(path, &text, &one.word));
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
        let search = c_ide::uses(code, &question.path, text, question.offset)?;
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
        if let Some(callers) = c_ide::callers(code, &question.path, text, question.offset) {
            let files: Vec<usize> = (0..callers.count()).collect();
            let found = in_parallel(&files, |&number| Ok(callers.in_file(number).addresses));
            let mut addresses = found.ok()?.concat();
            addresses.truncate(MOST_ADDRESSES);
            let fields = callers.through_pointers(&addresses);
            let mut fields: Vec<String> = fields.fields().map(|one| quoted(&one)).collect();
            fields.sort();
            fields.dedup();
            let left = fields.len().saturating_sub(MOST);
            fields.truncate(MOST);
            if left > 0 {
                fields.push(format!("and {left} other fields"));
            }
            if !fields.is_empty() {
                let fields = fields.join(", ");
                lines.push(format!(
                    "it can also be called through {fields}, where it is stored"
                ));
            } else if !addresses.is_empty() {
                lines.push("its address is taken: it can also be called through a pointer".into());
            }
        }
        Some(lines.join("\n\n"))
    }

    /// The names of the files that are not C.
    fn beyond(&self) -> &Index {
        /// How many files each thread reads at once.
        const GROUP: usize = 64;
        self.beyond.get_or_init(|| {
            let files = self
                .disk
                .stamps
                .keys()
                .filter(|path| Language::of(path).is_some());
            let mut files: Vec<&String> = files.collect();
            files.sort();
            let groups: Vec<&[&String]> = files.chunks(GROUP).collect();
            let read = in_parallel(&groups, |group| {
                let mut index = Index::default();
                for path in *group {
                    // One that is gone has nothing.
                    let bytes = std::fs::read(self.folder.join(path)).unwrap_or_default();
                    index.add(path, &beyond_c::text_of(&bytes));
                }
                Ok(index)
            });
            let mut all = Index::default();
            read.unwrap_or_default()
                .into_iter()
                .for_each(|one| all.join(one));
            all
        })
    }

    /// Whether the files that are not C can say something of a name of the C code.
    fn is_shared(&self, code: &Code, kind: Kind, name: &str, found: Option<&Definitions>) -> bool {
        // A local name, or a field, is not the one of the linker.
        let is_known = found.is_none_or(|found| found.name == name);
        kind != Kind::Symbol || is_known && c_ide::can_be_shared(code, name)
    }

    /// The definitions of a name outside the C code, or everything about it. For a device, the trees that have it.
    fn beyond_places(
        &self,
        kind: Kind,
        name: &str,
        only_definitions: bool,
    ) -> Vec<(String, Range<usize>)> {
        let index = self.beyond();
        let find = |name: &str| {
            let mut found = index.definitions(kind, name);
            if !only_definitions || kind == Kind::Device {
                found.extend(index.uses(kind, name));
            }
            found
        };
        let mut found = find(name);
        if found.is_empty() && kind == Kind::Option {
            found = beyond::without_module(name).map(find).unwrap_or_default();
        }
        // The other processors are not in the selected build.
        let outside = self.selected.iter().flat_map(|one| &one.given.outside);
        let outside: Vec<_> = outside.collect();
        let found = found.into_iter().filter(|one| {
            !outside
                .iter()
                .any(|folder| one.path.starts_with(&***folder))
        });
        found
            .map(|one| (one.path.to_owned(), one.start..one.start + one.length))
            .collect()
    }

    fn locations(&self, places: &[(String, Range<usize>)]) -> Vec<Location> {
        let mut texts: HashMap<&str, Option<Arc<Text>>> = HashMap::new();
        let found = places.iter().filter_map(|(path, word)| {
            let text = texts
                .entry(path)
                .or_insert_with(|| self.text(path))
                .clone()?;
            (word.end <= text.bytes().len()).then(|| self.location(path, &text, word))
        });
        found.collect()
    }

    /// The drivers for a device: `.compatible = "vendor,chip"`.
    fn drivers(&self, code: &Code, device: &str) -> Vec<Location> {
        let files = c_ide::files_with_field(code, beyond::COMPATIBLE);
        let device = format!("\"{device}\"");
        let found = in_parallel(&files, |path| {
            let Some(text) = self.text(path) else {
                return Ok(Vec::new());
            };
            let words = text.bytes().windows(device.len()).enumerate();
            let words = words.filter(|(_, part)| *part == device.as_bytes());
            let found =
                words.map(|(at, _)| self.location(path, &text, &(at + 1..at + device.len() - 1)));
            Ok(found.collect::<Vec<_>>())
        });
        found.unwrap_or_default().concat()
    }

    fn about_option(&self, name: &str) -> Option<String> {
        let index = self.beyond();
        let mut found = index.definitions(Kind::Option, name);
        let mut name = name;
        if found.is_empty() {
            name = beyond::without_module(name)?;
            found = index.definitions(Kind::Option, name);
        }
        let about = found.into_iter().filter_map(|place| {
            let line = self
                .text(place.path)?
                .position(place.start, self.encoding)
                .line
                + 1;
            Some((index.about(place)?, format!("{}:{line}", place.path)))
        });
        let about: Vec<_> = about.collect();
        (!about.is_empty()).then(|| beyond::to_markdown(name, &about))
    }

    /// A question in a file that isn't C.
    fn answer_beyond(&self, question: Question, language: Language) {
        let id = question.id.clone();
        let text = beyond_c::text_of(question.text.bytes()).into_owned();
        let Some(name) = language.name_at(&text, question.offset) else {
            return self.client.answer(id, None::<()>);
        };
        let (kind, name) = (name.kind, name.text);
        let is_definition = matches!(
            question.asked,
            Asked::Definition | Asked::Declaration | Asked::Implementation
        );
        let answer = self.with_code(&question, |code| match question.asked {
            Asked::Hover if kind == Kind::Option => self
                .about_option(&name)
                .map(|value| Reply::new(hover_of(value))),
            _ if is_definition => {
                let mut found = match kind {
                    Kind::Device => self.drivers(code, &name),
                    _ => {
                        let places = self.beyond_places(kind, &name, true);
                        let places =
                            beyond::same_processor(places, &question.path, |(path, _)| path);
                        self.locations(&places)
                    }
                };
                if kind == Kind::Symbol {
                    let own = c_ide::as_definitions(code, &name, c_ide::shared(code, &name));
                    let own = own.places.into_iter().map(|one| (one.path, one.word));
                    found.extend(self.locations(&own.collect::<Vec<_>>()));
                }
                Some(Reply::new(found))
            }
            Asked::Uses { .. } => {
                let mut found = self.locations(&self.beyond_places(kind, &name, false));
                if kind == Kind::Device {
                    found.extend(self.drivers(code, &name));
                }
                for name in beyond::names_in_c(kind, &name) {
                    let Some(search) = c_ide::uses_of_name(code, &name) else {
                        continue;
                    };
                    let files: Vec<usize> = (0..search.count()).collect();
                    let own = in_parallel(&files, |&number| {
                        let (path, own) = search.in_file(number);
                        let places = own.list.into_iter().map(|one| (path.to_owned(), one.word));
                        Ok(self.locations(&places.collect::<Vec<_>>()))
                    });
                    found.extend(own.unwrap_or_default().concat());
                }
                Some(Reply::new(found))
            }
            _ => None,
        });
        match answer {
            Some(reply) if reply.is_nothing() && !question.asked.is_quiet() => {
                let message = format!("{name}: nothing else has it in this project");
                self.client.refuse(id, MessageType::Info, message);
            }
            Some(reply) => self.client.answer(id, reply.result),
            None => self.client.answer(id, None::<()>),
        }
    }

    fn places(&self) -> calls::Places<'_, impl Fn(&str) -> Option<Arc<Text>>> {
        calls::Places {
            folder: &self.folder,
            encoding: self.encoding,
            text: |path: &str| self.text(path),
        }
    }

    fn find_callers(&self, code: &Code, question: &Question, name: &str) -> io::Result<Reply> {
        let text = question.text.bytes();
        if !is_still(name, code, question) {
            return Ok(Reply::nothing(MessageType::Info, CHANGED));
        }
        let search = c_ide::callers(code, &question.path, text, question.offset);
        let Some(search) = search else {
            return Ok(Reply::new(None::<()>));
        };
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            let found = search.in_file(number);
            let mut count = calls::Count {
                addresses: found.addresses.len(),
                ..calls::Count::default()
            };
            for call in &found.calls {
                count.calls += call.places.len();
                let is_unsure = call.sure == Sure::CantTell;
                count.unsure += if is_unsure { call.places.len() } else { 0 };
            }
            let places = self.places();
            let path = found.calls.first().map(|call| call.other.path.clone());
            let text = path.and_then(|path| self.text(&path));
            let calls = found.calls.into_iter();
            let calls = calls.filter_map(|call| places.call(call, text.as_deref()?));
            let calls = calls.map(|(from, places)| CallHierarchyIncomingCall::new(from, places));
            Ok((calls.collect::<Vec<_>>(), count, found.addresses))
        })?;
        let mut total = calls::Count::default();
        let mut list = Vec::new();
        let mut addresses = Vec::new();
        for (calls, count, own) in found {
            list.extend(calls);
            addresses.extend(own);
            total.calls += count.calls;
            total.unsure += count.unsure;
            total.addresses += count.addresses;
        }
        // The same function in a table of each driver: they say the same thing.
        addresses.truncate(MOST_ADDRESSES);
        let search = search.through_pointers(&addresses);
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            let found = search.in_file(number);
            let count = found.iter().map(|call| call.places.len()).sum::<usize>();
            let places = self.places();
            let path = found.first().map(|call| call.other.path.clone());
            let text = path.and_then(|path| self.text(&path));
            let calls = found.into_iter();
            let calls = calls.filter_map(|call| places.call(call, text.as_deref()?));
            let calls = calls.map(|(from, places)| CallHierarchyIncomingCall::new(from, places));
            Ok((calls.collect::<Vec<_>>(), count))
        })?;
        for (calls, count) in found {
            list.extend(calls);
            total.possible += count;
        }
        Ok(Reply::new(list).with(total.doubt(name)))
    }

    /// The functions that a field can have. For any other name, its definition.
    fn find_stored(&self, code: &Code, question: &Question) -> io::Result<Reply> {
        let text = question.text.bytes();
        let path = &question.path;
        let Some(mut search) = c_ide::stored(code, path, text, question.offset) else {
            let found = c_ide::with_same_name(code, path, question.offset);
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
                if !self.client.is_waiting(&question.id) {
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
            let found = c_ide::with_same_name(code, path, question.offset);
            if found.is_empty() {
                let message = format!("{name}: no function of the project is stored there");
                return Ok(Reply::nothing(MessageType::Info, message));
            }
            return Ok(self.lead_by_name(code, found));
        }
        let found = c_ide::as_definitions(code, &name, functions);
        let message = match &found.places[..] {
            [_] => Some(format!("{name}: the only function that is stored there")),
            _ => None,
        };
        Ok(self.lead_to(Some(&found)).with(message))
    }

    /// Nothing says which structure it is.
    fn lead_by_name(&self, code: &Code, found: Vec<c_linker::Place>) -> Reply {
        let found = c_ide::as_definitions(code, "", found);
        let message = "found by the name of the field only: they can be in other structures";
        self.lead_to(Some(&found)).with(Some(message.to_owned()))
    }

    fn find_calls(&self, code: &Code, question: &Question, name: &str) -> Reply {
        let text = question.text.bytes();
        if !is_still(name, code, question) {
            return Reply::nothing(MessageType::Info, CHANGED);
        }
        let Some(mut found) = c_ide::calls(code, &question.path, text, question.offset) else {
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
        if self.open.contains_key(path) && known.is_some() {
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
            range: text.range(word, self.encoding),
        }
    }
}

const CHANGED: &str = "the code has changed since this list was made: ask again";

fn callables(code: &Code, question: &Question) -> Option<Vec<Callable>> {
    let text = question.text.bytes();
    c_ide::callables(code, &question.path, text, question.offset)
}

/// Whether the function of a list is still at the same place: the file can have changed since then.
fn is_still(name: &str, code: &Code, question: &Question) -> bool {
    let found = callables(code, question);
    found.is_some_and(|found| found.iter().any(|one| one.name == name))
}

/// What to send to the editor.
struct Reply {
    result: Value,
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
            result: serde_json::to_value(result).expect("messages are plain data"),
            message: None,
            choice: None,
            refusal: None,
        }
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
    fn installed(&self) -> Option<&Installed> {
        self.0.folders.framework()
    }

    fn system(&self) -> c_ide::System<'_> {
        let Self(system) = self;
        let has_framework = self.installed().is_some();
        c_ide::System {
            project: &system.project,
            main: System::MAIN,
            headers: &system.headers,
            framework: has_framework.then_some(self),
        }
    }
}

impl Framework for Headers {
    fn written(&self, header: &str) -> Option<(&str, [usize; 2])> {
        let written = self.0.written.get(header)?;
        Some((&written.path, written.counts))
    }

    fn count_examples(&self) -> usize {
        self.installed().map_or(0, Installed::count_examples)
    }

    fn count_uses(&self, name: &str) -> usize {
        self.installed().map_or(0, |one| one.count_uses(name))
    }

    fn paths_with(&self, name: &str) -> HashMap<&str, usize> {
        let found = self.installed().map(|one| one.paths_with(name));
        found.unwrap_or_default()
    }

    fn is_in_reach(&self, file: &str, header: &str) -> bool {
        self.installed()
            .is_none_or(|one| one.is_in_reach(file, header))
    }

    fn needed_before(&self, header: &str) -> Option<&str> {
        self.0.needs.get(header).map(|path| &**path)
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
        (Sure::Certain, _) | (Sure::DependsOnBuild | Sure::CantTell, [_, _, ..]) => None,
        (Sure::DependsOnBuild, [place]) if let Some(when) = &place.when => {
            Some(format!("{name}: only when {}", shortened(when, MOST_SHOWN)))
        }
        (Sure::DependsOnBuild, [_]) => Some(format!("{name}: depends on the build")),
        (Sure::DependsOnBuild, []) => Some(format!(
            "{name}: depends on the build, and is not defined in the code"
        )),
        (Sure::CantTell, [_]) => Some(format!("{name}: can't tell if it is the right one")),
        (Sure::CantTell, []) => Some(format!("{name}: can't tell where it is defined")),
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
        let place = c_ide::Place {
            path: "a.c".into(),
            word: 0..1,
            when: None,
        };
        let say = |sure, places: &[c_ide::Place]| {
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
            let place = c_ide::Place {
                when: Some(when.into()),
                ..place.clone()
            };
            say(Sure::DependsOnBuild, &[place])
        };
        assert_eq!(with("CHIP = esp32"), "run: only when CHIP = esp32");
        assert!(with(&"é".repeat(1000)).len() < 400);
    }
}
