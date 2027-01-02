//! The graph of small projects.

use std::sync::Arc;

use c_linker::pointers::{CalledNames, FilePointers, PointerLinks};
use c_linker::types::Typed;
use c_linker::{FileContent, OtherFile, OtherKind, OtherName, Project};
use c_parser::{Macros, Source};
use model::{Graph, Sureness, Target};

fn project(files: &[(&str, &str)]) -> Project {
    let mut macros = Macros::default();
    for (path, code) in files.iter().filter(|(path, _)| path.ends_with(".h")) {
        macros.add(path, &Source::of_file(path, code.as_bytes()));
    }
    let contents = files.iter().map(|(path, code)| {
        FileContent::read(path, &Source::of_file(path, code.as_bytes()), &macros)
    });
    let contents = contents.collect();
    Project::new(macros, contents)
}

fn kind(sureness: Sureness) -> &'static str {
    match sureness {
        Sureness::Certain => "certain",
        Sureness::DependsOnBuild => "build",
        Sureness::Possible => "possible",
        Sureness::CantTell => "can't tell",
    }
}

/// `main.c -> queue.c: push certain`, with `declared` for a declaration, and the condition after `if`.
fn links(graph: &Graph) -> Vec<String> {
    let links = graph.links().iter().map(|link| {
        let uses = graph.uses(link).iter().map(|one| {
            let declared = match one.target {
                Target::Definition => "",
                Target::Declaration => " declared",
            };
            let when = graph.condition(one);
            let when = when.map_or(String::new(), |when| format!(" if {when}"));
            let (name, kind) = (graph.name(one), kind(one.sureness));
            format!("{name}{declared} {kind}{when}")
        });
        let uses = uses.collect::<Vec<_>>().join(", ");
        format!(
            "{} -> {}: {uses}",
            graph.path(link.from),
            graph.path(link.to)
        )
    });
    links.collect()
}

#[track_caller]
fn check(files: &[(&str, &str)], expected: &[&str]) {
    assert_eq!(links(&c_graph::graph(&project(files), |_| None)), expected);
}

const HEADER: (&str, &str) = ("queue.h", "#define SIZE 4\nvoid push(int a);\n");

#[test]
fn uses_of_a_file() {
    let files = [
        HEADER,
        ("queue.c", "#include \"queue.h\"\nvoid push(int a) { }\n"),
        (
            "main.c",
            "#include \"queue.h\"\nstatic void own(void) { }\nvoid f(void) { own(); push(1); push(SIZE); printf(\"\"); }\n",
        ),
    ];
    check(
        &files,
        &[
            "main.c -> queue.c: push certain, push certain",
            "main.c -> queue.h: push declared certain, push declared certain, SIZE certain",
        ],
    );
    let graph = c_graph::graph(&project(&files), |path| {
        (path == "queue.c").then(|| "A".into())
    });
    let points: Vec<_> = graph
        .files()
        .iter()
        .map(|one| (&*one.path, one.when.as_deref()))
        .collect();
    assert_eq!(
        points,
        [("main.c", None), ("queue.c", Some("A")), ("queue.h", None)]
    );
    assert_eq!(graph.links()[0].count(), 2);
    assert_eq!(graph.links_from(0).len(), 2);
    assert!(graph.links_from(1).is_empty());
    let includes = graph.includes().iter();
    let includes = includes.map(|one| (graph.path(one.from), graph.path(one.to), one.sureness));
    let expected = [
        ("main.c", "queue.h", Sureness::Certain),
        ("queue.c", "queue.h", Sureness::Certain),
    ];
    assert_eq!(includes.collect::<Vec<_>>(), expected);
}

#[test]
fn conditions() {
    let main = "void push(int a);\n#ifdef B\nvoid f(void) { push(1); }\n#endif\n";
    // One file for each side.
    let one = "#ifdef A\nvoid push(int a) { }\n#endif\n";
    let other = "#ifndef A\nvoid push(int a) { }\n#endif\n";
    check(
        &[("main.c", main), ("one.c", one), ("other.c", other)],
        &[
            "main.c -> one.c: push build if defined(B) && defined(A)",
            "main.c -> other.c: push build if defined(B) && !defined(A)",
        ],
    );
    // Both sides in the same file: one use.
    let both = "#ifdef A\nvoid push(int a) { }\n#elif defined(C)\nvoid push(int a) { }\n#endif\n";
    let graph = c_graph::graph(&project(&[("main.c", main), ("both.c", both)]), |_| None);
    assert_eq!(graph.links().len(), 1);
    assert_eq!(graph.links()[0].count(), 1);
    // The link is always there when one of its uses is.
    let twice = format!("{main}void g(void) {{ push(2); }}\n");
    let graph = c_graph::graph(
        &project(&[("main.c", &twice), ("a.c", "void push(int a) { }\n")]),
        |_| None,
    );
    let link = &graph.links()[0];
    assert_eq!(graph.condition(&graph.uses(link)[0]), Some("defined(B)"));
    assert!(graph.conditions(link).is_empty());
}

#[test]
fn nothing_says_which_one() {
    let files = [
        HEADER,
        ("a.c", "void push(int a) { }\n"),
        ("b.c", "void push(int a) { }\n"),
        (
            "main.c",
            "#include \"queue.h\"\nvoid f(void) { push(1); }\n",
        ),
    ];
    check(
        &files,
        &[
            "main.c -> a.c: push can't tell",
            "main.c -> b.c: push can't tell",
            "main.c -> queue.h: push declared certain",
        ],
    );
}

/// Its definition is not in the project, but the header is really used.
#[test]
fn only_declared() {
    let files = [
        HEADER,
        (
            "main.c",
            "#include \"queue.h\"\nvoid f(void) { push(1); }\n",
        ),
    ];
    check(&files, &["main.c -> queue.h: push declared certain"]);
}

#[test]
fn calls_through_a_pointer() {
    let files = [
        ("ops.h", "struct ops { void (*run)(int a); };\n"),
        (
            "one.c",
            "#include \"ops.h\"\nstatic void one(int a) { }\nstruct ops first = { .run = one };\n",
        ),
        (
            "call.c",
            "#include \"ops.h\"\nvoid call(struct ops *ops) { ops->run(1); }\n",
        ),
    ];
    let mut project = project(&files);
    let read = |path: &str| -> Option<Arc<[u8]>> {
        let (_, text) = files.iter().find(|(one, _)| *one == path)?;
        Some(text.as_bytes().into())
    };
    let pointers = {
        let typed = Typed::new(&project, None, &read, None);
        let names = CalledNames::new(&project);
        let all = project
            .files()
            .map(|file| (file, FilePointers::read(&typed, file, &names)));
        PointerLinks::new(&typed, all.collect())
    };
    project.set_pointers(pointers);
    assert_eq!(
        links(&c_graph::graph(&project, |_| None)),
        [
            "call.c -> one.c: ops.run possible",
            "call.c -> ops.h: ops certain",
            "one.c -> ops.h: ops certain",
        ]
    );
}

fn other(path: &str, kind: OtherKind, name: &str, is_definition: bool) -> OtherFile {
    OtherFile {
        path: path.into(),
        names: vec![OtherName {
            kind,
            name: name.into(),
            start: 0,
            length: name.len() as u32,
            is_definition,
        }],
    }
}

#[test]
fn other_languages() {
    let main = "\
void copy(int *a);
void start(void) { copy(0); }
#ifdef OLD
struct id old[] = { { .compatible = \"v,old\" } };
#endif
struct id ids[] = { { .compatible = \"v,chip\" }, { .name = \"v,chip\" } };
";
    let mut project = project(&[("main.c", main)]);
    project.set_other_files([
        other("copy.S", OtherKind::Symbol, "copy", true),
        other("boot.S", OtherKind::Symbol, "start", false),
        other("a.dts", OtherKind::Text("compatible"), "v,chip", false),
        other("old.dts", OtherKind::Text("compatible"), "v,old", false),
        other("none.dts", OtherKind::Text("compatible"), "v,none", false),
    ]);
    assert_eq!(
        links(&c_graph::graph(&project, |_| None)),
        [
            "a.dts -> main.c: v,chip certain",
            "boot.S -> main.c: start certain",
            "main.c -> copy.S: copy certain",
            "old.dts -> main.c: v,old certain if defined(OLD)",
        ]
    );
}
