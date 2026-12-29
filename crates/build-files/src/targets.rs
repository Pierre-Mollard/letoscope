//! Everything that a project can build, and what can be asked to its build tool.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use crate::{Build, Condition, Kbuild, Place, Product, ProductKind};

/// All the targets of a project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Targets {
    /// By kind, then in alphabetical order.
    pub all: Vec<Target>,
    /// How many C files are compiled. Their object files are not in the targets.
    pub compiled: usize,
}

/// Something to build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: TargetKind,
    /// From the folder of the project. For a name, as it is in the Makefile: `clean`.
    pub name: Box<str>,
    /// The line of its rule, or the command that makes it.
    pub place: Place,
    pub when: Condition,
    /// The other targets and the files that it needs, without the object files.
    pub needs: Vec<(Condition, Box<str>)>,
    /// How many object files it needs.
    pub objects: usize,
    /// How many files of the project are compiled for it.
    pub files: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKind {
    /// `clean`: no file has this name.
    Name,
    Product(ProductKind),
    Header,
    Source,
    /// A document, a list...
    File,
}

impl TargetKind {
    /// From the name of a file.
    fn of_file(path: &str) -> Self {
        let name = path.rsplit('/').next().unwrap_or(path);
        let end = name.rsplit_once('.').map_or("", |(_, end)| end);
        match end {
            "h" | "hh" | "hpp" | "hxx" | "inc" => Self::Header,
            "c" | "cc" | "cpp" | "cxx" | "s" | "S" | "asm" | "y" | "l" => Self::Source,
            "a" | "lib" => Self::Product(ProductKind::StaticLibrary),
            "so" | "dll" | "dylib" => Self::Product(ProductKind::SharedLibrary),
            "ko" => Self::Product(ProductKind::Module),
            "exe" => Self::Product(ProductKind::Program),
            "bin" | "hex" | "img" | "uf2" => Self::Product(ProductKind::Image),
            _ if name.contains(".so.") => Self::Product(ProductKind::SharedLibrary),
            _ => Self::File,
        }
    }

    /// `Programs`
    pub fn title(self) -> &'static str {
        match self {
            Self::Name => "Only names",
            Self::Product(ProductKind::Program) => "Programs",
            Self::Product(ProductKind::StaticLibrary) => "Static libraries",
            Self::Product(ProductKind::SharedLibrary) => "Shared libraries",
            Self::Product(ProductKind::Image) => "Images",
            Self::Product(ProductKind::Module) => "Kernel modules",
            Self::Header => "Generated headers",
            Self::Source => "Generated sources",
            Self::File => "Other files",
        }
    }
}

/// What the Makefiles say of a target.
pub(crate) struct Rule {
    pub is_name: bool,
    pub name: Box<str>,
    pub place: Place,
    pub when: Condition,
    pub needs: Vec<(Condition, Box<str>)>,
    pub objects: usize,
}

impl Targets {
    /// Reads all the targets of a project, whatever its tool is.
    pub fn read<'p>(
        paths: impl IntoIterator<Item = &'p str>,
        read: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let paths: Vec<&str> = paths.into_iter().collect();
        let (build, rules) = Build::read_rules(paths.iter().copied(), read);
        let kbuild = Kbuild::read(paths, read);
        let mut files: HashSet<&str> = build.compiled.iter().map(|one| &*one.file).collect();
        let kbuild_files = kbuild.iter().flat_map(|kbuild| &kbuild.files);
        files.extend(kbuild_files.map(|one| &*one.file));
        let is_c = |path: &&&str| path.ends_with(".c");
        let compiled = files.iter().filter(is_c).count();
        let kbuild_products = kbuild.iter().flat_map(|kbuild| &kbuild.products);
        Self {
            all: join(rules, build.products.iter().chain(kbuild_products)),
            compiled,
        }
    }

    /// Everything as a text, with a title for each kind.
    pub fn text(&self) -> String {
        let mut out = String::new();
        let mut kinds: BTreeMap<TargetKind, Vec<&Target>> = BTreeMap::new();
        for target in &self.all {
            kinds.entry(target.kind).or_default().push(target);
        }
        for (kind, targets) in kinds {
            let _ = writeln!(out, "## {} ({})\n", kind.title(), targets.len());
            // A rule can have thousands of targets: the tests of FFmpeg, the pages of the documentation of git.
            let mut of_place: HashMap<&Place, usize> = HashMap::new();
            for target in &targets {
                *of_place.entry(&target.place).or_default() += 1;
            }
            let mut shown: HashMap<&Place, usize> = HashMap::new();
            for target in targets {
                let count = of_place[&target.place];
                let shown = shown.entry(&target.place).or_default();
                *shown += 1;
                if count <= MOST_OF_RULE || target.files > 0 || *shown <= FIRST_OF_RULE {
                    target.write(&mut out);
                }
                if count > MOST_OF_RULE && target.files == 0 && *shown == FIRST_OF_RULE {
                    let _ = writeln!(
                        out,
                        "    and {} others of the same rule",
                        count - FIRST_OF_RULE
                    );
                }
            }
            out.push('\n');
        }
        let _ = match (self.compiled, out.is_empty()) {
            (0, true) => write!(out, "no build file that can be read is in this project"),
            (0, false) => Ok(()),
            (count, _) => write!(
                out,
                "The object files are not shown: {count} C files are compiled."
            ),
        };
        out
    }
}

/// With more targets than this, only the first ones of a rule are written.
const MOST_OF_RULE: usize = 10;
const FIRST_OF_RULE: usize = 3;

/// How many needs are written.
const MOST_NEEDS: usize = 12;

/// How long a condition can be in a text.
const MOST_LETTERS: usize = 160;

impl Target {
    fn write(&self, out: &mut String) {
        let _ = write!(out, "{}", self.name);
        match self.place.line {
            _ if self.place.file.is_empty() => {}
            0 => {
                let _ = write!(out, "   {}", self.place.file);
            }
            line => {
                let _ = write!(out, "   {}:{line}", self.place.file);
            }
        }
        out.push('\n');
        if self.when != Condition::Always {
            let when = self.when.to_string();
            let end = when.char_indices().nth(MOST_LETTERS).map(|(end, _)| end);
            let dots = if end.is_some() { "..." } else { "" };
            let _ = writeln!(out, "    when {}{dots}", &when[..end.unwrap_or(when.len())]);
        }
        let mut needs: Vec<String> = self
            .needs
            .iter()
            .take(MOST_NEEDS)
            .map(|(_, name)| name.to_string())
            .collect();
        if self.needs.len() > MOST_NEEDS {
            needs.push(format!("{} others", self.needs.len() - MOST_NEEDS));
        }
        let count = |number: usize, what: &str| match number {
            1 => format!("1 {what}"),
            _ => format!("{number} {what}s"),
        };
        if self.objects > 0 {
            needs.push(count(self.objects, "object file"));
        }
        if !needs.is_empty() {
            let _ = writeln!(out, "    needs {}", needs.join(", "));
        }
        if self.files > 0 {
            let _ = writeln!(out, "    made of {}", count(self.files, "file"));
        }
    }
}

/// The products say what the files are, and the rules what they need.
fn join<'b>(rules: Vec<Rule>, products: impl Iterator<Item = &'b Product>) -> Vec<Target> {
    let mut all: Vec<Target> = Vec::with_capacity(rules.len());
    let mut by_name: HashMap<Box<str>, Vec<usize>> = HashMap::new();
    for rule in rules {
        let kind = match rule.is_name {
            true => TargetKind::Name,
            false => TargetKind::of_file(&rule.name),
        };
        if !rule.is_name {
            by_name
                .entry(rule.name.clone())
                .or_default()
                .push(all.len());
        }
        all.push(Target {
            kind,
            name: rule.name,
            place: rule.place,
            when: rule.when,
            needs: rule.needs,
            objects: rule.objects,
            files: 0,
        });
    }
    let of_rules = all.len();
    for product in products {
        let kind = TargetKind::Product(product.kind);
        let known = by_name.entry(product.path.clone()).or_default();
        let mut is_known = false;
        for &at in known.iter() {
            let target = &mut all[at];
            if target.kind == kind || at < of_rules && target.files == 0 {
                target.kind = kind;
                target.files = target.files.max(product.files.len());
                is_known = true;
            }
        }
        if is_known {
            continue;
        }
        known.push(all.len());
        let inside = product.libraries.iter().filter(|library| library.is_inside);
        all.push(Target {
            kind,
            name: product.path.clone(),
            place: product.place.clone(),
            when: product.when.clone(),
            needs: inside
                .map(|library| (library.when.clone(), library.name.clone()))
                .collect(),
            objects: 0,
            files: product.files.len(),
        });
    }
    all.sort_by(|one, other| {
        (one.kind, &one.name, &one.place).cmp(&(other.kind, &other.name, &other.place))
    });
    all
}
