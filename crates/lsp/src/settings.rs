//! The settings of a project, from the `letoscope.toml` of its folder.

use std::collections::BTreeMap;
use std::time::Duration;

use c_queries::{Diagnostic, DiagnosticKind};
use serde::de::Error;
use serde::{Deserialize, Deserializer};

use crate::diagnostics::{KINDS, name_of};
use crate::style::Format;

pub const FILE: &str = "letoscope.toml";

/// Before a kind of warning, in a comment: this line, or the next one when the comment is alone.
const IGNORE: &[u8] = b"letoscope: ignore";

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// `None` when there is no `[format]`.
    pub format: Option<Format>,
    /// It was there before `[format]`.
    #[serde(rename = "style", deserialize_with = "moved")]
    _style: (),
    build: Build,
    /// Whether each kind is shown.
    warnings: Warnings,
    folder: Vec<Folder>,
    limits: Limits,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Limits {
    /// The longest time of each search of the errors, in seconds. 0 for no limit.
    #[serde(deserialize_with = "seconds")]
    errors: Option<f64>,
}

fn seconds<'de, D: Deserializer<'de>>(from: D) -> Result<Option<f64>, D::Error> {
    let found = f64::deserialize(from)?;
    match is_time(found) {
        true => Ok(Some(found)),
        false => Err(D::Error::custom(
            "a limit is a number of seconds, or 0 for no limit",
        )),
    }
}

pub fn is_time(seconds: f64) -> bool {
    seconds.is_finite() && seconds >= 0.0
}

/// What the build files don't say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Build {
    /// Folders with headers, outside the usual ones: a path from the project, a whole one, or one that starts with `~/`.
    include: Vec<String>,
}

fn moved<'de, D: Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(D::Error::custom("`style` goes in the `[format]` part now"))
}

/// `warnings = false`, or one line for each kind.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum Warnings {
    All(bool),
    Some(BTreeMap<String, bool>),
}

impl Default for Warnings {
    fn default() -> Self {
        Self::Some(BTreeMap::new())
    }
}

/// What is not the same in a folder, or for one file.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Folder {
    path: String,
    #[serde(default)]
    warnings: Warnings,
}

impl Warnings {
    /// `None` when it says nothing of this kind.
    fn shows(&self, name: &str) -> Option<bool> {
        match self {
            Self::All(is_shown) => Some(*is_shown),
            Self::Some(all) => all.get(name).copied(),
        }
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        let all = match self {
            Self::All(_) => None,
            Self::Some(all) => Some(all.keys().map(String::as_str)),
        };
        all.into_iter().flatten()
    }
}

impl Folder {
    fn has(&self, path: &str) -> bool {
        let own = self.path.trim_start_matches("./").trim_end_matches('/');
        let rest = path.strip_prefix(own);
        rest.is_some_and(|rest| own.is_empty() || rest.is_empty() || rest.starts_with('/'))
    }
}

impl Settings {
    /// `Err` says what is wrong, for the user.
    pub fn read(text: &str) -> Result<Self, String> {
        let found: Self = toml::from_str(text).map_err(|error| {
            let line = error.span().map(|span| {
                let before = text.get(..span.start).unwrap_or_default();
                format!(", line {}", before.matches('\n').count() + 1)
            });
            format!("{FILE}{}: {}", line.unwrap_or_default(), error.message())
        })?;
        let inside = found.folder.iter().map(|folder| &folder.warnings);
        let mut names = inside.chain([&found.warnings]).flat_map(Warnings::names);
        let is_known = |name: &&str| KINDS.iter().any(|(_, one)| one == name);
        let unknown = names.find(|name| !is_known(name)).map(str::to_owned);
        drop(names);
        if let Some(name) = unknown {
            let line = text.lines().position(|line| {
                let line = line.trim_start().trim_start_matches('"');
                line.starts_with(&*name)
            });
            let line = line.map(|line| format!(", line {}", line + 1));
            let all: Vec<&str> = KINDS.iter().map(|(_, name)| *name).collect();
            return Err(format!(
                "{FILE}{}: there is no warning `{name}`. The names are {}",
                line.unwrap_or_default(),
                all.join(", ")
            ));
        }
        Ok(found)
    }

    pub fn include(&self) -> &[String] {
        &self.build.include
    }

    /// The longest time of each search of the errors. `own` is the one of the editor, in seconds, and comes first: a computer can be
    /// slow for all the projects. `None` for no limit.
    pub fn error_limit(&self, own: Option<f64>) -> Option<Duration> {
        let Some(seconds) = own.or(self.limits.errors) else {
            return Some(c_queries::ERROR_LIMIT);
        };
        // Too many seconds are no limit either.
        let limit = Duration::try_from_secs_f64(seconds).ok();
        limit.filter(|limit| !limit.is_zero())
    }

    /// Whether a kind is shown in a file. What is said for the smallest folder comes first.
    fn shows(&self, path: &str, kind: DiagnosticKind) -> bool {
        let name = name_of(kind);
        let mut folders: Vec<&Folder> = self.folder.iter().filter(|one| one.has(path)).collect();
        folders.sort_by_key(|one| std::cmp::Reverse(one.path.len()));
        let mut found = folders.iter().filter_map(|one| one.warnings.shows(name));
        let found = found.next().or_else(|| self.warnings.shows(name));
        // In the projects that were tried, it is there hundreds of times in code that works.
        found.unwrap_or(kind != DiagnosticKind::SignCompared)
    }

    /// Leaves out what the project, or a comment in the file, doesn't want.
    pub fn keep(&self, path: &str, text: &[u8], list: &mut Vec<Diagnostic>) {
        let has_comments = text.windows(IGNORE.len()).any(|part| part == IGNORE);
        list.retain(|one| {
            self.shows(path, one.kind)
                && !(has_comments && is_ignored(text, one.range.start, name_of(one.kind)))
        });
    }
}

/// Whether a comment at the end of a line, or alone on the line before, says that a kind is wanted there.
fn is_ignored(text: &[u8], at: usize, name: &str) -> bool {
    let is_end = |byte: &u8| *byte == b'\n';
    let start = |at: usize| text[..at].iter().rposition(is_end).map_or(0, |end| end + 1);
    let own = start(at);
    let line = |start: usize| text[start..].split(is_end).next().unwrap_or_default();
    let before = own.checked_sub(1).map(|end| line(start(end)));
    let before = before.filter(|line| {
        let line = line.trim_ascii_start();
        line.starts_with(b"//") || line.starts_with(b"/*")
    });
    [Some(line(own)), before].into_iter().flatten().any(|line| {
        let at = line.windows(IGNORE.len()).position(|part| part == IGNORE);
        at.is_some_and(|at| {
            let rest = String::from_utf8_lossy(&line[at + IGNORE.len()..]).into_owned();
            let rest = rest.split("*/").next().unwrap_or_default();
            let mut names = rest
                .split([',', ' ', ':'])
                .filter(|one| !one.is_empty())
                .peekable();
            // Without any name, all of them.
            names.peek().is_none() || names.any(|one| one == name)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_shown() {
        let text = "[format]\non_save = true\n[warnings]\nunused = false\nno-value = true\n\n\
                    [[folder]]\npath = \"vendor\"\nwarnings = false\n\n\
                    [[folder]]\npath = \"vendor/ours/\"\nwarnings = { unused = true }\n";
        let settings = Settings::read(text).unwrap();
        assert!(
            settings
                .format
                .as_ref()
                .is_some_and(|format| format.on_save)
        );
        for (path, kind, expected) in [
            ("a.c", DiagnosticKind::Unused, false),
            ("a.c", DiagnosticKind::NoValue, true),
            ("a.c", DiagnosticKind::Syntax, true),
            ("vendor/a.c", DiagnosticKind::NoValue, false),
            ("vendors/a.c", DiagnosticKind::NoValue, true),
            ("vendor/ours/a.c", DiagnosticKind::Unused, true),
            ("vendor/ours/a.c", DiagnosticKind::NoValue, false),
        ] {
            assert_eq!(settings.shows(path, kind), expected, "{path} {kind:?}");
        }
        // This one only comes when it is asked.
        let kind = DiagnosticKind::SignCompared;
        assert!(!settings.shows("a.c", kind));
        let asked = Settings::read("[warnings]\nsign-compared = true\n").unwrap();
        assert!(asked.shows("a.c", kind));
    }

    #[test]
    fn limit_of_time() {
        let limit = |text: &str, own| Settings::read(text).unwrap().error_limit(own);
        let seconds = |count| Some(Duration::from_secs(count));
        assert_eq!(limit("", None), seconds(10));
        assert_eq!(limit("[limits]\nerrors = 30\n", None), seconds(30));
        assert_eq!(limit("[limits]\nerrors = 0\n", None), None);
        let half = Some(Duration::from_millis(500));
        assert_eq!(limit("[limits]\nerrors = 0.5\n", None), half);
        // The computer knows better than the project.
        assert_eq!(limit("[limits]\nerrors = 30\n", Some(60.0)), seconds(60));
        assert_eq!(limit("[limits]\nerrors = 30\n", Some(0.0)), None);
        for text in ["[limits]\nerrors = -1\n", "[limits]\nerrors = nan\n"] {
            let error = Settings::read(text).unwrap_err();
            assert!(
                error.contains("line 2: a limit is a number of seconds"),
                "{error}"
            );
        }
    }

    #[test]
    fn mistakes_of_the_user() {
        let error = |text: &str| Settings::read(text).unwrap_err();
        let found = error("[warnings]\nunusde = false\n");
        assert!(
            found.starts_with("letoscope.toml, line 2: there is no warning `unusde`"),
            "{found}"
        );
        let found = error("[warnings]\nunused = false\n\nstile = \"LLVM\"\n[other]\n");
        assert!(found.starts_with("letoscope.toml, line "), "{found}");
        assert!(error("[warnings\n").starts_with("letoscope.toml, line 1: "));
        for (text, line, message) in [
            (
                "style = \"LLVM\"\n",
                1,
                "`style` goes in the `[format]` part now",
            ),
            (
                "[format]\nindnt = 4\n",
                2,
                "unknown field `indnt`, expected one of `on_save`",
            ),
            (
                "[format]\n\nindent = 0\n",
                3,
                "a number from 1 to 32 is expected",
            ),
            ("[format]\nindent = \"4\"\n", 2, "invalid type: string"),
            (
                "[format]\non_save = true\nbraces = \"next\"\n",
                3,
                "unknown variant `next`, expected one of `same-line`",
            ),
            (
                "[format]\none_line = [\"loop\"]\n",
                2,
                "unknown variant `loop`, expected one of `functions`",
            ),
        ] {
            let found = error(text);
            let expected = format!("letoscope.toml, line {line}: {message}");
            assert!(found.starts_with(&expected), "{found}");
        }
    }

    #[test]
    fn comments_of_a_line() {
        let text = b"int a; // letoscope: ignore unused\nint b;\n/* letoscope: ignore no-value, unused */\nint c;\nint d; /* letoscope: ignore */\nint e;\n";
        let line = |name: &str| {
            let at = text
                .windows(6)
                .position(|part| part == format!("int {name};").as_bytes());
            at.unwrap()
        };
        for (name, kind, expected) in [
            ("a", "unused", true),
            ("a", "no-value", false),
            ("b", "unused", false),
            ("c", "no-value", true),
            ("d", "no-value", true),
            ("e", "no-value", false),
        ] {
            assert_eq!(
                is_ignored(text, line(name), kind),
                expected,
                "{name} {kind}"
            );
        }
    }
}
