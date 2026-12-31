//! One build, as a file that it left behind describes it: `.config`, `compile_commands.json`, or the `config.mak`
//! of `./configure`. It can also be some values that the user gives, such as `BUILD_TLS=yes`.

use std::collections::BTreeMap;

use crate::FolderKind;
use crate::conditions::{Condition, Test, Unknown, is_on};
use crate::hash::{HashMap, HashSet};
use crate::json::Json;
use crate::kconfig::Settled;

/// What is known of one build.
#[derive(Clone, Debug, Default)]
pub struct OneBuild {
    /// The options that have a value.
    options: HashMap<Box<str>, Box<str>>,
    /// Those that Kconfig describes, and that have none.
    off: HashSet<Box<str>>,
    /// Those whose value is not known: the compiler says it.
    unclear: HashSet<Box<str>>,
    /// The options that start with `CONFIG_` are those of Kconfig.
    pub has_kconfig: bool,
    /// Some options of Kconfig are described outside of the project: only those of `options` and `off` are known.
    pub is_open: bool,
    /// `./configure` wrote all the options: the user gives no other one to Make.
    has_all: bool,
    /// The folder of the processor in `arch`, for a project made with Kbuild.
    pub architecture: Option<Box<str>>,
    /// All the commands are for the compiler of this computer.
    is_native: bool,
    /// How each file is compiled. `None` when nothing says it.
    pub commands: Option<Vec<Command>>,
}

/// GCC and clang never define them, outside of Windows and macOS.
const NEVER_WITH_GCC: [&str; 9] = [
    "_MSC_VER",
    "_WIN32",
    "_WIN64",
    "WIN32",
    "__APPLE__",
    "__MACH__",
    "__CYGWIN__",
    "__MINGW32__",
    "__BORLANDC__",
];
const OTHER_SYSTEMS: [&str; 7] = [
    "__FreeBSD__",
    "__NetBSD__",
    "__OpenBSD__",
    "__DragonFly__",
    "__sun",
    "_AIX",
    "__HAIKU__",
];
const WITH_LINUX: [(&str, &str); 9] = [
    ("__GNUC__", ""),
    ("__linux__", "1"),
    ("__linux", "1"),
    ("__gnu_linux__", "1"),
    ("__unix__", "1"),
    ("__unix", "1"),
    ("__ELF__", "1"),
    ("__LP64__", "1"),
    ("__STDC__", "1"),
];
const PROCESSORS: [(&str, &[&str]); 7] = [
    (
        "x86_64",
        &["__x86_64__", "__x86_64", "__amd64__", "__amd64"],
    ),
    ("aarch64", &["__aarch64__"]),
    ("x86", &["__i386__", "__i386"]),
    ("arm", &["__arm__"]),
    ("riscv64", &["__riscv"]),
    (
        "powerpc64",
        &["__powerpc__", "__powerpc64__", "__ppc64__", "__PPC64__"],
    ),
    ("s390x", &["__s390__", "__s390x__"]),
];

/// How a file is compiled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// As it is written, after its folder.
    pub file: String,
    /// In order: the last one for a name is the good one. `None` for `-UNAME`.
    pub macros: Vec<(Box<str>, Option<Box<str>>)>,
    /// Where it looks for the headers, in the order of the command. After the folder of the command, as the others.
    pub folders: Vec<(FolderKind, String)>,
    /// The headers of `-include`, as they are written: they can be in any of its folders.
    pub included: Vec<String>,
    /// The folder of the command.
    pub folder: String,
    /// `/opt/gcc-arm/bin/arm-none-eabi-gcc`
    pub compiler: Option<String>,
    /// `--sysroot`: where the headers of the system are, instead of `/`.
    pub system: Option<String>,
    /// With `cc`, `gcc` or `clang`, for this computer.
    pub is_native: bool,
}

impl OneBuild {
    /// From the name and the text of a file. `None` when it isn't one that describes a build.
    pub fn read(path: &str, text: &str) -> Option<Self> {
        if path.ends_with(".json") {
            let commands = commands(text)?;
            return Some(Self {
                is_native: commands.iter().all(|one| one.is_native),
                commands: Some(commands),
                ..Self::default()
            });
        }
        if path.ends_with(".mak") || path.ends_with(".mk") {
            return Self::of_make(text);
        }
        let found = Self::of_kconfig(text);
        (!found.options.is_empty()).then_some(found)
    }

    /// `BUILD_TLS=yes MALLOC=jemalloc`. `None` when it isn't written like this.
    pub fn of_values(text: &str) -> Option<Self> {
        let options = text.split_whitespace().map(|word| {
            let (name, value) = word.split_once('=')?;
            let is_name = |one: char| one.is_alphanumeric() || matches!(one, '_' | '-' | '.');
            (!name.is_empty() && name.chars().all(is_name)).then(|| (name.into(), value.into()))
        });
        let options: HashMap<_, _> = options.collect::<Option<_>>()?;
        (!options.is_empty()).then(|| Self {
            options,
            ..Self::default()
        })
    }

    /// The options that have a value, in order.
    pub fn values(&self) -> BTreeMap<String, String> {
        let options = self.options.iter();
        options
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    /// `config.mak`, that `./configure` writes for the Makefiles: `CONFIG_AAC=yes`, and `!CONFIG_MP3=yes` for what is off.
    /// `None` when a person wrote it.
    fn of_make(text: &str) -> Option<Self> {
        let mut first = text.lines().take(3);
        if !first.any(|line| line.starts_with('#') && line.contains("generated")) {
            return None;
        }
        let is_name = |name: &str| {
            let mut letters = name.chars();
            !name.is_empty() && letters.all(|one| one.is_alphanumeric() || one == '_')
        };
        let mut options: HashMap<Box<str>, Box<str>> = HashMap::default();
        for line in text.lines() {
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let name = name.trim_end().trim_end_matches(':').trim_end();
            // A Makefile can also read `$(!CONFIG_MP3)`.
            if is_name(name.strip_prefix('!').unwrap_or(name)) {
                options.insert(name.into(), value.trim().into());
            }
        }
        (!options.is_empty()).then(|| Self {
            options,
            has_all: true,
            ..Self::default()
        })
    }

    /// The values that Kconfig finds from a `defconfig`.
    pub(crate) fn of_settled(found: Settled, is_open: bool, architecture: Option<&str>) -> Self {
        let mut build = Self {
            options: found.on.into_iter().collect(),
            off: found.off.into_iter().collect(),
            unclear: found.unclear.into_iter().collect(),
            has_kconfig: true,
            is_open,
            ..Self::default()
        };
        build.set_architecture(architecture);
        build
    }

    /// The options that a configuration gives to CMake.
    pub(crate) fn of_options(options: impl IntoIterator<Item = (Box<str>, Box<str>)>) -> Self {
        Self {
            options: options.into_iter().collect(),
            ..Self::default()
        }
    }

    fn set_architecture(&mut self, name: Option<&str>) {
        for option in ["ARCH", "SRCARCH"] {
            if let Some(name) = name {
                self.options.insert(option.into(), name.into());
            }
        }
        self.architecture = name.map(Box::from);
    }

    fn of_kconfig(text: &str) -> Self {
        let options = text.lines().filter_map(|line| {
            let (name, value) = line.split_once('=')?;
            name.starts_with("CONFIG_")
                .then(|| (name.into(), value.into()))
        });
        let options: HashMap<Box<str>, Box<str>> = options.collect();
        let mut lines = text.lines();
        // `# Linux/x86 7.0.0 Kernel Configuration`
        let name = lines.find_map(|line| {
            // Not `# USB/PCI`, the name of a menu.
            let line = line.strip_suffix(" Configuration")?;
            let (project, rest) = line.strip_prefix("# ")?.split_once('/')?;
            (!project.contains(' ')).then(|| rest.split(' ').next())?
        });
        // Both have only one folder for the 32 and 64 bits.
        let architecture = name.map(|name| match name {
            "x86_64" | "i386" => "x86",
            "sparc64" => "sparc",
            "parisc64" => "parisc",
            _ => name,
        });
        let mut build = Self {
            options,
            has_kconfig: true,
            ..Self::default()
        };
        build.set_architecture(architecture);
        build
    }

    /// The options of the build files, without their quotes.
    pub fn options(&self) -> impl Iterator<Item = (&str, &str)> {
        let all = self.options.iter();
        all.map(|(name, value)| (&**name, value.trim_matches('"')))
    }

    /// The options that have a value, as they are written.
    pub fn written(&self) -> impl Iterator<Item = (&str, &str)> {
        self.options.iter().map(|(name, value)| (&**name, &**value))
    }

    /// The options of Kconfig that have no value.
    pub fn off(&self) -> impl Iterator<Item = &str> {
        self.off.iter().map(|name| &**name)
    }

    /// The options whose value is not known.
    pub fn unclear(&self) -> impl Iterator<Item = &str> {
        self.unclear.iter().map(|name| &**name)
    }

    /// The macros that Kconfig gives to every C file, with their values.
    pub fn macros(&self) -> Vec<(String, String)> {
        let all = self.options.iter();
        let all = all.filter(|(name, _)| self.has_kconfig && name.starts_with("CONFIG_"));
        let all = all.filter_map(|(name, value)| match &**value {
            "y" => Some((name.to_string(), "1".into())),
            // Only the code of a module sees the other one.
            "m" => Some((format!("{name}_MODULE"), "1".into())),
            "n" => None,
            value => Some((name.to_string(), value.to_owned())),
        });
        all.collect()
    }

    /// The macros that the compiler defines, with an empty value when it isn't known, then those that it doesn't.
    pub fn of_compiler(&self) -> (Vec<(&'static str, &'static str)>, Vec<&'static str>) {
        let mut never = NEVER_WITH_GCC.to_vec();
        // The compiler of this computer.
        if self.is_native && cfg!(all(target_os = "linux", target_pointer_width = "64")) {
            let mut there = WITH_LINUX.to_vec();
            for (name, macros) in PROCESSORS {
                match name == std::env::consts::ARCH {
                    true => there.extend(macros.iter().map(|name| (*name, "1"))),
                    false => never.extend(macros),
                }
            }
            never.extend(OTHER_SYSTEMS);
            return (there, never);
        }
        let is_gcc = self.has_kconfig;
        let there = if is_gcc {
            vec![("__GNUC__", "")]
        } else {
            Vec::new()
        };
        (there, if is_gcc { never } else { Vec::new() })
    }

    /// Whether the processor has 32 or 64 bits.
    pub fn bits(&self) -> Option<u8> {
        if self
            .of_compiler()
            .0
            .iter()
            .any(|(name, _)| *name == "__LP64__")
        {
            return Some(64);
        }
        if self.unclear.contains("CONFIG_64BIT") {
            return None;
        }
        let is_long = self
            .options
            .get("CONFIG_64BIT")
            .is_some_and(|value| &**value == "y");
        match self.has_kconfig {
            true if is_long => Some(64),
            true if self.architecture.is_some() => Some(32),
            _ => None,
        }
    }

    fn value(&self, unknown: &Unknown) -> Option<&str> {
        let Unknown::Option(name) = unknown else {
            return None;
        };
        match self.options.get(name) {
            // `$(SRC_PATH)/lib`: only Make knows it.
            Some(value) if self.has_all && value.contains('$') => None,
            Some(value) => Some(value.trim_matches('"')),
            None if self.off.contains(name) => Some(""),
            None if self.unclear.contains(name) || self.is_open => None,
            None => (self.has_all || self.has_kconfig && name.starts_with("CONFIG_")).then_some(""),
        }
    }

    /// Whether a condition is true in this build. `None` when it depends on something else.
    pub fn is_true(&self, when: &Condition) -> Option<bool> {
        let all = |parts: &[Condition], stop: bool| {
            let mut is_known = true;
            for part in parts {
                match self.is_true(part) {
                    Some(value) if value == stop => return Some(stop),
                    Some(_) => {}
                    None => is_known = false,
                }
            }
            is_known.then_some(!stop)
        };
        match when {
            Condition::Always => Some(true),
            Condition::Never => Some(false),
            Condition::Is(unknown, value) => Some(self.value(unknown)? == &**value),
            Condition::IsSet(unknown) => Some(!self.value(unknown)?.is_empty()),
            Condition::True(Unknown::Test(test)) => match &**test {
                // Without any value, only the project says what it is.
                Test::On(unknown, _) => self.value(unknown).map(is_on),
                _ => None,
            },
            Condition::True(_) => None,
            Condition::Not(inner) => Some(!self.is_true(inner)?),
            Condition::All(parts) => all(parts, false),
            Condition::Any(parts) => all(parts, true),
        }
    }
}

/// `compile_commands.json`: what gives a macro or a header is read in the commands.
fn commands(text: &str) -> Option<Vec<Command>> {
    let Json::List(all) = Json::read(text)? else {
        return None;
    };
    let commands = all.iter().map(|one| {
        let file = one.get("file")?.text()?;
        let folder = one
            .get("directory")
            .and_then(Json::text)
            .unwrap_or_default();
        let words = match one.get("arguments") {
            Some(Json::List(words)) => words
                .iter()
                .filter_map(Json::text)
                .map(str::to_owned)
                .collect(),
            _ => words(one.get("command")?.text()?),
        };
        let file = match file.starts_with('/') {
            true => file.to_owned(),
            false => format!("{folder}/{file}"),
        };
        let from_folder = |path: &str| match path.starts_with('/') {
            true => path.to_owned(),
            false => format!("{folder}/{path}"),
        };
        let given = |option: &str| values(&words, option);
        let system = ["--sysroot", "-isysroot"].iter();
        let system = system.flat_map(|option| given(option)).next();
        Some(Command {
            file,
            folders: folders(&words)
                .map(|(kind, path)| (kind, from_folder(path)))
                .collect(),
            included: given("-include").into_iter().map(str::to_owned).collect(),
            folder: folder.to_owned(),
            compiler: compiler(&words).map(str::to_owned),
            system: system.map(|path| from_folder(path.trim_start_matches('='))),
            is_native: is_native(&words),
            macros: macros(&words),
        })
    });
    commands.collect()
}

/// The program that a command runs, without `ccache`.
fn compiler(words: &[String]) -> Option<&str> {
    const BEFORE: [&str; 5] = ["ccache", "sccache", "distcc", "env", "icecc"];
    let mut words = words.iter().map(String::as_str);
    words.find(|word| {
        let name = word.rsplit('/').next().unwrap_or(word);
        !BEFORE.contains(&name) && !word.contains('=')
    })
}

/// What comes after an option: `-include a.h`, `--sysroot=/a`.
fn values<'w>(words: &'w [String], option: &str) -> Vec<&'w str> {
    let mut found = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.strip_prefix(option) {
            Some("") => found.extend(words.next().map(String::as_str)),
            Some(rest) => found.extend(rest.strip_prefix('=')),
            None => {}
        }
    }
    found
}

/// `-Isrc`, `-I src`, `-isystem /opt/a/include`...
fn folders(words: &[String]) -> impl Iterator<Item = (FolderKind, &str)> {
    const OPTIONS: [(&str, FolderKind); 4] = [
        ("-I", FolderKind::Usual),
        ("-iquote", FolderKind::Quoted),
        ("-isystem", FolderKind::System),
        ("-idirafter", FolderKind::Last),
    ];
    let mut words = words.iter();
    std::iter::from_fn(move || {
        loop {
            let word = words.next()?;
            let found = OPTIONS
                .iter()
                .find_map(|(option, kind)| Some((*kind, word.strip_prefix(option)?)));
            match found {
                Some((kind, "")) => return Some((kind, words.next()?.as_str())),
                Some(found) => return Some(found),
                None => {}
            }
        }
    })
}

fn is_native(words: &[String]) -> bool {
    // `ccache gcc`
    let mut programs = words
        .iter()
        .take_while(|word| !word.starts_with('-') && !word.ends_with(".c"));
    let is_known = programs.any(|word| {
        let name = word.rsplit('/').next().unwrap_or(word);
        let name =
            name.trim_end_matches(|one: char| one.is_ascii_digit() || matches!(one, '-' | '.'));
        matches!(name, "cc" | "gcc" | "clang" | "c99")
    });
    let is_other =
        |word: &String| word.starts_with("--target") || word == "-target" || word == "-m32";
    is_known && !words.iter().any(is_other)
}

fn macros(words: &[String]) -> Vec<(Box<str>, Option<Box<str>>)> {
    let mut found = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let (is_there, text) = match (word.strip_prefix("-D"), word.strip_prefix("-U")) {
            (Some(text), _) => (true, text),
            (_, Some(text)) => (false, text),
            _ => continue,
        };
        // `-D A=1`
        let text = match text {
            "" => words.next().map_or("", String::as_str),
            text => text,
        };
        let (name, value) = text.split_once('=').unwrap_or((text, "1"));
        found.push((name.into(), is_there.then(|| value.into())));
    }
    found
}

/// The words of a command, as a shell cuts them.
fn words(command: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut letters = command.chars();
    while let Some(letter) = letters.next() {
        match (quote, letter) {
            (None, ' ' | '\t' | '\n') => found.extend(word.take()),
            (None, '"' | '\'') => {
                quote = Some(letter);
                word.get_or_insert_default();
            }
            (Some(open), _) if open == letter => quote = None,
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(letters.next()),
            _ => word.get_or_insert_default().push(letter),
        }
    }
    found.extend(word);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kconfig() {
        let text = "# Linux/x86_64 6.8.0 Kernel Configuration\nCONFIG_SMP=y\nCONFIG_USB=m\n# CONFIG_NET is not set\nCONFIG_HZ=250\nCONFIG_NAME=\"a b\"\n";
        let build = OneBuild::read(".config", text).unwrap();
        assert_eq!(build.architecture.as_deref(), Some("x86"));
        let mut macros = build.macros();
        macros.sort();
        let macros: Vec<String> = macros
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        assert_eq!(
            macros,
            [
                "CONFIG_HZ=250",
                "CONFIG_NAME=\"a b\"",
                "CONFIG_SMP=1",
                "CONFIG_USB_MODULE=1"
            ]
        );
        let is = |name: &str, value: &str| {
            build.is_true(&Condition::Is(Unknown::Option(name.into()), value.into()))
        };
        assert_eq!(is("CONFIG_USB", "m"), Some(true));
        assert_eq!(is("CONFIG_NET", "y"), Some(false));
        assert_eq!(is("CONFIG_NAME", "a b"), Some(true));
        assert_eq!(is("SRCARCH", "arm"), Some(false));
        assert_eq!(is("CROSS", "a"), None);
        let text = "# U-Boot 2024.07 Configuration\nCONFIG_A=y\n# DMA/x86 support\n";
        assert_eq!(OneBuild::read(".config", text).unwrap().architecture, None);
    }

    #[test]
    fn compile_commands() {
        let text = r#"[
            {"directory": "/a/build", "file": "../src/x.c", "command": "cc -DA -D B=2 -DNAME=\\\"n\\\" '-DC=a b' -UD -c ../src/x.c"},
            {"directory": "/a", "file": "/a/y.c", "arguments": ["cc", "-DE=1", "\u0041"]}
        ]"#;
        let build = OneBuild::read("compile_commands.json", text).unwrap();
        let commands = build.commands.unwrap();
        assert_eq!(commands[0].file, "/a/build/../src/x.c");
        let macros = commands[0].macros.iter();
        let macros: Vec<_> = macros
            .map(|(name, value)| (&**name, value.as_deref()))
            .collect();
        let expected = [
            ("A", Some("1")),
            ("B", Some("2")),
            ("NAME", Some("\"n\"")),
            ("C", Some("a b")),
            ("D", None),
        ];
        assert_eq!(macros, expected);
        assert_eq!(commands[1].file, "/a/y.c");
        let text = r#"[{"directory": "/a/build", "file": "x.c", "command": "ccache /opt/arm/bin/arm-none-eabi-gcc --sysroot=/opt/s -I. -I ../inc -isystem /opt/z -iquote q -include config.h -includes -c x.c"}]"#;
        let build = OneBuild::read("compile_commands.json", text).unwrap();
        let one = &build.commands.unwrap()[0];
        let folders = one
            .folders
            .iter()
            .map(|(kind, path)| (*kind, path.as_str()));
        let expected = [
            (FolderKind::Usual, "/a/build/."),
            (FolderKind::Usual, "/a/build/../inc"),
            (FolderKind::System, "/opt/z"),
            (FolderKind::Quoted, "/a/build/q"),
        ];
        assert_eq!(folders.collect::<Vec<_>>(), expected);
        assert_eq!(one.included, ["config.h"]);
        assert_eq!(one.system.as_deref(), Some("/opt/s"));
        let compiler = "/opt/arm/bin/arm-none-eabi-gcc";
        assert_eq!(
            (one.compiler.as_deref(), one.is_native),
            (Some(compiler), false)
        );
        assert!(OneBuild::read("a.json", "[1").is_none());
    }

    #[test]
    fn made_by_configure() {
        let text = "# Automatically generated by configure\nARCH=x86\nCONFIG_AAC=yes\n!CONFIG_MP3=yes\nLIB = $(A)/lib\nHAVE_X := no\n";
        let build = OneBuild::read("ffbuild/config.mak", text).unwrap();
        let is = |name: &str, value: &str| {
            build.is_true(&Condition::Is(Unknown::Option(name.into()), value.into()))
        };
        assert_eq!(is("CONFIG_AAC", "yes"), Some(true));
        assert_eq!(is("CONFIG_MP3", "yes"), Some(false));
        assert_eq!(is("!CONFIG_MP3", "yes"), Some(true));
        assert_eq!(is("HAVE_X", "yes"), Some(false));
        assert_eq!(is("ARCH", "x86"), Some(true));
        assert_eq!(is("LIB", "yes"), None);
        assert!(OneBuild::read("config.mk", "CFLAGS = -g\n").is_none());
    }

    #[test]
    fn values() {
        let build = OneBuild::of_values("BUILD_TLS=yes MALLOC=libc").unwrap();
        assert_eq!(build.options().count(), 2);
        assert!(OneBuild::of_values("src/main.c").is_none());
    }
}
