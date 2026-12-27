//! The comment that describes a declaration.

use c_parser::{CFile, Source, comment_of};

/// The comment of the last declaration.
fn comment(code: &str) -> Option<String> {
    let source = Source::new(code.as_bytes());
    let file = CFile::read(&source);
    let last = file
        .declarations
        .list
        .last()
        .expect("there is a declaration");
    comment_of(&source, &file.tokens, &last.range)
}

#[test]
fn just_before() {
    let check = |code: &str, text: &str| assert_eq!(comment(code).as_deref(), Some(text), "{code}");
    check("/* Adds. */\nint f(void);", "Adds.");
    check("/* Adds. */ int f(void);", "Adds.");
    check("// One.\n// Two.\nint f(void) { }", "One.\nTwo.");
    check("/// One.\nstatic int\nf(void) { }", "One.");
    check(
        "/**\n * Adds.\n *\n *   @a: one\n **/\nint a;",
        "Adds.\n\n  @a: one",
    );
    check("/* ------ *\n * Adds.\n * ------ */\nint a;", "Adds.");
    check("/* a */\n/* b */\nint a;", "b");
    check("/* One.\n   Two. */\r\nint a;", "One.\nTwo.");
    check("int b; // other\n// mine\nint a;", "mine");
    check("/* *a and **b** */\nint a;", "*a and **b**");
}

#[test]
fn on_the_same_line() {
    let check = |code: &str, text: &str| assert_eq!(comment(code).as_deref(), Some(text), "{code}");
    check("int a; /* A. */", "A.");
    check("int b; /* B. */\nint a; ///< A.\n", "A.");
    check("enum { RED, /**< Red. */\nBLUE /**< Blue. */ };", "Blue.");
}

#[test]
fn nothing() {
    for code in [
        "int a;",
        "/* The file. */\n\nint a;",
        "int b; /* B. */\nint a;",
        "int a;\n/* Next. */\n",
        "/* */ int a;",
        "/********/\nint a;",
    ] {
        assert_eq!(comment(code), None, "{code}");
    }
}
