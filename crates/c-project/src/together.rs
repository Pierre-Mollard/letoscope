//! What Kbuild says of the files of Linux or U-Boot: where their headers are, which files are never compiled
//! for the same build, and the options that each one needs. It takes some seconds to know, so it is found on
//! another thread: first the folders of the headers, then the rest while the C files are read.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};

use build_files::{Build, Condition, Kbuild, KbuildMacro, KbuildSearches, Together};

use super::disk::BuildTexts;
use super::left::Left;

/// `scripts/Makefile.build` is what Kbuild starts in each folder.
const SCRIPT: &str = "scripts/Makefile.build";

pub fn has_kbuild(paths: &[String]) -> bool {
    paths.iter().any(|path| path.ends_with(SCRIPT))
}

/// It can be shared between threads: what Kbuild says is already found.
#[derive(Clone)]
pub struct Built {
    together: Arc<Together>,
    /// When each file is compiled, once for each Makefile.
    whens: Arc<HashMap<Box<str>, Vec<Condition>>>,
    /// The files that a plain Makefile also compiles: they can be in any build.
    others: Arc<HashSet<Box<str>>>,
    /// The macros that each C file gets, and whether it always does.
    pub macros: Arc<Vec<(Box<str>, Vec<KbuildMacro>)>>,
    /// The C files that only a file written by the build explains, each with this file.
    pub generated: Arc<HashMap<Box<str>, Box<str>>>,
}

/// What is still being read.
pub struct Reading {
    searches: Receiver<KbuildSearches>,
    built: JoinHandle<Option<Built>>,
}

impl Reading {
    /// Where the headers of each file are. Waits until it is known.
    pub fn searches(&self) -> KbuildSearches {
        // Nothing comes when there is no project made with Kbuild after all.
        self.searches.recv().unwrap_or_default()
    }

    pub fn is_ready(&self) -> bool {
        self.built.is_finished()
    }

    /// Waits for the rest.
    pub fn end(self) -> Option<Built> {
        self.built.join().expect("Kbuild is always read to the end")
    }
}

impl Built {
    /// Starts to read. `None` when the project isn't made with Kbuild.
    /// `generated` are those of `paths` that the project wrote itself.
    pub fn start(
        texts: BuildTexts,
        paths: &[String],
        build: &Build,
        generated: &[Left],
    ) -> Option<Reading> {
        if !has_kbuild(paths) {
            return None;
        }
        let paths = paths.to_vec();
        let others = build.compiled.iter().map(|one| one.file.clone());
        let others: HashSet<_> = others.collect();
        let generated = generated.iter().map(|one| one.path.clone());
        let generated: HashSet<String> = generated.collect();
        let (sender, searches) = mpsc::channel();
        let built = thread::spawn(move || {
            let read = |path: &str| texts.read(path);
            let mut kbuild = Kbuild::read(paths.iter().map(String::as_str), &read)?;
            // Nobody waits for it when reading the project failed.
            _ = sender.send(kbuild.searches());
            let is_generated = |place: &str| generated.contains(place);
            let (by_build, by_project): (Vec<_>, Vec<_>) =
                (kbuild.files.iter()).partition(|one| is_generated(&one.place.file));
            let by_project: HashSet<&str> = by_project.iter().map(|one| &*one.file).collect();
            let by_build = by_build
                .iter()
                .filter(|one| !by_project.contains(&*one.file));
            let by_build = by_build.map(|one| (one.file.clone(), one.place.file.clone()));
            let by_build: HashMap<Box<str>, Box<str>> = by_build.collect();
            let mut whens: HashMap<_, Vec<_>> = HashMap::new();
            for file in &kbuild.files {
                let known = whens.entry(file.file.clone()).or_default();
                known.push(file.when.clone());
            }
            Some(Self {
                together: Arc::new(kbuild.together()),
                whens: Arc::new(whens),
                others: Arc::new(others),
                macros: Arc::new(kbuild.macros()),
                generated: Arc::new(by_build),
            })
        });
        Some(Reading { searches, built })
    }

    /// Whether two files are never compiled for the same build. When it isn't sure, they can be.
    pub fn is_never(&self, one: &str, other: &str) -> bool {
        let is_known = |file: &str| !self.others.contains(file);
        is_known(one) && is_known(other) && !self.together.can_be(one, other)
    }

    /// When each C file is compiled, once for each Makefile.
    pub fn whens(&self) -> impl Iterator<Item = (&str, &[Condition])> {
        let all = self.whens.iter();
        all.map(|(file, whens)| (&**file, whens.as_slice()))
    }

    /// Whether a plain Makefile also compiles a file.
    pub fn is_compiled_otherwise(&self, file: &str) -> bool {
        self.others.contains(file)
    }

    /// The options that a file needs. `None` when Kbuild always compiles it, or never does.
    pub fn when(&self, file: &str) -> Option<String> {
        let whens = self.whens.get(file)?;
        if whens.contains(&Condition::Always) {
            return None;
        }
        let whens: Vec<_> = whens.iter().map(Condition::to_string).collect();
        Some(whens.join(", or "))
    }
}
