//! Reads a project from the disk, on all the processor cores, and gives the linker what the build files say.
//! The commands and the LSP server both use it.

#[path = "by_path.rs"]
mod by_path;
#[path = "commands.rs"]
mod commands;
#[path = "disk.rs"]
mod disk;
#[path = "../../build-files/src/bin/build-files/files.rs"]
pub mod files;
#[path = "folders.rs"]
mod folders;
mod index;
#[path = "left.rs"]
mod left;
#[path = "modes.rs"]
mod modes;
#[path = "other.rs"]
mod other;
#[path = "pointers.rs"]
mod pointers;
mod selected;
#[path = "system.rs"]
mod system;
#[path = "together.rs"]
mod together;

use commands::Commands;
pub use disk::{
    BuildChange, BuildFiles, BuildTexts, Dates, Difference, Folders, Stamp, Stamps, build_change,
    difference, files_with_word,
};
use disk::{Paths, Summary};
use folders::FolderConditions;
pub use hardware_files::text_of;
pub use index::{ForIndex, IndexFile, SavedBuild, Summaries};
use left::Left;
pub use left::Leftovers;
pub use modes::Modes;
pub use other::{has_other_names, other_file};
pub use pointers::{follow_pointers, pointer_links};
use selected::LeftWays;
pub use selected::{Explained, SelectedBuild, Ways, builds, configurations};
pub use system::{System, SystemFolders};
pub use together::Built;
use together::Reading;
use together::has_kbuild;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use build_files::{
    Build, Compiled, Condition, Folder, FolderKind, KbuildMacro, KbuildSearches, ProductKind,
    Targets,
};
use c_linker::{
    FileContent, FileId, GivenMacro, Kept, OtherFile, Part, Program, Project, SavedProject,
    TextHash,
};
use c_parser::{
    BuildWhen, GivenIncludes, IncludedFiles, Includes, Macros, SearchFolder, SearchPath,
    SearchPaths, Source, is_template,
};

/// Files in other languages that can include a C header.
const OTHERS: [&str; 10] = [
    "S", "cpp", "cc", "cxx", "hpp", "hh", "hxx", "inl", "dts", "dtsi",
];

/// Where the files of a project are read: on the disk, except for those that an editor is changing.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    pub folder: &'a Path,
    /// The text of a file that is open in an editor, from its path in the project.
    pub open: &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync),
    /// Folders with headers, that the user gives: they come before those of the system.
    pub include: &'a [PathBuf],
    /// The builds whose files can say what the project doesn't.
    pub leftovers: &'a Leftovers,
    /// Called when one more hundredth of the C files is read, with their number out of 100.
    pub progress: &'a (dyn Fn(usize) + Sync),
    /// How long the build files can be waited for. After that, the project is read without them: see [`Found::unread`]. `None`
    /// to always wait, and 0 to never do it.
    pub patience: Option<Duration>,
}

impl<'a> Reader<'a> {
    /// Only the disk.
    pub fn new(folder: &'a Path) -> Self {
        Self {
            folder,
            open: &|_| None,
            include: &[],
            leftovers: &left::ALL,
            progress: &|_| {},
            patience: None,
        }
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        if let Some(text) = (self.open)(path) {
            return Ok(text);
        }
        let path = self.folder.join(path);
        with_path(&path, fs::read(&path))
    }
}

/// Reads every `.c` and `.h` file of a folder, and the other files that they include. Those that
/// can't be read are reported and left out.
pub fn project(folder: &Path) -> io::Result<Project> {
    let (project, _) = project_and_build(folder, Modes::default())?;
    Ok(project)
}

/// The same, with what Kbuild says of the files, for Linux and U-Boot.
pub fn project_and_build(folder: &Path, modes: Modes) -> io::Result<(Project, Option<Built>)> {
    let found = read_project(&Reader::new(folder), modes)?;
    Ok((found.project, found.built))
}

/// What is known of a project.
pub struct Found {
    pub project: Project,
    pub built: Option<Built>,
    /// What the other build files say of each C file.
    pub ways: Arc<Ways>,
    /// Where its compiler looks for the headers of the system.
    pub system: SystemFolders,
    /// All its files, with those that are not read, and what they were on the disk before the reading.
    pub stamps: Stamps,
    /// Its folders, as they were then.
    pub folders: Folders,
    /// The files that say how it is built. Some of them are not files of the project, or don't exist yet.
    pub build: BuildFiles,
    /// What the index needs besides the project: see [`IndexFile::save`].
    pub for_index: ForIndex,
    /// How many C files were really read.
    pub count: usize,
    /// The index was there, but following what has changed since then takes time. It should be written again.
    pub is_index_old: bool,
    /// What Kbuild says, when it is not known yet. Until then, some answers have too many places. It only happens with
    /// [`read_with_index`].
    pub late: Option<Late>,
    /// The build files, when they are long to read: the project is as if it had none. It has to be read again with them.
    pub unread: Option<UnreadBuild>,
}

/// The build files that are still being read on another thread.
pub struct UnreadBuild {
    build: Receiver<Box<StartedBuild>>,
    texts: BuildTexts,
    /// The files that they can use.
    listed: TextHash,
    /// What is already known of the code.
    known: ForIndex,
}

impl UnreadBuild {
    fn start(texts: &BuildTexts, paths: &Paths, listed: TextHash, modes: Modes) -> Self {
        let (sender, build) = mpsc::channel();
        let (own, paths) = (texts.clone(), paths.clone());
        let read = move || {
            let started = StartedBuild::read(&own, &paths, modes);
            // Nobody waits for it when the project is read again in the meantime.
            let _ = sender.send(Box::new(started));
        };
        let thread = thread::Builder::new().stack_size(STACK).spawn(read);
        thread.expect("the computer has room for a thread");
        Self {
            build,
            texts: texts.clone(),
            listed,
            known: ForIndex::default(),
        }
    }

    /// Waits for it, then does the first part of the reading of the project with them.
    pub fn prepare(mut self, reader: &Reader, modes: Modes) -> io::Result<Prepared> {
        let known = std::mem::take(&mut self.known);
        let build = self.build.recv();
        let build = build.map_err(|_| io::Error::other("a mistake in the build files"))?;
        let ready = Some((build, self.texts, self.listed));
        Ok(Prepared::after(reader, modes, &known, || None, false, ready)?.wait())
    }
}

/// What the build files say, when the project is ready before them.
pub enum Late {
    /// Only what Kbuild says is not known yet.
    Kbuild {
        reading: Reading,
        texts: BuildTexts,
        given: GivenMacros,
    },
    /// Nothing is read yet: the files are the same as in the index, so where the headers are is already known.
    All {
        texts: BuildTexts,
        /// All the files, then those that the project has read.
        paths: Paths,
        files: Vec<String>,
        modes: Modes,
        include: Vec<PathBuf>,
    },
}

/// The same, once it is known.
pub struct Settled {
    built: Option<Built>,
    files: BuildFiles,
    given: GivenMacros,
    others: Option<FromBuild>,
}

/// What the server keeps of it.
pub struct Applied {
    pub built: Option<Built>,
    pub files: BuildFiles,
    /// `None` when they are already known.
    pub ways: Option<Arc<Ways>>,
    pub system: Option<SystemFolders>,
}

/// The macros that the build files give to each file.
type GivenMacros = HashMap<String, Vec<GivenMacro>>;

impl Late {
    /// Waits for it.
    pub fn wait(self) -> Settled {
        match self {
            Self::Kbuild {
                reading,
                texts,
                given,
            } => Settled {
                built: reading.end(),
                files: texts.files(),
                given,
                others: None,
            },
            Self::All {
                texts,
                paths,
                files,
                modes,
                include,
            } => {
                let started = StartedBuild::read(&texts, &paths, modes);
                let mut conditions = FolderConditions::new(&started.build);
                // It gives their numbers to the conditions, that the project already has.
                search_paths(&started, &paths.all, &mut conditions);
                let folders = (&started.commands, &*include);
                let mut others = FromBuild::new(&started, conditions, &files, folders);
                Settled {
                    built: started.reading.and_then(Reading::end),
                    files: texts.files(),
                    given: std::mem::take(&mut others.given),
                    others: Some(others),
                }
            }
        }
    }
}

impl Settled {
    /// Gives it to the project. It is then the same as if the build files had been read first.
    pub fn apply(self, project: &mut Project) -> Applied {
        set_built(project, self.built.as_ref(), self.given);
        let others = self.others.map(|others| others.apply(project));
        let (ways, system) = others.unzip();
        Applied {
            built: self.built,
            files: self.files,
            ways,
            system,
        }
    }
}

/// The build files, once they are read. What Kbuild says is still being found.
struct StartedBuild {
    build: Build,
    reading: Option<Reading>,
    /// Those of the files that nothing else explains.
    commands: Commands,
    left: LeftWays,
}

impl StartedBuild {
    fn read(texts: &BuildTexts, paths: &Paths, modes: Modes) -> Self {
        // Without them, nothing is known of the build.
        let (made, all): (&[String], &[String]) = match modes.build_files {
            true => (&paths.first, &paths.all),
            false => (&[], &[]),
        };
        let has_kbuild = has_kbuild(made);
        let folder = texts.folder();
        let generated = match made {
            [] => Vec::new(),
            made => left::generated(folder, made, &paths.second),
        };
        let (own, others): (Vec<_>, Vec<_>) = generated
            .into_iter()
            .partition(|one| texts.leftovers.has(&one.build));
        let with_own = left::with_written(made, &own);
        let (mut build, with_generated) = thread::scope(|scope| {
            // Kbuild reads them with the rest.
            let is_needed = !own.is_empty() && !has_kbuild;
            let other = is_needed.then(|| scope.spawn(|| read_build(texts, &with_own)));
            let build = read_build(texts, made);
            (build, other.map(|other| other.join().expect(NO_CRASH)))
        });
        let reading = Built::start(texts.clone(), &with_own, &build, &own);
        let mut commands = Commands::read(texts, all, &build, has_kbuild);
        let known = build.compiled.iter().map(|one| &*one.file);
        let known: HashSet<&str> = known
            .chain(commands.by.keys().map(|path| &**path))
            .collect();
        let mut unexplained = left::unexplained(made, &known);
        let mut left = LeftWays {
            builds: paths.builds.clone(),
            explained: commands.by.clone(),
            choice: build.choice.clone(),
            ..LeftWays::default()
        };
        // Even when all of them are explained by one build.
        if !unexplained.is_empty() || !commands.by.is_empty() {
            let mut builds: Vec<Left> = others;
            builds.extend(own.iter().cloned());
            if !has_kbuild {
                builds.extend(left::commands(folder));
            }
            let builds = builds.into_iter().map(|one| one.build);
            left.builds.extend(builds);
            left::wait_for_them(texts);
        }
        // Only the files that nothing else explains: the rest stays as the project says it.
        let added = with_generated.into_iter().flat_map(|one| one.compiled);
        let added = added.filter(|one| unexplained.contains(&*one.file));
        let added: Vec<Compiled> = added.collect();
        let mut folders = Vec::new();
        for one in &added {
            unexplained.remove(&*one.file);
            let place = own.iter().find(|own| *own.path == *one.place.file);
            // It can be in a file that this one includes.
            let by = place.or(own.first()).map_or("", |own| &own.path);
            left.explained
                .entry(one.file.clone())
                .or_insert_with(|| by.into());
            let paths = one
                .folders
                .iter()
                .filter_map(|folder| folder.path.as_deref());
            let paths = paths.filter(|path| !has_files(all, path));
            folders.extend(paths.map(PathBuf::from));
        }
        folders.sort();
        folders.dedup();
        if !folders.is_empty() {
            commands.add_made(folder, folders);
        }
        left.unexplained = unexplained.into_iter().map(Box::from).collect();
        build.compiled.extend(added);
        Self {
            commands,
            reading,
            build,
            left,
        }
    }

    /// The C files that the build files of only one build explain.
    fn is_of_one_build(&self, path: &str) -> bool {
        self.left.explained.contains_key(path)
    }
}

/// What the build files say, except where the headers are and what Kbuild says.
struct FromBuild {
    given: GivenMacros,
    programs: Vec<Program>,
    conditions: (Vec<c_parser::Condition>, HashMap<String, usize>),
    /// The files that another tool can put in programs that nobody knows.
    unknown: HashSet<String>,
    ways: Arc<Ways>,
    system: SystemFolders,
}

impl FromBuild {
    /// `paths` are the files that the project reads.
    fn new<'b>(
        started: &'b StartedBuild,
        mut conditions: FolderConditions<'b>,
        paths: &[String],
        (commands, include): (&Commands, &[PathBuf]),
    ) -> Self {
        let build = &started.build;
        let mut given = given_macros(build, paths);
        // Another configuration can give other ones.
        for (path, macros) in &mut given {
            if started.is_of_one_build(path) {
                macros.iter_mut().for_each(|one| one.is_always = false);
            }
        }
        let given = given.into_iter();
        let given = given.map(|(path, macros)| (path.to_owned(), macros));
        let programs = programs(build, &mut conditions);
        // Another tool can put a file in programs that nobody knows.
        let has_other_tool = other_tools(build, paths);
        let mut ways = Ways::new(build, &has_other_tool);
        ways.left = started.left.clone();
        let is_unknown = |path: &&String| has_other_tool(path) || started.is_of_one_build(path);
        let unknown = paths.iter().filter(is_unknown);
        Self {
            given: given.collect(),
            programs,
            conditions: conditions.end(),
            unknown: unknown.cloned().collect(),
            ways: Arc::new(ways),
            system: commands.folders(SystemFolders::new()).with_given(include),
        }
    }

    /// Everything but the macros.
    fn apply(self, project: &mut Project) -> (Arc<Ways>, SystemFolders) {
        let (conditions, counts) = self.conditions;
        project.set_folder_conditions(conditions, &counts);
        project.set_programs(&self.programs, |path| !self.unknown.contains(path));
        (self.ways, self.system)
    }
}

fn set_built(project: &mut Project, built: Option<&Built>, mut given: GivenMacros) {
    let of_kbuild = built.iter().flat_map(|built| built.macros.iter());
    for (file, macros) in of_kbuild {
        add_given(&mut given, file, macros);
    }
    let given = given.iter();
    project.set_given_macros(given.map(|(path, macros)| (path.as_str(), macros.clone())));
    if let Some(built) = built.cloned() {
        project.set_apart(move |one, other| built.is_never(one, other));
    }
}

/// The same, when some files are open in an editor.
pub fn read_project(reader: &Reader, modes: Modes) -> io::Result<Found> {
    Prepared::read(reader, modes)?.finish(reader, Old::Nothing)
}

/// The same with what the last reading left on the disk. The result is the same as without it: a file is read again when it
/// has changed, or when something that it contains can mean something else.
pub fn read_with_index(reader: &Reader, modes: Modes, index: &IndexFile) -> io::Result<Found> {
    let Some(index) = index.open() else {
        return read_project(reader, modes);
    };
    let read = |can_continue: bool| {
        thread::scope(|scope| {
            let saved = scope.spawn(|| index.project());
            // A mistake there is not worth more than a slow start.
            let saved = || saved.join().ok().flatten();
            let others = index.others().unwrap_or_default();
            let prepared = Prepared::after(reader, modes, &others, saved, can_continue, None)?;
            prepared.end(reader, Old::Nothing)
        })
    };
    match read(true)? {
        Some(found) => Ok(found),
        None => Ok(read(false)?.expect("it only depends on the changes")),
    }
}

/// What is known from an older reading.
pub enum Old {
    Nothing,
    Project(Box<Project>),
}

/// The first part of the reading of a project: everything but the content of its C files, which takes the longest. It
/// doesn't need an older reading, so this one can still answer in the meantime.
pub struct Prepared {
    /// The files of the project, with those that are not read, and what they were on the disk.
    stamps: Stamps,
    folders: Folders,
    /// All their paths.
    listed: TextHash,
    /// When it has started.
    moment: SystemTime,
    /// The C files, and the other ones that they include, in order.
    paths: Vec<String>,
    texts: HashMap<String, TextHash>,
    summaries: Summaries,
    base: Base,
    others: Vec<Includes>,
    other_files: Vec<OtherFile>,
    unused_templates: Vec<String>,
    build: PreparedBuild,
    unread: Option<UnreadBuild>,
}

/// What is known of the build.
enum PreparedBuild {
    Known {
        from: Box<FromBuild>,
        built: BuiltLater,
        texts: BuildTexts,
    },
    /// It is the same as in the index: only the folders of the headers of the system are needed at once.
    Same {
        files: BuildFiles,
        system: SystemFolders,
        late: Late,
    },
}

/// What the reading starts from.
enum Base {
    /// The macros of all the headers, and what the index has.
    Macros(Box<Macros>, Option<Box<SavedProject>>),
    /// The project of the index, and the files that have changed since then. Everything else is the same.
    Project(Box<Project>, Vec<String>),
}

/// What Kbuild says, that is found on another thread.
enum BuiltLater {
    Reading(Option<Reading>),
    Known(Option<Built>),
}

impl BuiltLater {
    fn end(self) -> Option<Built> {
        match self {
            Self::Reading(reading) => reading.and_then(Reading::end),
            Self::Known(built) => built,
        }
    }
}

impl Prepared {
    pub fn read(reader: &Reader, modes: Modes) -> io::Result<Self> {
        Self::after(reader, modes, &ForIndex::default(), || None, false, None)
    }

    /// The same after what an index has. `saved` waits for its project, and `can_continue` says whether it can be used as it is when
    /// only some files have changed: [`Prepared::end`] can then fail. `ready` are the build files, when they are already read.
    fn after(
        reader: &Reader,
        modes: Modes,
        known: &ForIndex,
        saved: impl FnOnce() -> Option<SavedProject>,
        can_continue: bool,
        ready: Option<(Box<StartedBuild>, BuildTexts, TextHash)>,
    ) -> io::Result<Self> {
        let folder = reader.folder;
        let listing = disk::paths(reader)?;
        let mut paths = listing.all.clone();
        let moment = SystemTime::now();
        // Before they are read: a file that changes in the meantime then has another one.
        let stamp = |path: &String| Ok((path.clone(), Stamp::of(&folder.join(path))));
        let stamps: Stamps = in_parallel(&paths, stamp)?.into_iter().collect();
        let mut texts_of_build = BuildTexts::new(folder);
        texts_of_build.leftovers = reader.leftovers.clone();
        let listed = {
            let mut text = listing.first.join("\n");
            for path in listing.second.iter() {
                text.extend(["\n\n", path]);
            }
            TextHash::new(text.as_bytes())
        };
        // When nothing has changed there, the build files can wait: the index has what they say of the headers.
        let given = |build: &&SavedBuild| {
            build.paths == listed
                && build.leftovers == reader.leftovers.text()
                && build.given.iter().map(Path::new).eq(reader.include)
        };
        let same = known.build.as_ref().filter(given);
        let same = same.filter(|_| can_continue).and_then(|build| {
            let mut files: BuildFiles = build.files.iter().cloned().collect();
            let system = SystemFolders::saved(&build.folders)?;
            (build_change(folder, &mut files) != BuildChange::Build).then_some((files, system))
        });
        let ready = ready.filter(|(.., for_files)| *for_files == listed);
        let mut reading = None;
        let mut build = ready.map(|(started, texts, _)| {
            texts_of_build = texts;
            *started
        });
        if build.is_none() && same.is_none() {
            match reader.patience {
                Some(_) => {
                    let texts = &texts_of_build;
                    reading = Some(UnreadBuild::start(texts, &listing, listed, modes));
                }
                None => build = Some(StartedBuild::read(&texts_of_build, &listing, modes)),
            }
        }
        let read = |path: &str| reader.read(path);
        let code: Vec<_> = paths
            .iter()
            .filter(|path| is_c_file(path) || is_template(path) || is_other(path))
            .collect();
        let found = in_parallel(&code, |path| {
            let open = (reader.open)(path);
            let stamp = stamps[*path].filter(|_| open.is_none());
            let known = known.summaries.get(path.as_str());
            if let Some(known) = known.filter(|known| known.is_for(&stamp)) {
                return Ok(Ok(known.clone()));
            }
            let bytes = open.map_or_else(|| read(path), Ok);
            let summary = bytes.map(|bytes| Summary::new(path, &bytes, stamp, moment));
            Ok(summary
                .map(Arc::new)
                .map_err(|error| (path.to_string(), error)))
        })?;
        let with_names: Vec<&String> = paths.iter().filter(|path| has_other_names(path)).collect();
        // One that can't be read has no names.
        let other_files = in_parallel(&with_names, |path| {
            Ok(read(path).ok().and_then(|bytes| other_file(path, &bytes)))
        })?;
        let mut unread = None;
        if let (Some(reading), Some(patience)) = (reading, reader.patience) {
            let waits = !patience.is_zero();
            let started = waits.then(|| reading.build.recv_timeout(patience).ok());
            build = Some(match started.flatten() {
                Some(started) => *started,
                None => {
                    unread = Some(reading);
                    texts_of_build = BuildTexts::new(folder);
                    let modes = Modes { build_files: false };
                    StartedBuild::read(&texts_of_build, &listing, modes)
                }
            });
        }
        let mut lost = HashSet::new();
        let mut summaries = Summaries::default();
        for found in found {
            match found {
                Ok(one) => _ = summaries.insert(one.includes.path.clone(), one),
                Err((path, error)) => {
                    eprintln!("left out: {error}");
                    lost.insert(path);
                }
            }
        }
        let texts = code.iter().filter_map(|path| {
            let one = summaries.get(path.as_str())?;
            Some((path.to_string(), one.text))
        });
        let mut texts: HashMap<String, TextHash> = texts.collect();
        let in_c = code.iter().filter(|path| !is_other(path));
        let in_c = in_c.filter_map(|path| Some(&summaries.get(path.as_str())?.includes));
        let in_c: Vec<&Includes> = in_c.collect();
        // What the macros of the code say of the `#include`s, then what the build files say.
        let named = GivenIncludes::new(in_c.iter().copied());
        let with_build = |named: &GivenIncludes, build: &StartedBuild, paths: &[String]| {
            let mut included = commands::always_included(&build.build, paths);
            included.extend(build.commands.included.iter().cloned());
            let named = named.clone();
            named.with_build(commands::named_paths(&build.build), included)
        };
        let mut given = match &build {
            Some(build) => with_build(&named, build, &paths),
            None => named.clone(),
        };
        let completed = |one: &Includes, given: &GivenIncludes| {
            let mut one = one.clone();
            one.complete(given);
            one
        };
        const SHARE: usize = 2000;
        let shares: Vec<_> = in_c.chunks(SHARE).collect();
        let found = in_parallel(&shares, |share| {
            let mut included = IncludedFiles::default();
            let all = share.iter().map(|one| completed(one, &given));
            all.for_each(|one| included.add_found(&one));
            Ok(included)
        })?;
        let mut included = IncludedFiles::default();
        found.into_iter().for_each(|found| included.join(found));
        let is_there = |path: &&String| !lost.contains(*path);
        let headers = included.headers(paths.iter().filter(is_there).cloned());
        let all = &listing.all;
        paths.retain(|path| {
            let is_read = is_c_file(path) || headers.binary_search(path).is_ok();
            is_read && !lost.contains(path)
        });
        // A file that was included by its extension, or a template.
        for path in &paths {
            if !texts.contains_key(path) {
                texts.insert(path.clone(), TextHash::new(&read(path)?));
            }
        }
        let saved = saved();
        let changed = saved.as_ref().filter(|_| can_continue);
        let changed = changed.and_then(|saved| {
            let macros = saved.macros();
            let old = (0..macros.headers().len()).map(|id| macros.headers().path(id));
            let has_same_headers = old.eq(headers.iter().map(String::as_str));
            // Any file can include something else.
            let is_same = *macros.headers().second() == listing.second
                && macros.headers().given()
                    == &named.clone().with_build_of(macros.headers().given());
            let changed = changed_since(saved, &paths, &texts);
            let changed = changed.filter(|_| has_same_headers && is_same)?;
            let names = by_path::Reading::new(macros.headers(), &read);
            let is_right = |path: &String| {
                let one = summaries.get(path.as_str());
                one.is_none_or(|one| {
                    names.are_right_for(&completed(&one.includes, macros.headers().given()))
                })
            };
            changed.iter().all(is_right).then_some(changed)
        });
        let other_files = other_files.into_iter().flatten().collect();
        let unused_templates = included.unused_templates(&headers);
        // The files in another language that can include a header.
        let others = |is_compiled: &dyn Fn(&str) -> bool| {
            let others = all
                .iter()
                .filter(|path| is_other(path) && !is_compiled(path));
            let others = others.filter_map(|path| summaries.get(path.as_str()));
            others
                .map(|one| one.includes.clone())
                .collect::<Vec<Includes>>()
        };
        let (saved, changed) = match (saved, changed, same) {
            (Some(saved), Some(changed), Some((files, system))) => {
                let others = others(&|path| saved.macros().headers().is_compiled(path));
                let late = Late::All {
                    texts: texts_of_build,
                    files: paths.clone(),
                    paths: listing.clone(),
                    modes,
                    include: reader.include.to_vec(),
                };
                return Ok(Self {
                    stamps,
                    folders: listing.folders,
                    listed,
                    moment,
                    paths,
                    texts,
                    summaries,
                    base: Base::Project(Box::new(saved.into_project()), changed),
                    others,
                    other_files,
                    unused_templates,
                    build: PreparedBuild::Same {
                        files,
                        system,
                        late,
                    },
                    unread: None,
                });
            }
            (saved, changed, _) => (saved, changed),
        };
        let started = build.unwrap_or_else(|| {
            let started = StartedBuild::read(&texts_of_build, &listing, modes);
            given = with_build(&named, &started, all);
            started
        });
        let macros_of_headers = || {
            let found = in_parallel(&headers, |path| {
                let mut macros = Macros::default();
                macros.add(path, &Source::of_file(path, &read(path)?));
                Ok(macros)
            })?;
            let mut macros = Macros::default();
            for found in found {
                macros.join(found);
            }
            io::Result::Ok(macros)
        };
        // Kbuild takes longer than that, and only one thread.
        let mut macros = match &saved {
            None => Some(macros_of_headers()?),
            Some(_) => None,
        };
        let mut conditions = FolderConditions::new(&started.build);
        let mut searched = search_paths(&started, all, &mut conditions);
        add_commands(&mut searched, &started.commands, all);
        if let Some(reading) = &started.reading {
            add_kbuild(&mut searched, &reading.searches(), all);
        }
        // What a compiled file includes says who sees each header.
        let compiled = all.iter().filter_map(|path| {
            let one = summaries.get(path.as_str())?;
            let ways = searched.remove(path.as_str())?;
            Some((completed(&one.includes, &given), ways))
        });
        let compiled: Vec<_> = compiled.collect();
        let known: HashSet<&str> = compiled.iter().map(|(one, _)| &*one.path).collect();
        let others = others(&|path| known.contains(path));
        let search = SearchPaths::new(compiled);
        let changed = changed.zip(saved.as_ref()).and_then(|(changed, saved)| {
            let has_changed = |path: &str| changed.iter().any(|one| one == path);
            let is_same = saved.macros().has_search_paths(&search, has_changed)
                && *saved.macros().headers().given() == given;
            is_same.then_some(changed)
        });
        let base = match (saved, changed) {
            (Some(saved), Some(changed)) => Base::Project(Box::new(saved.into_project()), changed),
            (saved, _) => {
                let mut macros = macros.take().map_or_else(macros_of_headers, Ok)?;
                macros.set_second(listing.second.clone());
                macros.set_given_includes(given);
                macros.set_paths(search);
                // Kbuild gives all the folders.
                if started.reading.is_none() {
                    let choices = by_path::Reading::new(macros.headers(), &read).choices()?;
                    macros.set_choices(choices);
                }
                macros.headers().prepare();
                Base::Macros(Box::new(macros), saved.map(Box::new))
            }
        };
        let folders = (&started.commands, reader.include);
        let from = FromBuild::new(&started, conditions, &paths, folders);
        Ok(Self {
            stamps,
            folders: listing.folders,
            listed,
            moment,
            paths,
            texts,
            summaries,
            base,
            others,
            other_files,
            unused_templates,
            build: PreparedBuild::Known {
                from: Box::new(from),
                built: BuiltLater::Reading(started.reading),
                texts: texts_of_build,
            },
            unread,
        })
    }

    /// Waits for everything that is still being read.
    pub fn wait(self) -> Self {
        let build = match self.build {
            PreparedBuild::Known { from, built, texts } => PreparedBuild::Known {
                from,
                built: BuiltLater::Known(built.end()),
                texts,
            },
            same => same,
        };
        Self { build, ..self }
    }

    /// The second part. What can't have changed since an older reading is not read again.
    pub fn finish(self, reader: &Reader, old: Old) -> io::Result<Found> {
        let found = self.end(reader, old)?;
        Ok(found.expect("it was not asked to continue"))
    }

    /// The same. `None` when the project of the index can't follow what has changed.
    fn end(self, reader: &Reader, old: Old) -> io::Result<Option<Found>> {
        let read = |path: &str| reader.read(path);
        let texts = self.paths.iter();
        let texts = texts.map(|path| (path.as_str(), self.texts[path]));
        let has_index = matches!(&self.base, Base::Project(..) | Base::Macros(_, Some(_)));
        let mut changed = Vec::new();
        let (mut project, mut count) = match self.base {
            Base::Project(project, files) => {
                changed = files;
                (*project, 0)
            }
            Base::Macros(macros, saved) => {
                let kept = match (old, saved) {
                    (Old::Project(old), _) => old.keep(&macros, texts),
                    (_, Some(saved)) => saved.keep(&macros, texts),
                    _ => Kept::default(),
                };
                let left = self.paths.iter().filter(|path| !kept.has(path));
                let left: Vec<&String> = left.collect();
                let count = AtomicUsize::new(0);
                let read = |path: &&String| {
                    let bytes = read(path)?;
                    let content = FileContent::read(path, &Source::of_file(path, &bytes), &macros);
                    let before = count.fetch_add(1, Ordering::Relaxed);
                    let percent = |count: usize| count * 100 / left.len();
                    if percent(before + 1) > percent(before) {
                        (reader.progress)(percent(before + 1));
                    }
                    Ok(content)
                };
                let paths = self.paths.iter().map(String::as_str);
                let files = in_order(&left, read, |contents| kept.join(paths, contents))?;
                (Project::with_files(*macros, files), left.len())
            }
        };
        let mut is_index_old = has_index && (count > 0 || changed.len() > FEW_CHANGES);
        let (built, late, files, ways, system) = match self.build {
            PreparedBuild::Known {
                mut from,
                built,
                texts,
            } => {
                // The next start would not have to wait for the build files.
                is_index_old |= has_index && from.system.to_save().is_some();
                let (built, late) = match built {
                    // It would be the only thing to wait for.
                    BuiltLater::Reading(Some(reading))
                        if has_index && !is_index_old && !reading.is_ready() =>
                    {
                        let late = Late::Kbuild {
                            reading,
                            texts: texts.clone(),
                            given: from.given.clone(),
                        };
                        (None, Some(late))
                    }
                    built => (built.end(), None),
                };
                set_built(
                    &mut project,
                    built.as_ref(),
                    std::mem::take(&mut from.given),
                );
                let (ways, system) = from.apply(&mut project);
                (built, late, texts.files(), ways, system)
            }
            PreparedBuild::Same {
                files,
                system,
                late,
            } => (None, Some(late), files, Arc::default(), system),
        };
        let folders = system.to_save();
        let build = folders.map(|folders| {
            let files = files.iter();
            let files = files.map(|(path, file)| (path.clone(), file.for_later(self.moment)));
            SavedBuild {
                files: files.collect(),
                leftovers: reader.leftovers.text(),
                paths: self.listed,
                folders,
                given: reader
                    .include
                    .iter()
                    .map(|one| one.to_string_lossy().into())
                    .collect(),
            }
        });
        let mut for_index = ForIndex {
            summaries: self.summaries,
            build: build.filter(|_| !matches!(late, Some(Late::Kbuild { .. }))),
        };
        let mut unread = self.unread;
        if let Some(unread) = &mut unread {
            for_index.build = None;
            unread.known = std::mem::take(&mut for_index);
        }
        project.add_others(self.others);
        project.set_other_files(self.other_files);
        project.add_unused_templates(self.unused_templates);
        for path in &changed {
            match update(&mut project, reader, path) {
                Ok(Some(read)) => count += read,
                _ => return Ok(None),
            }
        }
        let old: Vec<FileId> = project.old_files().collect();
        count += old.len();
        if !read_old(&mut project, reader, &old).is_empty() {
            return Ok(None);
        }
        Ok(Some(Found {
            project,
            built,
            ways,
            system,
            stamps: self.stamps,
            folders: self.folders,
            build: files,
            for_index,
            count,
            is_index_old,
            late,
            unread,
        }))
    }
}

/// The files that have another text than in the index. `None` when there are other files, or when many of them have changed:
/// reading the project as the first time, with what the index still has, is then faster.
fn changed_since(
    saved: &SavedProject,
    paths: &[String],
    texts: &HashMap<String, TextHash>,
) -> Option<Vec<String>> {
    const MOST: usize = 50;
    /// A change of a header is long to follow.
    const MOST_HEADERS: usize = 3;
    let old = saved.files();
    if old.len() != paths.len() {
        return None;
    }
    let mut changed = Vec::new();
    for ((old, text), path) in old.zip(paths) {
        if old != path {
            return None;
        }
        if texts[path] != text {
            changed.push(path.clone());
        }
    }
    let headers = changed.iter().filter(|path| !path.ends_with(".c"));
    (changed.len() <= MOST && headers.count() <= MOST_HEADERS).then_some(changed)
}

/// What the build files link together.
fn programs<'b>(build: &'b Build, conditions: &mut FolderConditions<'b>) -> Vec<Program> {
    // An image has the same files as its program.
    let linked = build.products.iter();
    let linked = linked.filter(|one| one.kind != ProductKind::Image);
    let programs = linked.map(|one| {
        let mut part = |when: &'b Condition, path: &str| Part {
            path: path.into(),
            when: conditions.when(when),
        };
        let files = one.files.iter();
        let files = files.map(|(when, path)| part(when, path)).collect();
        let libraries = one.libraries.iter().filter(|library| library.is_inside);
        let libraries = libraries.map(|one| part(&one.when, &one.name)).collect();
        Program {
            name: one.path.clone(),
            when: conditions.when(&one.when),
            is_static: one.kind == ProductKind::StaticLibrary,
            files,
            libraries,
        }
    });
    programs.collect()
}

/// With more files than this that have changed, the index should be written again.
const FEW_CHANGES: usize = 10;

/// When a thread crashes, its message is already there.
const NO_CRASH: &str = "a thread crashed";

/// The one of the first thread, on Linux.
const STACK: usize = 8 << 20;

/// Everything that a project can build, and the names that can be asked to its build tool, as a text. The files are read
/// again: it can take some seconds. It needs a stack of 8 MB.
pub fn targets(folder: &Path) -> io::Result<String> {
    let paths = disk::paths(&Reader::new(folder))?.first;
    let texts = BuildTexts::new(folder);
    let read = |path: &str| texts.read(path);
    Ok(Targets::read(paths.iter().map(String::as_str), &read).text())
}

/// Reads the Makefiles of a project, without running them.
pub fn read_build(texts: &BuildTexts, paths: &[String]) -> Build {
    let read = |path: &str| texts.read(path);
    let names = paths.iter().map(String::as_str);
    let chosen = texts.leftovers.values();
    // The conditions are trees, and some of them are deep.
    thread::scope(|scope| {
        let started = thread::Builder::new().stack_size(STACK);
        let started = started.spawn_scoped(scope, || Build::read_chosen(names, &read, &chosen));
        let started = started.expect("the computer has room for a thread");
        started.join().expect(NO_CRASH)
    })
}

/// Whether a file is also compiled by a tool that is not read yet: the file of this tool is in one of
/// the folders around it. It can also be a file of CMake that nobody knows how to start.
fn other_tools(build: &Build, paths: &[String]) -> impl Fn(&str) -> bool + use<> {
    let tools = ["SConstruct", "BUILD.bazel"];
    let folder_of = |path: &str| {
        path.rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_owned()
    };
    let is_tool = |path: &&String| tools.contains(&path.rsplit('/').next().unwrap_or(path));
    let mut folders: HashSet<String> = paths
        .iter()
        .filter(is_tool)
        .map(|path| folder_of(path))
        .collect();
    // The line is only known for what is read.
    let unread = build
        .not_read
        .iter()
        .map(|one| &one.place)
        .filter(|place| place.line == 0);
    let unread = unread.filter(|place| place.file.ends_with("CMakeLists.txt"));
    folders.extend(unread.map(|place| folder_of(&place.file)));
    move |file| {
        let ends = file.match_indices('/').map(|(end, _)| end);
        let mut around = [""].into_iter().chain(ends.map(|end| &file[..end]));
        around.any(|folder| folders.contains(folder))
    }
}

/// The macros that the commands give to each C file. A file can be compiled in several ways.
pub fn given_macros<'b>(build: &'b Build, paths: &[String]) -> HashMap<&'b str, Vec<GivenMacro>> {
    let has_other_tool = other_tools(build, paths);
    let mut ways: HashMap<&str, Vec<&Compiled>> = HashMap::new();
    for one in build.compiled.iter().filter(|one| one.file.ends_with(".c")) {
        ways.entry(&one.file).or_default().push(one);
    }
    let given = ways.into_iter().map(|(file, ways)| {
        let is_always_in = |way: &&Compiled, name: &str| {
            let mut macros = way.macros.iter();
            macros.any(|one| *one.name == *name && one.when == Condition::Always)
        };
        let all = ways.iter().flat_map(|way| &way.macros);
        let macros = all.map(|one| GivenMacro {
            name: one.name.clone(),
            is_always: ways.iter().all(|way| is_always_in(way, &one.name)) && !has_other_tool(file),
        });
        (file, macros.collect())
    });
    given.collect()
}

/// Adds the macros that Kbuild gives to a file. When a Makefile also compiles it, only what both always give is
/// always there.
fn add_given(given: &mut HashMap<String, Vec<GivenMacro>>, file: &str, macros: &[KbuildMacro]) {
    let macros = macros.iter().map(|one| GivenMacro {
        name: one.name.clone(),
        is_always: one.is_always,
    });
    let macros: Vec<_> = macros.collect();
    let Some(known) = given.get_mut(file) else {
        given.insert(file.to_owned(), macros);
        return;
    };
    let is_always_in = |list: &[GivenMacro], name: &str| {
        let mut list = list.iter();
        list.any(|one| one.is_always && *one.name == *name)
    };
    let mut all = known.clone();
    all.extend(macros.iter().cloned());
    for one in &mut all {
        one.is_always = is_always_in(known, &one.name) && is_always_in(&macros, &one.name);
    }
    *known = all;
}

/// Whether a folder contains a file of the project. Otherwise, it is made by the build.
fn has_files(paths: &[String], folder: &str) -> bool {
    let inside = format!("{folder}/");
    let start = paths.partition_point(|path| *path < inside);
    let is_inside = |path: &String| path.starts_with(&inside);
    folder.is_empty() || paths.get(start).is_some_and(is_inside)
}

/// Adds where the headers of the files that Kbuild compiles are. One that is not there is made by the build:
/// it isn't in the project.
fn add_kbuild<'b>(
    searched: &mut HashMap<&'b str, Vec<SearchPath>>,
    searches: &KbuildSearches,
    paths: &'b [String],
) {
    let ways = searches.all.iter().map(|search| {
        let mut folders: Vec<_> = search.folders.iter().collect();
        folders.sort_by_key(|folder| folder.kind);
        let folders = folders.into_iter().filter_map(|folder| {
            let path = folder.path.as_ref()?;
            has_files(paths, path).then(|| SearchFolder {
                path: path.clone(),
                when: match folder.is_always {
                    true => BuildWhen::Always,
                    false => BuildWhen::Sometimes,
                },
                is_quoted: folder.kind == FolderKind::Quoted,
            })
        });
        SearchPath {
            folders: folders.collect(),
            when: BuildWhen::Sometimes,
            is_complete: true,
            ..SearchPath::default()
        }
    });
    let ways: Vec<_> = ways.collect();
    for (file, numbers) in &searches.files {
        // The path of the project: it lives longer.
        let Ok(at) = paths.binary_search_by(|path| path.as_str().cmp(file)) else {
            continue;
        };
        let known = searched.entry(&paths[at]).or_default();
        known.extend(numbers.iter().map(|&number| ways[number].clone()));
    }
}

/// Adds where the headers of the files that no build file explains are, from the commands of a build. Once some of them are known,
/// the closest headers are still taken for the others.
fn add_commands<'f>(
    searched: &mut HashMap<&'f str, Vec<SearchPath>>,
    commands: &Commands,
    paths: &'f [String],
) {
    if commands.ways.is_empty() {
        return;
    }
    for path in paths.iter().filter(|path| path.ends_with(".c")) {
        if let Some(ways) = commands.ways.get(path) {
            searched.insert(path, ways.clone());
        } else {
            searched.entry(path).or_insert_with(|| {
                vec![SearchPath {
                    is_unknown: true,
                    ..SearchPath::default()
                }]
            });
        }
    }
}

/// Where the compiler looks for the headers of each C file, for all the ways to compile it.
fn search_paths<'f, 'b: 'f>(
    started: &'b StartedBuild,
    paths: &'f [String],
    conditions: &mut FolderConditions<'b>,
) -> HashMap<&'f str, Vec<SearchPath>> {
    let build = &started.build;
    let has_other_tool = other_tools(build, paths);
    let unknown = || SearchPath {
        is_unknown: true,
        ..SearchPath::default()
    };
    let mut found: HashMap<&str, Vec<SearchPath>> = HashMap::new();
    let compiled = build.compiled.iter().filter(|one| one.file.ends_with(".c"));
    let mut compiled = compiled.peekable();
    if compiled.peek().is_none() {
        return found;
    }
    // They can include the same headers as the files of the Makefiles.
    let others = paths
        .iter()
        .filter(|path| path.ends_with(".c") && has_other_tool(path));
    found.extend(others.map(|path| (path.as_str(), vec![unknown()])));
    let mut known = HashMap::new();
    for one in compiled {
        // The files of a program often share the same list, and it can have hundreds of folders.
        let list = Arc::as_ptr(&one.folders);
        let known = known.entry(list);
        let mut way = known
            .or_insert_with(|| search_path(&one.folders, paths, conditions))
            .clone();
        way.when = conditions.when(&one.when);
        // `./configure` can add folders of the project. The options of the user usually don't.
        way.has_unknown_folder = one.unknown.iter().any(|(_, one)| one.is_incomplete());
        // Another configuration can have other folders.
        way.has_unknown_folder |= started.is_of_one_build(&one.file);
        way.is_open |= way.has_unknown_folder;
        // It says nothing of the headers: they are the closest ones, as without any build file.
        way.is_unknown |= way.has_unknown_folder && way.folders.is_empty();
        found.entry(&one.file).or_default().push(way);
    }
    found
}

/// The folders of a command that are in the project.
fn search_path<'b>(
    folders: &'b [Folder],
    paths: &[String],
    conditions: &mut FolderConditions<'b>,
) -> SearchPath {
    let mut way = SearchPath::default();
    let mut inside = Vec::with_capacity(folders.len());
    // First those that are only for `#include "a.h"`.
    let mut folders: Vec<_> = folders.iter().collect();
    folders.sort_by_key(|folder| folder.kind);
    for folder in folders {
        let Some(folder) = conditions.folder(folder) else {
            continue;
        };
        if has_files(paths, &folder.path) {
            inside.push(folder);
        } else {
            way.is_open = true;
        }
    }
    way.folders = inside.into();
    way
}

/// Reads a file of a project again after a change. Gives how many files were read, or `None` when the project can't
/// follow the change: it is still the one of before, and [`Prepared::finish`] can use it. After an error, it isn't right
/// anymore.
///
/// The files that contain a macro that has changed are then in [`Project::old_files`], for [`read_old`].
pub fn update(project: &mut Project, reader: &Reader, path: &str) -> io::Result<Option<usize>> {
    let read = |path: &str| reader.read(path);
    if has_other_names(path) {
        let bytes = read(path)?;
        if let Some(file) = other_file(path, &bytes) {
            project.replace_other_file(file, is_other(path).then(|| Includes::find(path, &bytes)));
        }
        if !is_c_file(path) {
            return Ok(Some(0));
        }
    }
    let code = match read(path) {
        Err(_) if project.find_file(path).is_some() => return Ok(None),
        code => code?,
    };
    let Some(changed) = project.change(path, &Source::of_file(path, &code)) else {
        return Ok(None);
    };
    // From here, the project isn't right until all of them are replaced.
    let contents = in_parallel(&changed, |&file| {
        let own = project.file(file).path();
        let bytes = read(own)?;
        if own != path && !project.has_text(file, &bytes) {
            return Err(io::Error::other(format!("{own} has changed too")));
        }
        let source = Source::of_file(own, &bytes);
        Ok(FileContent::read(own, &source, project.macros()))
    });
    project.replace(contents?);
    Ok(Some(changed.len()))
}

/// Reads some of the files again that contain a macro that has changed. Gives those that are not the same on the disk
/// anymore: they are left as they are, for [`update`].
pub fn read_old(project: &mut Project, reader: &Reader, files: &[FileId]) -> Vec<FileId> {
    let found = in_parallel(files, |&file| {
        let path = project.file(file).path();
        let bytes = reader.read(path).ok();
        let Some(bytes) = bytes.filter(|bytes| project.has_text(file, bytes)) else {
            return Ok(Err(file));
        };
        let source = Source::of_file(path, &bytes);
        Ok(Ok(FileContent::read(path, &source, project.macros())))
    });
    let found = found.expect("no error is given").into_iter();
    let (contents, others): (Vec<_>, Vec<_>) = found.partition(Result::is_ok);
    project.replace(contents.into_iter().flatten().collect());
    others.into_iter().filter_map(Result::err).collect()
}

/// Whether a file in another language can include a C header.
fn is_other(path: &str) -> bool {
    let kind = path.rsplit_once('.').map(|(_, kind)| kind);
    kind.is_some_and(|kind| OTHERS.contains(&kind))
}

fn is_c_file(path: &str) -> bool {
    path.ends_with(".c") || path.ends_with(".h")
}

/// Adds the path to the error.
pub fn with_path<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

/// The same, but `then` gets the results in order while the next ones are made: they don't stay all in memory.
pub fn in_order<T: Sync, R: Send, A>(
    items: &[T],
    work: impl Fn(&T) -> io::Result<R> + Sync,
    then: impl FnOnce(&mut dyn Iterator<Item = R>) -> A,
) -> io::Result<A> {
    let next = AtomicUsize::new(0);
    let done: Mutex<BTreeMap<usize, io::Result<R>>> = Mutex::default();
    let is_done = Condvar::new();
    /// Also when its thread crashes: nobody waits for it then.
    struct End<'e, D>(&'e AtomicUsize, &'e Mutex<D>, &'e Condvar);
    impl<D> Drop for End<'_, D> {
        fn drop(&mut self) {
            let known = self.1.lock();
            self.0.fetch_sub(1, Ordering::Release);
            drop(known);
            self.2.notify_all();
        }
    }
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let running = AtomicUsize::new(threads);
    let one_thread = || {
        let _end = End(&running, &done, &is_done);
        while let at = next.fetch_add(1, Ordering::Relaxed)
            && let Some(item) = items.get(at)
        {
            let found = work(item);
            done.lock().expect(NO_CRASH).insert(at, found);
            is_done.notify_all();
        }
    };
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(one_thread);
        }
        let mut error = None;
        let mut numbers = 0..items.len();
        let mut results = std::iter::from_fn(|| {
            let number = numbers.next()?;
            let mut known = done.lock().expect(NO_CRASH);
            loop {
                if let Some(found) = known.remove(&number) {
                    return found.map_err(|one| error = Some(one)).ok();
                }
                assert!(running.load(Ordering::Acquire) > 0, "{NO_CRASH}");
                known = is_done.wait(known).expect(NO_CRASH);
            }
        });
        let found = then(&mut results);
        match error {
            Some(error) => {
                // The other threads have nothing to do any more.
                next.store(items.len(), Ordering::Relaxed);
                Err(error)
            }
            None => Ok(found),
        }
    })
}

/// Does the same work on every item, on all the processor cores. The results are in the order of
/// the items.
pub fn in_parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> io::Result<R> + Sync,
) -> io::Result<Vec<R>> {
    let next = AtomicUsize::new(0);
    let one_thread = || {
        let mut results = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else {
                return io::Result::Ok(results);
            };
            results.push((at, work(item)?));
        }
    };
    let threads = thread::available_parallelism().map_or(1, |count| count.get());
    let mut results = Vec::with_capacity(items.len());
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(one_thread)).collect();
        for worker in workers {
            results.extend(worker.join().expect("a thread crashed")?);
        }
        io::Result::Ok(())
    })?;
    results.sort_by_key(|(at, _)| *at);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}
