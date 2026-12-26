//! The components of ESP-IDF. Each one is a folder with a `CMakeLists.txt` that nothing adds: the build finds it, and
//! another component asks for it by its name. Its functions are in `esp_idf.cmake`.
//!
//! Following the real ones is not possible: they start Python, and another CMake. So what they do is known here, like
//! the rules that Make has by itself.

use std::collections::BTreeSet;
use std::rc::Rc;

use super::blocks::Block;
use super::evaluator::{Evaluator, Parsed, build_folder};
use super::made::INCLUDE_DIRECTORIES;
use super::targets::{Kind, Target};
use super::value::hidden;
use crate::Place;
use crate::conditions::{Unknown, When};
use crate::files::Files;
use crate::hash::{HashMap, HashSet};
use crate::text::Text;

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

/// The files that start ESP-IDF in a project: what they do is known.
const START: [&str; 3] = [
    "tools/cmake/project.cmake",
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

/// The name of what gives the folder of `sdkconfig.h`, for `idf-common::`.
const CONFIG: &str = "__config";

/// The one that ESP-IDF takes when nobody says it.
const USUAL_CHIP: &str = "esp32";

/// A component, before it is read.
#[derive(Debug)]
struct Component {
    name: Rc<str>,
    folder: Rc<str>,
    /// The folder of its project, from which it is built. Those of ESP-IDF, and those that several projects share, can
    /// be in none.
    project: Option<Rc<str>>,
}

/// The components of a project.
#[derive(Debug)]
pub(super) struct Components {
    list: Vec<Component>,
    /// Where ESP-IDF itself is, when it is there.
    idf: Option<Rc<str>>,
}

/// Whether a file is one of those that start ESP-IDF.
pub(super) fn is_start(path: &str) -> bool {
    START.iter().any(|start| path.ends_with(start))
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
}

impl Components {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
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
            all.environment
                .insert("IDF_PATH".into(), Text::literal(path));
        }
        all.set_known("COMPONENT_LIB", "__idf_component");
        let config = all.absolute(&format!("{}/config", all.build));
        all.set_known("CONFIG_DIR", &config);
        all.read_file(FILE, When::ALWAYS);
    }

    /// Reads all of them.
    pub fn read(&self, all: &mut Evaluator) {
        all.components.idf = self.idf_folder("components/").map(Into::into);
        let projects: BTreeSet<_> = self.list.iter().map(|one| one.project.clone()).collect();
        for project in projects {
            self.declare_config(all, project);
        }
        for component in &self.list {
            self.declare(all, component);
        }
        let valid = self.set_chips(all);
        if valid != When::ALWAYS
            && let Some(first) = self.list.first()
        {
            all.valid = valid;
            let file = file_in(&first.folder);
            all.refused.push(all.conditions.not(valid));
            all.start = file.into();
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
        all.components.add(CONFIG, number, project, is_idf);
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
        all.components.add(name, number, project, is_idf);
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
                let is_xtensa = XTENSA.contains(&chip);
                processor.push(when, if is_xtensa { "xtensa" } else { "riscv" });
            }
        }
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
    name.starts_with("idf-common::") || name == "idf-all::"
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
}

/// The components, by their name.
#[derive(Debug, Default)]
pub(super) struct Named {
    list: HashMap<Rc<str>, Vec<Known>>,
    /// The start of the paths of those of ESP-IDF, when it is there.
    idf: Option<Rc<str>>,
    /// The folders of the projects.
    projects: HashSet<Rc<str>>,
}

impl Named {
    fn add(&mut self, name: &str, number: usize, project: Option<Rc<str>>, is_idf: bool) {
        self.projects.extend(project.clone());
        let known = self.list.entry(name.into()).or_default();
        let one = Known {
            number,
            project,
            is_idf,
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
        if name == "idf-all::" {
            let others = self.list.iter();
            let others = others.filter(|(name, _)| !matches!(&***name, "main" | CONFIG));
            let others = others.filter_map(|(_, known)| closest(known, folder));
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
