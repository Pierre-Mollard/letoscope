//! Which files a build made, from what each build tool leaves behind. They only show one build: what people wrote says
//! more.

use std::collections::{BTreeSet, HashSet};

/// What the builds made in a project.
#[derive(Debug, Default)]
pub struct Made {
    /// The folders where everything is made, with their `/`.
    folders: BTreeSet<String>,
    files: HashSet<String>,
    /// The folders of the `.config` of Kbuild, with their `/`.
    configured: BTreeSet<String>,
}

/// How many lines say at the start of a file that a program wrote it.
const FIRST_LINES: usize = 10;

fn folder_of(path: &str) -> &str {
    path.rfind('/').map_or("", |end| &path[..=end])
}

/// `a/b` for `./b` in `a/`. `None` when it is outside the project.
fn joined(folder: &str, path: &str) -> Option<String> {
    let mut names: Vec<&str> = folder.split('/').filter(|name| !name.is_empty()).collect();
    for name in path.split('/') {
        match name {
            "" | "." => {}
            ".." => _ = names.pop()?,
            name => names.push(name),
        }
    }
    Some(names.join("/"))
}

impl Made {
    /// `paths` are all the files of the folder of a project, in order.
    pub fn find(paths: &[String], read: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut found = Self::default();
        let has = |path: &str| paths.binary_search_by(|one| (**one).cmp(path)).is_ok();
        for path in paths {
            let folder = folder_of(path);
            match &path[folder.len()..] {
                "CMakeCache.txt" => found.add_cmake(folder, &read(path).unwrap_or_default()),
                "config.status" => found.add_configure(folder, &read(path).unwrap_or_default()),
                "coredata.dat" => {
                    // Meson never builds in the folder of the sources.
                    let build = folder.strip_suffix("meson-private/");
                    found.folders.extend(build.map(str::to_owned));
                }
                ".config" => {
                    found.configured.insert(folder.to_owned());
                    found.folders.insert(format!("{folder}include/generated/"));
                    // `make O=build`
                    let makefile = format!("{folder}Makefile");
                    if !folder.is_empty() && has(&makefile) {
                        let text = read(&makefile).unwrap_or_default().to_ascii_lowercase();
                        let mut first = text.lines().take(FIRST_LINES);
                        if first.any(|line| line.contains("generated")) {
                            found.folders.insert(folder.to_owned());
                        }
                    }
                }
                // Kbuild writes how it made `a.h` in `.a.h.cmd`.
                name => {
                    let made = name.strip_prefix('.');
                    let made = made.and_then(|name| name.strip_suffix(".cmd"));
                    let made = made.map(|made| format!("{folder}{made}"));
                    found.files.extend(made.filter(|made| has(made)));
                }
            }
        }
        // All the files would be made.
        found.folders.remove("");
        found
    }

    fn add_cmake(&mut self, folder: &str, text: &str) {
        let value = |name: &str| {
            let mut lines = text.lines();
            lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(":INTERNAL="))
        };
        let build = value("CMAKE_CACHEFILE_DIR");
        match value("CMAKE_HOME_DIRECTORY") {
            Some(source) if build.is_some_and(|build| build != source) => {
                self.folders.insert(folder.to_owned());
            }
            _ => _ = self.folders.insert(format!("{folder}CMakeFiles/")),
        }
    }

    /// What `./configure` writes: it says where its sources are, and the files that it made.
    fn add_configure(&mut self, folder: &str, text: &str) {
        let without_quotes = |text: &str| text.trim_matches(['\'', '"']).to_owned();
        let source = text.lines().find_map(|line| line.strip_prefix("srcdir="));
        let is_elsewhere = source.is_some_and(|source| {
            let source = without_quotes(source);
            !source.is_empty() && source != "."
        });
        if is_elsewhere {
            self.folders.insert(folder.to_owned());
            return;
        }
        for name in ["files", "headers", "links", "commands"] {
            let start = format!("\nconfig_{name}=\"");
            let Some((_, rest)) = text.split_once(&start) else {
                continue;
            };
            let list = rest.split('"').next().unwrap_or_default();
            // `a.h:a.h.in`
            let made = list.split_whitespace();
            let made = made.filter_map(|one| joined(folder, one.split(':').next()?));
            self.files.extend(made);
        }
    }

    /// Whether a build made a file, from its path in the project.
    pub fn has(&self, path: &str) -> bool {
        self.files.contains(path) || self.folder_of(path).is_some() || self.repeats_config(path)
    }

    /// The folder of a build around a file, when everything in it is made.
    pub fn folder_of(&self, path: &str) -> Option<&str> {
        if self.folders.is_empty() {
            return None;
        }
        let ends = path.match_indices('/').map(|(end, _)| &path[..=end]);
        let mut around = ends.filter_map(|folder| self.folders.get(folder));
        around.next().map(String::as_str)
    }

    /// Whether a file only repeats the options of a `.config`: `autoconf.h`, and the `include/config/` of Kbuild, that has one
    /// file for each option. The Kconfig files of the project say more.
    pub fn repeats_config(&self, path: &str) -> bool {
        self.configured.iter().any(|folder| {
            let inside = path.strip_prefix(&**folder);
            let inside = inside.and_then(|path| path.strip_prefix("include/"));
            inside.is_some_and(|path| {
                path.starts_with("config/") || matches!(path, "autoconf.h" | "generated/autoconf.h")
            })
        })
    }
}
