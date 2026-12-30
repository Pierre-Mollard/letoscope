//! What the attributes say: old names, results that must be used, functions that never return.

mod common;

use c_queries::{complete, diagnostics, kinds};
use common::{World, cursor, read};

const HEADER: &str = "// file: attr.h
#define __must_check __attribute__((__warn_unused_result__))
#define __printf(a, b) __attribute__((__format__(printf, a, b)))
#if !defined(NO_WARNING)
#define OLD_SINCE(version, text) __attribute__((deprecated(\"since \" #version \". Use \" text)))
#else
#define OLD_SINCE(version, text)
#endif
#define OLD_API(text) OLD_SINCE(2.0, text)
";

// `[ [` and not `[[`, that is a mark of the tests.

/// What `K` says of the attributes of the name `^a`.
fn notes(code: &str) -> String {
    let files = read(&format!(
        "{HEADER}// file: a.c\n#include \"attr.h\"\n{code}\n"
    ));
    let (file, offset) = cursor(&files);
    let found = World::new(&files).hover(&file.path, offset);
    let found = found.unwrap_or_else(|| panic!("nothing for {code}"));
    found.shown[0].notes.join(" ")
}

#[test]
fn each_way_to_write_them() {
    const OLD: &str = "Old: something else should be used.";
    const MUST_USE: &str = "Its result must be used.";
    const NO_RETURN: &str = "It never returns.";
    for (code, expected) in [
        ("int ^a(void);", ""),
        ("__attribute__((deprecated)) int ^a(void);", OLD),
        ("int ^a(int b) __attribute__((deprecated));", OLD),
        ("int __must_check ^a(void);", MUST_USE),
        (
            "static inline int __must_check\n^a(void)\n{ return 1; }",
            MUST_USE,
        ),
        ("[ [nodiscard] ] int ^a(void);", MUST_USE),
        ("[ [gnu::cold, noreturn] ] void ^a(void);", NO_RETURN),
        ("_Noreturn void ^a(void);", NO_RETURN),
        ("__declspec(noreturn) void ^a(void);", NO_RETURN),
        (
            "void ^a(void) __attribute__((cold, __noreturn__));",
            NO_RETURN,
        ),
        ("[ [deprecated(\"use b\")] ] int ^a;", "Old: use b"),
        (
            "OLD_SINCE(7.1, \"b()\") int ^a(void);",
            "Old: since 7.1. Use b()",
        ),
        ("int ^a(void) OLD_API(\"b()\");", "Old: since 2.0. Use b()"),
        ("enum { ^a OLD_API(\"b\"), c };", "Old: since 2.0. Use b"),
        ("enum { ^a, c OLD_API(\"b\") };", ""),
        ("typedef struct { int b OLD_API(\"c\"); } ^a;", ""),
        (
            "typedef struct { int b; } ^a OLD_API(\"c\");",
            "Old: since 2.0. Use c",
        ),
        // Those of another name.
        (
            "static const int c = 1, __attribute__((deprecated)) d = 2, ^a = 3;",
            "",
        ),
        (
            "static const int c = 1, __attribute__((deprecated)) ^a = 2, d = 3;",
            OLD,
        ),
        ("int ^a(int b __attribute__((deprecated)));", ""),
        ("void __printf(1, 2) ^a(const char *text, ...);", ""),
        (
            "__must_check __attribute__((deprecated)) int ^a(void);",
            "Its result must be used. Old: something else should be used.",
        ),
    ] {
        assert_eq!(notes(code), expected, "{code}");
    }
}

#[test]
fn attribute_under_the_cursor() {
    let packed = notes("struct b { int c; } __attribute__((__pa^cked__));");
    assert!(packed.starts_with("No hole between the fields"), "{packed}");
    assert_eq!(
        notes("int __must_^check a(void);"),
        "Its result must be used."
    );
    // A macro that isn't an attribute.
    assert_eq!(
        notes("#define run(a) do { a(); } while (0)\nvoid b(void) { r^un(b); }"),
        ""
    );
}

/// Each warning with the code that is underlined.
fn wrong(first: &str, code: &str) -> Vec<String> {
    let text = format!(
        "{HEADER}int __must_check get(void);\nOLD_API(\"get()\") int peek(void);\n// file: a.c\n{first}#include \"attr.h\"\n\
         int f(int a)\n{{\n    {code}\n    return a;\n}}\n"
    );
    let files = read(&text);
    let last = files.last().unwrap();
    let found = World::new(&files).ask(|code| diagnostics(code, &last.path, last.code.as_bytes()));
    let found = found.iter().map(|one| {
        let code = &last.code[one.range.clone()];
        format!("{code}: {}", one.message)
    });
    found.collect()
}

#[test]
fn result_that_is_forgotten() {
    let expected = ["get: the result of `get` must be used"];
    for code in [
        "get();",
        "if (a) get();",
        "if (a) a = 1; else get();",
        "switch (a) { case 1: get(); }",
        "for (;;) { get(); }",
    ] {
        assert_eq!(wrong("", code), expected, "{code}");
    }
    for code in [
        "a = get();",
        "(void)get();",
        "if (get()) a = 1;",
        "a = a ? 1 : get();",
        "a = ({ get(); });",
        "a = get() + 1; f(get());",
    ] {
        assert_eq!(wrong("", code), [""; 0], "{code}");
    }
}

#[test]
fn old_names() {
    let expected = ["peek: `peek` is old: since 2.0. Use get()"];
    assert_eq!(wrong("", "a = peek();"), expected);
    // The file knows it.
    assert_eq!(wrong("#define NO_WARNING\n", "a = peek();"), [""; 0]);
    let pragma = "#pragma GCC diagnostic ignored \"-Wdeprecated-declarations\"\n";
    assert_eq!(wrong(pragma, "a = peek();"), [""; 0]);
}

#[test]
fn old_names_are_crossed_out() {
    let text = format!(
        "{HEADER}OLD_API(\"b\") int push_old(void);\nint push_new(void);\n\
         // file: a.c\n#include \"attr.h\"\nint push_old(void) {{ return 1; }}\nint f(void) {{ return push_old() + push_^new(); }}\n"
    );
    let files = read(&text);
    let (file, offset) = cursor(&files);
    let world = World::new(&files);
    let found = world.ask(|code| complete(code, &file.path, file.code.as_bytes(), offset));
    let found = found.unwrap().list.into_iter();
    let old: Vec<_> = found.map(|one| (one.name, one.is_old)).collect();
    assert_eq!(old, [("push_old".into(), true), ("push_new".into(), false)]);
    let found = world.ask(|code| kinds(code, &file.path, file.code.as_bytes()));
    let old = found.iter().filter(|one| one.marks.is_old);
    let old: Vec<_> = old.map(|one| &file.code[one.word.clone()]).collect();
    assert_eq!(old, ["push_old"]);
}
