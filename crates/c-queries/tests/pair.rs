//! The declaration of a function, or its empty definition.

mod common;

use c_queries::missing_half;

use common::{World, cursor, read};

/// The other file, after what is written there. `None` when nothing is offered.
fn written(files: &str) -> Option<String> {
    let files = read(files);
    let (own, offset) = cursor(&files);
    let half = World::new(&files)
        .ask(|code| missing_half(code, &own.path, own.code.as_bytes(), offset))?;
    let other = files.iter().find(|file| file.path == half.path).unwrap();
    let mut text = other.code.clone();
    text.insert_str(half.at, &half.text);
    Some(format!("{}\n{text}", half.title))
}

#[track_caller]
fn check(files: &str, expected: &str) {
    let found = written(files);
    assert_eq!(
        found.as_deref(),
        Some(expected),
        "{}",
        found.clone().unwrap_or_default()
    );
}

const HEADER: &str = "// file: queue.h\n#ifndef QUEUE_H\n#define QUEUE_H\nstruct queue { int size; };\nvoid push(struct queue *a, int b); // adds\nvoid pop(void);\n#ifdef FAST\nvoid fast(void);\n#endif\n#endif\n";

fn declared(code: &str) -> Option<String> {
    written(&format!(
        "{HEADER}// file: queue.c\n#include \"queue.h\"\nvoid push(struct queue *a, int b) {{ }}\n{code}"
    ))
}

#[test]
fn declaration() {
    let after_push = |text: &str| {
        let header = HEADER.strip_prefix("// file: queue.h\n").unwrap();
        header.replace("// adds\n", &format!("// adds\n{text}"))
    };
    // After the one of the function before it.
    let found = declared(
        "int si^ze(const struct queue *a)\n{\n    return a->size;\n}\nvoid pop(void) { }\n",
    );
    let expected = after_push("int size(const struct queue *a);\n");
    assert_eq!(
        found.unwrap(),
        format!("declare `size` in `queue.h`\n{expected}")
    );
    // With the condition of the others that have the same one.
    let sides =
        "void pop(void) { }\n#ifdef FAST\nvoid fast(void) { }\nvoid fas^ter(void) { }\n#endif\n";
    let found = declared(sides).unwrap();
    assert!(
        found.contains("#ifdef FAST\nvoid fast(void);\nvoid faster(void);\n#endif\n"),
        "{found}"
    );
    // Or with its own.
    let sides = "void pop(void) { }\n#ifndef SLOW\nvoid fas^ter(void) { }\n#endif\n";
    let found = declared(sides).unwrap();
    assert!(
        found.contains("void pop(void);\n#ifndef SLOW\nvoid faster(void);\n#endif\n#ifdef FAST\n"),
        "{found}"
    );
}

#[test]
fn nothing_to_declare() {
    for code in [
        "static int si^ze(void) { return 1; }\n",
        "int ma^in(void) { return 1; }\n",
        // It is there.
        "void po^p(void) { }\n",
        // Not on its first lines.
        "int size(void) {\n    ret^urn 1;\n}\n",
        // Something to look at.
        "int si^ze(void /* a */) { return 1; }\n",
        "#define SIZE(a) int a##_size(void)\nSI^ZE(b) { return 1; }\n",
    ] {
        assert_eq!(declared(code), None, "{code}");
    }
    // The functions around it are in two headers.
    let two = "// file: a.h\nvoid a(void);\n// file: b.h\nvoid b(void);\n// file: c.c\n#include \"a.h\"\n#include \"b.h\"\nvoid a(void) { }\nvoid n^ew(void) { }\nvoid b(void) { }\n";
    assert_eq!(written(two), None);
}

#[test]
fn definition() {
    check(
        "// file: a.c\n#include \"a.h\"\n\nvoid a(void)\n{\n}\n\nvoid c(void)\n{\n}\n// file: a.h\nvoid a(void);\nextern int b^(int size, ...);\nvoid c(void);\n",
        "define `b` in `a.c`\n#include \"a.h\"\n\nvoid a(void)\n{\n}\n\nint b(int size, ...)\n{\n}\n\nvoid c(void)\n{\n}\n",
    );
    // The brace is as in the others, and the last line has no end.
    check(
        "// file: a.c\n#include \"a.h\"\nvoid a(void) {\n}// file: a.h\nvoid a(void);\n#ifdef FAST\nvoid b^(void);\n#endif\n",
        "define `b` in `a.c`\n#include \"a.h\"\nvoid a(void) {\n}\n\n#ifdef FAST\nvoid b(void) {\n}\n#endif\n",
    );
    let nothing = |declared: &str| {
        let files = format!(
            "// file: a.c\n#include \"a.h\"\nvoid a(void) {{ }}\n// file: a.h\nvoid a(void);\n{declared}\n"
        );
        assert_eq!(written(&files), None, "{declared}");
    };
    nothing("void a^(void);");
    // It would not be C.
    nothing("void b^(int, char *a);");
    nothing("void b^(int a) __attribute__((noreturn));");
}

/// A header that announces the functions of several files.
#[test]
fn several_files() {
    let files = |new: usize| {
        let mut lines = [
            "void a(void);",
            "void b(void);",
            "void c(void);",
            "void d(void);",
        ]
        .map(str::to_owned)
        .to_vec();
        lines.insert(new, "void n^ew(void);".to_owned());
        format!(
            "// file: ab.c\nvoid a(void) {{ }}\nvoid b(void) {{ }}\n// file: all.c\nvoid c(void) {{ }}\nvoid d(void) {{ }}\n// file: all.h\n{}\n",
            lines.join("\n")
        )
    };
    let title =
        |new: usize| written(&files(new)).map(|text| text.lines().next().unwrap().to_owned());
    assert_eq!(title(1).unwrap(), "define `new` in `ab.c`");
    assert_eq!(title(2), None);
    assert_eq!(title(3).unwrap(), "define `new` in `all.c`");
}
