//! Where names are defined.

mod common;

use c_queries::{Definitions, Sure, definition};

use common::{File, World, cursor, expected, in_order, read};

fn ask(files: &[File]) -> Option<Definitions> {
    let (file, offset) = cursor(files);
    World::new(files).definition(&file.path, offset)
}

/// Checks the places, and gives the answer to check the rest.
fn check(sure: Sure, text: &str) -> Definitions {
    let files = read(text);
    let found = ask(&files).expect("there is a name under the cursor");
    let places = found.places.iter();
    let places = in_order(places.map(|one| (one.path.clone(), one.word.clone())));
    assert_eq!(places, expected(&files), "{found:?}");
    assert_eq!(found.sure, sure, "{found:?}");
    found
}

const QUEUE: &str = "
// file: queue.h
void push(int a);
// file: queue.c
#include \"queue.h\"
void [[push]](int a) { }
// file: test/queue.c
static void push(int a) { }
";

#[test]
fn call_of_another_file() {
    let files =
        format!("{QUEUE}// file: main.c\n#include \"queue.h\"\nint main(void) {{ p^ush(1); }}");
    let found = check(Sure::Certain, &files);
    assert_eq!(found.name, "push");
    assert_eq!(found.places[0].when, None);
}

#[test]
fn cursor_around_a_name() {
    let with = |call: &str| {
        let files =
            format!("{QUEUE}// file: main.c\n#include \"queue.h\"\nint main(void) {{ {call}; }}");
        ask(&read(&files)).map(|found| found.name)
    };
    let push = Some("push".to_owned());
    assert_eq!(with("^push(1)"), push);
    assert_eq!(with("pus^h(1)"), push);
    // Just after it.
    assert_eq!(with("push^(1)"), push);
    assert_eq!(with("push(^1)"), None);
    assert_eq!(with("push(1) ^"), None);
}

#[test]
fn one_definition_for_each_build() {
    let found = check(
        Sure::DependsOnBuild,
        "
// file: a.c
#ifdef FAST
void [[run]](void) { }
#else
void [[run]](void) { }
#endif
void f(void) { r^un(); }
",
    );
    let when = found.places.iter().map(|one| one.when.as_deref());
    let when: Vec<_> = when.collect();
    assert_eq!(when, [Some("defined(FAST)"), Some("!defined(FAST)")]);
}

#[test]
fn from_the_definition_to_the_declaration_and_back() {
    let files = "
// file: queue.h
void [[push]](int a);
// file: queue.c
#include \"queue.h\"
void pu^sh(int a) { }
";
    check(Sure::Certain, files);
    let files = "
// file: queue.h
void pu^sh(int a);
// file: queue.c
#include \"queue.h\"
void [[push]](int a) { }
";
    check(Sure::Certain, files);
    // Nothing announces it: it is already the right place.
    check(
        Sure::Certain,
        "// file: a.c\nstatic void [[f^]](void) { }\n",
    );
}

/// The others are for other builds.
#[test]
fn from_a_definition_of_one_build() {
    let files = "
// file: a.c
#ifdef FAST
static void [[r^un]](void) { }
#else
static void run(void) { }
#endif
";
    check(Sure::Certain, files);
}

#[test]
fn types_and_macros() {
    let header = "
// file: a.h
#define MAX 3
typedef struct node { int a; } node_t;
enum color { RED };
";
    let with = |header: &str, code: &str| {
        check(
            Sure::Certain,
            &format!("{header}// file: a.c\n#include \"a.h\"\n{code}\n"),
        )
    };
    let marked = |name: &str| header.replacen(name, &format!("[[{name}]]"), 1);
    with(&marked("MAX"), "int a = M^AX;");
    with(&marked("node"), "struct no^de a;");
    with(&marked("node_t"), "node^_t a;");
    with(&marked("RED"), "int a = R^ED;");
    with(&marked("MAX"), "#if M^AX > 2\n#endif");
}

#[test]
fn file_of_an_include() {
    let files = "
// file: inc/a.h
[[]]#define A 1
// file: a.c
int b;
#include \"inc/^a.h\"
";
    assert_eq!(check(Sure::Certain, files).name, "inc/a.h");
    let files = "// file: a.c\n#include <std^io.h>\nint a;\n";
    assert_eq!(check(Sure::Outside, files).name, "stdio.h");
    // Not on the next line.
    let files = "// file: a.c\n#include <stdio.h>\n^int a;\n";
    assert_eq!(ask(&read(files)), None);
}

#[test]
fn outside_the_project() {
    let files = "// file: a.c\nvoid f(void) { print^f(\"a\"); }\n";
    assert_eq!(check(Sure::Outside, files).name, "printf");
    // It is at least announced there.
    let files = "
// file: a.h
void [[blob]](void);
// file: a.c
#include \"a.h\"
void f(void) { blo^b(); }
";
    check(Sure::Outside, files);
    let files = "// file: a.h\nvoid [[blo^b]](void);\n// file: a.c\n#include \"a.h\"\n";
    check(Sure::Outside, files);
}

#[test]
fn local_names() {
    let files = "// file: a.c\nint f(int [[size]]) { return si^ze; }\n";
    assert_eq!(check(Sure::Certain, files).name, "size");
    // Just after the name.
    check(
        Sure::Certain,
        "// file: a.c\nint f(int [[size]]) { return size^; }\n",
    );
    // Not the one of the project.
    check(
        Sure::Certain,
        "
// file: a.c
int size;
int f(int [[size]]) { return si^ze; }
",
    );
    let found = check(
        Sure::DependsOnBuild,
        "
// file: a.c
int f(void) {
#ifdef FAST
    int [[n]] = 1;
#else
    long [[n]] = 2;
#endif
    return ^n;
}
",
    );
    let when = found.places.iter().map(|one| one.when.as_deref());
    let when: Vec<_> = when.collect();
    assert_eq!(when, [Some("defined(FAST)"), Some("!defined(FAST)")]);
}

/// The macros of the headers are known.
#[test]
fn local_name_and_macro_of_a_header() {
    let header = "// file: a.h\n#define each(p, list) for (p = list; p; p = p->next)\n#define WAIT(a) struct wait a\n";
    let code = "// file: a.c\n#include \"a.h\"\nvoid f(struct node *list) {";
    let with = |rest: &str| check(Sure::Certain, &format!("{header}{code} {rest} }}\n"));
    with("struct node *[[p]]; each(^p, list) g(p);");
    with("WAIT([[a]]); g(&^a);");
}

#[test]
fn places_that_dont_exist() {
    let files = read("// file: a.c\nint a;\n");
    let world = World::new(&files);
    world.ask(|code| {
        assert!(code.has_file("a.c") && !code.has_file("b.c"));
        let ask = |path, offset| definition(code, path, files[0].code.as_bytes(), offset);
        assert_eq!(ask("b.c", 0), None);
        assert_eq!(ask("a.c", 1000), None);
        // The text of the editor and the one of the project can be different for a moment.
        assert_eq!(definition(code, "a.c", b"", 4).unwrap().name, "a");
    });
}

/// In a comment, in a text, or in some code that is never compiled, it is only a guess.
#[test]
fn a_name_without_the_linker() {
    let files = "// file: a.h\nvoid push_all(int a);\nvoid list(void);\n// file: a.c\n#include \"a.h\"\n\
                 void [[push_all]](int a) { }\n// file: b.c\nvoid far_away(void) { }\nvoid list(void) { }\n\
                 // file: c.c\nstatic void twice_there(void) { }\n// file: d.c\nstatic void twice_there(void) { }\n\
                 // file: main.c\n#include \"a.h\"\n";
    let nothing = |text: &str| {
        let files = read(&format!("{files}{text}"));
        assert!(ask(&files).is_none(), "{text}");
    };
    check(Sure::CantTell, &format!("{files}/* see pu^sh_all */"));
    check(Sure::CantTell, &format!("{files}char *a = \"pu^sh_all\";"));
    check(
        Sure::CantTell,
        &format!("{files}#if 0\nvoid f(void) {{ pu^sh_all(1); }}\n#endif"),
    );
    let far = files
        .replace("[[push_all]]", "push_all")
        .replace("far_away", "[[far_away]]");
    check(Sure::CantTell, &format!("{far}// far_^away()"));
    // Two things have this name, and one is only a word.
    nothing("// twice^_there()");
    nothing("// nowhere_^at_all()");
    let word = files.replace("void list(void);\n", "");
    assert!(ask(&read(&format!("{word}// the li^st of all"))).is_none());
}
