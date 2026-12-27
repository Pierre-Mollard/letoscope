//! The components of ESP-IDF. Each one is a folder with a `CMakeLists.txt` that nothing adds: the build finds it, and
//! another component asks for it by its name. Its functions are in `esp_idf.cmake`.
//!
//! Following the real ones is not possible: they start Python, and another CMake. So what they do is known here, like
//! the rules that Make has by itself.

use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use super::blocks::Block;
use super::evaluator::{Evaluator, Parsed, build_folder};
use super::made::{INCLUDE_DIRECTORIES, Link, Linked};
use super::syntax::Argument;
use super::targets::{Kind, Target};
use super::value::hidden;
use crate::conditions::{Unknown, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::text::{Text, Word};
use crate::{Compiler, Framework, Place};

pub(super) const FUNCTIONS: &str = include_str!("esp_idf.cmake");

/// Where these functions are said to be.
pub(super) const FILE: &str = "the functions of ESP-IDF";

/// The commands that make a component.
const REGISTER: [&str; 4] = [
    "idf_component_register",
    "idf_component_mock",
    "register_component",
    "register_config_only_component",
];

/// Those of its `tools/tools.json`. All of them have the same C library.
pub(super) const COMPILER: Compiler = Compiler {
    variable: "IDF_TOOLS_PATH",
    folder: ".espressif",
    names: &["tools/xtensa-esp-elf", "tools/riscv32-esp-elf"],
};

/// For an application, which is usually in another folder.
pub(super) const FRAMEWORK: Framework = Framework {
    name: "ESP-IDF",
    variable: "IDF_PATH",
    in_project: ("build/project_description.json", "idf_path"),
    in_tools: ("idf-env.json", "path"),
    usual: &["esp/esp-idf", ".espressif/*/esp-idf"],
    start: START_OF_PROGRAM,
    useful: &["components", "tools/cmake", "Kconfig"],
    // Other programs, with their own `project()`.
    useless: &[
        "test_apps",
        "host_test",
        "host_tests",
        "subproject",
        "examples",
        "test",
    ],
    examples: "examples",
};

/// A project that asks for nothing: it sees the headers of all the components.
pub(crate) const WHOLE_PROJECT: &str =
    "include($ENV{IDF_PATH}/tools/cmake/project.cmake)\nproject(whole)\n";
pub(crate) const WHOLE_COMPONENT: &str = "idf_component_register(SRCS \"main.c\")\n";

/// The one where `project()` also makes the program.
const START_OF_PROGRAM: &str = "tools/cmake/project.cmake";

/// The files that start ESP-IDF in a project: what they do is known.
const START: [&str; 3] = [
    START_OF_PROGRAM,
    "tools/cmake/idf.cmake",
    "tools/cmakev2/idf.cmake",
];

/// In a project with ESP-IDF inside, the folders of `components/soc` say which chips there are.
const CHIPS: [&str; 14] = [
    "esp32", "esp32c2", "esp32c3", "esp32c5", "esp32c6", "esp32c61", "esp32h2", "esp32h21",
    "esp32h4", "esp32p4", "esp32s2", "esp32s3", "esp32s31", "linux",
];

/// The chips with an Xtensa processor. The others have a RISC-V one.
const XTENSA: [&str; 3] = ["esp32", "esp32s2", "esp32s3"];

/// The function that `project()` calls, and the command that it uses.
pub(super) const PROJECT: &str = "__idf_project";
pub(super) const PROGRAM: &str = "__idf_program";

/// The name of all the components that can be in the same build.
pub(super) const ALL: &str = "idf-all::";

/// The variables of the programs that start before the application. They have their own `project()`, and the components
/// choose other files with them.
const BUILDS: [&str; 2] = ["BOOTLOADER_BUILD", "ESP_TEE_BUILD"];

/// The component of the processor.
const PROCESSOR: &str = "${IDF_TARGET_ARCH}";

/// What is built, as an option, and its values.
const KIND: &str = "the program";
const KINDS: [&str; 4] = ["application", "bootloader", "TEE", "ULP"];

/// The one of the programs for the small processor, and the file that sets it.
const ULP_BUILD: (&str, &str) = (
    "__ULP_BUILDV2",
    "components/ulp/subproject/ulp_project.cmake",
);

/// The folder of the components that are only for them.
const OF_ULP: &str = "components/ulp/subproject/";

/// It is there for all of them.
const NO_SYSTEM_BUILD: &str = "NON_OS_BUILD";

/// The folder of a project without any component.
const SHARED: &str = "no project";

/// The folder of a project for the components of its bootloader.
const OF_BOOTLOADER: &str = "/bootloader_components/";

/// The name of what gives the folder of `sdkconfig.h`, for `idf-common::`.
const CONFIG: &str = "__config";

/// The one that ESP-IDF takes when nobody says it.
pub(crate) const USUAL_CHIP: &str = "esp32";

/// A component, before it is read.
#[derive(Debug)]
struct Component {
    name: Rc<str>,
    folder: Rc<str>,
    /// The folder of its project, from which it is built. Those of ESP-IDF, and those that several projects share, can
    /// be in none.
    project: Option<Rc<str>>,
}

/// What a project makes with its components.
#[derive(Debug)]
pub(super) struct Program {
    name: Rc<str>,
    folder: Rc<str>,
    place: Place,
    when: When,
    /// The names of the components that it asks for. They bring those that they need.
    components: Vec<Word>,
    /// Those that all the others need, when the project says it.
    common: Vec<Word>,
    /// It has all the components.
    is_whole: bool,
    /// Which one of `BUILDS` it is. `None` for an application.
    build: Option<usize>,
}

/// What a component needs, and when.
pub(super) type Needed = Rc<[(Linked, When)]>;

/// The components of a project.
#[derive(Debug)]
pub(super) struct Components {
    list: Vec<Component>,
    /// Where ESP-IDF itself is, when it is there.
    idf: Option<Rc<str>>,
}

/// The file with all the options of an application, and those that list the ones of its components. The build makes them.
pub(crate) const KCONFIG: &str = "Kconfig";
pub(crate) const KCONFIG_LISTS: [&str; 2] = [".kconfigs", ".kconfigs.projbuild"];

/// The text of a file with options, when the ones of ESP-IDF are in the folder `inside`.
pub(crate) fn kconfig(
    path: &str,
    paths: &[&str],
    inside: &str,
    chip: &str,
    read: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if path == KCONFIG {
        return Some(format!("source \"{inside}/{KCONFIG}\"\n"));
    }
    if let Some(at) = KCONFIG_LISTS.iter().position(|list| *list == path) {
        let name = ["/Kconfig", "/Kconfig.projbuild"][at];
        // Each one is next to the `CMakeLists.txt` of its component. The others are read by these ones.
        let is_component = |file: &&&str| {
            let folder = file.strip_suffix(name);
            folder.is_some_and(|folder| paths.binary_search(&&*file_in(folder)).is_ok())
        };
        let files = paths.iter().filter(is_component);
        return Some(files.map(|file| format!("source \"{file}\"\n")).collect());
    }
    let values = [
        (
            "$COMPONENT_KCONFIGS_PROJBUILD_SOURCE_FILE",
            KCONFIG_LISTS[1],
        ),
        ("$COMPONENT_KCONFIGS_SOURCE_FILE", KCONFIG_LISTS[0]),
        ("$IDF_PATH", inside),
        ("$IDF_TARGET", chip),
        ("$IDF_TOOLCHAIN", "gcc"),
    ];
    let text = values
        .iter()
        .fold(read(path)?, |text, (name, value)| text.replace(name, value));
    // The other variables of the build are empty.
    Some(text.replace("$srctree/", ""))
}

/// Whether a chip has an Xtensa processor.
pub(crate) fn is_xtensa(chip: &str) -> bool {
    XTENSA.contains(&chip)
}

/// Whether the text of a `CMakeLists.txt` starts ESP-IDF.
pub(crate) fn starts_framework(text: &str) -> bool {
    START.iter().any(|start| text.contains(start))
}

/// Whether a file is one of those that start ESP-IDF.
pub(super) fn is_start(path: &str) -> bool {
    START.iter().any(|start| path.ends_with(start))
}

/// Whether `project()` also makes a program after this file.
pub(super) fn has_program(path: &str) -> bool {
    path.ends_with(START_OF_PROGRAM)
}

/// Whether a file starts ESP-IDF.
pub(super) fn starts(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::Command(command) => {
            let first = command.arguments.first();
            &*command.name == "include" && first.is_some_and(|first| is_start(&first.text))
        }
        Block::If(sides) => sides.iter().any(|(_, side)| starts(side)),
        _ => false,
    })
}

/// The same as [`has_component`], from the text of a file: quick, but it can be in a comment.
pub(super) fn can_have_component(text: &str) -> bool {
    REGISTER.iter().any(|name| text.contains(name))
}

/// Whether some commands make a component, now or when a function is called.
pub(super) fn has_component(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::Command(command) => REGISTER.contains(&&*command.name),
        Block::If(sides) => sides.iter().any(|(_, side)| has_component(side)),
        Block::ForEach(_, body) | Block::While(_, body) | Block::Scope(_, body) => {
            has_component(body)
        }
        Block::Function(_) => false,
    })
}

/// Finds the components. `None` when no file uses these functions. `projects` has the files with a `project()`.
pub(super) fn find(
    files: &Files,
    parsed: &Parsed,
    projects: &HashSet<Rc<str>>,
) -> Option<Components> {
    let folder_of = |path: &str| {
        path.rsplit_once('/')
            .map_or("", |(folder, _)| folder)
            .to_owned()
    };
    let mut paths = parsed.iter().filter(|(_, blocks)| has_component(blocks));
    let mut paths: Vec<_> = paths.by_ref().map(|(path, _)| path.clone()).collect();
    if paths.is_empty() {
        return None;
    }
    paths.retain(|path| path.ends_with(super::NAME) && !projects.contains(path));
    paths.sort();
    let idf = files
        .paths()
        .find_map(|path| path.strip_suffix("tools/cmake/idf.cmake"));
    let idf = idf.map(|folder| folder.trim_end_matches('/').into());
    let list = paths.iter().map(|path| {
        let folder = folder_of(path);
        Component {
            name: folder.rsplit('/').next().unwrap_or(&folder).into(),
            project: project_around(&folder, idf.as_deref(), projects),
            folder: folder.as_str().into(),
        }
    });
    Some(Components {
        list: list.collect(),
        idf,
    })
}

/// The closest folder around another one that is a project. ESP-IDF isn't one: nobody builds it alone.
fn project_around(folder: &str, idf: Option<&str>, projects: &HashSet<Rc<str>>) -> Option<Rc<str>> {
    let mut around = folder;
    while !around.is_empty() {
        around = around.rsplit_once('/').map_or("", |(around, _)| around);
        let is_project = projects.contains(&*file_in(around));
        if is_project && idf != Some(around) {
            return Some(around.into());
        }
    }
    None
}

/// The `CMakeLists.txt` of a folder.
fn file_in(folder: &str) -> String {
    match folder {
        "" => super::NAME.into(),
        _ => format!("{folder}/{}", super::NAME),
    }
}

impl Component {
    fn project(&self) -> &str {
        self.project.as_deref().unwrap_or("")
    }

    fn is_of_bootloader(&self) -> bool {
        self.folder.contains(OF_BOOTLOADER)
    }

    /// The components that these programs can use have something to do for them.
    fn is_for_ulp(&self, all: &Evaluator) -> bool {
        let text = all.files.text(&file_in(&self.folder));
        text.is_some_and(|text| text.contains(ULP_BUILD.0))
    }
}

/// When each program of ESP-IDF is built. The components are only read once, for all of them.
struct Builds {
    application: When,
    /// Those of `BUILDS`.
    on: [When; 2],
    ulp: When,
    /// There is only one program at the same time.
    valid: When,
}

impl Builds {
    /// Without a project for the others, there is only the application.
    fn new(all: &mut Evaluator, programs: &[Program], components: &Components) -> Self {
        let has_ulp = components.idf_folder(ULP_BUILD.1);
        let has_ulp = has_ulp.is_some_and(|file| all.files.has(&file));
        let is_there = [0, 1].map(|build| programs.iter().any(|one| one.build == Some(build)));
        let is_there = [true, is_there[0], is_there[1], has_ulp];
        let names = [None, Some(BUILDS[0]), Some(BUILDS[1]), Some(ULP_BUILD.0)];
        let option = all.option(KIND);
        // With only one configuration, the variables of ESP-IDF choose.
        let given = all.conditions.fixed(option).map(|_| {
            let is_given = |name: &Option<&str>| {
                let option = name.map(|name| all.option(name));
                option.is_some_and(|option| all.conditions.is_on(option, false) == When::ALWAYS)
            };
            names.iter().position(is_given).unwrap_or(0)
        });
        let mut whens = [When::NEVER; 4];
        let mut valid = When::NEVER;
        let is_alone = is_there == [true, false, false, false];
        for (at, kind) in KINDS.iter().enumerate().filter(|(at, _)| is_there[*at]) {
            whens[at] = match given {
                Some(given) if given == at => When::ALWAYS,
                Some(_) => When::NEVER,
                None if is_alone => When::ALWAYS,
                None => all.conditions.is(option, kind),
            };
            valid = all.conditions.or(valid, whens[at]);
        }
        let [application, bootloader, tee, ulp] = whens;
        let others = all.conditions.not(application);
        let values = names[1..]
            .iter()
            .flatten()
            .copied()
            .zip([bootloader, tee, ulp]);
        for (name, when) in values.chain([(NO_SYSTEM_BUILD, others)]) {
            if when != When::NEVER {
                let mut value = Text::default();
                value.push(when, "1");
                all.set_text(name, value);
            }
        }
        Self {
            application,
            on: [bootloader, tee],
            ulp,
            valid,
        }
    }

    /// When this one is built, or the application.
    fn when(&self, build: Option<usize>) -> When {
        build.map_or(self.application, |build| self.on[build])
    }
}

impl Evaluator<'_, '_> {
    /// All the components of a program: those that it asks for, and what each one needs.
    fn links_of_program(&mut self, number: usize, program: &Program) -> Vec<Link> {
        let kind = (program.is_whole, program.common.is_empty());
        let own = self.components.project_of(&self.targets[number].folder);
        let shared = self.components.shared(&own);
        let mut found: Vec<(Linked, When)> = Vec::new();
        let mut places: HashMap<Linked, usize> = HashMap::default();
        // What is new for each component, since the last time that it was looked at.
        let mut waiting: HashMap<usize, When> = HashMap::default();
        waiting.insert(number, When::ALWAYS);
        let mut left = VecDeque::from([number]);
        while let Some(from) = left.pop_front() {
            let Some(now) = waiting.remove(&from) else {
                continue;
            };
            let is_own = self.components.project_of(&self.targets[from].folder) == own;
            let project = if is_own { &own } else { &shared };
            for (to, asked) in self.needed(from, project, kind).iter() {
                let when = self.conditions.and(*asked, now);
                let place = *places.entry(to.clone()).or_insert_with(|| {
                    found.push((to.clone(), When::NEVER));
                    found.len() - 1
                });
                let known = &mut found[place].1;
                let all = self.conditions.or(*known, when);
                if all == *known {
                    continue;
                }
                *known = all;
                let Linked::Target(target) = *to else {
                    continue;
                };
                let new = waiting.entry(target).or_insert(When::NEVER);
                *new = self.conditions.or(*new, when);
                // Those that are always there first: nothing has to be done again for them.
                match all == When::ALWAYS {
                    true => left.push_front(target),
                    false => left.push_back(target),
                }
            }
        }
        let links = found.into_iter().map(|(to, when)| Link {
            when,
            to,
            is_only_linked: false,
            is_direct: false,
            is_listed: true,
            is_from_all: false,
        });
        links.collect()
    }

    /// What a component needs, each one only once, in a program with all the components or with the usual ones.
    fn needed(
        &mut self,
        from: usize,
        project: &Rc<str>,
        (is_whole, is_usual): (bool, bool),
    ) -> Needed {
        let key = (from, project.clone(), is_whole, is_usual);
        if let Some(known) = self.needed.get(&key) {
            return known.clone();
        }
        let mut found: Vec<(Linked, When)> = Vec::new();
        for name in ["LINK_LIBRARIES", "INTERFACE_LINK_LIBRARIES"] {
            for asked in self.asked(from, name, project).iter() {
                let is_common = !asked.is_from_all && !asked.is_listed;
                if asked.is_from_all && !is_whole || is_common && !is_usual {
                    continue;
                }
                match found.iter_mut().find(|(to, _)| *to == asked.to) {
                    Some((_, when)) => *when = self.conditions.or(*when, asked.when),
                    None => found.push((asked.to.clone(), asked.when)),
                }
            }
        }
        let found: Needed = found.into();
        self.needed.insert(key, found.clone());
        found
    }

    /// See `__idf_project` in `esp_idf.cmake`.
    pub fn add_idf_program(&mut self, arguments: &[Argument], now: When) {
        let items = self.items(arguments, now);
        let [is_whole, first, second, name, components @ ..] = &items[..] else {
            return;
        };
        let is_whole = is_whole.is("YES");
        let now = self.whole(now);
        let build = [first, second].into_iter().position(|item| {
            let mut values = self.choices_of(item, now).into_iter();
            values.any(|value| !value.text.is_empty())
        });
        let end = components.iter().position(|item| item.is("COMMON"));
        let (components, common) = components.split_at(end.unwrap_or(components.len()));
        let components = self.values(components, now);
        let common = self.values(common.get(1..).unwrap_or_default(), now);
        let place = self.called_from.as_ref().unwrap_or(&self.place).clone();
        for name in self.choices_of(name, now) {
            self.programs.push(Program {
                name: name.text,
                folder: self.folder.clone(),
                place: place.clone(),
                when: name.when,
                components: components.clone(),
                common: common.clone(),
                is_whole,
                build,
            });
        }
    }
}

impl Components {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Whether ESP-IDF is there.
    pub fn has_idf(&self) -> bool {
        self.idf.is_some()
    }

    /// Whether a `CMakeLists.txt` is the one of ESP-IDF, that only its own build can read.
    pub fn is_idf(&self, folder: &str) -> bool {
        self.idf.as_deref() == Some(folder)
    }

    /// Whether a file is one of those with the functions of ESP-IDF.
    pub fn is_tool(&self, path: &str) -> bool {
        let tools = self.idf_folder("tools/cmake");
        tools.is_some_and(|tools| path.starts_with(&tools))
    }

    /// Gives the functions, and what is known of the build.
    pub fn prepare(&self, all: &mut Evaluator) {
        if let Some(idf) = &self.idf {
            let path = all.absolute(idf);
            all.set_known("IDF_PATH", &path);
            all.set_known("idf_path", &path);
            all.environment
                .insert("IDF_PATH".into(), Text::literal(path));
        }
        all.set_known("COMPONENT_LIB", "__idf_component");
        // Only the projects set them.
        for name in ["COMPONENTS", "MINIMAL_BUILD", "__idf_common"]
            .iter()
            .chain(&BUILDS)
        {
            all.set_known(name, "");
        }
        let config = all.absolute(&format!("{}/config", all.build));
        all.set_known("CONFIG_DIR", &config);
        all.read_file(FILE, When::ALWAYS);
    }

    /// Reads all of them, and makes the programs of the projects, which are already read.
    pub fn read(&self, all: &mut Evaluator, programs: Vec<Program>) {
        all.components.idf = self.idf_folder("components/").map(Into::into);
        let projects: BTreeSet<_> = self.list.iter().map(|one| one.project.clone()).collect();
        for project in projects {
            self.declare_config(all, project);
        }
        for component in &self.list {
            self.declare(all, component);
        }
        let builds = Builds::new(all, &programs, self);
        // On a computer, there is only the application.
        let is_linux = all.option("IDF_TARGET");
        let is_linux = all.conditions.is(is_linux, "linux");
        let others = all.conditions.not(builds.application);
        let is_refused = all.conditions.and(is_linux, others);
        let on_linux = all.conditions.not(is_refused);
        for valid in [self.set_chips(all), builds.valid, on_linux] {
            if valid != When::ALWAYS
                && let Some(first) = self.list.first()
            {
                all.valid = all.conditions.and(all.valid, valid);
                let file = file_in(&first.folder);
                all.refused.push(all.conditions.not(valid));
                all.start = file.into();
            }
        }
        for component in &self.list {
            let (folder, project) = (&component.folder, component.project());
            all.start_component();
            let build = build_folder(all.files, project);
            let values = [
                ("COMPONENT_NAME", component.name.to_string()),
                ("COMPONENT_LIB", target_name(folder)),
                ("COMPONENT_TARGET", target_name(folder)),
                ("COMPONENT_ALIAS", format!("idf::{}", component.name)),
                ("COMPONENT_DIR", all.absolute(folder)),
                ("COMPONENT_PATH", all.absolute(folder)),
                ("CMAKE_SOURCE_DIR", all.absolute(project)),
                ("PROJECT_DIR", all.absolute(project)),
                ("CMAKE_BINARY_DIR", all.absolute(&build)),
                ("BUILD_DIR", all.absolute(&build)),
                ("CONFIG_DIR", all.absolute(&format!("{build}/config"))),
            ];
            for (name, value) in values {
                all.set_known(name, &value);
            }
            all.read_folder(folder, When::ALWAYS);
            all.end_component();
        }
        self.add_programs(all, &programs, &builds);
    }

    fn add_programs(&self, all: &mut Evaluator, programs: &[Program], builds: &Builds) {
        // The components of ESP-IDF that can be in each one of `BUILDS`.
        let mut inside: [HashSet<usize>; 2] = Default::default();
        let mut of_projects: HashMap<Rc<str>, When> = HashMap::default();
        for program in programs {
            let when = builds.when(program.build);
            let of_project = of_projects.entry(program.folder.clone());
            let of_project = of_project.or_insert(When::NEVER);
            *of_project = all.conditions.or(*of_project, when);
            let number = self.add_program(all, program, when);
            let links = all.links_of_program(number, program);
            if let Some(build) = program.build {
                let around = all.conditions.and(when, all.valid);
                for link in &links {
                    if let Linked::Target(target) = link.to
                        && !all.conditions.are_never_both(link.when, around)
                    {
                        inside[build].insert(target);
                    }
                }
            }
            all.links.insert(number, links.into());
        }
        for component in &self.list {
            let number = all.target_names[&*target_name(&component.folder)];
            let of_project = component.project.as_ref();
            let of_project = of_project.and_then(|project| of_projects.get(project));
            let mut valid = match of_project {
                _ if component.is_of_bootloader() => builds.when(Some(0)),
                _ if self.is_of_ulp(component) => builds.ulp,
                Some(when) => *when,
                None => {
                    let mut valid = When::ALWAYS;
                    for (inside, on) in inside.iter().zip(builds.on) {
                        if !inside.contains(&number) {
                            valid = all.conditions.without(valid, on);
                        }
                    }
                    if !component.is_for_ulp(all) {
                        valid = all.conditions.without(valid, builds.ulp);
                    }
                    valid
                }
            };
            if [builds.application, builds.on[0], builds.on[1], builds.ulp].contains(&valid) {
                all.kinds_for.insert(number, valid);
            }
            valid = all.conditions.and(valid, all.valid);
            all.valid_for.insert(number, valid);
        }
    }

    fn is_of_ulp(&self, component: &Component) -> bool {
        let folder = self.idf_folder(OF_ULP);
        folder.is_some_and(|folder| component.folder.starts_with(&folder))
    }

    /// Gives the number of its target.
    fn add_program(&self, all: &mut Evaluator, program: &Program, build: When) -> usize {
        let Program { name, folder, .. } = program;
        all.components.projects.insert(folder.clone());
        let number = all.targets.len();
        declare(all, &format!("{PROGRAM} {number}"), folder);
        let when = all.conditions.and(program.when, build);
        let target = &mut all.targets[number];
        target.place = program.place.clone();
        target.kinds.push((when, Kind::Program));
        let owner = target.owner.clone();
        let base = build_folder(all.files, folder);
        all.bases.insert(folder.clone(), base);
        let path = match name.ends_with(".elf") {
            true => name.to_string(),
            false => format!("{name}.elf"),
        };
        let path = Text::literal(path);
        all.add_property(&owner, "OUTPUT_NAME", path, When::ALWAYS);
        for component in &program.components {
            let name = Text::literal(format!("idf::{}", component.text));
            all.add_property(&owner, "LINK_LIBRARIES", name, component.when);
        }
        let common = program
            .common
            .iter()
            .cloned()
            .map(|one| (one.when, one.text));
        let mut common: Vec<_> = common.collect();
        if !common.is_empty() {
            common.push((When::ALWAYS, PROCESSOR.into()));
        }
        for (when, name) in common {
            let name = all.expand(&format!("idf-maybe::{name}"), When::ALWAYS);
            all.add_property(&owner, "LINK_LIBRARIES", name, when);
        }
        if program.is_whole {
            let name = Text::literal(ALL);
            all.add_property(&owner, "LINK_LIBRARIES", name, When::ALWAYS);
        }
        number
    }

    /// The folder of `sdkconfig.h`: each project has its own, that all its components see.
    fn declare_config(&self, all: &mut Evaluator, project: Option<Rc<str>>) {
        let folder = project.as_deref().unwrap_or("");
        let config = format!("{}/config", build_folder(all.files, folder));
        let name = format!("{CONFIG}{}{folder}", project.is_some());
        let number = declare(all, &name, folder);
        all.targets[number]
            .kinds
            .push((When::ALWAYS, Kind::Interface));
        let owner = all.targets[number].owner.clone();
        let path = Text::literal(all.absolute(&config));
        all.add_property(&owner, INCLUDE_DIRECTORIES.1, path, When::ALWAYS);
        let is_idf = project.is_none();
        all.components.add(CONFIG, number, project, (is_idf, false));
    }

    /// Another component can ask for this one before it is read.
    fn declare(&self, all: &mut Evaluator, component: &Component) {
        let (name, folder) = (&component.name, &component.folder);
        let number = declare(all, &target_name(folder), folder);
        let build = build_folder(all.files, component.project());
        let build = format!("{build}/esp-idf/{name}");
        all.bases.insert(folder.clone(), build);
        let own = all.components.idf.as_deref();
        let is_idf = own.and_then(|own| folder.strip_prefix(own)) == Some(&**name);
        let project = component.project.clone();
        let kind = (is_idf, component.is_of_bootloader());
        all.components.add(name, number, project, kind);
    }

    /// A folder of ESP-IDF, when it is there.
    fn idf_folder(&self, path: &str) -> Option<String> {
        self.idf.as_ref().map(|idf| match &**idf {
            "" => path.to_owned(),
            idf => format!("{idf}/{path}"),
        })
    }

    /// `IDF_TARGET` is one of the chips. Gives when it is.
    fn set_chips(&self, all: &mut Evaluator) -> When {
        let start = self.idf_folder("components/soc/");
        let inside = start.iter().flat_map(|start| {
            let end = "/include/soc/soc_caps.h";
            let paths = all.files.paths();
            paths.filter_map(move |path| path.strip_prefix(&**start)?.strip_suffix(end))
        });
        let mut chips: Vec<&str> = inside.filter(|chip| !chip.contains('/')).collect();
        if chips.is_empty() {
            chips = CHIPS.to_vec();
        }
        let option = all.conditions.unknown(Unknown::Option("IDF_TARGET".into()));
        // With only one configuration, ESP-IDF also chooses.
        let given = all.conditions.fixed(option);
        let given = given.map(|chip| match &*chip {
            "" => USUAL_CHIP.to_owned(),
            _ => chip,
        });
        let (mut valid, mut value, mut processor) = (When::NEVER, Text::default(), Text::default());
        for (at, chip) in chips.iter().copied().enumerate() {
            let is_last = at + 1 == chips.len();
            let mut when = match &given {
                Some(given) if given == chip => When::ALWAYS,
                Some(_) => When::NEVER,
                None => all.conditions.is(option, chip),
            };
            let before = valid;
            valid = all.conditions.or(valid, when);
            if is_last {
                // Another text is refused: it doesn't matter which one it is.
                when = all.conditions.not(before);
            }
            value.push(when, hidden(chip));
            if chip != "linux" {
                processor.push(when, if is_xtensa(chip) { "xtensa" } else { "riscv" });
            }
        }
        // The `project_include.cmake` of `esptool_py` gives it to all the components.
        all.set_text("idf_target", value.clone());
        all.set_text("IDF_TARGET", value);
        all.set_text("IDF_TARGET_ARCH", processor);
        all.set_known("ESP_PLATFORM", "1");
        // Each component is first read alone, only to find what it needs. This is the other time.
        all.set_known("CMAKE_BUILD_EARLY_EXPANSION", "");
        valid
    }
}

/// A target that is known before the command that makes it.
fn declare(all: &mut Evaluator, name: &str, folder: &str) -> usize {
    let number = all.targets.len();
    let name: Rc<str> = name.into();
    all.targets.push(Target {
        owner: format!("target {name}").into(),
        name: name.clone(),
        kinds: Vec::new(),
        when: When::ALWAYS,
        place: Place::default(),
        folder: folder.into(),
        real: Vec::new(),
    });
    all.target_names.insert(name, number);
    number
}

/// The name of the target of a component. Two of them can have the same name, but not the same folder.
fn target_name(folder: &str) -> String {
    format!("{COMPONENT}{folder}")
}

/// The start of these names.
const COMPONENT: &str = "__idf_";

/// Whether a name is only there because all the components need it.
pub(super) fn is_common(name: &str) -> bool {
    name.starts_with("idf-common::") || name == ALL
}

/// What a name such as `idf::log` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Asked {
    /// A component, or the name of one that is not in the project.
    One(Result<usize, Rc<str>>),
    /// Nothing, when the project doesn't have it.
    Maybe(Option<usize>),
    /// All the components that can be in the same build.
    All(Vec<usize>),
}

/// A component that has been found.
#[derive(Clone, Debug)]
struct Known {
    /// Of its target.
    number: usize,
    project: Option<Rc<str>>,
    /// It is one of those of ESP-IDF.
    is_idf: bool,
    is_of_bootloader: bool,
}

/// The components, by their name.
#[derive(Debug)]
pub(super) struct Named {
    list: HashMap<Rc<str>, Vec<Known>>,
    /// The start of the paths of those of ESP-IDF, when it is there.
    idf: Option<Rc<str>>,
    /// The folders of the projects.
    projects: HashSet<Rc<str>>,
    /// Those that have something else than a `main`.
    with_components: HashSet<Rc<str>>,
    /// The same text each time.
    shared: Rc<str>,
}

impl Default for Named {
    fn default() -> Self {
        Self {
            list: HashMap::default(),
            idf: None,
            projects: HashSet::default(),
            with_components: HashSet::default(),
            shared: SHARED.into(),
        }
    }
}

impl Named {
    fn add(
        &mut self,
        name: &str,
        number: usize,
        project: Option<Rc<str>>,
        (is_idf, is_of_bootloader): (bool, bool),
    ) {
        self.projects.extend(project.clone());
        if !matches!(name, "main" | CONFIG) {
            self.with_components.extend(project.clone());
        }
        let known = self.list.entry(name.into()).or_default();
        let one = Known {
            number,
            project,
            is_idf,
            is_of_bootloader,
        };
        // Those of ESP-IDF are first.
        known.insert(if is_idf { 0 } else { known.len() }, one);
    }

    /// The folder of the project that has another folder. It is the one of its components for ESP-IDF.
    pub fn project_of(&self, folder: &str) -> Rc<str> {
        let mut around = Some(folder);
        while let Some(one) = around {
            if let Some(project) = self.projects.get(one) {
                return project.clone();
            }
            around = match one {
                "" => None,
                _ => Some(one.rsplit_once('/').map_or("", |(around, _)| around)),
            };
        }
        let idf = self.idf.iter().find(|idf| folder.starts_with(&***idf));
        idf.cloned().unwrap_or_default()
    }

    /// The target with the folder of `sdkconfig.h`, for a project.
    pub fn config(&self, project: &str) -> Option<usize> {
        let known = self.list.get(CONFIG)?;
        closest(known, project).map(|one| one.number)
    }

    /// The project that says what the names are in the components of ESP-IDF. Most of the projects only have a `main`,
    /// and nothing needs it: except for [`Self::config`], the names are then the same for all of them.
    pub fn shared(&self, project: &Rc<str>) -> Rc<str> {
        match self.list.is_empty() || self.with_components.contains(project) {
            true => project.clone(),
            false => self.shared.clone(),
        }
    }

    /// Whether a target is a component of another project, or of ESP-IDF: what a project changes there is only for
    /// itself.
    pub fn is_of_another(&self, target: &Target, folder: &str) -> bool {
        target.name.starts_with(COMPONENT)
            && self.project_of(&target.folder) != self.project_of(folder)
    }

    /// Finds what a name asks for, from a folder of the project that is built. `None` for another kind of name.
    pub fn asked(&self, name: &str, folder: &str) -> Option<Asked> {
        if self.list.is_empty() {
            return None;
        }
        let maybe = name.strip_prefix("idf-maybe::");
        if let Some(name) = maybe.or_else(|| name.strip_prefix("idf-common::")) {
            return Some(Asked::Maybe(self.find(name, folder)));
        }
        if let Some(name) = name.strip_prefix("idf-first::") {
            let known = self.list.get(name).and_then(|known| known.first());
            let first = known.filter(|one| one.is_idf).map(|one| one.number);
            return Some(Asked::One(first.ok_or_else(|| name.into())));
        }
        if name == ALL {
            let others = self.list.iter();
            let others = others.filter(|(name, _)| !matches!(&***name, "main" | CONFIG));
            let others = others.filter_map(|(_, known)| closest(known, folder));
            let others = others.filter(|one| !one.is_of_bootloader);
            let mut all: Vec<_> = others.map(|one| one.number).collect();
            all.sort();
            return Some(Asked::All(all));
        }
        let name = name.strip_prefix("idf::")?;
        let name = name.strip_prefix("idf::").unwrap_or(name);
        let found = self.find(name, folder);
        Some(Asked::One(found.ok_or_else(|| name.into())))
    }

    fn find(&self, name: &str, folder: &str) -> Option<usize> {
        let known = self.list.get(name)?;
        if let Some(one) = closest(known, folder) {
            return Some(one.number);
        }
        // A project can say that some of its components are in another folder. ESP-IDF doesn't.
        let is_idf = self
            .idf
            .as_ref()
            .is_some_and(|idf| folder.starts_with(&**idf));
        match &known[..] {
            [one] if !is_idf => Some(one.number),
            _ => None,
        }
    }
}

/// The one of the same project, which replaces the one of ESP-IDF.
fn closest<'k>(known: &'k [Known], folder: &str) -> Option<&'k Known> {
    let distance = |one: &&Known| {
        let project = one.project.as_deref().filter(|_| !one.is_idf)?;
        let rest = folder.strip_prefix(project)?;
        let is_inside = project.is_empty() || rest.is_empty() || rest.starts_with('/');
        is_inside.then_some(project.len())
    };
    let inside = known.iter().filter(|one| distance(one).is_some());
    let best = inside.max_by_key(distance);
    best.or_else(|| known.first().filter(|one| one.is_idf))
}
