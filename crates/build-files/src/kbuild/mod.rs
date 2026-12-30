//! Reads the build files of Linux, U-Boot and the projects made like them. Kbuild is written with Make:
//! in each folder, a Makefile only gives lists, such as `obj-$(CONFIG_USB) += usbcore.o`, and
//! `scripts/Makefile.build` turns them into commands. Here, the lists are read by the evaluator of
//! Make, and what this script does with them is known.
//!
//! Each folder is read only once, for all the configurations and all the architectures. When it is
//! built is found after, from the folders that lead to it.

mod follow;
pub(crate) mod generated;
mod products;
mod search;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use crate::conditions::{Conditions, Unknown, UnknownId, When};
use crate::files::{Files, joined};
use crate::hash::{HashMap, HashSet};
use crate::make::evaluator::{Evaluator, Given, InNames, relative};
use crate::make::shell;
use crate::make::template::Template;
use crate::make::variables::Body;
use crate::make::{Compile, FolderOption, MacroOption, Product, options};
use crate::text::{Text, Word, describe, has_unknown, is_unknown, only_unknown, unknown_of};
use crate::{FolderKind, KbuildMacro, NotRead, Place};
use follow::Followed;
pub(crate) use search::Searches;

/// The script that says that a folder is the one of a project made with Kbuild.
pub(crate) const SCRIPT: &str = "scripts/Makefile.build";

/// The files that the build makes first, from the options. A Makefile can test whether they are there.
pub(crate) const MADE: [&str; 2] = [".config", "include/config/auto.conf"];

/// `CONFIG_USB` is `y`, `m`, or not there.
fn in_names(switches: &Rc<HashSet<Box<str>>>) -> InNames {
    InNames {
        start: "CONFIG_",
        values: &["y", "m"],
        switches: switches.clone(),
    }
}

/// The variables with the name of the architecture: they are nearly always the same.
const ARCHITECTURE: [&str; 2] = ["SRCARCH", "ARCH"];

/// The lists start empty in each folder: nothing comes from the one above.
const LISTS: &str = "\
obj-y :=
obj-m :=
lib-y :=
lib-m :=
always-y :=
always-m :=
extra-y :=
subdir-y :=
subdir-m :=
targets :=
";

/// The variables with the options of all the files. Few folders change them.
const COMMON: [&str; 6] = [
    "NOSTDINC_FLAGS",
    "LINUXINCLUDE",
    "UBOOTINCLUDE",
    "KBUILD_CPPFLAGS",
    "KBUILD_CFLAGS",
    "PLATFORM_CPPFLAGS",
];
const COMMON_OPTIONS: &str = "$(NOSTDINC_FLAGS) $(LINUXINCLUDE) $(UBOOTINCLUDE) \
    $(if $(LINUXINCLUDE),-include include/linux/compiler_types.h) \
        $(KBUILD_CPPFLAGS) $(KBUILD_CFLAGS) $(PLATFORM_CPPFLAGS)";
/// In the first stages of U-Boot.
const STAGE_OPTIONS: &str = "$(if $(CONFIG_XPL_BUILD),-DCONFIG_XPL_BUILD) \
    $(if $(CONFIG_SPL_BUILD),-DCONFIG_SPL_BUILD) $(if $(CONFIG_TPL_BUILD),-DCONFIG_TPL_BUILD) \
    $(if $(CONFIG_VPL_BUILD),-DCONFIG_VPL_BUILD)";

/// Where the kernel, or a module, gets its files.
const OBJECTS: [&str; 4] = ["obj-y", "obj-m", "lib-y", "lib-m"];

/// The folders that are built without being a part of the one above.
const FOLDERS: [&str; 2] = ["subdir-y", "subdir-m"];

/// Between a folder and what is made in it: `$(MAKE) $(build)=arch/x86/boot arch/x86/boot/bzImage` only
/// makes this file there.
const GOAL: char = '|';

/// The programs that the build compiles for this computer, to run them. The last ones are for the computer of the kernel.
/// None of them has the options of the kernel.
const PROGRAMS: [(&str, bool); 7] = [
    ("hostprogs", true),
    ("hostprogs-y", true),
    ("hostprogs-m", true),
    ("hostprogs-always-y", true),
    ("hostprogs-always-m", true),
    ("userprogs", false),
    ("userprogs-always-y", false),
];

/// The suffixes of the lists of files that make one object: `usbcore-y`, `usbcore-objs`.
const PARTS: [&str; 3] = ["-objs", "-y", "-m"];

/// A file that Kbuild compiles.
#[derive(Clone, Debug)]
pub(crate) struct Compiled {
    pub file: Rc<str>,
    /// The Makefile that lists it.
    pub place: Place,
    pub when: When,
    /// The folder of this Makefile, and the numbers of the parts of its list.
    folder: Rc<str>,
    parts: Vec<usize>,
    /// It is in a program: it has nothing of the kernel.
    is_program: bool,
}

pub(crate) struct Found {
    pub compiled: Vec<Compiled>,
    pub products: Vec<Product>,
    pub not_read: Vec<NotRead>,
    /// What can't be read, only in some configurations.
    pub lost: Vec<(When, NotRead)>,
    folders: BTreeMap<Rc<str>, Folder>,
    reached: HashMap<Rc<str>, Reached>,
    /// The folders that lead to each one.
    above: HashMap<Rc<str>, Vec<(Rc<str>, When)>>,
    /// The folder of the project, and the options that all the files have.
    top: String,
    common: Rc<Compile>,
    /// When each architecture is the one of the build.
    architectures: Vec<When>,
}

/// Where an object goes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Goes {
    /// In the kernel, with the others of its folder: `obj-y`.
    Kernel,
    /// In the library of its folder: `lib-y`.
    Library,
    /// In a module, from its name in the folder: `obj-m`.
    Module(Rc<str>),
    /// In a file that is made for itself, such as an image: its path.
    Goal(Rc<str>),
    /// Somewhere else, such as a file that is then put in another one.
    Elsewhere,
    /// In a program that the build runs, or that runs on the kernel: its name in the folder.
    Program(Rc<str>),
}

/// An object of a list.
#[derive(Clone, Debug)]
struct Object {
    /// Its name in the folder, without the `.o`.
    name: Word,
    goes: Goes,
}

/// A source, with where it goes.
#[derive(Clone, Debug)]
struct Part {
    /// From the folder of the project.
    file: Word,
    object: Object,
}

/// What the Makefile of a folder says, whatever leads to it.
#[derive(Debug, Default)]
struct Folder {
    file: Rc<str>,
    files: Vec<Part>,
    folders: Vec<Word>,
    /// Those of `obj-y`. Of the others, the build only takes the modules and the libraries.
    kernel: Vec<Word>,
    /// What can't be read, such as an object that comes from no file. It only counts when the folder is
    /// built, and for the last ones when what goes in the kernel is.
    lost: Vec<(When, NotRead)>,
    lost_in_kernel: Vec<(When, NotRead)>,
    /// The objects whose source is not in the project, but is made during the build.
    generated: HashSet<Rc<str>>,
    /// The options of all its files, those of the folders inside too, and those of one object.
    options: Option<Rc<Compile>>,
    inherited: Option<Rc<Compile>>,
    of_objects: HashMap<Rc<str>, Rc<Compile>>,
    /// All the options of the objects of the programs.
    of_programs: HashMap<Rc<str>, Rc<Compile>>,
}

/// When a folder is built.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reached {
    /// For its modules and its library.
    when: When,
    /// For its `obj-y` too.
    kernel: When,
    /// Once they are in the kernel: all the folders above are too.
    linked: When,
}

impl Reached {
    const ALWAYS: Self = Self {
        when: When::ALWAYS,
        kernel: When::ALWAYS,
        linked: When::ALWAYS,
    };
    const NEVER: Self = Self {
        when: When::NEVER,
        kernel: When::NEVER,
        linked: When::NEVER,
    };

    /// When an object of this folder is compiled.
    fn of(&self, goes: &Goes) -> When {
        match goes {
            Goes::Kernel => self.kernel,
            _ => self.when,
        }
    }
}

/// The first programs that U-Boot starts are made of the same files, with other options. The files of
/// each stage are read with a different prefix: `CONFIG_SPL_DM` instead of `CONFIG_DM`.
pub(crate) const STAGES: [(&str, &str); 3] = [
    ("CONFIG_SPL_BUILD", "spl"),
    ("CONFIG_VPL_BUILD", "vpl"),
    ("CONFIG_TPL_BUILD", "tpl"),
];

/// The Makefile of these stages, in U-Boot. It was `Makefile.spl` before 2025.
const STAGE_FILES: [&str; 2] = ["scripts/Makefile.xpl", "scripts/Makefile.spl"];

struct Kbuild<'k, 'p, 'c> {
    conditions: &'k mut Conditions<'c>,
    files: &'p Files<'p>,
    /// The folder of the project made with Kbuild: empty, or with a `/` at the end.
    top: &'k str,
    root: UnknownId,
    /// What the top Makefile and the one of the architecture give to all the folders.
    environment: Vec<Given>,
    folders: BTreeMap<Rc<str>, Folder>,
    not_read: Vec<NotRead>,
    /// The folders with a Makefile, from the top one.
    known: BTreeSet<&'p str>,
    /// Those that the top Makefile gives itself, without a `Kbuild` file.
    given: Vec<Word>,
    /// When one of the first stages of U-Boot is built, if it has some, and when each one is.
    stage: When,
    stages: Vec<(When, &'static str)>,
    /// The name of the architecture.
    architecture: Text,
    /// The options that all the files have, from the first Makefile that doesn't change them.
    common: Option<Rc<Compile>>,
    /// The options that are never `m`.
    switches: Rc<HashSet<Box<str>>>,
}

/// Whether the project has the first stages of U-Boot.
pub(crate) fn has_stages(files: &Files, top: &str) -> bool {
    STAGE_FILES
        .iter()
        .any(|name| files.has(&format!("{top}{name}")))
}

/// Reads the project whose top folder is this one. `switches` are the options that are never `m`.
pub(crate) fn read(
    conditions: &mut Conditions,
    files: &Files,
    top: &str,
    switches: HashSet<Box<str>>,
) -> Found {
    let root = conditions.unknown(Unknown::Text("the folder of the project".into()));
    let mut all = Kbuild {
        conditions,
        files,
        top,
        root,
        environment: Vec::new(),
        folders: BTreeMap::new(),
        not_read: Vec::new(),
        known: BTreeSet::new(),
        given: Vec::new(),
        stage: When::NEVER,
        stages: Vec::new(),
        architecture: Text::default(),
        common: None,
        switches: Rc::new(switches),
    };
    all.find_folders();
    all.read_top();
    all.read_stages();
    let mut left = VecDeque::from([Rc::from("")]);
    while let Some(folder) = left.pop_front() {
        let found = all.read_folder(&folder);
        for word in &found.folders {
            // The top Makefile of U-Boot also builds `.`.
            let is_known = word.text == folder || all.folders.contains_key(&word.text);
            if !is_known && !left.contains(&word.text) {
                left.push_back(word.text.clone());
            }
        }
        all.folders.insert(folder, found);
    }
    all.finish()
}

impl<'p, 'c> Kbuild<'_, 'p, 'c> {
    /// Starts to read a Makefile: Kbuild always runs in the top folder.
    fn evaluator<'e>(&'e mut self, file: &str) -> Evaluator<'e, 'c>
    where
        'p: 'e,
    {
        let folder = self.top.trim_end_matches('/');
        let in_names = in_names(&self.switches);
        let mut all = Evaluator::new(self.conditions, self.files, folder, file, self.root);
        all.in_names = Some(in_names);
        all.doubts = Some(Vec::new());
        all
    }

    /// A path from the folder of the project.
    fn path(&self, folder: &str, name: &str) -> Option<String> {
        joined(&format!("{}{folder}", self.top), name)
    }

    fn find_folders(&mut self) {
        let inside = self
            .files
            .paths()
            .filter_map(|path| path.strip_prefix(self.top));
        let folders = inside.filter_map(|path| {
            let (folder, name) = path.rsplit_once('/')?;
            matches!(name, "Makefile" | "Kbuild").then_some(folder)
        });
        self.known = folders.collect();
    }

    /// Gives a value to a variable of Make, that no Makefile can change.
    fn fix(all: &mut Evaluator, name: &str, value: Text) {
        let given = Given {
            name: name.into(),
            when: When::ALWAYS,
            value,
        };
        all.give(&given, true);
    }

    /// The architectures: the folders of `arch` with a Makefile. Only one is built, so it is an unknown
    /// like the options.
    fn find_architectures(&mut self) -> Text {
        let start = format!("{}arch/", self.top);
        let paths = self.files.paths();
        let names = paths.filter_map(|path| {
            let name = path.strip_prefix(&start)?.strip_suffix("/Makefile")?;
            (!name.contains('/')).then_some(name)
        });
        let names: Vec<_> = names.collect();
        let option = self.conditions.unknown(Unknown::Option("SRCARCH".into()));
        let mut found = Text::default();
        for name in names {
            let when = self.conditions.is(option, name);
            found.push(when, name);
        }
        found
    }

    /// Reads the top Makefile, which includes the one of the architecture, for what they export.
    fn read_top(&mut self) {
        self.architecture = self.find_architectures();
        let architecture = self.architecture.clone();
        let has_stages = self.stage_file().is_some();
        let file = format!("{}Makefile", self.top);
        let mut all = self.evaluator(&file);
        let known = [
            // It starts itself again to change its folder or its options: here, this is done.
            ("sub_make_done", "1"),
            ("need-sub-make", ""),
            ("srctree", "."),
            ("objtree", "."),
            ("srcroot", "."),
            // The same, for the older ones.
            ("KBUILD_SRC", "."),
            ("skip-makefile", ""),
            ("KBUILD_EXTMOD", ""),
            // In U-Boot, whether `.config` changed.
            ("autoconf_is_old", ""),
        ];
        let known = known.map(|(name, value)| (name, Text::literal(value)));
        for (name, value) in known {
            Self::fix(&mut all, name, value);
        }
        for name in ARCHITECTURE {
            Self::fix(&mut all, name, architecture.clone());
        }
        if has_stages {
            Self::fix(&mut all, "PHASE_", Text::default());
        }
        all.read_file(&file, When::ALWAYS);
        // U-Boot, Linux before 6.1, and BusyBox.
        let mut given = Vec::new();
        for name in ["u-boot-dirs", "vmlinux-dirs", "busybox-dirs"] {
            if all.find(name).is_some() {
                given.append(&mut all.list(name));
            }
        }
        // The images of the kernel: `$(MAKE) $(build)=$(boot) $(KBUILD_IMAGE)`.
        let mut followed = Followed::default();
        all.follow("all", When::ALWAYS, &mut followed);
        given.append(&mut followed.finish(all.conditions).1);
        // Only the script that links the kernel says this one.
        if all.has_source("init/version-timestamp") {
            let name = format!("init{GOAL}init/version-timestamp.o");
            given.push(Word::new(When::ALWAYS, name));
        }
        // `make menuconfig`: the pattern of its rule, `%config`, says no name.
        let settings = "scripts/kconfig";
        if all.has_makefile(settings) {
            let name = format!("{settings}{GOAL}config");
            given.push(Word::new(When::ALWAYS, name));
        }
        self.environment = all.environment();
        self.given = given;
    }

    /// The file that builds the first stages of U-Boot.
    fn stage_file(&self) -> Option<String> {
        let names = STAGE_FILES.iter();
        let mut paths = names.map(|name| format!("{}{name}", self.top));
        paths.find(|path| self.files.has(path))
    }

    /// Finds the folders of the first stages of U-Boot: the same ones as the last stage, but not all.
    fn read_stages(&mut self) {
        let Some(file) = self.stage_file() else {
            return;
        };
        for (option, name) in STAGES {
            let option = self.conditions.unknown(Unknown::Option(option.into()));
            let when = self.conditions.is(option, "y");
            self.stages.push((when, name));
            self.stage = self.conditions.or(self.stage, when);
        }
        let stage = self.stage;
        let architecture = self.architecture.clone();
        for word in &mut self.given {
            word.when = self.conditions.without(word.when, stage);
        }
        let environment = std::mem::take(&mut self.environment);
        let mut all = self.evaluator(&file);
        for given in &environment {
            all.give(given, false);
        }
        Self::fix(&mut all, "obj", Text::literal("spl"));
        for name in ARCHITECTURE {
            Self::fix(&mut all, name, architecture.clone());
        }
        all.read_file(&file, When::ALWAYS);
        let folders = all.list("u-boot-spl-dirs");
        self.environment = environment;
        for word in folders {
            let when = self.conditions.and(word.when, stage);
            let folder = word.text.strip_prefix("spl/").unwrap_or(&word.text);
            if when != When::NEVER {
                self.given.push(Word::new(when, folder));
            }
        }
    }

    /// The folders that a path can be, when a part of it is not known: `board/$(BOARD)`.
    fn folders_like(&mut self, word: &Word) -> Vec<Word> {
        if !has_unknown(&word.text) {
            return vec![word.clone()];
        }
        let wanted: Vec<&str> = word.text.split('/').collect();
        let same = |folder: &&&str| folder.split('/').count() == wanted.len();
        let folders: Vec<&str> = self.known.iter().filter(same).copied().collect();
        let mut found = Vec::new();
        for folder in folders {
            let mut when = word.when;
            for (wanted, name) in wanted.iter().zip(folder.split('/')) {
                let here = self.name_is(wanted, name);
                when = self.conditions.and(when, here);
                if when == When::NEVER {
                    break;
                }
            }
            if when != When::NEVER {
                found.push(Word::new(when, folder));
            }
        }
        // `$(wildcard board/$(BOARD)/Makefile)`: these folders have one.
        for unknown in self.conditions.tests_of_files() {
            let empty = self.conditions.is_empty(unknown);
            let is_there = self.conditions.not(empty);
            for word in &mut found {
                word.when = self.conditions.simplify(word.when, is_there);
            }
        }
        found
    }

    /// When a name that is known in part is this one: `copy_$(BITS)` is `copy_64`.
    fn name_is(&mut self, wanted: &str, name: &str) -> When {
        let mut unknowns = wanted
            .char_indices()
            .filter(|(_, letter)| is_unknown(*letter));
        let Some((at, letter)) = unknowns.next() else {
            return if wanted == name {
                When::ALWAYS
            } else {
                When::NEVER
            };
        };
        if unknowns.next().is_some() {
            return When::NEVER;
        }
        let (start, end) = (&wanted[..at], &wanted[at + letter.len_utf8()..]);
        let value = name
            .strip_prefix(start)
            .and_then(|rest| rest.strip_suffix(end));
        let (Some(value), Some(unknown)) = (value, unknown_of(letter)) else {
            return When::NEVER;
        };
        if value.is_empty() {
            return When::NEVER;
        }
        self.conditions.is(unknown, value)
    }

    /// Reads the Makefile of a folder. With a goal, only what makes this file counts.
    fn read_folder(&mut self, folder: &Rc<str>) -> Folder {
        let (folder, goal) = match folder.split_once(GOAL) {
            Some((folder, goal)) => (Rc::from(folder), Some(goal.to_owned())),
            None => (folder.clone(), None),
        };
        let folder = &folder;
        let mut found = Folder::default();
        let names = ["Kbuild", "Makefile"].into_iter();
        let mut paths = names.filter_map(|name| self.path(folder, name));
        let Some(file) = paths.find(|path| self.files.has(path)) else {
            return found;
        };
        drop(paths);
        if folder.is_empty() && goal.is_none() {
            found.folders = std::mem::take(&mut self.given);
            let whole = found
                .folders
                .iter()
                .filter(|word| !word.text.contains(GOAL));
            found.kernel = whole.cloned().collect();
        }
        found.file = file.as_str().into();
        let stage = self.stage;
        let architecture = self.architecture.clone();
        let environment = std::mem::take(&mut self.environment);
        let mut usual = self.common.take();
        let mut includes = ["scripts/Kbuild.include", "scripts/Makefile.compiler"];
        if stage != When::NEVER {
            // It also includes the first one.
            includes[0] = "scripts/Kbuild.uboot";
        }
        let includes = includes.map(|name| format!("{}{name}", self.top));
        let rules = format!("{}scripts/Makefile.lib-u-boot", self.top);
        let mut all = self.evaluator(&file);
        for given in &environment {
            all.give(given, false);
        }
        let here = if folder.is_empty() { "." } else { folder };
        all.read(&format!("{LISTS}src := {here}\n"), 0, When::ALWAYS);
        for name in ARCHITECTURE {
            Self::fix(&mut all, name, architecture.clone());
        }
        Self::fix(&mut all, "obj", Text::literal(here));
        if stage != When::NEVER {
            let mut value = Text::default();
            value.push(stage, "y");
            Self::fix(&mut all, "CONFIG_XPL_BUILD", value);
        }
        for path in &includes {
            all.read_file(path, When::ALWAYS);
        }
        all.read_file(&file, When::ALWAYS);
        // The rules that U-Boot adds to those of Kbuild.
        if all.files.has(&rules) {
            all.read_file(&rules, When::ALWAYS);
        }
        let is_changed = COMMON.iter().any(|name| all.is_changed(name));
        let common = match &usual {
            Some(common) if !is_changed => common.clone(),
            _ => {
                let mut common = all.options(COMMON_OPTIONS);
                if stage != When::NEVER {
                    let options = all.options(STAGE_OPTIONS);
                    common.extend(all.conditions, &options, When::ALWAYS);
                }
                let common = Rc::new(common);
                if !is_changed {
                    usual = Some(common.clone());
                }
                common
            }
        };
        let mut objects: Vec<Object> = Vec::new();
        let mut followed = Followed::default();
        // What is in the kernel is not a module too.
        let mut in_obj_y: HashMap<Rc<str>, When> = HashMap::default();
        for list in OBJECTS.into_iter().filter(|_| goal.is_none()) {
            for word in all.list(list) {
                if let Some(name) = word.text.strip_suffix('/') {
                    let word = Word::new(word.when, name);
                    if list == "obj-y" {
                        found.kernel.push(word.clone());
                    }
                    found.folders.push(word);
                } else if let Some(name) = word.text.strip_suffix(".o") {
                    let word = Word::new(word.when, name);
                    match list {
                        "obj-y" => {
                            let known = in_obj_y.entry(name.into()).or_insert(When::NEVER);
                            *known = all.conditions.or(*known, word.when);
                            all.parts(word, Goes::Kernel, &mut objects);
                        }
                        "obj-m" => {
                            let mut word = word;
                            if let Some(&known) = in_obj_y.get(name) {
                                word.when = all.conditions.without(word.when, known);
                            }
                            let module = Goes::Module(name.into());
                            all.parts(word, module, &mut objects);
                        }
                        // A library isn't made of other objects.
                        _ => objects.push(Object {
                            name: word,
                            goes: Goes::Library,
                        }),
                    }
                }
            }
        }
        for list in FOLDERS.into_iter().filter(|_| goal.is_none()) {
            for word in all.list(list) {
                let name = word.text.trim_end_matches('/');
                found.folders.push(Word::new(word.when, name));
            }
        }
        let inside = |name: &str| match &**folder {
            "" => name.to_owned(),
            folder => format!("{folder}/{name}"),
        };
        match &goal {
            Some(goal) => {
                all.follow(goal, When::ALWAYS, &mut followed);
                if let Some(name) = goal.strip_suffix(".o")
                    && all.has_source(name)
                {
                    objects.push(Object {
                        name: Word::new(When::ALWAYS, relative(folder, name)),
                        goes: Goes::Goal(goal.as_str().into()),
                    });
                }
            }
            None => {
                for list in ["extra-y", "always-y"] {
                    for word in all.list(list) {
                        match word.text.strip_suffix(".o") {
                            Some(name) => objects.push(Object {
                                name: Word::new(word.when, name),
                                goes: Goes::Elsewhere,
                            }),
                            None => {
                                all.follow(&inside(&word.text), word.when, &mut followed);
                            }
                        }
                    }
                }
            }
        }
        // Those that come from another file: `gop.stub.o`, made from `gop.o`. Those with a source can also
        // contain another file: `rmpiggy.o` needs `realmode.bin`.
        let mut in_kernel = Followed::default();
        for object in std::mem::take(&mut objects) {
            let path = inside(&object.name.text);
            // An object of the kernel leads to others only when it is built.
            let target = format!("{path}.o");
            let list = match object.goes {
                Goes::Kernel => &mut in_kernel,
                _ => &mut followed,
            };
            let is_useful = all.follow(&target, object.name.when, list);
            if !is_useful && all.is_generated(&path) {
                found.generated.insert(object.name.text.clone());
            }
            if !is_useful || all.has_source(&path) {
                objects.push(object);
            }
        }
        let from_top = |word: Word| Word::new(word.when, relative(folder, &word.text));
        let elsewhere = match &goal {
            Some(goal) => Goes::Goal(goal.as_str().into()),
            None => Goes::Elsewhere,
        };
        for (followed, goes) in [(followed, elsewhere), (in_kernel, Goes::Kernel)] {
            let (others, inner) = followed.finish(all.conditions);
            objects.extend(others.into_iter().map(|word| Object {
                name: from_top(word),
                goes: goes.clone(),
            }));
            found.folders.extend(inner.into_iter().map(from_top));
        }
        let mut own = Compile::clone(&common);
        let options = all.options("$(subdir-ccflags-y) $(ccflags-y)");
        own.extend(all.conditions, &options, When::ALWAYS);

        found.options = Some(Rc::new(own));
        let inherited = all.options("$(subdir-ccflags-y)");
        found.inherited = (!inherited.is_empty()).then(|| Rc::new(inherited));
        for object in &objects {
            let name = &object.name.text;
            let variable = format!("CFLAGS_{name}.o");
            if !found.of_objects.contains_key(name) && all.find(&variable).is_some() {
                let options = Rc::new(all.options(&format!("$({variable})")));
                found.of_objects.insert(name.clone(), options);
            }
        }
        all.programs(&mut found, &mut objects);
        found.lost.extend(all.doubts.take().unwrap_or_default());
        let mut not_read = std::mem::take(&mut all.not_read);
        self.not_read.append(&mut not_read);
        self.environment = environment;
        self.common = usual;
        self.locate(folder, &mut found, objects);
        found
    }

    /// Finds the folders and the sources of the objects.
    fn locate(&mut self, folder: &str, found: &mut Folder, objects: Vec<Object>) {
        found.folders = self.located(folder, std::mem::take(&mut found.folders));
        found.kernel = self.located(folder, std::mem::take(&mut found.kernel));
        let mut known: HashMap<(Rc<str>, Rc<str>, Goes), usize> = HashMap::default();
        for object in objects {
            let word = &object.name;
            let mut left = word.when;
            for file in self.sources(folder, word) {
                left = self.conditions.without(left, file.when);
                let key = (file.text.clone(), word.text.clone(), object.goes.clone());
                if let Some(&number) = known.get(&key) {
                    let same: &mut Part = &mut found.files[number];
                    same.file.when = self.conditions.or(same.file.when, file.when);
                    continue;
                }
                known.insert(key, found.files.len());
                let object = object.clone();
                found.files.push(Part { file, object });
            }
            // Many files of the programs are written by Yacc, or are in C++.
            let is_program = matches!(object.goes, Goes::Program(_));
            if left != When::NEVER && !is_program {
                let shown = describe(self.conditions, &word.text);
                let reason = if has_unknown(&word.text) {
                    "an object whose name is not known"
                } else if found.generated.contains(&word.text) {
                    "an object whose source is made during the build"
                } else {
                    "an object without a source in the project"
                };
                let lost = NotRead {
                    place: Place {
                        file: (*found.file).into(),
                        line: 0,
                    },
                    reason: format!("{reason}: {shown}.o"),
                };
                match object.goes {
                    Goes::Kernel => found.lost_in_kernel.push((left, lost)),
                    _ => found.lost.push((left, lost)),
                }
            }
        }
    }

    /// The folders, from the one of the project. Each one is there once.
    fn located(&mut self, folder: &str, words: Vec<Word>) -> Vec<Word> {
        let mut known: HashMap<Rc<str>, usize> = HashMap::default();
        let mut folders = Vec::new();
        for word in words {
            let (name, goal) = match word.text.split_once(GOAL) {
                Some((name, goal)) => (name, Some(goal)),
                None => (&*word.text, None),
            };
            let Some(path) = joined(folder, name) else {
                continue;
            };
            for mut word in self.folders_like(&Word::new(word.when, path)) {
                if let Some(goal) = goal {
                    word.text = format!("{}{GOAL}{goal}", word.text).into();
                }
                add(self.conditions, &mut folders, &mut known, word);
            }
        }
        folders
    }

    /// The files that an object can come from. Several when a part of its name is not known.
    fn sources(&mut self, folder: &str, object: &Word) -> Vec<Word> {
        const ENDS: [&str; 5] = [".c", ".S", ".rs", ".c_shipped", ".S_shipped"];
        if !has_unknown(&object.text) {
            let paths = ENDS
                .iter()
                .filter_map(|end| self.path(folder, &format!("{}{end}", object.text)));
            let mut paths = paths.filter(|path| self.files.has(path));
            let path = paths.next();
            return path
                .map(|path| Word::new(object.when, path))
                .into_iter()
                .collect();
        }
        // Any part of the path can be unknown: `$(DEVICE_TREE)/ps7_init_gpl.o`.
        let parts: Vec<&str> = object.text.split('/').collect();
        let any = parts
            .iter()
            .map(|part| if has_unknown(part) { "*" } else { part });
        let any: Vec<_> = any.collect();
        let Some(pattern) = self.path(folder, &any.join("/")) else {
            return Vec::new();
        };
        let mut found: Vec<Word> = Vec::new();
        for end in ENDS {
            for path in self.files.matching(&format!("{pattern}{end}")) {
                let mut when = object.when;
                let names = path.trim_end_matches(end).rsplit('/');
                for (wanted, name) in parts.iter().rev().zip(names) {
                    if has_unknown(wanted) {
                        let here = self.name_is(wanted, name);
                        when = self.conditions.and(when, here);
                    }
                }
                let is_new = !found.iter().any(|other| other.when == when);
                if when != When::NEVER && is_new {
                    found.push(Word::new(when, path));
                }
            }
        }
        found
    }

    /// Finds when each folder is built, from the top one, then each file.
    fn finish(self) -> Found {
        let conditions = self.conditions;
        let mut reached: HashMap<Rc<str>, Reached> = HashMap::default();
        reached.insert("".into(), Reached::ALWAYS);
        let mut left: VecDeque<Rc<str>> = VecDeque::from(["".into()]);
        let mut waiting: HashSet<Rc<str>> = HashSet::from_iter(["".into()]);
        while let Some(name) = left.pop_front() {
            waiting.remove(&name);
            let around = reached[&name];
            let Some(folder) = self.folders.get(&name) else {
                continue;
            };
            let folders = folder.folders.iter().map(|word| (word, false));
            for (word, is_kernel) in folders.chain(folder.kernel.iter().map(|word| (word, true))) {
                let known = reached.get(&word.text).copied().unwrap_or(Reached::NEVER);
                let mut now = known;
                let here = conditions.and(around.when, word.when);
                if is_kernel {
                    now.kernel = conditions.or(known.kernel, here);
                    let linked = conditions.and(around.linked, word.when);
                    now.linked = conditions.or(known.linked, linked);
                } else {
                    now.when = conditions.or(known.when, here);
                }
                if now != known {
                    reached.insert(word.text.clone(), now);
                    if waiting.insert(word.text.clone()) {
                        left.push_back(word.text.clone());
                    }
                }
            }
        }
        let mut compiled: Vec<Compiled> = Vec::new();
        // A file can be compiled for several objects, and a folder read for several goals.
        let mut numbers: HashMap<(Rc<str>, Rc<str>, bool), usize> = HashMap::default();
        let mut all_lost = Vec::new();
        for (name, folder) in &self.folders {
            let around = reached.get(name).copied().unwrap_or(Reached::NEVER);
            let lost = folder.lost.iter().map(|lost| (around.when, lost));
            let in_kernel = folder.lost_in_kernel.iter();
            for (around, (when, lost)) in lost.chain(in_kernel.map(|lost| (around.kernel, lost))) {
                let when = conditions.and(around, *when);
                if when != When::NEVER {
                    all_lost.push((when, lost.clone()));
                }
            }
            for (at, part) in folder.files.iter().enumerate() {
                let when = conditions.and(around.of(&part.object.goes), part.file.when);
                if when == When::NEVER {
                    continue;
                }
                let is_program = matches!(part.object.goes, Goes::Program(_));
                // The programs of a folder are the same for all the files that are made there.
                let place = match is_program {
                    true => name.split(GOAL).next().unwrap_or_default().into(),
                    false => name.clone(),
                };
                let key = (part.file.text.clone(), place, is_program);
                if let Some(&number) = numbers.get(&key) {
                    let known: &mut Compiled = &mut compiled[number];
                    known.when = conditions.or(known.when, when);
                    // The parts are those of one folder.
                    if known.folder == *name {
                        known.parts.push(at);
                    }
                    continue;
                }
                numbers.insert(key, compiled.len());
                compiled.push(Compiled {
                    file: part.file.text.clone(),
                    place: Place {
                        file: (*folder.file).into(),
                        line: 0,
                    },
                    when,
                    folder: name.clone(),
                    parts: vec![at],
                    is_program,
                });
            }
        }
        let common = self.common;
        let mut above: HashMap<Rc<str>, Vec<(Rc<str>, When)>> = HashMap::default();
        for (name, folder) in &self.folders {
            for inner in folder.folders.iter().filter(|inner| inner.text != *name) {
                let known = above.entry(inner.text.clone()).or_default();
                known.push((name.clone(), inner.when));
            }
        }
        let architectures = self.architecture.pieces.iter().map(|piece| piece.when);
        let mut found = Found {
            compiled,
            architectures: architectures.collect(),
            products: Vec::new(),
            not_read: self.not_read,
            lost: all_lost,
            folders: self.folders,
            reached,
            above,
            top: self.top.to_owned(),
            common: common.unwrap_or_else(|| Rc::new(Compile::new(Place::default()))),
        };
        found.products = products::read(conditions, &found, &self.stages);
        found
    }
}

impl Found {
    /// The options of a file: those of the kernel, of the folders above, of its folder, then its own.
    pub fn options(&self, conditions: &mut Conditions, compiled: &Compiled) -> Compile {
        let mut all = Compile::new(compiled.place.clone());
        all.when = compiled.when;
        all.files = vec![Word::new(When::ALWAYS, compiled.file.clone())];
        if !compiled.file.ends_with(".c") {
            return all;
        }
        let folder = &self.folders[&compiled.folder];
        if compiled.is_program {
            let own = self.of_program(conditions, compiled);
            all.extend(conditions, &own, When::ALWAYS);
            all.merge(conditions, |_| Rc::new([]));
            all.simplify(conditions, compiled.when);
            return all;
        }
        let common = folder.options.as_ref().unwrap_or(&self.common);
        all.extend(conditions, common, When::ALWAYS);
        let mut seen = Vec::new();
        self.add_inherited(
            conditions,
            &compiled.folder,
            compiled.when,
            &mut seen,
            &mut all,
        );
        for &part in &compiled.parts {
            let Part { file, object } = &folder.files[part];
            let own = folder.of_objects.get(&object.name.text);
            if let Some(own) = own {
                all.extend(conditions, own, file.when);
            }
            let (name, source) = (&object.name.text, &file.text);
            let source = source.rsplit_once('.').map_or(&**source, |(name, _)| name);
            // `crash_dump_$(BITS)` is known by its source.
            let name = if has_unknown(name) { source } else { name };
            let name = name.rsplit('/').next().unwrap_or_default();
            let mut add = |name: &str, value: String| {
                all.macros.push(MacroOption {
                    when: file.when,
                    name: name.into(),
                    value: Some(value.into()),
                });
            };
            add("KBUILD_BASENAME", format!("\"{}\"", name.replace('-', "_")));
            if let Goes::Module(module) = &object.goes {
                add("MODULE", "1".into());
                let module = module.rsplit('/').next().unwrap_or_default();
                add(
                    "KBUILD_MODNAME",
                    format!("\"{}\"", module.replace('-', "_")),
                );
            }
        }
        // Only for a build outside of the sources, but the others don't need it.
        let here = compiled.folder.split(GOAL).next().unwrap_or_default();
        let path = format!("{}{here}", self.top);
        all.folders.push(FolderOption {
            when: When::ALWAYS,
            kind: FolderKind::Usual,
            text: if here.is_empty() { "." } else { here }.into(),
            path: Some(path.trim_end_matches('/').into()),
        });
        all.merge(conditions, |_| Rc::new([]));
        all.simplify(conditions, When::ALWAYS);
        all
    }

    /// The options of a file of a program.
    fn of_program(&self, conditions: &mut Conditions, compiled: &Compiled) -> Compile {
        let folder = &self.folders[&compiled.folder];
        let mut all = Compile::new(Place::default());
        for &part in &compiled.parts {
            let Part { file, object } = &folder.files[part];
            if let Some(own) = folder.of_programs.get(&object.name.text) {
                all.extend(conditions, own, file.when);
            }
        }
        all
    }

    /// The names of the macros that a file gets. `known` keeps those that all the files of a folder get.
    pub fn macros(
        &self,
        conditions: &mut Conditions,
        compiled: &Compiled,
        known: &mut HashMap<Rc<str>, Rc<[KbuildMacro]>>,
    ) -> Vec<KbuildMacro> {
        let folder = &self.folders[&compiled.folder];
        if compiled.is_program {
            let mut macros = Vec::new();
            for one in &self.of_program(conditions, compiled).macros {
                let when = conditions.simplify(one.when, compiled.when);
                add_macro(&mut macros, one, when == When::ALWAYS);
            }
            return macros;
        }
        let of_folder = known.entry(compiled.folder.clone()).or_insert_with(|| {
            let common = folder.options.as_ref().unwrap_or(&self.common);
            let mut all = Compile::new(Place::default());
            all.extend(conditions, common, When::ALWAYS);
            let name = &compiled.folder;
            self.add_inherited(conditions, name, When::ALWAYS, &mut Vec::new(), &mut all);
            let mut macros: Vec<KbuildMacro> = Vec::new();
            for one in &all.macros {
                add_macro(&mut macros, one, one.when == When::ALWAYS);
            }
            macros.into()
        });
        let mut macros: Option<Vec<KbuildMacro>> = None;
        for &part in &compiled.parts {
            let object = &folder.files[part].object;
            let mut own = of_folder.to_vec();
            if let Some(options) = folder.of_objects.get(&object.name.text) {
                for one in &options.macros {
                    add_macro(&mut own, one, one.when == When::ALWAYS);
                }
            }
            let is_module = matches!(object.goes, Goes::Module(_));
            let given = [
                ("KBUILD_BASENAME", true),
                ("MODULE", is_module),
                ("KBUILD_MODNAME", is_module),
            ];
            for (name, _) in given.into_iter().filter(|(_, is_given)| *is_given) {
                own.push(KbuildMacro {
                    name: name.into(),
                    is_always: true,
                });
            }
            macros = Some(match macros {
                Some(known) => KbuildMacro::join(known, own),
                None => own,
            });
        }
        macros.unwrap_or_default()
    }

    /// The `subdir-ccflags-y` of the folders above.
    fn add_inherited(
        &self,
        conditions: &mut Conditions,
        name: &Rc<str>,
        when: When,
        seen: &mut Vec<Rc<str>>,
        all: &mut Compile,
    ) {
        if when == When::NEVER || seen.contains(name) {
            return;
        }
        seen.push(name.clone());
        for (above, inner) in self.above.get(name).into_iter().flatten() {
            let folder = &self.folders[above];
            let around = self.reached.get(above).map_or(When::NEVER, |one| one.when);
            let here = conditions.and(around, *inner);
            let when = conditions.and(here, when);
            self.add_inherited(conditions, above, when, seen, all);
            if let Some(options) = &folder.inherited {
                all.extend(conditions, options, when);
            }
        }
        seen.pop();
    }
}

/// Adds the macro of an option. `-UNAME` removes it, maybe only in some builds.
fn add_macro(macros: &mut Vec<KbuildMacro>, option: &MacroOption, is_always: bool) {
    let known = macros.iter().position(|one| *one.name == *option.name);
    match (known, &option.value) {
        (Some(at), Some(_)) => macros[at].is_always |= is_always,
        (Some(at), None) if is_always => _ = macros.remove(at),
        (Some(at), None) => macros[at].is_always = false,
        (None, Some(_)) => macros.push(KbuildMacro {
            name: (*option.name).into(),
            is_always,
        }),
        (None, None) => {}
    }
}

fn add(
    conditions: &mut Conditions,
    list: &mut Vec<Word>,
    known: &mut HashMap<Rc<str>, usize>,
    word: Word,
) {
    match known.get(&word.text) {
        Some(&at) => list[at].when = conditions.or(list[at].when, word.when),
        None => {
            known.insert(word.text.clone(), list.len());
            list.push(word);
        }
    }
}

impl Evaluator<'_, '_> {
    /// Whether a folder of the project, from the top one, has a Makefile.
    fn has_makefile(&self, folder: &str) -> bool {
        let mut names = ["Kbuild", "Makefile"].iter();
        names.any(|name| {
            let path = self.path(&format!("{folder}/{name}"));
            path.is_some_and(|path| self.files.has(&path))
        })
    }

    /// The words of one of the lists.
    fn list(&mut self, name: &str) -> Vec<Word> {
        let text = self.value(name, When::ALWAYS);
        self.words(&text)
    }

    /// Whether a Makefile changes a variable that the top one gives.
    fn is_changed(&self, name: &str) -> bool {
        self.find(name).is_some_and(|variable| {
            let mut parts = variable.parts.iter();
            variable.is_assigned || parts.any(|part| matches!(part.body, Body::Raw(_)))
        })
    }

    /// The folders, the macros and the headers of a list of options.
    fn options(&mut self, text: &str) -> Compile {
        self.work = 0;
        // The first word is the name of a program.
        let text = format!("cc {text}");
        let text = self.expand(&Template::read(&text), When::ALWAYS);
        // As the shell cuts them: `-DNAME='"a b"'` is only one word.
        let mut words = Vec::new();
        match shell::commands(self.conditions, &text) {
            Some(commands) => {
                for word in commands.list.iter().flat_map(|command| &command.words) {
                    let choices = commands.choices(self.conditions, word);
                    words.extend(choices.unwrap_or_default());
                }
            }
            None => words = self.words(&text),
        }
        let folder = self.folder.to_string();
        let mut found = options(self, &words, &folder);
        found.files.clear();
        // Those that depend on the compiler: they give neither folders nor macros.
        found.unknown.clear();
        found
    }

    /// The programs of a folder: `hostprogs := conf`, with `conf-objs := conf.o menu.o`.
    fn programs(&mut self, found: &mut Folder, objects: &mut Vec<Object>) {
        for (list, is_host) in PROGRAMS {
            for word in self.list(list) {
                if has_unknown(&word.text) {
                    continue;
                }
                let first = objects.len();
                let name = word.text.clone();
                let goes = Goes::Program(name.clone());
                let list = format!("{name}-objs");
                if self.find(&list).is_some() {
                    for part in self.list(&list) {
                        let when = self.conditions.and(part.when, word.when);
                        if let Some(stem) = part.text.strip_suffix(".o")
                            && when != When::NEVER
                        {
                            let name = Word::new(when, stem);
                            let goes = goes.clone();
                            objects.push(Object { name, goes });
                        }
                    }
                } else {
                    objects.push(Object { name: word, goes });
                }
                for object in &objects[first..] {
                    let stem = &object.name.text;
                    let short = stem.rsplit('/').next().unwrap_or(stem);
                    let text = match is_host {
                        true => format!(
                            "$(KBUILD_HOSTCFLAGS) $(HOSTCFLAGS) $(HOST_EXTRACFLAGS) $(HOSTCFLAGS_{short}.o) \
                             $(HOSTCFLAGS_{stem}.o)"
                        ),
                        false => {
                            format!("$(KBUILD_USERCFLAGS) $(userccflags) $({name}-userccflags)")
                        }
                    };
                    let options = Rc::new(self.options(&text));
                    found.of_programs.insert(stem.clone(), options);
                }
            }
        }
    }

    /// `usbcore.o` is made of the objects of `usbcore-y` and `usbcore-objs`. Without them, it comes from
    /// its own source. In a module, those of `usbcore-m` count too.
    fn parts(&mut self, object: Word, goes: Goes, found: &mut Vec<Object>) {
        let is_module = matches!(goes, Goes::Module(_));
        let mut has_parts = When::NEVER;
        let mut add = |name: Word| {
            let goes = goes.clone();
            found.push(Object { name, goes });
        };
        // `foo-` says that there are parts, none of them in this configuration.
        for end in PARTS.into_iter().chain(["-"]) {
            let name = format!("{}{end}", object.text);
            if self.find(&name).is_none() {
                continue;
            }
            for word in self.list(&name) {
                let when = self.conditions.and(word.when, object.when);
                has_parts = self.conditions.or(has_parts, when);
                if end == "-" || end == "-m" && !is_module || when == When::NEVER {
                    continue;
                }
                if let Some(name) = word.text.strip_suffix(".o") {
                    add(Word::new(when, name));
                }
            }
        }
        let alone = self.conditions.without(object.when, has_parts);
        if alone != When::NEVER && only_unknown(&object.text).is_none() {
            add(Word::new(alone, object.text));
        }
    }
}
