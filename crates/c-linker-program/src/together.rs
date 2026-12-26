//! What Kbuild says of the files of Linux or U-Boot: which ones are never compiled for the same build, and
//! the options that each one needs. It takes some seconds to know, so it is found on another thread while
//! the C files are read.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use build_files::{Build, Condition, Kbuild, Together};

/// `scripts/Makefile.build` is what Kbuild starts in each folder.
const SCRIPT: &str = "scripts/Makefile.build";

/// It can be shared between threads: what Kbuild says is already found.
#[derive(Clone)]
pub struct Built {
    together: Arc<Together>,
    /// When each file is compiled, once for each Makefile.
    whens: Arc<HashMap<Box<str>, Vec<Condition>>>,
    /// The files that a plain Makefile also compiles: they can be in any build.
    others: Arc<HashSet<Box<str>>>,
}

impl Built {
    /// Starts to read. `None` when the project isn't made with Kbuild.
    pub fn start(
        folder: PathBuf,
        paths: &[String],
        build: &Build,
    ) -> Option<JoinHandle<Option<Self>>> {
        if !paths.iter().any(|path| path.ends_with(SCRIPT)) {
            return None;
        }
        let paths = paths.to_vec();
        let others = build.compiled.iter().map(|one| one.file.clone());
        let others: HashSet<_> = others.collect();
        Some(thread::spawn(move || {
            let read = |path: &str| {
                let bytes = fs::read(folder.join(path)).ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            };
            let mut kbuild = Kbuild::read(paths.iter().map(String::as_str), &read)?;
            let mut whens: HashMap<_, Vec<_>> = HashMap::new();
            for file in &kbuild.files {
                let known = whens.entry(file.file.clone()).or_default();
                known.push(file.when.clone());
            }
            Some(Self {
                together: Arc::new(kbuild.together()),
                whens: Arc::new(whens),
                others: Arc::new(others),
            })
        }))
    }

    /// Whether two files are never compiled for the same build. When it isn't sure, they can be.
    pub fn is_never(&self, one: &str, other: &str) -> bool {
        let is_known = |file: &str| !self.others.contains(file);
        is_known(one) && is_known(other) && !self.together.can_be(one, other)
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
