//! Where something is used, and what uses it.

mod common;

use c_linker::{Kind, Place, Project, Reference, Targets, View, files_using};
use common::{path, project};

const QUEUE_H: (&str, &str) = (
    "queue.h",
    "#define MAX 8\nstruct queue { int size; };\nvoid push(struct queue *q);",
);
const QUEUE_C: (&str, &str) = (
    "queue.c",
    "#include \"queue.h\"\nstatic void grow(void) { }\n\
     void push(struct queue *q) { grow(); if (q->size < MAX) grow(); }",
);
const MAIN_C: (&str, &str) = (
    "main.c",
    "#include \"queue.h\"\nstruct queue all;\nstruct ops { void (*add)(struct queue *); };\n\
     struct ops ops = { .add = push };\nint main(void) { push(&all); return MAX; }",
);
/// It has its own `push`.
const OTHER_C: (&str, &str) = (
    "other.c",
    "static void push(int a) { }\nvoid other(void) { push(1); }",
);

fn files() -> Project {
    project(&[QUEUE_H, QUEUE_C, MAIN_C, OTHER_C])
}

fn places(project: &Project, name: &str, file: &str) -> Vec<Place> {
    let name = project.find_name(name).unwrap();
    let places = project.declared_as(name).iter().copied();
    places
        .filter(|place| path(project, place.file) == file)
        .collect()
}

fn uses_of(project: &Project, targets: &Targets) -> Vec<Reference> {
    let files = targets.files(project).into_iter();
    let uses = files.flat_map(|file| View::new(project, file).uses_of(targets));
    uses.collect()
}

/// `main.c Call in main`
fn describe(project: &Project, uses: &[Reference]) -> Vec<String> {
    let uses = uses.iter().map(|one| {
        let inside = one.inside.map_or("nothing", |place| project.name_of(place));
        let file = path(project, one.file);
        format!("{file} {:?} in {inside}", one.used.kind)
    });
    uses.collect()
}

#[track_caller]
fn check(project: &Project, places: Vec<Place>, expected: &[&str]) {
    let targets = Targets::new(project, places);
    let uses = uses_of(project, &targets);
    assert_eq!(describe(project, &uses), expected);
}

#[test]
fn uses_of_a_function() {
    let project = files();
    let expected = ["main.c Value in ops", "main.c Call in main"];
    check(&project, places(&project, "push", "queue.c"), &expected);
    // The declaration of the header stands for the same function.
    check(&project, places(&project, "push", "queue.h"), &expected);
    let expected = ["other.c Call in other"];
    check(&project, places(&project, "push", "other.c"), &expected);
}

#[test]
fn field_that_receives_a_function() {
    let project = files();
    let targets = Targets::new(&project, places(&project, "push", "queue.c"));
    let uses = uses_of(&project, &targets);
    let fields: Vec<_> = uses.iter().map(|one| one.field).collect();
    assert_eq!(fields, [project.find_name("add"), None]);
    let calls: Vec<_> = uses.iter().map(Reference::is_call).collect();
    assert_eq!(calls, [false, true]);
}

#[test]
fn uses_of_a_macro_and_of_a_type() {
    let project = files();
    let expected = ["queue.c Value in push", "main.c Value in main"];
    check(&project, places(&project, "MAX", "queue.h"), &expected);
    let queue = places(&project, "queue", "queue.h");
    let queue = queue
        .into_iter()
        .filter(|&place| project.declared(place).is_defined());
    let queue: Vec<_> = queue.collect();
    assert_eq!(project.declared(queue[0]).kind, Kind::Struct);
    let targets = Targets::new(&project, queue);
    let uses = uses_of(&project, &targets);
    let in_main = uses
        .iter()
        .filter(|one| path(&project, one.file) == "main.c");
    assert_eq!(in_main.count(), 2);
}

#[test]
fn uses_of_something_outside() {
    let code = "void f(void) { printf(\"a\"); }\nvoid g(void) { int printf = 1; printf++; }";
    let project = project(&[("main.c", code)]);
    let targets = Targets::outside(project.find_name("printf").unwrap());
    let uses = uses_of(&project, &targets);
    assert_eq!(describe(&project, &uses), ["main.c Call in f"]);
}

#[test]
fn files_used_by_a_file() {
    let project = files();
    let main = project.find_file("main.c").unwrap();
    let used = View::new(&project, main).files_used();
    let used: Vec<_> = used.iter().map(|one| path(&project, one.file)).collect();
    // `push` is defined in `queue.c`, and declared in `queue.h`.
    assert_eq!(used, ["queue.h", "queue.c"]);
    let other = project.find_file("other.c").unwrap();
    assert!(View::new(&project, other).files_used().is_empty());
}

#[test]
fn files_that_use_a_file() {
    let project = files();
    let using = |file: &str| -> Vec<String> {
        let id = project.find_file(file).unwrap();
        let targets = Targets::new(&project, project.places(id));
        let using = files_using(&project, &targets, &uses_of(&project, &targets));
        let using = using.iter().filter(|one| one.file != id);
        using
            .map(|one| path(&project, one.file).to_owned())
            .collect()
    };
    assert_eq!(using("queue.c"), ["main.c"]);
    assert_eq!(using("queue.h"), ["main.c", "queue.c"]);
    assert!(using("other.c").is_empty());
}

#[test]
fn everything_with_a_name() {
    // `lost.c` uses `push` without any declaration, and another program has its own.
    let lost = ("lost.c", "void lost(void) { push(1); }");
    let own = (
        "own.c",
        "static void push(void) { }\nvoid own(void) { push(); }",
    );
    let project = project(&[QUEUE_H, QUEUE_C, own, lost, ("other.c", "int other;")]);
    let name = project.find_name("push").unwrap();
    let uses = uses_of(&project, &Targets::named(&project, name));
    let files: Vec<_> = uses.iter().map(|one| path(&project, one.file)).collect();
    assert_eq!(files, ["own.c", "lost.c"]);
}

#[test]
fn other_names() {
    let code = "void push(void) { }\nvoid add(void) __attribute__((alias(\"push\")));\n\
                void other(void) { }";
    let project = project(&[("queue.c", code)]);
    let name = project.find_name("push").unwrap();
    let names = project.aliases(name).into_iter();
    let names: Vec<_> = names.map(|place| project.name_of(place)).collect();
    assert_eq!(names, ["add"]);
}

/// `#define s_malloc zmalloc`: what uses the first one really uses the second one.
#[test]
fn another_name_for_a_function() {
    let project = project(&[
        (
            "zmalloc.h",
            "void *zmalloc(int size);\nextern int count;\ntypedef int size_type;\n\
             #define MAX 8\n#define LIMIT MAX\n#define both(a) zmalloc(a)\n#define twice zmalloc + zmalloc",
        ),
        (
            "zmalloc.c",
            "#include \"zmalloc.h\"\nvoid *zmalloc(int size) { return 0; }\nint count;",
        ),
        (
            "sds.h",
            "#include \"zmalloc.h\"\n#define s_malloc zmalloc\n#define total count\n#define s_size size_type\n\
             #define zmalloc zmalloc",
        ),
        (
            "sds.c",
            "#include \"sds.h\"\n#define mine s_malloc\nvoid f(void) { mine(1); s_malloc(2); total++; }",
        ),
        // Another one with the same name.
        (
            "other.h",
            "static void *zmalloc(int size) { return 0; }\n#define s_malloc zmalloc",
        ),
        (
            "other.c",
            "#include \"other.h\"\nvoid g(void) { s_malloc(3); }",
        ),
    ]);
    let others = |name: &str, file: &str| {
        let targets = Targets::new(&project, places(&project, name, file));
        let others = targets.other_names(&project).into_iter();
        let others = others
            .map(|place| format!("{} {}", project.name_of(place), path(&project, place.file)));
        others.collect::<Vec<_>>()
    };
    assert_eq!(
        others("zmalloc", "zmalloc.c"),
        ["s_malloc sds.h", "mine sds.c"]
    );
    assert_eq!(
        others("zmalloc", "zmalloc.h"),
        ["s_malloc sds.h", "mine sds.c"]
    );
    assert_eq!(others("zmalloc", "other.h"), ["s_malloc other.h"]);
    assert_eq!(others("count", "zmalloc.c"), ["total sds.h"]);
    assert_eq!(others("size_type", "zmalloc.h"), ["s_size sds.h"]);
    // The name of a constant often means something else.
    assert!(others("MAX", "zmalloc.h").is_empty());
    let own = places(&project, "s_malloc", "sds.h");
    check(&project, own, &["sds.c Value in mine", "sds.c Call in f"]);
}
