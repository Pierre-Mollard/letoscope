//! The project, and the thread that owns it. It takes the changes and the questions one after the other, so each answer
//! is about the text that the editor had when it asked.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use c_ide::{Cache, Code, Definitions, Framework, Shown, Sure};
use c_linker::Project;
use c_linker_load::{
    Installed, Modes, Reader, System, SystemFolders, in_parallel, read_project, update,
};
use gen_lsp_types::{
    self as lsp, CompletionItem, Definition, DefinitionResponse, Documentation, Location,
    MarkupContent, MarkupKind, MessageType,
};
use lsp_server::{ErrorCode, RequestId};

use crate::client::Client;
use crate::completion;
use crate::hover::{self, shortened};
use crate::text::{Encoding, Text};
use crate::uri;

/// A change is taken into account after this time without any other message, or when a question comes.
const PAUSE: Duration = Duration::from_millis(300);

/// An answer that comes later than this could move the cursor when the user is doing something else.
const TOO_LATE: Duration = Duration::from_secs(2);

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
    Open(String, Arc<Text>),
    Close(String),
    Answer(Question),
    /// The details of a name that is proposed.
    Detail(RequestId, Box<CompletionItem>),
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

#[derive(Clone, Copy)]
pub enum Asked {
    Definition,
    Hover,
    Uses {
        with_declarations: bool,
    },
    Completion {
        /// The editor asks because of a character such as `.`, and not of a letter.
        is_after_character: bool,
    },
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
    /// What the last questions have read.
    cache: Cache,
    /// When it started to be read, and when it was ready.
    since: SystemTime,
    ready: Instant,
    /// The files that are open in the editor.
    open: HashMap<String, Arc<Text>>,
    /// The files that are open, or that were: what the project knows of them.
    known: HashMap<String, Arc<Text>>,
    /// Those that can be different from what the project knows.
    changed: BTreeSet<String>,
}

impl Worker {
    /// Starts to read a project.
    pub fn start(client: Arc<Client>, folder: PathBuf, encoding: Encoding) -> Self {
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
            cache: Cache::default(),
            since: SystemTime::now(),
            ready: Instant::now(),
            open: HashMap::new(),
            known: HashMap::new(),
            changed: BTreeSet::new(),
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
    pub fn open(&self, path: &str, text: Arc<Text>) {
        self.send(Task::Open(path.to_owned(), text));
    }

    pub fn close(&self, path: &str) {
        self.send(Task::Close(path.to_owned()));
    }

    pub fn ask(&self, question: Question) {
        self.send(Task::Answer(question));
    }

    pub fn detail(&self, id: RequestId, item: CompletionItem) {
        self.send(Task::Detail(id, Box::new(item)));
    }
}

impl Owner {
    fn run(mut self, tasks: &Receiver<Task>) {
        self.read();
        loop {
            let task = if self.changed.is_empty() {
                tasks.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                tasks.recv_timeout(PAUSE)
            };
            match task {
                Ok(Task::Open(path, text)) => self.open(path, text),
                Ok(Task::Close(path)) => {
                    self.open.remove(&path);
                    // What was not saved is lost.
                    self.changed.insert(path);
                }
                Ok(Task::Answer(question)) => match question.asked {
                    Asked::Completion { is_after_character } => {
                        self.complete(question, is_after_character);
                    }
                    _ => self.answer(question),
                },
                Ok(Task::Detail(id, item)) => self.detail(id, *item),
                Err(RecvTimeoutError::Timeout) => {
                    if !self.update() {
                        self.read();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Reads the whole project, with the text of the files that are open.
    fn read(&mut self) {
        // The memory of the old one is needed.
        (self.project, self.system) = (None, None);
        self.cache = Cache::default();
        self.reading.percentage.store(0, Ordering::Relaxed);
        self.reading.is_on.store(true, Ordering::Relaxed);
        (self.since, self.changed) = (SystemTime::now(), BTreeSet::new());
        let start = Instant::now();
        let progress = self.client.start("reading the project");
        let open = &self.open;
        let reader = Reader {
            folder: &self.folder,
            open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
            progress: &|percentage| {
                self.reading.percentage.store(percentage, Ordering::Relaxed);
                progress.report(percentage);
            },
        };
        let found = without_crash(|| read_project(&reader, Modes::default()));
        match found {
            Ok(found) => {
                let project = found.project;
                let system = read_system(&project, found.system);
                let missing = found.missing;
                let count = project.files().count();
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
                self.cache.prepare(&project);
                (self.project, self.system) = (Some(project), system);
            }
            Err(error) => {
                progress.end(None);
                let message = format!("the project can't be read: {error}");
                self.client.say(MessageType::Error, message);
            }
        }
        self.known = self.open.clone();
        self.ready = Instant::now();
        self.reading.is_on.store(false, Ordering::Relaxed);
    }

    fn open(&mut self, path: String, text: Arc<Text>) {
        // Most files are the same as on the disk when they are opened. Reading a header again would be long.
        if !self.known.contains_key(&path) && self.is_on_disk(&path, &text) {
            self.known.insert(path.clone(), text.clone());
        } else {
            self.changed.insert(path.clone());
        }
        self.open.insert(path, text);
    }

    /// Whether a file has this text on the disk, and already had it when the project was read.
    fn is_on_disk(&self, path: &str, text: &Text) -> bool {
        let path = self.folder.join(path);
        let changed = fs::metadata(&path).and_then(|found| found.modified());
        changed.is_ok_and(|changed| changed < self.since)
            && fs::read(&path).is_ok_and(|bytes| bytes == text.bytes())
    }

    /// Takes the changes of the files into account. `false` when the whole project has to be read again.
    fn update(&mut self) -> bool {
        let changed = std::mem::take(&mut self.changed);
        let Some(project) = &mut self.project else {
            return true;
        };
        let open = &self.open;
        let reader = Reader {
            open: &|path| open.get(path).map(|text| text.bytes().to_vec()),
            ..Reader::new(&self.folder)
        };
        let mut needs_more = false;
        for path in changed {
            if project.find_file(&path).is_none() {
                continue;
            }
            let text = match open.get(&path) {
                Some(text) => text.clone(),
                None => match fs::read(self.folder.join(&path)) {
                    Ok(bytes) => Arc::new(Text::new(bytes)),
                    Err(_) => return false,
                },
            };
            if self.known.get(&path) == Some(&text) {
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
                Ok(None) => return false,
                Err(error) => {
                    eprintln!("letoscope: {path}: {error}");
                    return false;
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
        true
    }

    fn answer(&mut self, question: Question) {
        if !self.client.is_waiting(&question.id) {
            return;
        }
        // The editor jumps when the answer comes, whatever the user does then: it can't come late.
        let is_ready = self.update();
        if !is_ready {
            let message = "the project is read again after a change: ask again soon";
            self.give_up(question.id, MessageType::Info, message);
            return self.read();
        }
        if question.since < self.ready || question.since.elapsed() > TOO_LATE {
            let message = "it was busy with something long: ask again";
            return self.give_up(question.id, MessageType::Info, message);
        }
        let Some(project) = &self.project else {
            let message = "the project could not be read";
            return self.give_up(question.id, MessageType::Error, message);
        };
        let path = &question.path;
        let read = |path: &str| Some(self.text(path)?.shared());
        let code = self.code(project, &read);
        if !code.has_file(path) {
            let help = if path.starts_with('/') {
                "nor a header that it needs from the system"
            } else {
                "yet. After `git add`, restart the server"
            };
            let message = format!("{path} is not a file of the project, {help}");
            return self.give_up(question.id, MessageType::Warning, &message);
        }
        if path.starts_with('/') && self.text(path).is_none_or(|text| text != question.text) {
            let message = "the changes in a header of the system are not followed";
            return self.give_up(question.id, MessageType::Warning, message);
        }
        let id = question.id.clone();
        let done = without_crash(|| match question.asked {
            Asked::Definition => self.define(&code, question),
            Asked::Hover => self.describe(&code, question),
            Asked::Completion { is_after_character } => {
                self.complete(question, is_after_character);
                Ok(())
            }
            Asked::Uses { with_declarations } => self.find_uses(&code, question, with_declarations),
        });
        // Nothing is said when the editor cancelled it.
        if let Err(error) = done
            && self.client.is_waiting(&id)
        {
            self.client.fail(id, ErrorCode::InternalError, &error);
            let message = format!("no answer, because of a mistake in letoscope: {error}");
            self.client.say(MessageType::Error, message);
        }
    }

    fn code<'a>(&'a self, project: &'a Project, read: c_ide::Read<'a>) -> Code<'a> {
        Code {
            project,
            system: self.system.as_ref().map(Headers::system),
            read,
            cache: Some(&self.cache),
        }
    }

    /// The changes of the other files wait for a pause: this is asked at each letter, and the text of this file comes
    /// with the question. Nothing is said when there is no answer.
    fn complete(&self, question: Question, is_after_character: bool) {
        if !self.client.is_waiting(&question.id) {
            return;
        }
        let read = |path: &str| Some(self.text(path)?.shared());
        let list = self.project.as_ref().and_then(|project| {
            let code = self.code(project, &read);
            let text = question.text.bytes();
            let found = without_crash(|| {
                Ok(c_ide::complete(
                    &code,
                    &question.path,
                    text,
                    question.offset,
                ))
            });
            let found = found.unwrap_or_else(|error| {
                eprintln!("letoscope: completion: {error}");
                None
            });
            let found = found.filter(|found| completion::is_useful(found, is_after_character))?;
            let range = question.text.range(&found.word, self.encoding);
            let position = |offset| question.text.position(offset, self.encoding);
            Some(completion::to_list(found, range, &position))
        });
        self.client.answer(question.id, list);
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
            let text = typed.cloned().or_else(|| self.text(&data.path));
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

    /// The message is after the answer, or the editor hides it with its own one.
    fn give_up(&self, id: RequestId, kind: MessageType, message: &str) {
        self.client.answer(id, None::<()>);
        self.client.say(kind, message);
    }

    fn define(&self, code: &Code, question: Question) -> io::Result<()> {
        let text = question.text.bytes();
        let found = c_ide::definition(code, &question.path, text, question.offset);
        let mut texts: HashMap<&str, Option<Arc<Text>>> = HashMap::new();
        let locations = found.as_ref().map(|found| {
            let places = found.places.iter().filter_map(|place| {
                let text = texts.entry(&place.path);
                let text = text.or_insert_with(|| self.text(&place.path));
                Some(self.location(&place.path, text.as_ref()?, &place.word))
            });
            Definition::LocationList(places.collect())
        });
        let locations: Option<DefinitionResponse> = locations.map(Into::into);
        self.client.answer(question.id, locations);
        if let Some(message) = found.as_ref().and_then(doubt) {
            self.client.say(MessageType::Info, message);
        }
        Ok(())
    }

    fn describe(&self, code: &Code, question: Question) -> io::Result<()> {
        let text = question.text.bytes();
        let found = c_ide::hover(code, &question.path, text, question.offset);
        let hover = found.map(|found| {
            let line = |shown: &Shown| self.line(shown);
            lsp::Hover {
                contents: MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: hover::to_markdown(&found, line),
                }
                .into(),
                range: Some(question.text.range(&found.word, self.encoding)),
            }
        });
        self.client.answer(question.id, hover);
        Ok(())
    }

    fn find_uses(
        &self,
        code: &Code,
        question: Question,
        with_declarations: bool,
    ) -> io::Result<()> {
        let text = question.text.bytes();
        let Some(search) = c_ide::uses(code, &question.path, text, question.offset) else {
            self.client.answer(question.id, None::<Vec<Location>>);
            return Ok(());
        };
        let files: Vec<usize> = (0..search.count()).collect();
        let found = in_parallel(&files, |&number| {
            if !self.client.is_waiting(&question.id) {
                return Err(io::Error::other("cancelled by the editor"));
            }
            let (path, mut found) = search.in_file(number);
            let list = &mut found.list;
            list.retain(|one| with_declarations || !one.is_declaration);
            let text = if list.is_empty() {
                None
            } else {
                self.text(path)
            };
            let mut count = Count {
                unknown: found.unknown,
                ..Count::default()
            };
            let Some(text) = text else {
                return Ok((Vec::new(), count));
            };
            count.uses = list.iter().filter(|one| !one.is_declaration).count();
            count.unsure = list.iter().filter(|one| !one.is_sure).count();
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
        }
        self.client.answer(question.id, places);
        // The list can't show it.
        if let Some(message) = count.doubt(&search.name) {
            self.client.say(MessageType::Info, message);
        }
        Ok(())
    }

    /// The text of a file, as the project knows it.
    fn text(&self, path: &str) -> Option<Arc<Text>> {
        let known = self.known.get(path).cloned();
        known.or_else(|| Some(Arc::new(Text::new(fs::read(self.folder.join(path)).ok()?))))
    }

    fn location(&self, path: &str, text: &Text, word: &Range<usize>) -> Location {
        Location {
            uri: uri::from_path(&self.folder.join(path)),
            range: text.range(word, self.encoding),
        }
    }
}

/// Reads the headers of the system. Without them, the answers about the project are the same.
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
}

impl Count {
    fn doubt(&self, name: &str) -> Option<String> {
        let mut doubts = Vec::new();
        if self.unsure > 0 {
            doubts.push(format!(
                "can't tell for {} of {} uses",
                self.unsure, self.uses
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
    match (found.sure, &found.places[..]) {
        (Sure::Certain, _) | (Sure::DependsOnBuild | Sure::CantTell, [_, _, ..]) => None,
        (Sure::DependsOnBuild, [place]) if let Some(when) = &place.when => {
            Some(format!("{name}: only when {}", shortened(when)))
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
fn without_crash<T>(work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let found = catch_unwind(AssertUnwindSafe(work));
    found.unwrap_or_else(|_| Err(io::Error::other("it crashed, see the log of the editor")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_that_are_not_sure() {
        let say = |uses, unsure, unknown| {
            let count = Count {
                uses,
                unsure,
                unknown,
            };
            count.doubt("run").unwrap_or_default()
        };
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
