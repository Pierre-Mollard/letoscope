//! Why nothing compiles some C files.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

/// Why a file is not compiled, as far as the texts of the project say.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reason {
    /// `#include "a.c"`: it is compiled with this one.
    Included(String),
    /// The build compiles it for itself, and runs it.
    OfTheBuild(String),
    /// A file of another tool names it.
    OtherTool(&'static str, String),
    /// A build file that is read names it, but nothing compiles it from there.
    Named(String),
    /// Nothing names it.
    Alone,
}

impl Reason {
    /// The same for all the files with this reason.
    pub fn title(&self) -> &'static str {
        match self {
            Self::Included(_) => "included by another file, that is compiled or not",
            Self::OfTheBuild(_) => "in a program that only the build runs",
            Self::OtherTool(..) => "only named in a file that is not read",
            Self::Named(_) => "named in a build file that is read, and not compiled there",
            Self::Alone => "no build file names it",
        }
    }
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Included(by) => write!(f, "included by {by}"),
            Self::OfTheBuild(file) => write!(f, "in a program that only the build runs: {file}"),
            Self::OtherTool(tool, file) => write!(f, "named in {file} ({tool}), which is not read"),
            Self::Named(file) => write!(f, "named in {file}, but not compiled there"),
            Self::Alone => write!(f, "no build file names it"),
        }
    }
}

/// The tool of a build file. `None` for another file, and an empty name for those that are read.
fn tool(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    let end = lower.rsplit_once('.').map_or("", |(_, end)| end);
    Some(match (&*lower, end) {
        ("cmakelists.txt" | "kbuild" | "kbuild.src", _) | (_, "cmake" | "mk" | "mak" | "am") => "",
        ("meson.build", _) => "Meson",
        ("build" | "build.bazel" | "workspace", _) | (_, "bzl" | "bazel") => "Bazel",
        ("sconstruct" | "sconscript", _) => "SCons",
        ("build.gn", _) | (_, "gni" | "gn") => "GN",
        ("setup.py", _) => "Python",
        ("project.pbxproj", _) => "Xcode",
        (_, "vcxproj" | "vcproj" | "dsp" | "props") => "Visual Studio",
        (_, "sh" | "bat" | "com" | "ps1") => "a script",
        ("configure" | "configure.ac" | "configure.in", _) | (_, "m4") => "Autoconf",
        _ if lower.contains("makefile") => "",
        _ => return None,
    })
}

/// How many folders two paths have in common, from the first one.
fn common(one: &str, other: &str) -> usize {
    let folders = one.split('/').zip(other.split('/'));
    folders.take_while(|(one, other)| one == other).count()
}

/// The words of a build file that can be a C file: `a` for `a.c` and `a.o`.
fn named(text: &str) -> impl Iterator<Item = &str> {
    let is_part = |one: char| one.is_ascii_alphanumeric() || matches!(one, '_' | '-' | '.' | '+');
    let words = text.split(move |one| !is_part(one));
    words.filter_map(|word| {
        let (stem, end) = word.rsplit_once('.')?;
        (!stem.is_empty() && matches!(end, "c" | "o" | "obj" | "lo")).then_some(stem)
    })
}

/// The files of `#include "a.c"`.
fn included(text: &str) -> impl Iterator<Item = &str> {
    let lines = text
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix('#'));
    let paths = lines.filter_map(|line| line.trim_start().strip_prefix("include"));
    paths.filter_map(|path| {
        let path = path.trim_start().strip_prefix(['"', '<'])?;
        let path = path.split(['"', '>']).next()?;
        path.ends_with(".c").then_some(path)
    })
}

/// The reason of each C file that is not in `compiled`, in order.
pub fn find<'p>(
    folder: &Path,
    paths: &'p [String],
    compiled: &HashSet<&str>,
) -> Vec<(&'p str, Reason)> {
    let is_left = |path: &&String| path.ends_with(".c") && !compiled.contains(path.as_str());
    let left: Vec<&str> = paths.iter().filter(is_left).map(String::as_str).collect();
    let name_of = |path: &'p str| path.rsplit('/').next().unwrap_or(path);
    let names: HashSet<&str> = left.iter().map(|path| name_of(path)).collect();
    let mut includes: HashMap<String, Vec<(String, &str)>> = HashMap::new();
    let mut mentions: HashMap<String, Vec<(&'static str, &str)>> = HashMap::new();
    let mut of_build: HashMap<String, Vec<&str>> = HashMap::new();
    let ends = [".c", ".h", ".inc", ".cc", ".cpp", ".in", ".def"];
    for path in paths {
        let tool = tool(path);
        if tool.is_none() && !ends.iter().any(|end| path.ends_with(end)) || left.is_empty() {
            continue;
        }
        let Ok(bytes) = std::fs::read(folder.join(path)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let Some(tool) = tool else {
            for found in included(&text) {
                let name = found.rsplit('/').next().unwrap_or(found);
                if names.contains(name) {
                    let list = includes.entry(name.to_owned()).or_default();
                    list.push((found.to_owned(), path));
                }
            }
            continue;
        };
        let mut known = HashSet::new();
        for stem in named(&text) {
            let name = format!("{stem}.c");
            if names.contains(name.as_str()) && known.insert(name.clone()) {
                mentions.entry(name).or_default().push((tool, path));
            }
        }
        for line in text
            .lines()
            .filter(|line| line.trim_start().starts_with("hostprogs"))
        {
            for word in line.split_whitespace().skip(1) {
                let name = format!("{word}.c");
                if names.contains(name.as_str()) {
                    of_build.entry(name).or_default().push(path);
                }
            }
        }
    }
    let closest = |path: &str, list: &[(&'static str, &str)]| {
        let best = list
            .iter()
            .max_by_key(|(_, file)| common(path, file))
            .copied();
        best.map(|(tool, file)| (tool, file.to_owned()))
    };
    let reason = |path: &&'p str| {
        let name = name_of(path);
        let ends_like = |found: &str| {
            let found = found.trim_start_matches("../").trim_start_matches("./");
            path.strip_suffix(found)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
        };
        let by = includes.get(name).into_iter().flatten();
        let by = by.filter(|(found, by)| by != path && ends_like(found));
        if let Some((_, by)) = by.max_by_key(|(_, by)| common(path, by)) {
            return (*path, Reason::Included((*by).to_owned()));
        }
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let of_build = of_build.get(name).into_iter().flatten();
        let mut of_build = of_build
            .filter(|file| file.rsplit_once('/').map_or("", |(folder, _)| folder) == folder);
        if let Some(file) = of_build.next() {
            return (*path, Reason::OfTheBuild((*file).to_owned()));
        }
        let all = mentions.get(name).map_or(&[][..], Vec::as_slice);
        let read: Vec<_> = all
            .iter()
            .filter(|(tool, _)| tool.is_empty())
            .copied()
            .collect();
        // The same name in another folder says nothing.
        let is_near = |file: &str| {
            let place = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            place.is_empty() || folder == place || folder.starts_with(&format!("{place}/"))
        };
        let named = closest(path, &read).filter(|(_, file)| is_near(file));
        let reason = match (named, closest(path, all)) {
            (Some((_, file)), _) => Reason::Named(file),
            (None, Some((tool, file))) if !tool.is_empty() => Reason::OtherTool(tool, file),
            _ => Reason::Alone,
        };
        (*path, reason)
    };
    left.iter().map(reason).collect()
}

/// The number of files with each kind of reason, the most frequent first.
pub fn totals(found: &[(&str, Reason)]) -> Vec<(&'static str, usize)> {
    let mut all: BTreeMap<&'static str, usize> = BTreeMap::new();
    for (_, reason) in found {
        *all.entry(reason.title()).or_default() += 1;
    }
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons() {
        let files = [
            ("Makefile", "OBJS = main.o\nold.o: old.c\n"),
            ("PC/python.vcxproj", "<ClCompile Include=\"win.c\" />"),
            ("tools/Makefile", "hostprogs := gen\n"),
            ("main.c", "#include \"src/part.c\"\n"),
            ("src/part.c", ""),
            ("other/part.c", ""),
            ("old.c", ""),
            ("PC/win.c", ""),
            ("tools/gen.c", ""),
        ];
        let folder = std::env::temp_dir().join(format!("letoscope-left-{}", std::process::id()));
        for (path, text) in files {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let paths: Vec<String> = files.iter().map(|(path, _)| path.to_string()).collect();
        let found = find(&folder, &paths, &HashSet::from(["main.c"]));
        std::fs::remove_dir_all(&folder).unwrap();
        let expected = [
            ("src/part.c", Reason::Included("main.c".into())),
            ("other/part.c", Reason::Alone),
            ("old.c", Reason::Named("Makefile".into())),
            (
                "PC/win.c",
                Reason::OtherTool("Visual Studio", "PC/python.vcxproj".into()),
            ),
            ("tools/gen.c", Reason::OfTheBuild("tools/Makefile".into())),
        ];
        assert_eq!(found, expected);
    }
}
