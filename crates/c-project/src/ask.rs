//! What the questions have in common: finding what is asked, and printing places.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use c_linker::{
    Declared, FileId, GivenBuild, Kind, Link, LinkKind, NameId, Place, Project, Reference,
    Selected, Targets, View,
};
use c_parser::Condition;

use crate::load::{Built, Found, SelectedBuild, System, in_parallel, with_path};

/// How many definitions are printed for one name.
pub const SHOWN: usize = 10;

pub struct Asked<'p> {
    project: &'p Project,
    folder: &'p Path,
    /// What Kbuild says, for Linux and U-Boot.
    built: Option<&'p Built>,
    /// Without it, all the builds are there.
    build: Option<&'p OneBuild>,
    /// The files that were read again, to print their lines.
    texts: Mutex<HashMap<FileId, Arc<Text>>>,
}

/// The build that the user looks at.
pub struct OneBuild {
    build: SelectedBuild,
    given: Arc<GivenBuild>,
    /// Reading it takes longer than the rest, and it is the same for all the builds.
    system: Arc<System>,
}

/// A file, and where its lines start.
pub struct Text {
    bytes: Vec<u8>,
    lines: Vec<usize>,
}

/// What a question is about.
pub struct Subject {
    pub name: NameId,
    /// Its definitions, then its declarations. None when it is outside the project.
    pub places: Vec<Place>,
    /// All that has this name, even what only the files that use it know.
    is_everywhere: bool,
}

pub fn kind_name(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::Certain => "certain",
        LinkKind::DependsOnBuild => "depends on the build",
        LinkKind::Possible => "possible",
        LinkKind::CantTell => "can't tell",
        LinkKind::Outside => "outside the project",
    }
}

pub fn declared_name(declared: &Declared) -> &'static str {
    match declared.kind {
        Kind::Function => "function",
        Kind::Variable => "variable",
        Kind::Macro => "macro",
        Kind::Typedef => "typedef",
        Kind::Struct => "struct",
        Kind::Union => "union",
        Kind::Enum => "enum",
        Kind::EnumValue => "value of an enum",
    }
}

impl Text {
    fn new(bytes: Vec<u8>) -> Self {
        let ends = bytes.iter().enumerate();
        let ends = ends.filter(|(_, byte)| **byte == b'\n');
        let lines = [0].into_iter().chain(ends.map(|(at, _)| at + 1)).collect();
        Self { bytes, lines }
    }

    /// The line and the column of an offset, both from 1.
    pub fn position(&self, offset: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|&start| start <= offset);
        (line, offset - self.lines[line - 1] + 1)
    }

    pub fn line(&self, number: usize) -> String {
        let end = self.lines.get(number).copied();
        let bytes = &self.bytes[self.lines[number - 1]..end.unwrap_or(self.bytes.len())];
        String::from_utf8_lossy(bytes).trim().to_owned()
    }
}

impl OneBuild {
    pub fn read(
        folder: &Path,
        found: &Found,
        name: &str,
        before: Option<&Self>,
    ) -> io::Result<Self> {
        let build = SelectedBuild::read(folder, name)?;
        let given = build.given(folder, &found.project, &found.ways, found.built.as_ref());
        let system = match before {
            Some(before) => before.system.clone(),
            None => Arc::new(System::read(&found.project, found.system.clone())?),
        };
        Ok(Self {
            build,
            given: Arc::new(given),
            system,
        })
    }

    pub fn name(&self) -> &str {
        &self.build.name
    }

    pub fn title(&self) -> String {
        format!("in the build of {}", self.build.title())
    }
}

impl<'p> Asked<'p> {
    /// Gives the project as the selected build sees it. `None` for all the builds.
    pub fn with_build<T>(&self, answer: impl FnOnce(&Selected) -> T) -> Option<T> {
        let build = self.build?;
        let read = |path: &str| Some(fs::read(self.folder.join(path)).ok()?.into());
        let is_system = |name: &str| build.system.has(name);
        let selected = Selected::new(self.project, build.given.clone(), &read, &is_system);
        Some(answer(&selected))
    }

    pub fn new(
        project: &'p Project,
        folder: &'p Path,
        built: Option<&'p Built>,
        build: Option<&'p OneBuild>,
    ) -> Self {
        Self {
            project,
            folder,
            built,
            build,
            texts: Mutex::default(),
        }
    }

    pub fn project(&self) -> &'p Project {
        self.project
    }

    pub fn path(&self, file: FileId) -> &'p str {
        self.project.file(file).path()
    }

    pub fn text(&self, file: FileId) -> io::Result<Arc<Text>> {
        let mut texts = self.texts.lock().expect("no thread stops here");
        if let Some(text) = texts.get(&file) {
            return Ok(text.clone());
        }
        let path = self.folder.join(self.path(file));
        let text = Arc::new(Text::new(with_path(&path, fs::read(&path))?));
        texts.insert(file, text.clone());
        Ok(text)
    }

    pub fn line(&self, place: Place) -> io::Result<usize> {
        let start = self.project.declared(place).start();
        Ok(self.text(place.file)?.position(start).0)
    }

    /// `src/a.c:12  static int f(int a)`
    pub fn place(&self, place: Place) -> io::Result<String> {
        let line = self.line(place)?;
        let text = self.text(place.file)?.line(line);
        Ok(format!("{}:{line}  {text}", self.path(place.file)))
    }

    /// The options that a file needs, when Kbuild compiles it.
    pub fn built_when(&self, file: FileId) -> Option<String> {
        self.built?.when(self.path(file))
    }

    /// The definitions, one on each line, with what is special about them.
    pub fn definitions<'c>(
        &self,
        out: &mut String,
        list: impl Iterator<Item = (Place, &'c Condition)>,
    ) -> io::Result<()> {
        let list: Vec<_> = list.collect();
        let is_there = |selected: &Selected| {
            let links = list.iter().map(|&(place, condition)| Link {
                place,
                condition: condition.clone(),
            });
            links
                .map(|link| selected.has_link(&link))
                .collect::<Vec<_>>()
        };
        let are_there = self.with_build(is_there);
        let is_there = |at: usize| are_there.as_ref().and_then(|all| all[at]);
        let left = (0..list.len()).filter(|&at| is_there(at) != Some(false));
        let left: Vec<usize> = left.collect();
        let count = left.len();
        for &at in left.iter().take(SHOWN) {
            let (place, condition) = list[at];
            let _ = write!(out, "    {}", self.place(place)?);
            if self.project.declared(place).is_weak() {
                *out += "   weak";
            }
            if let Some(name) = self.project.alias_of(place) {
                let _ = write!(out, "   another name for {name}");
            }
            add_condition(out, condition);
            if are_there.is_some() && is_there(at).is_none() {
                *out += "   (can't tell for this build)";
            }
            out.push('\n');
        }
        add_rest(out, count);
        if count < list.len() {
            let others = list.len() - count;
            let _ = writeln!(out, "    and {others} in other builds");
        }
        Ok(())
    }

    /// The file of `src/a.c:12:4`, the line, and the column when there is one.
    pub fn read_place(&self, place: &str) -> Result<(FileId, usize, Option<usize>), String> {
        let mut parts = place.split(':');
        let path = parts.next().unwrap_or_default();
        let mut number = || parts.next().and_then(|part| part.parse::<usize>().ok());
        let (line, column) = (number(), number());
        let line = line.ok_or("a place is needed, such as src/main.c:12 or src/main.c:12:4\n")?;
        Ok((self.file(path)?, line, column))
    }

    pub fn file(&self, path: &str) -> Result<FileId, String> {
        let path = path.trim_start_matches("./");
        let file = self.project.find_file(path);
        file.ok_or_else(|| format!("{path} is not a C file of the project\n"))
    }

    /// What a question is about: `mutex_lock` is everything with this name, `src/a.c:12:4` is only
    /// what the name means at this place.
    pub fn subjects(&self, about: &str) -> io::Result<Result<Vec<Subject>, String>> {
        if !about.contains(':') {
            let Some(name) = self.project.find_name(about) else {
                return Ok(Err(format!("nothing is called {about} in the project\n")));
            };
            let places = self.project.declared_as(name).to_vec();
            return Ok(Ok(vec![self.subject(name, places, true)]));
        }
        let (file, line, column) = match self.read_place(about) {
            Ok(place) => place,
            Err(error) => return Ok(Err(error)),
        };
        let text = self.text(file)?;
        let is_asked = |word: std::ops::Range<usize>| {
            let (own_line, start) = text.position(word.start);
            own_line == line
                && column.is_none_or(|column| (start..start + word.len()).contains(&column))
        };
        let view = View::new(self.project, file);
        // `typedef struct node { } node;` gives two things with the same name.
        let mut found: Vec<(NameId, Vec<Place>)> = Vec::new();
        let mut add = |name, places: Vec<Place>| match found.iter_mut().find(|one| one.0 == name) {
            Some((_, known)) => known.extend(places),
            None => found.push((name, places)),
        };
        for place in self.project.places(file) {
            let declared = self.project.declared(place);
            if is_asked(declared.word()) {
                let links = view.links_of(declared);
                let list = links.list.iter().map(|link| link.place);
                add(declared.name(), list.chain([place]).collect());
            }
        }
        for used in view.file().uses() {
            if is_asked(used.word())
                && let Some(links) = view.links(used)
            {
                let list = links.list.iter().map(|link| link.place);
                add(
                    used.name(),
                    list.chain(links.declared.iter().copied()).collect(),
                );
            }
        }
        if found.is_empty() {
            return Ok(Err("no name of the project here\n".into()));
        }
        let subjects = found.into_iter();
        let subjects = subjects.map(|(name, places)| self.subject(name, places, false));
        Ok(Ok(subjects.collect()))
    }

    fn subject(&self, name: NameId, mut places: Vec<Place>, is_everywhere: bool) -> Subject {
        places.sort_by_key(|&place| (!self.project.declared(place).is_defined(), place));
        places.dedup();
        Subject {
            name,
            places,
            is_everywhere,
        }
    }

    pub fn targets(&self, subject: &Subject) -> Targets {
        if subject.is_everywhere {
            Targets::named(self.project, subject.name)
        } else if subject.places.is_empty() {
            Targets::outside(subject.name)
        } else {
            Targets::new(self.project, subject.places.iter().copied())
        }
    }

    /// Everything that uses them, in the order of the files.
    pub fn uses_of(&self, targets: &Targets) -> io::Result<Vec<Reference>> {
        let files = targets.files(self.project);
        let found = in_parallel(&files, |&file| {
            Ok(View::new(self.project, file).uses_of(targets))
        })?;
        Ok(found.into_iter().flatten().collect())
    }
}

pub fn add_condition(out: &mut String, condition: &Condition) {
    if *condition != Condition::Always {
        let _ = write!(out, "   when {condition}");
    }
}

pub fn add_rest(out: &mut String, count: usize) {
    if count > SHOWN {
        let _ = writeln!(out, "    and {} others", count - SHOWN);
    }
}

/// `1 file` or `3 files`.
pub fn count(number: usize, what: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {what}{plural}")
}
