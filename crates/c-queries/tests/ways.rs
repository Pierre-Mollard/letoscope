//! What is wrong in the statements: a missing `return`, a variable without a value, a `break` outside of a loop...

mod common;

use c_queries::{DiagnosticKind, diagnostics};
use common::{World, read};

const HEADER: &str = "// file: a.h
#define NULL 0
#define FOREVER 1
#define CHECK(a) do { if (!(a)) return -1; } while (0)
#define for_each(i, n) for (i = 0; i < (n); i++)
#define for_even(i, n) for_each(i, n) if (!((i) & 1))
#define CLEAR(a) a = 0
#define COUNT(name) count_##name++
#define CASES case 1: case 2
#define SAVE keep = 1
__attribute__((noreturn)) void die(void);
int run(int a, int b);
void stop(void);
int get(int *a);
enum mode { OFF, ON, AUTO, LAST = AUTO };
enum many { M0, M1, M2, M3, M4, M5, M6, M7, M_COUNT };
// file: a.c
#include \"a.h\"
";

/// Each one with the code that is underlined.
fn wrong(code: &str) -> Vec<String> {
    let files = read(&format!("{HEADER}{code}\n"));
    let last = files.last().unwrap();
    let found = World::new(&files).ask(|code| diagnostics(code, &last.path, last.code.as_bytes()));
    let found = found
        .iter()
        .filter(|one| one.kind != DiagnosticKind::UselessInclude)
        .map(|one| format!("{}: {}", &last.code[one.range.clone()], one.message));
    found.collect()
}

/// In a function that gives an `int`.
fn inside(code: &str) -> Vec<String> {
    wrong(&format!("int f(int a, int b)\n{{\n{code}\n}}"))
}

fn check(cases: &[(&str, &[&str])]) {
    for (code, expected) in cases {
        assert_eq!(inside(code), *expected, "{code}");
    }
}

#[test]
fn end_without_return() {
    const MISSING: &[&str] = &["}: the end is reached without a `return`"];
    check(&[
        ("if (a) return 1;", MISSING),
        ("if (a) return 1; else b = 2;", MISSING),
        ("while (a) { return b; }", MISSING),
        ("for (;;) { if (a) break; }", MISSING),
        ("switch (a) { case 1: return b; }", MISSING),
        ("switch (a) { case 1: return b; default: break; }", MISSING),
        ("do { a--; } while (a); stop();", MISSING),
        ("goto end; end: stop();", MISSING),
        ("if (a) return 1; else return 2;", &[]),
        ("for (;;) stop();", &[]),
        ("while (1) { if (a) return b; }", &[]),
        ("while (FOREVER) stop();", &[]),
        ("switch (a) { case 1: return b; default: return 2; }", &[]),
        ("switch (a) { CASES: return b; default: return 2; }", &[]),
        ("do { return a; } while (0);", &[]),
        ("again: if (a) goto again; return 1;", &[]),
        ("if (a) return 1; die();", &[]),
        // Something that nobody knows here.
        (
            "if (a) return 1; FAIL(b);",
            &["FAIL: `FAIL` is not declared anywhere"],
        ),
        ("CHECK(a);", &[]),
    ]);
    assert_eq!(wrong("void f(void) { stop(); }"), [""; 0]);
    assert_eq!(wrong("int main(void) { stop(); }"), [""; 0]);
    let two = "int f(int a)\n{\n#ifdef FAST\n    return a;\n#endif\n}";
    let expected = ["}: the end is reached without a `return`, when !defined(FAST)"];
    assert_eq!(wrong(two), expected);
    let both = "int f(int a)\n{\n#ifdef FAST\n    return a;\n#else\n    return 1;\n#endif\n}";
    assert_eq!(wrong(both), [""; 0]);
}

#[test]
fn values_of_the_returns() {
    check(&[(
        "if (a) return; return b;",
        &["return: this function must give a value"],
    )]);
    let expected = ["a: this function gives nothing"];
    assert_eq!(wrong("void f(int a) { return a; }"), expected);
    assert_eq!(wrong("void f(void) { return stop(); }"), [""; 0]);
}

#[test]
fn variables_without_a_value() {
    const NOTHING: &[&str] = &["c: `c` has no value yet"];
    check(&[
        ("int c; return c;", NOTHING),
        ("int c; if (a) stop(); return a + c;", NOTHING),
        ("int c; c += a; return c;", NOTHING),
        ("int *c; return *c;", NOTHING),
        ("int c; while (c) c = a; return 1;", NOTHING),
        (
            "int c; switch (a) { case 1: return c; default: c = 2; } return c;",
            NOTHING,
        ),
        // One way is enough to say nothing.
        ("int c; if (a) c = 1; return c;", &[]),
        ("int c; get(&c); return c;", &[]),
        ("int c; for_each(c, a) stop(); return c;", &[]),
        ("int c; CLEAR(c); return c;", &[]),
        (
            "int c, i; for (i = 0; i < a; i++) { if (i) b += c; c = i; } return b;",
            &[],
        ),
        ("int c; goto set; use: return c; set: c = 1; goto use;", &[]),
        (
            "int c; for (;;) { if (a) { c = 1; break; } } return c;",
            &[],
        ),
        ("int c; if (a) c = 1; else die(); return c;", &[]),
        ("int c = c; return c;", &[]),
        ("int c; return sizeof(c) + sizeof c;", &[]),
        ("int c[2]; return *c;", &[]),
        ("int keep; SAVE; return keep;", &[]),
        ("int count_push; COUNT(push); return count_push;", &[]),
        (
            "int c; UNKNOWN(1); return c;",
            &["UNKNOWN: `UNKNOWN` is not declared anywhere"],
        ),
    ]);
    let two = "int f(void)\n{\n    int c;\n#if A\n    c = 1;\n#endif\n    return c;\n}";
    assert_eq!(wrong(two), ["c: `c` has no value yet, when !A"]);
}

#[test]
fn values_that_nobody_reads() {
    check(&[
        (
            "int c; c = a; return 1;",
            &["c: nothing reads `c`: it only receives values"],
        ),
        (
            "int c = 0; c++; c += 2; return 1;",
            &["c: nothing reads `c`: it only receives values"],
        ),
        ("int c = 0; run(a, c++); return 1;", &[]),
        ("int c; b = c = a; return b;", &[]),
        ("int *c = get(&a) ? &a : &b; *c = 1; return a;", &[]),
        (
            "a + 1; return a;",
            &["a + 1: this does nothing: its value goes nowhere"],
        ),
        (
            "a == b; return a;",
            &["a == b: this does nothing: its value goes nowhere"],
        ),
        (
            "a; (void)b; a ? stop() : die(); a && run(a, b); return a;",
            &[],
        ),
    ]);
}

#[test]
fn parameters_that_nothing_uses() {
    let used = "int g(int a) { return f(a, 1); }";
    let nothing = "static int f(int a, int b) { stop(); return a; }";
    let expected = ["b: nothing uses the parameter `b`"];
    assert_eq!(wrong(&format!("{nothing}\n{used}")), expected);
    // Something else calls it, and decides its parameters.
    let kept = "int (*kept)(int, int) = f;";
    assert_eq!(wrong(&format!("{nothing}\n{kept}\n{used}")), [""; 0]);
    let public = nothing.replace("static ", "");
    assert_eq!(wrong(&format!("{public}\n{used}")), [""; 0]);
    let empty = "static int f(int a, int b) { return 0; }";
    assert_eq!(wrong(&format!("{empty}\n{used}")), [""; 0]);
}

#[test]
fn words_at_the_wrong_place() {
    check(&[
        (
            "break; return 1;",
            &["break: this `break` is outside of a loop or a `switch`"],
        ),
        (
            "switch (a) { case 1: continue; } return 1;",
            &["continue: this `continue` is outside of a loop"],
        ),
        ("for_even(a, b) { if (b) break; continue; } return 1;", &[]),
        (
            "goto end; return 1;",
            &["end: there is no label `end` in this function"],
        ),
        ("goto end; end: return 1;", &[]),
    ]);
    // A label that has the name of a macro.
    let label = "int f(int a)\n{\n    if (a) goto done;\n    stop();\ndone:\n    return 1;\n}\n";
    let value = "#define done ({ int b; switch (1) { case 1: b = 1; } b; })\n";
    assert_eq!(wrong(&format!("{label}{value}")), [""; 0]);
    let case = "#define SPACES case ' ': case '\\t'\nint f(int a) { SPACES: return a; }";
    let expected = ["SPACES: this `SPACES` is outside of a `switch`"];
    assert_eq!(wrong(case), expected);
}

#[test]
fn the_same_thing_twice() {
    check(&[
        (
            "int c = 1; int c = 2; return c;",
            &["c: `c` is already declared in this block"],
        ),
        (
            "int a = 1; return a;",
            &["a: `a` is already declared in this block"],
        ),
        ("int c = 1; { int c = 2; run(c, c); } return c;", &[]),
        (
            "switch (a) { case 1: case 0x1: return 1; } return 2;",
            &["case: this `switch` already has `0x1`"],
        ),
        (
            "switch (a) { case 1: switch (b) { case 1: return 1; } } return 2;",
            &[],
        ),
        (
            "goto x; x: stop(); x: return 1;",
            &["x: the label `x` is already there"],
        ),
    ]);
    let sides =
        "int f(void)\n{\n#ifdef A\n    int c = 1;\n#else\n    int c = 2;\n#endif\n    return c;\n}";
    assert_eq!(wrong(sides), [""; 0]);
    let twice = "int g(void) { return 1; }\nint g(void) { return 2; }\nstruct s { int a; };\nstruct s { int b; };";
    let expected = [
        "g: `g` is already defined in this file",
        "s: `s` is already defined in this file",
    ];
    assert_eq!(wrong(twice), expected);
}

#[test]
fn tests_that_look_wrong() {
    const ASSIGNED: &str = "a = b: this gives a value, and doesn't compare. With one more pair of parentheses, it is clear that it is wanted";
    const EMPTY: &str = ";: this `;` is all that depends on the test";
    check(&[
        ("if (a = b) return 1; return 2;", &[ASSIGNED]),
        ("while (a = b) stop(); return 2;", &[ASSIGNED]),
        (
            "if (int c = b; c > a) return 1; if (int c = b) return c; return 2;",
            &[],
        ),
        (
            "if (a = ({ stop(); b; })) return 1; return 2;",
            &[
                "a = ({ stop(); b; }): this gives a value, and doesn't compare. With one more pair of parentheses, it is clear that it is wanted",
            ],
        ),
        (
            "if ((a = b)) return 1; if ((a = b) > 1) return 3; return 2;",
            &[],
        ),
        ("if (a); return 2;", &[EMPTY]),
        ("while (a);\n    { stop(); } return 2;", &[EMPTY]),
        ("while (get(&a)); if (a) ; else stop(); return 2;", &[]),
        (
            "    if (a)\n        stop();\n        b = 1;\n    return b;",
            &["b: this is not in the `if` above, that has no braces"],
        ),
        (
            "    if (a)\n        stop();\n    b = 1;\n    return b;",
            &[],
        ),
        (
            "    if (a) {\n        stop();\n    }\n        b = 1;\n    return b;",
            &[],
        ),
    ]);
}

#[test]
fn forgotten_cases() {
    let of = |kind: &str, cases: &str| {
        wrong(&format!(
            "int f(enum {kind} m)\n{{\n    switch (m) {{ {cases} }}\n    return 0;\n}}"
        ))
    };
    let expected = ["switch: no `case` for `OFF`, `AUTO`"];
    assert_eq!(of("mode", "case ON: return 1;"), expected);
    // `LAST` is the same number as `AUTO`.
    assert_eq!(
        of("mode", "case ON: case OFF: case AUTO: return 1;"),
        [""; 0]
    );
    assert_eq!(of("mode", "case ON: return 1; default: break;"), [""; 0]);
    let most = "case M0: case M1: case M2: case M3: case M4: case M5: case M6: return 1;";
    assert_eq!(of("many", most), ["switch: no `case` for `M7`"]);
    // It only wants a few of them.
    assert_eq!(of("many", "case M0: return 1;"), [""; 0]);
}

#[test]
fn definition_unlike_its_declaration() {
    for (code, expected) in [
        ("long run(int a, int b) { return a + b; }", "the result"),
        ("int run(int a) { return a; }", "the number of parameters"),
        (
            "int run(int a, char *b) { return a + *b; }",
            "the parameter 2",
        ),
    ] {
        let expected = format!("run: {expected} of `run` isn't the same in `a.h:11`");
        assert_eq!(wrong(code), [expected], "{code}");
    }
    for code in [
        "int run(int first, int second) { return first + second; }",
        "typedef int number; number run(number a, const int b) { return a + b; }",
        "int get(int a[]) { return *a; }",
        "extern int run(); int run(int a, int b) { return a + b; }",
    ] {
        assert_eq!(wrong(code), [""; 0], "{code}");
    }
}

/// Each one that contains the next one must not double the time: these never ended.
#[test]
fn statements_inside_each_other() {
    const DEEP: usize = 60;
    let wanted = ["b: `b` has no value yet"];
    for start in ["while (run(a, 1))\n", "for_each(a, 3)\n", "if (a)\n"] {
        let code = |first: &str| {
            let all = start.repeat(DEEP);
            wrong(&format!(
                "int f(int a)\n{{\nint b;\n{first}{all}run(a, b);\nreturn a;\n}}"
            ))
        };
        assert_eq!(code(""), wanted, "{start}");
        assert_eq!(code("b = 1;\n"), [""; 0], "{start}");
    }
    // `CASE(a, ...)` has its own statements, and no `;` after it.
    let all: String = (0..DEEP)
        .map(|one| format!("CASE({one},\n    for (b = 0; b < a; b++) {{ stop(); }}\n)\n"))
        .collect();
    let macros = "#define CASE_2(on, a, ...) CASE_##on(a, __VA_ARGS__)\n#define CASE(a, ...) CASE_2(ON_##a, a, __VA_ARGS__)\n#define IF_SET(a) if (a)\n";
    let code = format!(
        "{macros}int f(int a)\n{{\nint b;\nswitch (a) {{\n{all}default: break;\n}}\nreturn a;\n}}"
    );
    assert_eq!(wrong(&code), [""; 0]);
    let all = "IF_SET(a)\n".repeat(DEEP);
    let code = format!("{macros}int f(int a)\n{{\n{all}stop();\nreturn a;\n}}");
    assert_eq!(wrong(&code), [""; 0]);
}

/// What the end of a loop gives is there at its start, and a loop can be in another one.
#[test]
fn values_from_the_end_of_a_loop() {
    check(&[
        (
            "int c; while (a) { while (b) { if (a > 1) stop(); else run(c, 1); } c = 1; } return 0;",
            &[],
        ),
        (
            "int c; while (a) { while (b) { run(c, 1); break; } } return 0;",
            &["c: `c` has no value yet"],
        ),
        (
            "int c; do { do { if (b) c = 1; } while (a); run(c, 1); } while (b); return 0;",
            &[],
        ),
    ]);
}
