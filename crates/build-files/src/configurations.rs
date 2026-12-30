//! The configurations that a project lists itself, and that can be chosen before any build: the `defconfig` files of Kconfig,
//! and the presets of CMake.

use std::collections::BTreeSet;

use crate::files::Files;
use crate::json::Json;
use crate::kconfig;
use crate::one_build::OneBuild;

const PRESETS: &str = "CMakePresets.json";
/// Files inside each other.
const DEEPEST: usize = 10;

/// Their names: the path of a `defconfig`, or `CMakePresets.json:release`. `paths` are those of all the files of the project.
pub fn configurations<'p>(
    paths: impl IntoIterator<Item = &'p str>,
    read: &dyn Fn(&str) -> Option<String>,
) -> Vec<String> {
    let paths: Vec<&str> = paths.into_iter().collect();
    let files = Files::new(paths, read);
    let mut found = Vec::new();
    for path in files.paths() {
        if is_defconfig(path) && top_of(&files, path).is_some() {
            found.push(path.to_owned());
        } else if is_presets(&files, path) {
            let all = Presets::read(&files, path).all;
            let shown = all.iter().filter(|one| !one.is_hidden);
            found.extend(shown.map(|one| format!("{path}:{}", one.name)));
        }
    }
    found
}

impl OneBuild {
    /// What one of [`configurations`] gives. `None` when it isn't one of them.
    pub fn configured<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
        name: &str,
    ) -> Option<Self> {
        let paths: Vec<&str> = paths.into_iter().collect();
        let files = Files::new(paths, read);
        if is_defconfig(name) {
            return of_defconfig(&files, name);
        }
        let (path, name) = name.split_once(&format!("{PRESETS}:"))?;
        let path = format!("{path}{PRESETS}");
        if !is_presets(&files, &path) {
            return None;
        }
        let presets = Presets::read(&files, &path);
        let one = presets.all.iter().find(|one| one.name == name)?;
        let mut options = Vec::new();
        presets.add(one, &mut options, DEEPEST);
        let options = options.into_iter().filter_map(|(name, value)| {
            // `${sourceDir}/cmake/arm.cmake`
            let value = value.filter(|value| !value.contains('$'))?;
            Some((name.into(), value.into()))
        });
        Some(Self::of_options(options))
    }
}

/// A `defconfig` that is only a part of a configuration is not in a folder `configs`.
fn is_defconfig(path: &str) -> bool {
    let mut names = path.split('/').rev();
    let is_one = names
        .next()
        .is_some_and(|name| name == "defconfig" || name.ends_with("_defconfig"));
    is_one && names.any(|folder| folder == "configs")
}

/// The folder of the first `Kconfig`, from the one of the project: `""` or `a/`.
fn top_of<'p>(files: &Files, path: &'p str) -> Option<&'p str> {
    let ends = path.match_indices('/').map(|(at, _)| at + 1);
    let mut tops = [0].into_iter().chain(ends).map(|end| &path[..end]);
    tops.find(|top| files.has(&format!("{top}Kconfig")))
}

fn of_defconfig(files: &Files, path: &str) -> Option<OneBuild> {
    let top = top_of(files, path)?;
    let options = kconfig::read(files, top)?;
    // `arch/arm/configs/a_defconfig`
    let architecture = path[top.len()..].strip_prefix("arch/");
    let architecture = architecture.and_then(|rest| rest.split_once('/'));
    let architecture = architecture.filter(|(_, rest)| rest.starts_with("configs/"));
    let architecture = architecture.map(|(name, _)| name);
    let mut given = Vec::new();
    files.text(path)?;
    add_values(files, top, path, &mut given, DEEPEST);
    let settled = options.settle(&given, architecture);
    Some(OneBuild::of_settled(
        settled,
        options.has_lost,
        architecture,
    ))
}

/// The values of a `defconfig`, in order. It can `#include` another one.
fn add_values(
    files: &Files,
    top: &str,
    path: &str,
    given: &mut Vec<(Box<str>, Box<str>)>,
    depth: usize,
) {
    let (Some(text), Some(depth)) = (files.text(path), depth.checked_sub(1)) else {
        return;
    };
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(name) = line.strip_prefix("#include") {
            let name = name.trim().trim_matches(['<', '>', '"']);
            let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
            let places = [format!("{folder}/{name}"), format!("{top}{name}")];
            if let Some(path) = places.iter().find(|path| files.has(path)) {
                add_values(files, top, path, given, depth);
            }
            continue;
        }
        let off = line.strip_prefix("# ");
        let off = off.and_then(|line| line.strip_suffix(" is not set"));
        let one = match off {
            Some(name) => Some((name, "n")),
            None => line.split_once('='),
        };
        if let Some((name, value)) = one.filter(|(name, _)| name.starts_with("CONFIG_")) {
            given.push((name.into(), value.into()));
        }
    }
}

fn is_presets(files: &Files, path: &str) -> bool {
    let folder = path.strip_suffix(PRESETS);
    let folder = folder.filter(|folder| folder.is_empty() || folder.ends_with('/'));
    folder.is_some_and(|folder| files.has(&format!("{folder}CMakeLists.txt")))
}

struct Preset {
    name: String,
    is_hidden: bool,
    inherits: Vec<String>,
    /// `None` when the preset removes it.
    options: Vec<(String, Option<String>)>,
}

/// Those of a file, and of the files that it includes.
#[derive(Default)]
struct Presets {
    all: Vec<Preset>,
}

impl Presets {
    fn read(files: &Files, path: &str) -> Self {
        let mut found = Self::default();
        found.add_file(files, path, &mut BTreeSet::new());
        found
    }

    fn add_file(&mut self, files: &Files, path: &str, seen: &mut BTreeSet<String>) {
        if !seen.insert(path.to_owned()) {
            return;
        }
        let Some(all) = files.text(path).and_then(|text| Json::read(&text)) else {
            return;
        };
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        for name in texts(all.get("include")) {
            let path = kconfig::simple(&format!("{folder}/{name}"));
            self.add_file(files, &path, seen);
        }
        let Some(Json::List(list)) = all.get("configurePresets") else {
            return;
        };
        self.all.extend(list.iter().filter_map(|one| {
            let options = match one.get("cacheVariables") {
                Some(Json::Object(all)) => all.iter().map(option).collect(),
                _ => Vec::new(),
            };
            Some(Preset {
                name: one.get("name")?.text()?.to_owned(),
                is_hidden: one.get("hidden") == Some(&Json::Bool(true)),
                inherits: texts(one.get("inherits")),
                options,
            })
        }));
    }

    /// Its options, then those that it inherits: the first one that gives a value counts.
    fn add(&self, one: &Preset, options: &mut Vec<(String, Option<String>)>, depth: usize) {
        let Some(depth) = depth.checked_sub(1) else {
            return;
        };
        for (name, value) in &one.options {
            if !options.iter().any(|(known, _)| known == name) {
                options.push((name.clone(), value.clone()));
            }
        }
        for name in &one.inherits {
            if let Some(other) = self.all.iter().find(|other| other.name == *name) {
                self.add(other, options, depth);
            }
        }
    }
}

/// `"A": true`, `"A": "ON"`, or `"A": { "type": "BOOL", "value": "ON" }`
fn option((name, value): &(String, Json)) -> (String, Option<String>) {
    let value = match value {
        Json::Object(_) => value.get("value").unwrap_or(&Json::Other),
        value => value,
    };
    let value = match value {
        Json::Bool(true) => Some("TRUE".to_owned()),
        Json::Bool(false) => Some("FALSE".to_owned()),
        Json::Text(text) => Some(text.clone()),
        _ => None,
    };
    (name.clone(), value)
}

/// One text, or a list of them.
fn texts(json: Option<&Json>) -> Vec<String> {
    match json {
        Some(Json::Text(text)) => vec![text.clone()],
        Some(Json::List(all)) => all
            .iter()
            .filter_map(Json::text)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}
