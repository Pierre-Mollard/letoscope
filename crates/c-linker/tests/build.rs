//! What the build files say: where the compiler looks for the headers, and the macros that it gets.

use c_linker::{FileContent, GivenMacro, LinkKind, Part, Program, Project, View};
use std::collections::HashMap;

use c_parser::{BuildWhen, Condition, Includes, Macros, SearchFolder, SearchPath, Source};

/// A file that is compiled with `-I` and `-D`: `inc? X` is a folder and a macro, and `?` says that they
/// are not always given.
type Compiled<'c> = (&'c str, &'c [&'c str], &'c [&'c str]);

fn project(files: &[(&str, &str)], compiled: &[Compiled]) -> Project {
    let includes = |path: &str| {
        let code = files.iter().find(|(other, _)| *other == path);
        Includes::find(path, code.unwrap().1.as_bytes())
    };
    let is_included = |path: &str| {
        let name = path.rsplit('/').next().unwrap();
        let line = format!("#include \"{name}\"");
        path.ends_with(".h") || files.iter().any(|(_, code)| code.contains(&line))
    };
    let mut macros = Macros::default();
    for (path, code) in files.iter().filter(|(path, _)| is_included(path)) {
        macros.add(path, &Source::of_file(path, code.as_bytes()));
    }
    let is_always = |text: &str| !text.ends_with('?');
    let known = compiled.iter().map(|(path, folders, _)| {
        let folders = folders.iter().map(|folder| SearchFolder {
            path: folder.trim_end_matches('?').into(),
            when: match is_always(folder) {
                true => BuildWhen::Always,
                false => BuildWhen::Sometimes,
            },
            is_quoted: false,
        });
        let way = SearchPath {
            folders: folders.collect(),
            ..SearchPath::default()
        };
        (includes(path), vec![way])
    });
    macros.set_search_paths(known);
    let contents = files.iter().map(|(path, code)| {
        let source = Source::of_file(path, code.as_bytes());
        FileContent::read(path, &source, &macros)
    });
    let contents = contents.collect();
    let mut project = Project::new(macros, contents);
    project.set_given_macros(compiled.iter().map(|(path, _, macros)| {
        let macros = macros.iter().map(|name| GivenMacro {
            name: name.trim_end_matches('?').into(),
            is_always: is_always(name),
        });
        (*path, macros.collect())
    }));
    project
}

/// What the last use of a name in a file refers to: `certain a/config.h`.
fn link(project: &Project, files: &[(&str, &str)], path: &str, name: &str) -> String {
    let file = project.find_file(path).unwrap();
    let code = files.iter().find(|(other, _)| *other == path).unwrap().1;
    let start = code.rfind(name).unwrap();
    let mut uses = project.file(file).uses().iter();
    let used = uses.rfind(|used| used.start() == start).unwrap();
    let links = View::new(project, file).links(used).unwrap();
    let kind = match links.kind {
        LinkKind::Certain => "certain",
        LinkKind::DependsOnBuild => "depends",
        LinkKind::Possible => "possible",
        LinkKind::CantTell => "can't tell",
        LinkKind::Outside => "outside",
    };
    let list = links.list.iter();
    let list = list.map(|link| format!(" {}", project.file(link.place.file).path()));
    let given = if links.is_given { " (given)" } else { "" };
    format!("{kind}{given}{}", list.collect::<String>())
}

#[test]
fn folders() {
    let files = [
        ("one/main.c", "#include <config.h>\nint a = SIZE;"),
        ("two/main.c", "#include <config.h>\nint b = SIZE;"),
        ("inc/a/config.h", "#define SIZE 1"),
        ("inc/b/config.h", "#define SIZE 2"),
    ];
    let of = |compiled: &[Compiled], path| link(&project(&files, compiled), &files, path, "SIZE");
    assert_eq!(
        of(&[], "one/main.c"),
        "can't tell inc/a/config.h inc/b/config.h"
    );
    let compiled: &[Compiled] = &[
        ("one/main.c", &["inc/a"], &[]),
        ("two/main.c", &["inc/b", "inc/a"], &[]),
    ];
    assert_eq!(of(compiled, "one/main.c"), "certain inc/a/config.h");
    assert_eq!(of(compiled, "two/main.c"), "certain inc/b/config.h");
}

/// The project has its own `stdint.h` for the systems without it, but the compiler doesn't look there.
#[test]
fn header_of_the_system() {
    let files = [
        ("src/main.c", "#include \"all.h\"\nuint8_t a;"),
        ("src/all.h", "#include <stdint.h>"),
        ("compat/stdint.h", "typedef unsigned char uint8_t;"),
    ];
    let of = |compiled: &[Compiled]| {
        let project = project(&files, compiled);
        link(&project, &files, "src/main.c", "uint8_t")
    };
    assert_eq!(of(&[]), "certain compat/stdint.h");
    assert_eq!(of(&[("src/main.c", &["src"], &[])]), "outside");
    let with_it: &[Compiled] = &[("src/main.c", &["compat"], &[])];
    assert_eq!(of(with_it), "certain compat/stdint.h");
}

#[test]
fn macros_of_the_build() {
    let files = [
        ("a.c", "#include \"a.h\"\n#ifdef JEMALLOC\n#endif\n"),
        ("a.h", "#ifdef JEMALLOC\nint a;\n#endif"),
        ("b.c", "#ifdef JEMALLOC\n#endif\n"),
    ];
    let project = project(&files, &[("a.c", &[], &["JEMALLOC?"])]);
    let of = |path| link(&project, &files, path, "JEMALLOC");
    assert_eq!(of("a.c"), "depends (given)");
    assert_eq!(of("a.h"), "depends (given)");
    // Another file doesn't get it.
    assert_eq!(of("b.c"), "outside");
}

#[test]
fn default_value_of_a_macro_of_the_build() {
    let default = "#ifndef STATIC\n#define STATIC static\n#endif\nSTATIC int a;";
    let own = "#undef STATIC\n#define STATIC static\nSTATIC int a;";
    let of = |code| {
        let files = [("a.c", code)];
        let project = project(&files, &[("a.c", &[], &["STATIC"])]);
        link(&project, &files, "a.c", "STATIC")
    };
    assert_eq!(of(default), "depends (given) a.c");
    // The one of the file replaces it.
    assert_eq!(of(own), "certain a.c");
}

/// What a macro of the build decides, when the file always gets it.
#[test]
fn branch_of_a_macro_of_the_build() {
    let files = [
        ("a.c", "#include \"a.h\"\nint a = SIZE;"),
        (
            "a.h",
            "#ifdef ANSI\n#define SIZE 1\n#else\n#include \"b.h\"\n#endif",
        ),
        ("b.h", "#define SIZE 2"),
    ];
    let of = |given: &[&str]| {
        let project = project(&files, &[("a.c", &[], given)]);
        link(&project, &files, "a.c", "SIZE")
    };
    assert_eq!(of(&[]), "depends a.h b.h");
    assert_eq!(of(&["ANSI?"]), "depends a.h b.h");
    assert_eq!(of(&["ANSI"]), "certain a.h");
}

/// `expr.c` is a program with `-DTEST`, and `main.c` also includes it without this macro.
#[test]
fn compiled_file_that_another_one_includes() {
    let expr =
        "#ifdef TEST\n#define ALLOC malloc\n#else\n#define ALLOC my_alloc\n#endif\nint a = ALLOC;";
    let main = "#include \"expr.c\"";
    let of = |files: &[(&str, &str)]| {
        let project = project(files, &[("expr.c", &[], &["TEST"])]);
        let file = project.find_file("expr.c").unwrap();
        let used = project.file(file).uses().iter();
        let mut used = used.filter(|used| project.name(used.name()) == "ALLOC");
        let links = View::new(&project, file).links(used.next_back().unwrap());
        links.unwrap().list.len()
    };
    assert_eq!(of(&[("expr.c", expr)]), 1);
    assert_eq!(of(&[("expr.c", expr), ("main.c", main)]), 2);
}

/// The files that are never built together, as the options of Kbuild say it.
#[test]
fn files_never_built_together() {
    let files = [
        ("a.h", "void setup(void);\nvoid both(void);"),
        (
            "main.c",
            "#include \"a.h\"\nvoid start(void) { both(); setup(); }",
        ),
        (
            "arm/setup.c",
            "#include \"a.h\"\nvoid setup(void) {}\nvoid both(void) {}",
        ),
        ("x86/setup.c", "#include \"a.h\"\nvoid setup(void) {}"),
        ("x86/cpu.c", "#include \"a.h\"\nvoid cpu(void) { setup(); }"),
        ("x86/both.c", "#include \"a.h\"\nvoid both(void) {}"),
        ("lib/both.c", "#include \"a.h\"\nvoid both(void) {}"),
    ];
    let of = |project: &Project, path, name| link(project, &files, path, name);
    let mut project = project(&files, &[]);
    assert_eq!(
        of(&project, "main.c", "setup"),
        "can't tell arm/setup.c x86/setup.c"
    );
    project.set_apart(|one, other| {
        let is_arm = |path: &str| path.starts_with("arm/");
        let is_x86 = |path: &str| path.starts_with("x86/");
        is_arm(one) && is_x86(other) || is_x86(one) && is_arm(other)
    });
    assert_eq!(
        of(&project, "main.c", "setup"),
        "depends arm/setup.c x86/setup.c"
    );
    // The one of ARM is never built with this file.
    assert_eq!(of(&project, "x86/cpu.c", "setup"), "certain x86/setup.c");
    // Nothing says that the one of `lib` isn't built with the others.
    let both = of(&project, "main.c", "both");
    assert!(
        both.starts_with("can't tell") && both.contains("lib/both.c"),
        "{both}"
    );
}

/// A `.c` file that another one includes is also built with this one.
#[test]
fn included_file_is_not_apart() {
    let files = [
        ("arm/start.c", "void setup(void) {}"),
        ("x86/setup.c", "void setup(void) {}"),
        (
            "x86/all.c",
            "#include \"start.c\"\nvoid all(void) { setup(); }",
        ),
    ];
    let mut project = project(&files, &[]);
    let before = link(&project, &files, "x86/all.c", "setup");
    assert!(before.contains("arm/start.c"), "{before}");
    // It isn't compiled alone: what is said of it is wrong for the file that includes it.
    project.set_apart(|one, other| [one, other].contains(&"arm/start.c"));
    assert_eq!(link(&project, &files, "x86/all.c", "setup"), before);
}

/// The same, where each folder has a condition: `inc/a CHIP = a`. `CHIP` can only be `a` or `b`.
fn project_with(files: &[(&str, &str)], compiled: &[(&str, &str, &[&str])]) -> Project {
    let mut conditions: Vec<Condition> = Vec::new();
    let mut when = |text: &str| {
        if text.is_empty() {
            return BuildWhen::Always;
        }
        let test = |text: &str| Condition::Test(text.into());
        let condition = match text.strip_prefix('!') {
            Some(text) => test(text).negated(),
            None => test(text),
        };
        let known = conditions.iter().position(|known| *known == condition);
        BuildWhen::If(known.unwrap_or_else(|| {
            conditions.push(condition);
            conditions.len() - 1
        }) as u32)
    };
    let mut macros = Macros::default();
    for (path, code) in files.iter().filter(|(path, _)| path.ends_with(".h")) {
        macros.add(path, &Source::of_file(path, code.as_bytes()));
    }
    let known = compiled.iter().map(|(path, way, folders)| {
        let code = files.iter().find(|(other, _)| other == path).unwrap().1;
        let folders = folders.iter().map(|folder| {
            let (path, text) = folder.split_once(' ').unwrap_or((folder, ""));
            SearchFolder {
                path: path.into(),
                when: when(text),
                is_quoted: false,
            }
        });
        let folders = folders.collect();
        let way = SearchPath {
            folders,
            when: when(way),
            ..SearchPath::default()
        };
        (Includes::find(path, code.as_bytes()), vec![way])
    });
    let known: Vec<_> = known.collect();
    macros.set_search_paths(known);
    let contents = files.iter().map(|(path, code)| {
        let source = Source::of_file(path, code.as_bytes());
        FileContent::read(path, &source, &macros)
    });
    let contents = contents.collect();
    let mut project = Project::new(macros, contents);
    project.set_folder_conditions(conditions, &HashMap::from([("CHIP".to_owned(), 2)]));
    project
}

/// What the first `#include` of a file is: `depends: a/x.h when CHIP = a`.
fn include(project: &Project, path: &str) -> String {
    let view = View::new(project, project.find_file(path).unwrap());
    let start = view.file().includes()[0].start;
    let (kind, list) = view.include_at(start).unwrap();
    let list = list.iter().map(|(file, when)| {
        let path = project.file(*file).path();
        match when {
            Condition::Always => path.to_owned(),
            when => format!("{path} when {when}"),
        }
    });
    let list: Vec<_> = list.collect();
    format!("{kind:?}: {}", list.join(", "))
}

/// The build files don't say everything: `./configure` can give the folder.
#[test]
fn a_header_out_of_the_folders() {
    let files = [
        ("a.c", "#include \"common/a.h\"\nint a = SIZE;"),
        ("b.c", "#include \"b.h\""),
        ("c.c", "#include <string.h>"),
        ("lib/common/a.h", "#define SIZE 1"),
        ("one/b.h", ""),
        ("two/b.h", ""),
        ("compat/string.h", ""),
    ];
    let compiled = ["a.c", "b.c", "c.c"].map(|path| (path, "", &["include"][..]));
    let project = project_with(&files, &compiled);
    assert_eq!(include(&project, "a.c"), "CantTell: lib/common/a.h");
    assert_eq!(
        link(&project, &files, "a.c", "SIZE"),
        "can't tell lib/common/a.h"
    );
    // Nothing says which one it is, and the system has its own.
    assert_eq!(include(&project, "b.c"), "Outside: ");
    assert_eq!(include(&project, "c.c"), "Outside: ");
}

#[test]
fn folders_with_a_condition() {
    let files = [
        ("a.c", "#include \"x.h\"\nint a = SIZE;"),
        ("b.c", "#include <x.h>"),
        ("a/x.h", "#define SIZE 1"),
        ("b/x.h", "#define SIZE 2"),
        ("c/x.h", "#define SIZE 3"),
    ];
    let of = |folders: &[&str]| {
        let project = project_with(&files, &[("a.c", "", folders), ("b.c", "", folders)]);
        let size = link(&project, &files, "a.c", "SIZE");
        [include(&project, "a.c"), include(&project, "b.c"), size]
    };
    // One header for each chip.
    let expected = "DependsOnBuild: a/x.h when CHIP = a, b/x.h when CHIP = b";
    let found = of(&["a CHIP = a", "b CHIP = b"]);
    assert_eq!(found, [expected, expected, "depends a/x.h b/x.h"]);
    // The first folder wins. The last one is never needed.
    let expected = "DependsOnBuild: a/x.h when SMP is on, b/x.h when !(SMP is on)";
    let found = of(&["a SMP is on", "b", "c"]);
    assert_eq!(found, [expected, expected, "depends a/x.h b/x.h"]);
    let expected = "DependsOnBuild: a/x.h when CHIP = a, b/x.h when CHIP != a";
    assert_eq!(
        of(&["a CHIP = a", "b CHIP = b", "c"])[0],
        "DependsOnBuild: a/x.h when CHIP = a, b/x.h when CHIP = b"
    );
    assert_eq!(of(&["a CHIP = a", "b"])[0], expected);
    // Nobody compiles a file without `"x.h"`, but `<x.h>` can be the one of the system.
    let found = of(&["a SMP is on"]);
    let expected = "DependsOnBuild: a/x.h when SMP is on";
    assert_eq!(found, ["Certain: a/x.h", expected, "certain a/x.h"]);
    // Nothing says that these two are never together, but the first one wins.
    let expected = "DependsOnBuild: a/x.h when A is on, b/x.h when B is on && !(A is on)";
    assert_eq!(of(&["a A is on", "b B is on"])[0], expected);
}

/// What a header includes depends on the files that include it.
#[test]
fn folders_of_several_files() {
    let files = [
        ("a.c", "#include \"all.h\"\nint a = SIZE;"),
        ("b.c", "#include \"all.h\"\nint b = SIZE;"),
        ("inc/all.h", "#include \"x.h\"\nint c = SIZE;"),
        ("a/x.h", "#define SIZE 1"),
        ("b/x.h", "#define SIZE 2"),
    ];
    let of = |compiled: &[(&str, &str, &[&str])]| {
        let project = project_with(&files, compiled);
        let size = |path| link(&project, &files, path, "SIZE");
        [
            include(&project, "inc/all.h"),
            size("inc/all.h"),
            size("a.c"),
        ]
    };
    // The folders say when.
    let both: &[&str] = &["inc", "a CHIP = a", "b CHIP = b"];
    let depends = "DependsOnBuild: a/x.h when CHIP = a, b/x.h when CHIP = b";
    let expected = [depends, "depends a/x.h b/x.h", "depends a/x.h b/x.h"];
    assert_eq!(of(&[("a.c", "", both), ("b.c", "", both)]), expected);
    // Each file is only for one chip.
    let found = of(&[
        ("a.c", "CHIP = a", &["inc", "a"]),
        ("b.c", "CHIP = b", &["inc", "b"]),
    ]);
    let expected = [depends, "depends a/x.h b/x.h", "certain a/x.h"];
    assert_eq!(found, expected);
    // Both files can be in the same build, each with its own header.
    let found = of(&[("a.c", "", &["inc", "a"]), ("b.c", "", &["inc", "b"])]);
    let expected = [
        "CantTell: a/x.h, b/x.h",
        "can't tell a/x.h b/x.h",
        "certain a/x.h",
    ];
    assert_eq!(found, expected);
}

/// What a name refers to, with the conditions: `depends: a.c when CHIP = a, b.c when CHIP = b`.
fn definitions(project: &Project, files: &[(&str, &str)], path: &str, name: &str) -> String {
    let file = project.find_file(path).unwrap();
    let code = files.iter().find(|(other, _)| *other == path).unwrap().1;
    let start = code.rfind(name).unwrap();
    let mut uses = project.file(file).uses().iter();
    let used = uses.rfind(|used| used.start() == start).unwrap();
    let links = View::new(project, file).links(used).unwrap();
    let list = links.list.iter().map(|link| {
        let path = project.file(link.place.file).path();
        match &link.condition {
            Condition::Always => path.to_owned(),
            when => format!("{path} when {when}"),
        }
    });
    let list: Vec<_> = list.collect();
    format!("{:?}: {}", links.kind, list.join(", "))
}

/// Two files that the build never compiles together.
#[test]
fn files_with_a_condition() {
    let files = [
        ("main.c", "void setup(void);\nvoid f(void) { setup(); }"),
        ("a/cpu.c", "void setup(void);\nvoid g(void) { setup(); }"),
        ("a/setup.c", "void setup(void) {}"),
        ("b/setup.c", "void setup(void) {}"),
    ];
    let of = |ways: [&str; 4], path| {
        let compiled = files.iter().zip(ways);
        let compiled = compiled.map(|(&(path, _), way)| (path, way, &[][..]));
        let project = project_with(&files, &compiled.collect::<Vec<_>>());
        definitions(&project, &files, path, "setup")
    };
    let ways = ["", "CHIP = a", "CHIP = a", "CHIP = b"];
    let expected = "DependsOnBuild: a/setup.c when CHIP = a, b/setup.c when CHIP = b";
    assert_eq!(of(ways, "main.c"), expected);
    // This file is only for one of them.
    assert_eq!(of(ways, "a/cpu.c"), "Certain: a/setup.c");
    // Nothing says that they are never together.
    let expected = "CantTell: a/setup.c when A is on, b/setup.c when B is on";
    assert_eq!(of(["", "", "A is on", "B is on"], "main.c"), expected);
}

/// A header of a chip is never read with the one of another chip, even when a third one is read with both.
#[test]
fn headers_with_a_condition() {
    let files = [
        (
            "main.c",
            "#include \"reg.h\"\n#include \"rom.h\"\n#include \"bits.h\"\nint a = REG;",
        ),
        ("a/reg.h", "#define REG BIT(1)"),
        ("b/reg.h", "#define REG BIT(2)"),
        // Only read by its neighbour.
        ("a/rom.h", "#include \"cache.h\""),
        ("a/cache.h", "#define BIT(n) (2 << (n))"),
        ("inc/bits.h", "#define BIT(n) (1 << (n))"),
    ];
    let folders: &[&str] = &["inc", "a CHIP = a", "b CHIP = b"];
    let project = project_with(&files, &[("main.c", "", folders)]);
    let of = |path| definitions(&project, &files, path, "BIT");
    assert_eq!(of("b/reg.h"), "Certain: inc/bits.h");
    assert!(of("a/reg.h").contains("a/cache.h"), "{}", of("a/reg.h"));
}

/// The build says when a macro is there: the function is for the other builds.
#[test]
fn a_macro_that_hides_a_function() {
    let files = [
        ("main.c", "#include \"os.h\"\nvoid f(void) { wait(1); }"),
        (
            "one/os.h",
            "void wait(int a);\n#ifdef SAFE\n#define wait safe_wait\n#endif",
        ),
        ("smp/os.h", "void wait(int a);"),
        ("one/os.c", "void wait(int a) {}"),
        ("smp/os.c", "void wait(int a) {}"),
    ];
    let (one, smp) = ("!SMP is on", "SMP is on");
    let compiled: &[(&str, &str, &[&str])] = &[
        ("main.c", "", &["smp SMP is on", "one"]),
        ("one/os.c", one, &[]),
        ("smp/os.c", smp, &[]),
    ];
    let project = project_with(&files, compiled);
    let expected = "DependsOnBuild: one/os.h when defined(SAFE) && !(SMP is on), \
                    one/os.c when !defined(SAFE) && !(SMP is on), smp/os.c when SMP is on";
    assert_eq!(definitions(&project, &files, "main.c", "wait"), expected);
}

/// The programs are written `app: main.c log.c?A +low.a +high.so`: `?A` is a condition, and `+` is for a library.
fn project_of_programs(files: &[(&str, &str)], programs: &[&str], unknown: &str) -> Project {
    let mut conditions = Vec::new();
    let mut read = |text: &str| {
        let (path, when) = text.split_once('?').unwrap_or((text, ""));
        let when = match when {
            "" => BuildWhen::Always,
            when => {
                let test = Condition::Test(format!("{} is on", when.trim_start_matches('!')));
                conditions.push(match when.starts_with('!') {
                    true => test.negated(),
                    false => test,
                });
                BuildWhen::If(conditions.len() as u32 - 1)
            }
        };
        Part {
            path: path.into(),
            when,
        }
    };
    let programs = programs.iter().map(|text| {
        let (name, parts) = text.split_once(": ").unwrap();
        let Part { path: name, when } = read(name);
        let mut parts = |are_libraries: bool| {
            let own = parts.split(' ');
            let own = own.filter(|part| part.starts_with('+') == are_libraries);
            own.map(|part| read(part.trim_start_matches('+'))).collect()
        };
        Program {
            when,
            is_static: name.ends_with(".a"),
            files: parts(false),
            libraries: parts(true),
            name,
        }
    });
    let programs: Vec<_> = programs.collect();
    let mut project = project_with(files, &[]);
    project.set_folder_conditions(conditions, &HashMap::new());
    project.set_programs(&programs, |path| path != unknown);
    project
}

/// Two programs have their own function with the same name.
#[test]
fn programs() {
    let files = [
        ("log.h", "void log(void);"),
        ("main.c", "#include \"log.h\"\nvoid f(void) { log(); }"),
        ("both.c", "#include \"log.h\"\nvoid g(void) { log(); }"),
        ("a/log.c", "#include \"../log.h\"\nvoid log(void) {}"),
        ("b/log.c", "#include \"../log.h\"\nvoid log(void) {}"),
    ];
    let of = |programs: &[&str], path| {
        let project = project_of_programs(&files, programs, "");
        definitions(&project, &files, path, "log")
    };
    let apart = ["app: main.c both.c a/log.c", "tool: both.c b/log.c"];
    assert_eq!(of(&apart, "main.c"), "Certain: a/log.c");
    let expected = "DependsOnBuild: a/log.c when in app, b/log.c when in tool";
    assert_eq!(of(&apart, "both.c"), expected);
    // The files of a library are in the programs that use it, after their own ones.
    let library = ["app: main.c both.c a/log.c +low.a", "low.a: b/log.c"];
    assert_eq!(of(&library, "main.c"), "Certain: a/log.c");
    let library = [
        "app: main.c +low.a +deep.a",
        "low.a: both.c +deep.a",
        "deep.a: b/log.c",
    ];
    assert_eq!(of(&library, "main.c"), "Certain: b/log.c");
    assert_eq!(of(&library, "both.c"), "Certain: b/log.c");
    // The function of the program is only there in some builds.
    let some = ["app: main.c a/log.c?A +low.a", "low.a: b/log.c"];
    assert_eq!(of(&some, "main.c"), "CantTell: a/log.c, b/log.c");
    // A shared library takes from its programs what it doesn't have.
    let shared = [
        "app: main.c a/log.c +low.so",
        "low.so: both.c",
        "tool: b/log.c",
    ];
    assert_eq!(of(&shared, "both.c"), "Certain: a/log.c");
    // The first library is the one that counts.
    let libraries = |order: &str| {
        let app = format!("app: main.c {order}");
        of(&[&app, "low.a: a/log.c", "high.so: b/log.c"], "main.c")
    };
    assert_eq!(libraries("+low.a +high.so"), "Certain: a/log.c");
    assert_eq!(libraries("+high.so +low.a"), "CantTell: a/log.c, b/log.c");
}

/// What the programs don't say stays as without them.
#[test]
fn programs_that_are_not_known() {
    let files = [
        ("main.c", "void log(void);\nvoid f(void) { log(); }"),
        ("a/log.c", "void log(void) {}"),
        ("b/log.c", "void log(void) {}"),
    ];
    let of = |programs: &[&str], unknown| {
        let project = project_of_programs(&files, programs, unknown);
        definitions(&project, &files, "main.c", "log")
    };
    let nothing = "CantTell: a/log.c, b/log.c";
    assert_eq!(of(&["app: main.c a/log.c"], ""), "Certain: a/log.c");
    assert_eq!(of(&["app: a/log.c", "tool: b/log.c"], ""), nothing);
    // Another tool also compiles this file.
    assert_eq!(of(&["app: main.c a/log.c"], "main.c"), nothing);
    // One of its programs has none of them.
    assert_eq!(of(&["app: main.c a/log.c", "tool: main.c"], ""), nothing);
}

/// A definition usually sees the header that announces it, but not always.
#[test]
fn programs_and_headers() {
    let files = [
        ("log.h", "void log(void);"),
        ("low.c", "#include \"log.h\"\nvoid f(void) { log(); }"),
        ("a/log.c", "void log(void) {}"),
        ("b/log.c", "#include \"../log.h\"\nvoid log(void) {}"),
    ];
    let of = |programs: &[&str]| {
        let project = project_of_programs(&files, programs, "");
        definitions(&project, &files, "low.c", "log")
    };
    assert_eq!(of(&[]), "Certain: b/log.c");
    assert_eq!(of(&["app: low.c a/log.c"]), "Certain: a/log.c");
    let programs = [
        "app: a/log.c +low.a",
        "tool: b/log.c +low.a",
        "low.a: low.c",
    ];
    let expected = "DependsOnBuild: a/log.c when in app, b/log.c when in tool";
    assert_eq!(of(&programs), expected);
    // `b/log.c` is not there in all the builds.
    let programs = ["app: low.c a/log.c?A b/log.c?!A"];
    assert_eq!(of(&programs), "CantTell: a/log.c, b/log.c");
    assert_eq!(of(&["app: low.c a/log.c?A b/log.c?A"]), "Certain: b/log.c");
    // The programs with this library are not known.
    assert_eq!(
        of(&["low.a: low.c", "tool: b/log.c", "app: a/log.c"]),
        "Certain: b/log.c"
    );
    // The program of a library decides, and not the other libraries.
    let programs = [
        "app: a/log.c +low.a",
        "low.a: low.c +deep.a",
        "deep.a: b/log.c",
    ];
    assert_eq!(of(&programs), "Certain: a/log.c");
}

/// A definition is always there when it is in all the builds of the program with this file.
#[test]
fn programs_with_conditions() {
    let files = [
        ("main.c", "void log(void);\nvoid f(void) { log(); }"),
        ("a/log.c", "void log(void) {}"),
        // It is in no program.
        ("b/log.c", "void log(void) {}"),
        ("c/log.c", "#ifdef C\nvoid log(void) {}\n#endif"),
    ];
    let of = |programs: &[&str]| {
        let project = project_of_programs(&files, programs, "");
        definitions(&project, &files, "main.c", "log")
    };
    let certain = "Certain: a/log.c";
    let nothing = "CantTell: a/log.c, b/log.c";
    let start = |text: &str, expected: &str| assert!(text.starts_with(expected), "{text}");
    start(&of(&["app: main.c a/log.c?A"]), nothing);
    assert_eq!(of(&["app?A: main.c a/log.c?A"]), certain);
    assert_eq!(of(&["app: main.c?A a/log.c?A"]), certain);
    let library = ["app: +low.a?A", "low.a: main.c a/log.c"];
    assert_eq!(of(&library), certain);
    // The library is made in two ways.
    let ways = [
        "app: main.c +low.a",
        "low.a?A: a/log.c",
        "low.a?!A: a/log.c",
    ];
    assert_eq!(of(&ways), certain);
    let ways = [
        "app: main.c +low.a",
        "low.a?A: a/log.c",
        "low.a?!A: other.c",
    ];
    start(&of(&ways), nothing);
    // Two ways to get the same library, which has both files.
    let library = ["app: +low.a?A +low.a?B", "low.a: main.c a/log.c"];
    assert_eq!(of(&library), certain);
    // Its file is always there, but not this function.
    let both = of(&["app: main.c c/log.c +low.a", "low.a: a/log.c"]);
    start(&both, "CantTell: a/log.c, c/log.c when defined(C)");
}

/// Another file replaces a weak function, even for the calls of its own file.
#[test]
fn programs_with_a_weak_function() {
    let files = [
        (
            "low.c",
            "__attribute__((weak)) void init(void) {}\nvoid f(void) { init(); }",
        ),
        ("board.c", "void init(void) {}"),
    ];
    let of = |programs: &[&str]| {
        let project = project_of_programs(&files, programs, "");
        definitions(&project, &files, "low.c", "init")
    };
    assert_eq!(of(&["app: low.c board.c"]), "Certain: board.c");
    assert_eq!(of(&["app: low.c", "other: board.c"]), "Certain: low.c");
    let expected = "DependsOnBuild: low.c when in tool, board.c when in app";
    assert_eq!(of(&["app: low.c board.c", "tool: low.c"]), expected);
    // Without the programs, both can be the one.
    assert_eq!(of(&[]), "CantTell: low.c, board.c");
}
