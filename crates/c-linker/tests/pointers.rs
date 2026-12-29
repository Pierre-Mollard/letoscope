//! The calls through a pointer.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use c_linker::pointers::{CalledNames, FilePointers, PointerLinks};
use c_linker::types::Typed;
use c_linker::{LinkKind, Used, View};
use c_parser::UseKind;
use common::project;

/// Each call through a field, by the function that contains it: `call: ops.run, one two`.
#[track_caller]
fn check(files: &[(&str, &str)], expected: &[&str]) {
    check_all(files, expected, |used| used.kind == UseKind::FieldCall);
}

#[track_caller]
fn check_all(files: &[(&str, &str)], expected: &[&str], is_wanted: impl Fn(&Used) -> bool) {
    let mut project = project(files);
    let read = |path: &str| -> Option<Arc<[u8]>> {
        let (_, text) = files.iter().find(|(one, _)| *one == path)?;
        Some(text.as_bytes().into())
    };
    let links = {
        let typed = Typed::new(&project, None, &read, None);
        let names = CalledNames::new(&project);
        let all = project
            .files()
            .map(|file| (file, FilePointers::read(&typed, file, &names)));
        PointerLinks::new(&typed, all.collect())
    };
    project.set_pointers(links);
    let mut found = Vec::new();
    for file in project.files() {
        let view = View::new(&project, file);
        for used in view.file().uses() {
            let called = project.pointers().unwrap().called(&project, file, used);
            let Some(called) = called.filter(|_| is_wanted(used)) else {
                continue;
            };
            if used.kind == UseKind::FieldCall {
                assert_eq!(view.links(used).unwrap().kind, LinkKind::Possible);
            }
            let names = called.functions.iter().map(|&place| project.name_of(place));
            let names: BTreeSet<_> = names.collect();
            let names: Vec<_> = names.into_iter().collect();
            let inside = project.name_of(view.around_use(used).unwrap());
            found.push(format!("{inside}: {}, {}", called.name, names.join(" ")));
        }
    }
    found.sort();
    assert_eq!(found, expected);
}

const OPS: (&str, &str) = (
    "ops.h",
    "struct ops { int size; void (*run)(int a); };\nstruct other { void (*run)(int a); };\nvoid one(int a);\nvoid two(int a);\nvoid three(int a);\n",
);

const CALL: (&str, &str) = (
    "call.c",
    "#include \"ops.h\"\nvoid call(struct ops *ops) { ops->run(1); }\nvoid other(struct other *a) { a->run(1); }\n",
);

#[test]
fn structures_with_the_same_field() {
    let code = "#include \"ops.h\"\nvoid one(int a) { }\nvoid two(int a) { }\nvoid three(int a) { }\nstruct ops a = { .run = one }, b = { 1, two };\nstruct other c = { three };\nvoid set(struct ops *a) { a->run = &three; }\n";
    check(
        &[OPS, CALL, ("a.c", code)],
        &["call: ops.run, one three two", "other: other.run, three"],
    );
}

#[test]
fn given_to_a_function() {
    let start = "#include \"ops.h\"\ntypedef void (*run_t)(int a);\nvoid keep(struct ops *a, run_t run) { a->run = run; }\nvoid start(int size, struct ops *a, run_t run) { keep(a, run); }\nvoid list(run_t run) { struct ops a = { 1, run }; call(&a); }\n";
    let main = "#include \"ops.h\"\nvoid one(int a) { }\nvoid two(int a) { }\nvoid three(int a) { }\nint main(void) { struct ops a; struct other b = { three }; start(1, &a, one); list((run_t)two); keep(&a, b.run); }\n";
    check(
        &[OPS, CALL, ("start.c", start), ("main.c", main)],
        &["call: ops.run, one three two", "other: other.run, three"],
    );
}

#[test]
fn copied_and_on_all_sides() {
    let code = "#include \"ops.h\"\n#ifdef FAST\nvoid one(int a) { }\n#else\nvoid two(int a) { }\n#endif\nstruct other b = {\n#ifdef FAST\n    .run = one,\n#else\n    .run = two,\n#endif\n};\nvoid copy(struct ops *a, int size) { a->run = b.run; a->size = size; }\n";
    check(
        &[OPS, CALL, ("a.c", code)],
        &["call: ops.run, one two", "other: other.run, one two"],
    );
}

/// Without the types, only the name of the field is known.
#[test]
fn without_the_types() {
    let project = project(&[
        OPS,
        CALL,
        (
            "a.c",
            "#include \"ops.h\"\nvoid one(int a) { }\nstruct other a = { .run = one };\n",
        ),
    ]);
    let view = View::new(&project, project.find_file("call.c").unwrap());
    let mut uses = view.file().uses().iter();
    let used = uses.find(|used| used.kind == UseKind::FieldCall).unwrap();
    let links = view.links(used).unwrap();
    assert_eq!((links.kind, links.list.len()), (LinkKind::CantTell, 1));
}

/// The variables that are called, and what goes through them: `call: run, one two`.
#[track_caller]
fn check_variables(code: &str, expected: &[&str]) {
    let declared = "typedef void (*run_t)(int a);\nstruct ops { run_t run; };\nvoid one(int a) { }\nvoid two(int a) { }\nvoid three(int a) { }\n";
    let code = format!("{declared}{code}");
    check_all(&[("a.c", &code)], expected, |used| {
        used.kind != UseKind::FieldCall
    });
}

#[test]
fn variables() {
    check_variables(
        "void call(int is_one) { run_t run = is_one ? one : &two; run(1); (*run)(2); }\n",
        &["call: run, one two", "call: run, one two"],
    );
    // From a field, and another variable. A variable with the same name in another function is something else.
    check_variables(
        "struct ops ops = { .run = one };\nvoid call(struct ops *a) { run_t first = a->run; run_t run = first; if (a) run(1); }\nvoid other(void) { run_t run; run = three; run(1); }\n",
        &["call: run, one", "other: run, three"],
    );
    // To a field.
    check_all(
        &[(
            "a.c",
            "struct ops { void (*run)(int a); };\nvoid one(int a) { }\nvoid set(struct ops *a) { void (*run)(int a) = one; a->run = run; a->run(1); }\n",
        )],
        &["set: ops.run, one"],
        |_| true,
    );
}

#[test]
fn parameters_and_global_variables() {
    check_variables(
        "static void each(int count, run_t run) { while (count--) run(count); }\nstatic void twice(void (*run)(int a)) { each(2, run); }\nvoid start(void) { each(3, one); twice(two); }\n",
        &["each: run, one two"],
    );
    check_variables(
        "static run_t hook = one;\nrun_t hooks[] = { [0] = two, three };\nvoid set(run_t run) { hook = run; }\nvoid start(void) { set(three); hook(1); hooks[1](2); }\n",
        &["start: hook, one three", "start: hooks, three two"],
    );
}

const FUNCTIONS: (&str, &str) = (
    "one.c",
    "#include \"ops.h\"\nvoid one(int a) { }\nvoid two(int a) { }\n",
);

/// The macro says which field gets the function.
#[test]
fn stored_by_a_macro() {
    let call = "#include \"ops.h\"\nvoid call(struct ops *ops, struct other *other) { ops->run(1); other->run(1); }\n";
    let macros = "#define RUN(f) { .size = 1, .run = (f) }\n#define NAMED(name) struct ops ops_##name = RUN(name##_run)\n\
                  #define VALUES(f, size) size, f\n#define SET(ops, f) do { (ops)->run = (f); } while (0)\n";
    // By the name of the field, by its place, with a name that the macro makes, and in a function.
    for code in [
        "static struct ops a = RUN(one);\n",
        "static struct ops a[] = { RUN(two), RUN(one) };\n",
        "static struct ops a[] = { { VALUES(one, 1) }, { VALUES(two, 2) } };\n",
        "void one_run(int a) { }\nstatic NAMED(one);\n",
        "void start(struct ops *a) { SET(a, two); }\n",
        "struct both { int a; struct ops ops; };\nstatic struct both a = { 1, RUN(&one) };\n",
    ] {
        let has = |name: &str| code.contains(name);
        let names = ["one", "one_run", "two"]
            .into_iter()
            .filter(|name| match *name {
                "one" => has("(one, 1)") || has("RUN(one)") || has("&one"),
                "one_run" => has("one_run"),
                name => has(name),
            });
        let names: Vec<_> = names.collect();
        let expected = format!("call: ops.run, {}", names.join(" "));
        let code = format!("#include \"ops.h\"\n#include \"macros.h\"\n{code}");
        let files = [
            OPS,
            FUNCTIONS,
            ("macros.h", macros),
            ("a.c", &code),
            ("call.c", call),
        ];
        check(&files, &[&expected, "call: other.run, "]);
    }
}

/// The table is in a file without any macro: those of the files that include it are used.
#[test]
fn stored_by_a_macro_of_another_file() {
    let table =
        "struct TABLE table[] = {\n{ENTRY(\"one\", 1, one)},\n{ENTRY(\"two\", 2, two)},\n{0}\n};\n";
    let server = "#include \"ops.h\"\n#define ENTRY(name, size, f) size, f\n#define TABLE ops\n#include \"table.def\"\n\
                  void call(struct ops *ops) { ops->run(1); }\n";
    let client = "struct help { const char *name; int size; };\n#define ENTRY(name, size, f) name, size\n#define TABLE help\n#include \"table.def\"\n";
    let files = [
        OPS,
        FUNCTIONS,
        ("table.def", table),
        ("server.c", server),
        ("client.c", client),
    ];
    check(&files, &["call: ops.run, one two"]);
}
