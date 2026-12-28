//! The calls through a pointer.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use c_linker::pointers::{CalledNames, FilePointers, PointerLinks};
use c_linker::types::Typed;
use c_linker::{LinkKind, View};
use c_parser::UseKind;
use common::project;

/// Each call through a field, by the function that contains it: `call: ops.run, one two`.
#[track_caller]
fn check(files: &[(&str, &str)], expected: &[&str]) {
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
            let Some(called) = called.filter(|_| used.kind == UseKind::FieldCall) else {
                continue;
            };
            let links = view.links(used).unwrap();
            assert_eq!(links.kind, LinkKind::Possible);
            let names = links.list.iter().map(|link| project.name_of(link.place));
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
