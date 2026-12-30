//! Automake: a `Makefile.am` is a Makefile where the names of the variables say what is made. `bin_PROGRAMS = prog` is a
//! program, and `prog_SOURCES` its files. The rules that Automake writes for them are added here.
//!
//! What `configure.ac` says is also read, for all the projects that use Autoconf: the files that are only compiled
//! where the system doesn't have a function.

use std::rc::Rc;

use super::evaluator::Evaluator;
use super::template::Template;
use crate::Place;
use crate::conditions::{Partial, PartialPart, Test, Unknown, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::text::{Word, has_unknown, is_unknown, partial, text_of, unknown_of};

/// The name of the files of Automake.
pub(super) const NAME: &str = "Makefile.am";

/// What the end of the name of a variable says of the names in its value.
const KINDS: [&str; 3] = ["_PROGRAMS", "_LIBRARIES", "_LTLIBRARIES"];

/// The variables of one program: `prog_SOURCES`.
const SOURCES: [&str; 3] = ["", "dist_", "nodist_"];

/// What `configure.ac` says.
#[derive(Clone, Debug, Default)]
pub(crate) struct Configured {
    /// Its folder.
    pub top: Rc<str>,
    /// The files that can be compiled in place of a function of the system: `strlcpy`, in order.
    replacements: Vec<String>,
    /// Where they are, from `top`.
    replacements_folder: String,
    /// The folders of `config.h`, from `top`.
    header_folders: Vec<String>,
    /// The values that each variable of the script can have.
    values: HashMap<String, Vec<String>>,
    /// The files that are a link to another one, with the text that says which one: `src/sema.c` and `${SEMA}`.
    links: Vec<(String, String)>,
}

impl Configured {
    /// The closest `configure.ac` above a folder.
    pub fn find(files: &Files, folder: &str) -> Option<Self> {
        const FILES: [&str; 3] = ["configure.ac", "configure.in", "configure"];
        let mut top = folder;
        loop {
            let paths = FILES.map(|name| inside(top, name));
            if let Some(path) = paths.iter().find(|path| files.has(path)) {
                let mut found = Self {
                    top: top.into(),
                    ..Self::default()
                };
                if !path.ends_with("configure") {
                    found.read(&files.text(path).unwrap_or_default());
                }
                return Some(found);
            }
            if top.is_empty() {
                return None;
            }
            top = top.rsplit_once('/').map_or("", |(folder, _)| folder);
        }
    }

    fn read(&mut self, text: &str) {
        let is_comment = |line: &&str| {
            line.trim_start().starts_with('#') || line.trim_start().starts_with("dnl ")
        };
        let lines = text.lines().filter(|line| !is_comment(line));
        let text = lines.collect::<Vec<_>>().join("\n");
        for name in ["AC_LIBOBJ", "AC_REPLACE_FUNCS"] {
            for given in arguments(&text, name) {
                self.replacements.extend(words_of(given));
            }
        }
        self.replacements.sort();
        self.replacements.dedup();
        if let Some(folder) = arguments(&text, "AC_CONFIG_LIBOBJ_DIR").next() {
            self.replacements_folder = words_of(folder).next().unwrap_or_default();
        }
        for name in ["AC_CONFIG_HEADERS", "AC_CONFIG_HEADER", "AM_CONFIG_HEADER"] {
            for given in arguments(&text, name) {
                for word in words_of(given) {
                    // `config.h:config.hin`
                    let path = word.split(':').next().unwrap_or_default();
                    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                    self.header_folders.push(folder.to_owned());
                }
            }
        }
        self.values = values_of(&text);
        for given in arguments(&text, "AC_CONFIG_LINKS") {
            let words = given.split(|one: char| one.is_whitespace() || "[]".contains(one));
            let links = words.filter_map(|word| word.split_once(':'));
            self.links
                .extend(links.map(|(path, source)| (path.to_owned(), source.to_owned())));
        }
        let mut known = HashSet::default();
        self.header_folders
            .retain(|folder| known.insert(folder.clone()));
    }

    /// The value of `@LIBOBJS@`, for a Makefile: each file is there when the real value contains it.
    pub fn libobjs(&self, unknown: &str, folder: &str) -> String {
        optional(&self.replacements, unknown, folder)
    }

    /// The same for another variable that `configure.ac` only sets to lists of object files: `OBJS="a.o b.o"`.
    pub fn objects(&self, name: &str, unknown: &str) -> Option<String> {
        if matches!(name, "LIBOBJS" | "LTLIBOBJS") {
            return Some(self.libobjs(unknown, ""));
        }
        let values = self.values.get(name)?;
        let words = values.iter().flat_map(|value| value.split_whitespace());
        let stems = words.map(|word| word.strip_suffix(".o").map(str::to_owned));
        let mut stems: Vec<String> = stems.collect::<Option<_>>()?;
        stems.sort();
        stems.dedup();
        if stems.is_empty() {
            return None;
        }
        // Only one of them at a time: `Python/$(DYNLOADFILE)`.
        if values
            .iter()
            .all(|value| value.split_whitespace().count() < 2)
        {
            let one = |name: &String| format!("$(if $(filter {name}.o,{unknown}),{name}.o)");
            return Some(stems.iter().map(one).collect());
        }
        Some(optional(&stems, unknown, ""))
    }
}

/// Each object file, when the real value of an unknown contains it.
fn optional(names: &[String], unknown: &str, folder: &str) -> String {
    let one = |name: &String| format!("$(if $(findstring {name}.o,{unknown}),{folder}{name}.o)");
    names.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// The values that a script gives to each variable: `A="a.o b.o"`, also after a `then` or in a `case`.
fn values_of(text: &str) -> HashMap<String, Vec<String>> {
    let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
    let mut found: HashMap<String, Vec<String>> = HashMap::default();
    for (at, _) in text.match_indices('=') {
        let (before, after) = (&text[..at], &text[at + 1..]);
        let start = before.rfind(|one| !is_part(one));
        let start = start.map_or(0, |at| {
            at + before[at..].chars().next().map_or(0, char::len_utf8)
        });
        let name = &before[start..];
        if name.is_empty() || before[..start].ends_with(['$', '{', '-', '.', '/', '"']) {
            continue;
        }
        let value = match after.strip_prefix('"') {
            Some(after) => after.split('"').next(),
            None => after
                .split(|one: char| one.is_whitespace() || one == ';')
                .next(),
        };
        let value = value.unwrap_or_default().to_owned();
        found.entry(name.to_owned()).or_default().push(value);
    }
    found
}

/// What is between the parentheses after a macro of Autoconf, without its next arguments.
fn arguments<'t>(text: &'t str, name: &str) -> impl Iterator<Item = &'t str> {
    let found = text.match_indices(name);
    found.filter_map(move |(at, name)| {
        let is_part = |one: char| one.is_ascii_alphanumeric() || one == '_';
        if text[..at].ends_with(is_part) {
            return None;
        }
        let inside = text[at + name.len()..].strip_prefix('(')?;
        let mut depth = 0;
        let end = inside.find(|letter| {
            match letter {
                '(' | '[' => depth += 1,
                ')' | ']' if depth > 0 => depth -= 1,
                ')' => return true,
                ',' => return depth == 0,
                _ => {}
            }
            false
        })?;
        Some(&inside[..end])
    })
}

/// The names in an argument: `[strlcpy strlcat]`, or `m4_normalize([ ... ])`. Those with a variable are left out.
fn words_of(text: &str) -> impl Iterator<Item = String> {
    let text = text.replace("m4_normalize", " ").replace("\\\n", " ");
    let words = text.split(|one: char| one.is_whitespace() || "[](),\\".contains(one));
    let is_name =
        |word: &&str| !word.is_empty() && !word.contains(['$', '"', '\'', '=', '#', '<', '>']);
    let words = words.filter(is_name).map(str::to_owned);
    words.collect::<Vec<_>>().into_iter()
}

fn inside(folder: &str, name: &str) -> String {
    match folder {
        "" => name.to_owned(),
        _ => format!("{folder}/{name}"),
    }
}

/// The path from a folder to another one: `../..`, or `.`.
fn to_folder(from: &str, to: &str) -> String {
    let path = super::relative(from, &inside(to, "x"));
    let path = path.strip_suffix('x').unwrap_or(&path);
    match path.trim_end_matches('/') {
        "" => ".".to_owned(),
        path => path.to_owned(),
    }
}

/// `src_make_prime_list` for `src/make-prime-list`.
fn canonical(name: &str) -> String {
    let is_kept = |one: char| one.is_ascii_alphanumeric() || one == '@';
    let letters = name.chars();
    letters
        .map(|one| if is_kept(one) { one } else { '_' })
        .collect()
}

/// Reads the rules that Automake writes before those of the file.
pub(super) fn start(all: &mut Evaluator) {
    let Some(known) = all.configured.clone() else {
        return;
    };
    let top = to_folder(&all.folder, &known.top);
    let mut includes = "-I.".to_owned();
    for folder in &known.header_folders {
        includes += &format!(" -I{top}/{folder}");
    }
    let defs = match known.header_folders.is_empty() {
        true => "",
        false => "-DHAVE_CONFIG_H",
    };
    let unknown = all.conditions.unknown(Unknown::Configure("LIBOBJS".into()));
    let unknown = text_of(all.conditions, unknown);
    let folder = match &*known.replacements_folder {
        "" | "." => String::new(),
        folder => format!("{top}/{folder}/"),
    };
    let objects = known.libobjs(&unknown, &folder);
    let text = format!(
        "all:\nsrcdir = .\nbuilddir = .\ntop_srcdir = {top}\ntop_builddir = {top}\nabs_srcdir = .\nabs_builddir = .\n\
         abs_top_srcdir = {top}\nabs_top_builddir = {top}\nOBJEXT = o\nEXEEXT =\nDEFS = {defs}\n\
         DEFAULT_INCLUDES = {includes}\nLIBOBJS = {objects}\nLTLIBOBJS = $(LIBOBJS)\n"
    );
    all.read(&text, 1, When::ALWAYS);
}

/// One program or library.
struct Made<'a> {
    name: &'a str,
    /// The name in the variables: `libjq_la`.
    canonical: &'a str,
    /// `lib_LTLIBRARIES`
    list: &'a str,
}

/// Adds the rules of the programs and of the libraries, once the file is read.
pub(super) fn finish(all: &mut Evaluator) {
    let is_list = |name: &&Rc<str>| KINDS.iter().any(|end| name.ends_with(end));
    let mut lists: Vec<Rc<str>> = all.variables.keys().filter(is_list).cloned().collect();
    // `EXTRA_PROGRAMS` are those that the others can have.
    lists.sort_by_key(|name| (name.starts_with("EXTRA_"), name.clone()));
    let mut left: HashMap<String, When> = HashMap::default();
    let mut unknown_lists: Vec<(Rc<str>, Word)> = Vec::new();
    for list in &lists {
        for word in words(all, &format!("$({list})"), When::ALWAYS) {
            if has_unknown(&word.text) {
                unknown_lists.push((list.clone(), word));
                continue;
            }
            let canonical = canonical(&word.text);
            // The same one can be in several lists: `bin_PROGRAMS` or `noinst_PROGRAMS`.
            let before = left.get(&canonical).copied().unwrap_or(When::NEVER);
            let when = all.conditions.without(word.when, before);
            let after = all.conditions.or(before, word.when);
            left.insert(canonical.clone(), after);
            let made = Made {
                name: &word.text,
                canonical: &canonical,
                list,
            };
            add(all, &made, when);
        }
    }
    if let Some((list, word)) = unknown_lists.first() {
        add_unlisted(all, list, word, &left);
    }
    if let Some(known) = all.configured.clone() {
        add_replacements(all, &known);
    }
}

/// `./configure` can give the list: `bin_PROGRAMS = @bin_PROGRAMS@`. The variables of each program are still there.
fn add_unlisted(all: &mut Evaluator, list: &Rc<str>, word: &Word, known: &HashMap<String, When>) {
    let mut names: Vec<String> = Vec::new();
    for name in all.variables.keys() {
        let ends = ["_SOURCES", "_LDADD", "_CPPFLAGS", "_CFLAGS"];
        let Some(name) = ends.iter().find_map(|end| name.strip_suffix(end)) else {
            continue;
        };
        let name = name
            .trim_start_matches("nodist_")
            .trim_start_matches("dist_");
        if !known.contains_key(name) && !matches!(name, "" | "AM" | "EXTRA") {
            names.push(name.to_owned());
        }
    }
    names.sort();
    names.dedup();
    // The name with its folder, from the file that it has without anything else.
    let start = match &*all.folder {
        "" => String::new(),
        folder => format!("{folder}/"),
    };
    let mut files: HashMap<String, String> = HashMap::default();
    for path in all.files.paths() {
        let inside = path.strip_prefix(&*start);
        if let Some(name) = inside.and_then(|path| path.strip_suffix(".c")) {
            files.entry(canonical(name)).or_insert(name.to_owned());
        }
    }
    let whole = partial(all.conditions, &word.text);
    for name in &names {
        let shown = files.get(name).unwrap_or(name).clone();
        let part = Partial(vec![PartialPart::Known(shown.as_str().into())]);
        let is_there = all.conditions.test(Test::Contains(whole.clone(), part));
        let when = all.conditions.and(is_there, word.when);
        let made = Made {
            name: &shown,
            canonical: name,
            list,
        };
        add(all, &made, when);
    }
}

/// The words of a text, after its variables are replaced.
fn words(all: &mut Evaluator, text: &str, when: When) -> Vec<Word> {
    all.work = 0;
    all.conditions.start_line();
    let text = all.expand(&Template::read(text), when);
    let mut words = all.words(&text);
    for word in &mut words {
        word.when = all.conditions.and(word.when, when);
    }
    words.retain(|word| word.when != When::NEVER);
    words
}

/// `$(prog_CFLAGS)`, or `$(AM_CFLAGS)` when the program doesn't have its own.
fn flags(all: &Evaluator, canonical: &str, name: &str, usual: &str) -> String {
    let own = format!("{canonical}_{name}");
    match all.variables.contains_key(&*own) {
        true => format!("$({own})"),
        false => format!("$({usual})"),
    }
}

fn compile(all: &Evaluator, canonical: &str) -> String {
    let macros = flags(all, canonical, "CPPFLAGS", "AM_CPPFLAGS");
    let options = flags(all, canonical, "CFLAGS", "AM_CFLAGS");
    format!(
        "$(CC) $(DEFS) $(DEFAULT_INCLUDES) $(INCLUDES) {macros} $(CPPFLAGS) {options} $(CFLAGS) -c -o $@ $<"
    )
}

fn add(all: &mut Evaluator, made: &Made, when: When) {
    if when == When::NEVER {
        return;
    }
    let Made {
        name,
        canonical,
        list,
    } = made;
    let variables = SOURCES.map(|start| format!("{start}{canonical}_SOURCES"));
    let there: Vec<_> = variables
        .iter()
        .filter(|name| all.variables.contains_key(&***name))
        .collect();
    let places = there.iter().map(|name| name.as_str()).chain([*list]);
    let place = places.filter_map(|name| all.assigned.get(name)).next();
    let place = place.cloned().unwrap_or_default();
    let around: Place = std::mem::replace(&mut all.place, place);
    let sources = match there.is_empty() {
        true => {
            let stem = name.strip_suffix(".la").or(name.strip_suffix(".a"));
            format!("{}.c", stem.unwrap_or(name))
        }
        false => {
            let names = there.iter().map(|name| format!("$({name})"));
            names.collect::<Vec<_>>().join(" ")
        }
    };
    let compile = compile(all, canonical);
    // The rules are read once for each condition: a big program only has a few of them.
    let mut rules: Vec<(When, String)> = Vec::new();
    let mut add_rule =
        |when: When, text: &str| match rules.iter_mut().find(|(other, _)| *other == when) {
            Some((_, rules)) => rules.push_str(text),
            None => rules.push((when, text.to_owned())),
        };
    for word in words(all, &sources, when) {
        for source in named_files(all, &word) {
            let Some((stem, end)) = source.text.rsplit_once('.') else {
                continue;
            };
            // Yacc and Lex write a file in C.
            let file = match end {
                "c" | "cc" | "cpp" | "cxx" | "S" | "m" => source.text.to_string(),
                "y" | "l" => format!("{stem}.c"),
                _ => continue,
            };
            let (folder, stem) = stem.rsplit_once('/').unwrap_or(("", stem));
            let folder = folder.replace("..", "__");
            let object = inside(&folder, &format!("{canonical}-{stem}.o"));
            add_rule(
                source.when,
                &format!("{name}: {object}\n{object}: {file}\n\t{compile}\n"),
            );
        }
    }
    let libraries = match list.ends_with("_PROGRAMS") {
        true => flags(all, canonical, "LDADD", "LDADD"),
        false => format!("$({canonical}_LIBADD)"),
    };
    let command = if list.ends_with("_PROGRAMS") {
        "$(CC) -o $@"
    } else if list.ends_with("_LTLIBRARIES") && !list.starts_with("noinst_") {
        "$(CC) -shared -o $@"
    } else {
        "$(AR) cr $@"
    };
    let goal = match list.starts_with("check_") || list.starts_with("EXTRA_") {
        true => "check",
        false => "all",
    };
    let inputs = format!("$(filter %.o %.lo %.a %.la,{libraries})");
    add_rule(
        when,
        &format!(
            "{goal}: {name}\n{name}: {inputs}\n\t{command} $(filter %.o,$^) {libraries} $(LIBS)\n"
        ),
    );
    for (when, text) in rules {
        // From the line of the variable: the rules have no line.
        all.read(&text, 0, when);
        all.close_rules(when);
    }
    all.place = around;
}

/// The files of the project that a name can be: `osdep-@PLATFORM@.c`.
fn named_files(all: &mut Evaluator, word: &Word) -> Vec<Word> {
    let mut unknowns = word.text.chars().filter(|one| is_unknown(*one));
    let (Some(letter), None) = (unknowns.next(), unknowns.next()) else {
        return vec![word.clone()];
    };
    if word.text.starts_with(letter) {
        // It is a folder: `@srcdir@/a.c`.
        return vec![word.clone()];
    }
    let unknown = unknown_of(letter).expect("it is one");
    let pattern = word.text.replace(letter, "*");
    let Some(path) = all.path(&pattern) else {
        return vec![word.clone()];
    };
    let (start, end) = path.split_once('*').unwrap_or((&path, ""));
    let files: Vec<String> = all
        .files
        .matching(&path)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut found = Vec::new();
    for file in files {
        let value = file
            .strip_prefix(start)
            .and_then(|file| file.strip_suffix(end));
        let Some(value) = value else { continue };
        let is_it = all.conditions.is(unknown, value);
        let when = all.conditions.and(word.when, is_it);
        if when != When::NEVER {
            found.push(Word::new(when, word.text.replace(letter, value)));
        }
    }
    found
}

/// The files of `$(LIBOBJS)`, with the options of the others.
fn add_replacements(all: &mut Evaluator, known: &Configured) {
    let folder = match &*known.replacements_folder {
        "" | "." => String::new(),
        folder => format!("{}/{folder}/", to_folder(&all.folder, &known.top)),
    };
    let compile = compile(all, "AM");
    let mut text = String::new();
    for name in &known.replacements {
        let is_there = all.path(&format!("{folder}{name}.c"));
        if is_there.is_some_and(|path| all.files.has(&path)) {
            text += &format!("{folder}{name}.o: {folder}{name}.c\n\t{compile}\n");
        }
    }
    all.read(&text, 0, When::ALWAYS);
    all.close_rules(When::ALWAYS);
}

/// `AC_CONFIG_LINKS([sema.c:${SEMA}])`: `./configure` chooses the file, and the build compiles it with the name of the link.
pub(super) fn add_links(all: &mut Evaluator) {
    let Some(known) = all.configured.clone() else {
        return;
    };
    for (path, source) in &known.links {
        let path = inside(&known.top, path);
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", &path));
        let Some(stem) = name.strip_suffix(".c").filter(|_| *folder == *all.folder) else {
            continue;
        };
        let variable = source
            .strip_prefix("${")
            .and_then(|name| name.strip_suffix('}'));
        let mut sources = match variable {
            Some(name) => known.values.get(name).cloned().unwrap_or_default(),
            None => vec![source.clone()],
        };
        sources.sort();
        sources.dedup();
        for source in sources {
            let path = inside(&known.top, &source);
            if !all.files.has(&path) {
                continue;
            }
            let when = match variable {
                Some(name) => {
                    let unknown = all.conditions.unknown(Unknown::Configure(name.into()));
                    all.conditions.is(unknown, &source)
                }
                None => When::ALWAYS,
            };
            let file = super::relative(folder, &path);
            let text = format!("{stem}.o: {file}\n\t$(COMPILE.c) -o $@ $<\n");
            all.read(&text, 0, when);
            all.close_rules(when);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autoconf() {
        let text = "AC_INIT(prog, 1)\n# AC_LIBOBJ(no)\nAC_CONFIG_LIBOBJ_DIR(compat)\nAC_CONFIG_HEADERS([src/config.h:src/config.hin])\n\
            AC_CHECK_FUNC(a, [], [AC_LIBOBJ([strtonum]) AC_MSG_RESULT(no)])\nAC_REPLACE_FUNCS([ \\\n\tasprintf \\\n\tcfmakeraw \\\n])\n\
            AC_REPLACE_FUNCS(m4_normalize([\n\tmemset_s\n]))\nAC_LIBOBJ($name)\n";
        let mut found = Configured::default();
        found.read(text);
        let expected = ["asprintf", "cfmakeraw", "memset_s", "strtonum"];
        assert_eq!(found.replacements, expected);
        assert_eq!(found.replacements_folder, "compat");
        assert_eq!(found.header_folders, ["src"]);
    }

    #[test]
    fn names() {
        assert_eq!(canonical("src/make-prime-list"), "src_make_prime_list");
        assert_eq!(to_folder("", ""), ".");
        assert_eq!(to_folder("a/b", ""), "../..");
        assert_eq!(to_folder("a/b", "a"), "..");
    }
}
