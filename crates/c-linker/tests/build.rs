//! What the build files say: where the compiler looks for the headers, and the macros that it gets.

use c_linker::{FileContent, GivenMacro, LinkKind, Project, View};
use c_parser::{Includes, Macros, SearchFolder, SearchPath, Source};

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
            is_always: is_always(folder),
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
