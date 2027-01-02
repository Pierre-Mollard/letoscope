//! What is shown as wrong while the code is written.

mod common;

use c_queries::{
    Before, Diagnostic, DiagnosticKind, diagnostics, diagnostics_since, diagnostics_within,
    useless_in_header,
};

use common::{World, read};

/// Each one with the code that is underlined, in the file that has the cursor.
fn wrong(text: &str) -> Vec<String> {
    let found = ask(text);
    found
        .into_iter()
        .map(|(code, one)| format!("{code}: {}", one.message))
        .collect()
}

fn ask(text: &str) -> Vec<(String, Diagnostic)> {
    let files = read(text);
    let last = files.last().unwrap();
    let found = World::new(&files).ask(|code| {
        let (path, text) = (&*last.path, last.code.as_bytes());
        let mut found = diagnostics(code, path, text);
        found.extend(useless_in_header(code, path, text, &found, &|| false).unwrap());
        // The others have their own tests.
        found.retain(|one| one.kind.is_usual());
        found
    });
    found
        .into_iter()
        .map(|one| (last.code[one.range.clone()].to_owned(), one))
        .collect()
}

const HEADER: &str = "// file: a.h
int run(int a, int b);
int say(const char *text, ...);
void stop(void);
struct shape { int size; struct shape *next; };
#define LIMIT 10
#define PAIR(a) a, 1
#define CHECK(a, b, c) stop()
// file: a.c
#include \"a.h\"
";

fn in_function(code: &str) -> Vec<String> {
    let mut found = wrong(&format!(
        "{HEADER}int f(struct shape *s, int a) {{\n    {code}\n}}\n"
    ));
    // Most of them have no `return`: this is for the tests of `ways.rs`.
    found.retain(|one| !one.contains("the end is reached"));
    found
}

#[test]
fn code_that_is_right() {
    for code in [
        "return run(a, 1);",
        "outer: for (;;) { while (a) { if (a > 1) break outer; continue outer; } }",
        "if (int b = run(a, 1); b > 1) a = b; else a = b + 1; switch (int c = a; c) { case 1: stop(); }",
        "int b = a ? 1 : 2, c[2] = { 1, [1] = 2 }; return b * (a) + c[0];",
        "for (int i = 0; i < LIMIT; i++) if (i) stop(); else run(1, 2);",
        "do { a--; } while (a); switch (a) { case 1: default: break; } return (int)a;",
        "return say(\"a\" \"b\", (char)a, sizeof a, s->next->size);",
        "struct shape t = { .size = 1 }; t = (struct shape){ .size = a }; return t.size;",
        "run(PAIR(a)); CHECK(a, ==, b); return ({ int d = 1; d; });",
        // A macro can have an empty argument.
        "CHECK(a, , b); CHECK(, a, );",
        "run(a,\n#ifdef FAST\n    1\n#else\n    2\n#endif\n    );",
        // C23
        "int *b = (static int[]){ 1, 2 }; return b[0] + (constexpr int){ 3 } + (static struct shape){ 4 }.size;",
        "bool b = true; if (b == false) b = nullptr == s; return b;",
        "goto end; end: return !a ?: 2;",
        // Some code for another system.
        "#ifdef _WIN32\n    WaitForSingleObject(a);\n#endif\n    return 0;",
    ] {
        assert_eq!(in_function(code), [] as [&str; 0], "{code}");
    }
}

/// Another file includes it in the middle of a function, or of a table: its names are there.
#[test]
fn files_that_are_only_a_part() {
    for code in [
        "/* a */\n{\n    int b = data[0];\n    if (b > limit) { stop(); }\n    return b;\n}\n",
        "{\n    \"a\",\n    .size = REG_0,\n},\n{ .size = REG_1 },\n",
    ] {
        assert_eq!(
            wrong(&format!("{HEADER}// file: b.c\n{code}")),
            [""; 0],
            "{code}"
        );
    }
}

#[test]
fn code_that_is_not_c() {
    for (code, expected) in [
        ("a = 1\n    return a;", "1: a `;` is missing after this"),
        ("int b\n    b = 2;", "b: a `;` is missing after this"),
        ("return a", "a: a `;` is missing after this"),
        ("if (a) { stop() }", "): a `;` is missing after this"),
        ("run(a, 1;", "1: a `)` is missing after this"),
        ("if (a { stop(); }", "a: a `)` is missing after this"),
        ("run(a, 1));", "): this `)` closes nothing"),
        (
            "run(a 1);",
            "a: a comma or an operator is missing after this",
        ),
        ("return a + ;", "+: a value is missing after this"),
        ("run(a, );", ",: a value is missing after this"),
        ("run(, a);", "(: a value is missing after this"),
        // It can be a macro.
        (
            "UNKNOWN(a, );",
            "UNKNOWN: `UNKNOWN` is not declared anywhere",
        ),
        ("run(run(a, ), 1);", ",: a value is missing after this"),
        (
            "s->next->size = run(a,\n        );",
            ",: a value is missing after this",
        ),
        (
            "switch (a) { case 1 stop(); }",
            "1: a `:` is missing after this",
        ),
        ("int c[2]; c[1 = 2;", "2: a `]` is missing after this"),
        ("if (a) { stop();", "{: this `{` is never closed"),
        (
            "#ifdef FAST\n    a = 1\n    stop();\n#endif",
            "1: a `;` is missing after this, when defined(FAST)",
        ),
    ] {
        assert_eq!(in_function(code), [expected], "{code}");
    }
}

/// A value, a name or a part of a statement.
#[test]
fn something_is_missing() {
    let value = "a value is missing after this";
    let name = "a name is missing after this";
    for (code, at, message) in [
        ("a = a * / 2;", "*", value),
        ("a = a & ;", "&", value),
        ("a = / a;", "=", value),
        ("= a;", "{", value),
        ("return / a;", "return", value),
        ("int c[2]; a = c[];", "[", value),
        ("a = ();", "(", value),
        ("a = (int);", ")", value),
        ("a = sizeof();", "(", value),
        ("a = sizeof;", "sizeof", value),
        ("if () stop();", "(", value),
        ("while () stop();", "(", value),
        ("a = a ? 1 : ;", ":", value),
        ("int c[] = { 1, , 2 };", ",", value),
        ("int c[] = { , 2 };", "{", value),
        ("switch (a) { case : stop(); }", "case", value),
        ("a = s->;", "->", name),
        ("a = s->1;", "->", name),
        ("goto ;", "goto", name),
        ("int b, ;", ",", name),
        ("a = a ? 1;", "1", "a `:` is missing after this"),
        (
            "switch (a) { default stop(); }",
            "default",
            "a `:` is missing after this",
        ),
        ("if a) stop();", "if", "a `(` is missing after this"),
        ("while a stop();", "while", "a `(` is missing after this"),
        ("if if (a) stop();", "if", "a `(` is missing after this"),
        (
            "else stop();",
            "else",
            "there is no `if` before this `else`",
        ),
        (
            "if (a) stop(); stop(); else stop();",
            "else",
            "there is no `if` before this `else`",
        ),
        (
            "while (a) stop(); else stop();",
            "else",
            "there is no `if` before this `else`",
        ),
        (
            "do { a--; } stop();",
            "}",
            "the `while` of this `do` is missing after this",
        ),
        (
            "do a--; while (a) stop();",
            ")",
            "a `;` is missing after this",
        ),
        (
            "for (a = 0; a < 2) stop();",
            "2",
            "a `for` needs two `;`: one is missing",
        ),
        (
            "for (a = 0; a < 2; a++; a) stop();",
            "a",
            "a `for` needs two `;`: there are too many of them",
        ),
        ("int b, int c;", ",", "a `;` is needed here, and not a `,`"),
    ] {
        let mut found = in_function(code);
        found.retain(|one| !one.contains("nothing uses"));
        assert_eq!(found, [format!("{at}: {message}")], "{code}");
    }
}

fn is_about_syntax(message: &str) -> bool {
    ["missing", "need", "no `if`"]
        .iter()
        .any(|part| message.contains(part))
}

#[test]
fn nothing_is_missing() {
    for code in [
        "if (a) stop(); else if (a > 1) stop(); else stop();",
        "if (a) for (;;) if (a) stop(); else stop(); else stop();",
        "if (a) do a--; while (a); else stop();",
        "do if (a) a--; else a++; while (a); while (a) a--;",
        "if (a) { } else { } if (a) ; else ;",
        // Each side has its own `if`, or its own `else`.
        "#ifdef FAST\n    if (a)\n#else\n    if (a > 1)\n#endif\n        stop();\n    else\n        stop();",
        "if (a) { stop(); }\n#ifdef FAST\n    else if (a > 1) { stop(); }\n#endif\n    else { stop(); }",
        "if (a) { stop(); }\n#ifdef FAST\n#else\n    else { stop(); }\n#endif\n    stop();",
        "#ifdef FAST\n    if (a)\n        stop();\n    else\n#endif\n        stop();",
        "a = a ?: 1; a = a ? a ? 1 : 2 : 3; a = -a * -1 & ~a; a = *&a;",
        "int c[2] = { [0] = 1, [1] = 2, }; struct shape t = { .size = 1, }; a = (int[]){ 1 }[0];",
        "int (*f[])(int, int) = { run }; a = f[0](a, 1); a = sizeof(int *) + sizeof a;",
        "a = (int)(unsigned char)-a; a = (int)*&a; end: ; goto end;",
        "switch (a) { case 1: ; case 2 ... 3: break; default: ; }",
        "for (;;) ; for (int b = 0, c = 1; b < c; b++, c--) { }",
        "__asm__ goto (\"\" : : : : end); end: return 1;",
    ] {
        let found = in_function(code);
        assert!(
            !found.iter().any(|one| is_about_syntax(one)),
            "{code}: {found:?}"
        );
    }
}

#[test]
fn mistakes_outside_the_functions() {
    let last = "int g(void) { return 1; }\n";
    for (code, expected) in [
        ("struct a { int b; }\n", "}: a `;` is missing after this"),
        (
            "struct a { int b int c; };\n",
            "b: a `;` is missing after this",
        ),
        ("struct a { int b };\n", "b: a `;` is missing after this"),
        (
            "struct a {\n    int *b\n    int c;\n};\n",
            "b: a `;` is missing after this",
        ),
        (
            "struct a { int b, int c; };\n",
            ",: a `;` is needed here, and not a `,`",
        ),
        ("int b\n", "b: a `;` is missing after this"),
        ("int b = 1\n", "1: a `;` is missing after this"),
        ("int f(int a)\n", "): a `;` is missing after this"),
        ("int f(int a int b);\n", "a: a `,` is missing after this"),
        ("int f(int a, );\n", ",: a parameter is missing after this"),
        (
            "enum a { B; C };\n",
            ";: a `,` is needed here, and not a `;`",
        ),
        (
            "enum a {\n    B\n    C\n};\n",
            "B: a `,` is missing after this",
        ),
    ] {
        assert_eq!(
            wrong(&format!("// file: a.c\n{code}{last}")),
            [expected],
            "{code}"
        );
    }
    for code in [
        "int f(a, b) int a; char *b; { return a + *b; }\n",
        "struct a { int b; } static c;\n",
        "struct a { int b : 3, c : 2; int *d, e[2]; } __attribute__((packed));\n",
        "struct a { int b NAME(c); int d OTHER; };\n",
        "static int API\nf(void) { return f(); }\nint (*h)(void) = f;\n",
        "enum a { B NAME, C NAME(1), D = 2 NAME, };\n",
        "MACRO(a)\nint b;\n",
    ] {
        let found = wrong(&format!("// file: a.c\n{code}{last}"));
        assert!(
            !found.iter().any(|one| is_about_syntax(one)),
            "{code}: {found:?}"
        );
    }
}

/// Each one with what is underlined, without the warnings about what nothing uses.
fn about(code: &str) -> Vec<String> {
    let mut found = wrong(code);
    found.retain(|one| !one.contains("nothing uses") && !one.contains("the end is reached"));
    found
}

#[test]
fn words_that_are_wrong() {
    for (code, expected) in [
        (
            "a = 089;",
            "089: `089` isn't a number: after a first `0`, the digits go from 0 to 7",
        ),
        (
            "a = 0xZZ;",
            "0xZZ: `0xZZ` isn't a number: its digits are missing",
        ),
        (
            "a = 12abc;",
            "12abc: `12abc` isn't a number: `abc` can't be at its end",
        ),
        ("a = '';", "'': a letter is missing between these"),
        (
            "int char b;",
            "char: there is already a type before this one",
        ),
        (
            "static extern int b;",
            "extern: only one of `static`, `extern` and `typedef` can be there",
        ),
        (
            "int for = 1;",
            "for: this is a word of C: it can't be a name",
        ),
        ("int 2b = 1;", "2b: a name can't start with a digit"),
        (
            "shape b;",
            "shape: `shape` is the name of a `struct`: it needs `struct` before it",
        ),
        (
            "PAIR(1, 2);",
            "PAIR: the macro `PAIR` takes 1 argument, and not 2",
        ),
        (
            "CHECK(1);",
            "CHECK: the macro `CHECK` takes 3 arguments, and not 1",
        ),
    ] {
        let code =
            format!("{HEADER}int f(struct shape *s, int a) {{\n    {code}\n    return a;\n}}\n");
        let found = about(&code);
        assert!(found.contains(&expected.to_owned()), "{code}: {found:?}");
    }
    for code in [
        "a = 0777 + 0x1fUL + 08.5 + '\\'' + '\\0';",
        "unsigned long int b = 1; long long unsigned c = 2; a = b + c;",
        "CHECK(a, , ); PAIR(a); PAIR();",
    ] {
        let code =
            format!("{HEADER}int f(struct shape *s, int a) {{\n    {code}\n    return a;\n}}\n");
        assert_eq!(about(&code), [""; 0], "{code}");
    }
}

#[test]
fn lines_that_are_wrong() {
    for (code, expected) in [
        (
            "#inclde \"a.h\"\n",
            "#inclde \"a.h\": nothing in C starts with this",
        ),
        ("#define\n", "#define: a name is missing in this line"),
        ("#ifdef\n#endif\n", "#ifdef: a name is missing in this line"),
        (
            "#if\n#endif\n",
            "#if: this isn't a test that an `#if` can read",
        ),
        (
            "#define A(1) 1\n",
            "#define A(1) 1: these can't be the parameters of a macro",
        ),
        (
            "#define A(x) #y\n",
            "#y: `#` needs the name of a parameter of the macro",
        ),
        (
            "#include stdio.h\n",
            "stdio.h: the name of this file needs `\"` or `<` and `>` around it",
        ),
        (
            "#define A 1\n#define A 2\n",
            "A: the macro `A` is already defined, as something else",
        ),
    ] {
        assert_eq!(
            about(&format!("// file: a.c\n{code}int a;\n")),
            [expected],
            "{code}"
        );
    }
    for code in [
        "#if 0\n#inclde a\n#define A(1) 1\n089 ''\n#endif\n",
        "#define A 1\n#undef A\n#define A 2\n",
        "#define A(x) (x)\n#define A(x)   (x)\n",
        "#ifdef B\n#define A 1\n#else\n#define A 2\n#endif\n",
        "#define A(x, ...) #x #__VA_ARGS__\n#error \"089\"\n",
    ] {
        assert_eq!(
            about(&format!("// file: a.c\n{code}int a;\n")),
            [""; 0],
            "{code}"
        );
    }
}

#[test]
fn declarations_that_are_wrong() {
    for (code, expected) in [
        (
            "struct a { int b; int b; };",
            "b: the field `b` is already there",
        ),
        (
            "struct a { struct a b; };",
            "a: `a` can't contain itself: a pointer to it can be there",
        ),
        (
            "struct a { int b : 40; };",
            "40: this field has 40 bits, and its type only has 32",
        ),
        (
            "struct a { int b = 1; };",
            "=: a field of a structure can't have a value here",
        ),
        (
            "int b = 1; int b = 2;",
            "b: `b` already has a value in this file",
        ),
        (
            "int b; long b;",
            "b: `b` is already declared with another type",
        ),
        (
            "typedef int b; typedef long b;",
            "b: `b` is already declared with another type",
        ),
        (
            "int b(void); static int b(void) { return 1; }",
            "b: `b` is `static` here, and not where it is declared first",
        ),
        (
            "int g(void); int b = g();",
            "g: a global variable can't start from the result of `g`",
        ),
    ] {
        assert_eq!(
            about(&format!("// file: a.c\n{code}\n")),
            [expected],
            "{code}"
        );
    }
    for code in [
        "struct a { int b, c; struct a *d; struct { int b; } e; unsigned f : 32; int g __packed; int h __packed; };",
        "struct a {\n#ifdef A\n    int b;\n#else\n    long b;\n#endif\n};",
        "int b; int b; extern int b; int b = 1; extern char c[]; char c[3];",
        "typedef int b; typedef int b;",
        "static int b(void); static int b(void) { return b(); }",
        "int g(void); int b = sizeof(g()); int (*c)(void) = g;",
    ] {
        assert_eq!(about(&format!("// file: a.c\n{code}\n")), [""; 0], "{code}");
    }
}

/// A search that is too long gives nothing, and the first line says it. The syntax is always there.
#[test]
fn searches_that_take_too_long() {
    let all = "    if (a) { a = a + 1; }\n".repeat(200);
    let code = format!(
        "// file: a.c\nint f(int a)\n{{\n    int b;\n{all}    a = a + ;\n    return b;\n}}\n"
    );
    let files = read(&code);
    let within = |limit: u64| {
        let found = World::new(&files).ask(|code| {
            let limit = std::time::Duration::from_secs(limit);
            diagnostics_within(code, "a.c", files[0].code.as_bytes(), None, Some(limit))
        });
        found
            .into_iter()
            .map(|one| (one.kind, one.range.start))
            .collect::<Vec<_>>()
    };
    let syntax = files[0].code.find("+ ;").unwrap();
    assert_eq!(
        within(0),
        [
            (DiagnosticKind::NotChecked, 0),
            (DiagnosticKind::Syntax, syntax)
        ]
    );
    assert_eq!(within(60), [(DiagnosticKind::Syntax, syntax)]);
}

/// A macro can make a text from its arguments: a brace can be alone there.
#[test]
fn braces_in_a_text() {
    let macros = "#define LINE(n, s) do { add(#s); } while (0)\n#define ON\n#define OFF\nvoid add(const char *a);\nint run(int a);\n";
    let of = |code: &str| about(&format!("// file: a.c\n{macros}{code}\n"));
    let right = "void f(int a)\n{\n    LINE(0, void main()    );\n    LINE(0, {          );\n    if (a) {\n        LINE(1, if (b) {   );\n        LINE(1, }          );\n    }\n    LINE(0, }          );\n}\nint g(int a) { return run(a); }";
    assert_eq!(of(right), [""; 0]);
    // In a call of a function, something is missing.
    assert!(!of("int g(int a)\n{\n    run(a };\n    return a;\n}").is_empty());
    assert!(!of("int g(int a)\n{\n    if (a) {\n        run(a);\n    return a;\n}").is_empty());
    for code in [
        "struct s { int a; }; int h(struct s **a, int n); int g(struct s *a) { return h((struct s *[]){ a, a }, 2); }",
        "typedef int t; int h(t *const *a); int g(t *a) { return h((t *const [2]){ a, a }); }",
        "struct s { int a, b; }; void g(struct s *a)\n{\n    run(1);\n#ifdef A\nOFF\n    a->a = 1;\nON\n#endif\n#ifdef B\nOFF\n    a->a = 1;\n    a->b = 2;\nON\n#endif\n}",
    ] {
        assert_eq!(of(code), [""; 0], "{code}");
    }
}

/// The repair is beside each one.
#[test]
fn repairs_of_the_syntax() {
    for (code, expected) in [
        ("struct a { int b int c; };", "struct a { int b; int c; };"),
        ("struct a { int b, int c; };", "struct a { int b; int c; };"),
        ("enum a { B; C };", "enum a { B, C };"),
        ("int f(int a int b);", "int f(int a, int b);"),
    ] {
        let found = ask(&format!("// file: a.c\n{code}\n"));
        let (range, text) = found[0].1.fix.as_ref().unwrap().edits[0].clone();
        let mut code = code.to_owned();
        code.replace_range(range, &text);
        assert_eq!(code, expected);
    }
}

#[test]
fn braces() {
    let code = |code: &str| wrong(&format!("// file: a.c\n{code}"));
    let last = "int g(void) {\n    return 1;\n}\n";
    assert_eq!(
        code(&format!(
            "int f(int a) {{\n    if (a) {{\n        a = 1;\n    return a;\n}}\n{last}"
        )),
        ["{: this `{` is never closed"]
    );
    assert_eq!(
        code(&format!(
            "int f(int a) {{\n    if (a)\n        a = 1;\n    }}\n    return a;\n}}\n{last}"
        )),
        ["}: this `}` closes nothing: a `{` is missing before it"]
    );
    assert_eq!(
        code(&format!(
            "int f(int a)\n    a = 1;\n    return a;\n}}\n{last}"
        )),
        ["): a `{` is missing after this"]
    );
    assert_eq!(
        code(&format!("#ifdef A\n{last}")),
        ["#ifdef A: its `#endif` is missing"]
    );
}

#[test]
fn arguments() {
    for (code, expected) in [
        ("run(a);", "run: `run` takes 2 arguments, and not 1"),
        (
            "run(a, run(1, 2), 3);",
            "run: `run` takes 2 arguments, and not 3",
        ),
        ("stop(1);", "stop: `stop` takes 0 arguments, and not 1"),
        ("say();", "say: `say` takes at least 1 arguments, and not 0"),
    ] {
        assert_eq!(in_function(code), [expected], "{code}");
    }
}

#[test]
fn names() {
    assert_eq!(
        in_function("return s->sise;"),
        ["sise: there is no field `sise` in this structure: is it `size`?"]
    );
    assert_eq!(
        in_function("return rnu(a, 1);"),
        ["rnu: `rnu` is not declared anywhere: is it `run`?"]
    );
    // Its header is known.
    let files = "// file: queue.h
void push(int a);
// file: b.c
#include \"queue.h\"
void b(void) { push(1); }
// file: a.c
#include <stdio.h>
void a(void) { push(2); }
// file: /usr/include/stdio.h
";
    let files = files.replace("// file: /usr/include/stdio.h\n", "");
    let found = ask(&format!(
        "// file: /usr/include/stdio.h\nint puts(const char *a);\n{files}"
    ));
    let [(_, one)] = &found[..] else {
        panic!("{found:?}");
    };
    assert_eq!(
        one.message,
        "`push` is not declared here: `queue.h` gives it"
    );
    let fix = one.fix.as_ref().unwrap();
    assert_eq!(fix.title, "include `queue.h`");
    assert!(fix.edits[0].1.contains("#include \"queue.h\"\n"), "{fix:?}");
}

/// The files that go with `a.c`, and what is said of it.
fn beside(files: &str, code: &str) -> Vec<String> {
    let found = ask(&format!("{files}\n// file: a.c\n{code}\n"));
    let found = found.into_iter().map(|(_, one)| {
        let fix = one.fix.map_or(String::new(), |fix| fix.edits[0].1.clone());
        format!("{} + {}", one.message, fix.trim())
    });
    found.collect()
}

#[test]
fn functions_without_their_header() {
    // The project has the function itself, in another file.
    let files = "// file: queue.h
void push(int a);
extern int count;
// file: queue.c
#include \"queue.h\"
void push(int a) { count += a; }
int count;
static void hide(void) { }
// file: b.c
#include \"queue.h\"
void b(void) { push(1); }";
    assert_eq!(
        beside(files, "void a(void) { push(2); }"),
        ["`push` is not declared here: `queue.h` gives it + #include \"queue.h\""]
    );
    assert_eq!(
        beside(files, "int a(void) { return count; }"),
        ["`count` is not declared here: `queue.h` gives it + #include \"queue.h\""]
    );
    for right in [
        "#include \"queue.h\"\nvoid a(void) { push(2); }",
        "void push(int);\nvoid a(void) { push(2); }",
        "void a(void) { extern void push(int); push(2); }",
        "void a(void (*push)(int)) { push(2); }",
    ] {
        assert_eq!(beside(files, right), [""; 0], "{right}");
    }
    // There can be two headers with this name.
    let two = files.replace("queue.h", "one/queue.h") + "\n// file: two/queue.h\nint two;";
    let code = |header: &str| format!("#include \"{header}\"\nvoid a(void) {{ push(2); }}");
    assert_eq!(beside(&two, &code("two/queue.h")).len(), 1);
    // What only an option includes changes nothing.
    let options = format!("{files}\n// file: more.h\n#ifdef MORE\n#include MORE\n#endif");
    let all = "void a(void) { push(count); push(count); }";
    let found = beside(&options, &format!("#include \"more.h\"\n{all}"));
    let found = found.iter().filter(|one| one.contains("is not declared"));
    assert_eq!(found.count(), 4);
    // Another file compiles without the header: something else gives it.
    let files = format!("{files}\n// file: c.c\nvoid c(void) {{ push(1); }}");
    assert_eq!(beside(&files, "void a(void) { push(2); }"), [""; 0]);
}

#[test]
fn functions_of_the_system_without_their_header() {
    let files = "// file: /usr/include/string.h
#include <bits/more.h>
long strlen(const char *text);
// file: /usr/include/bits/more.h
int strcoll(const char *one);
// file: /usr/include/stdbool.h
#define true 1
// file: b.c
#include <string.h>
#include <stdbool.h>
long b(void) { return strlen(\"b\") + strcoll(\"c\") + true; }";
    let code = |name: &str| format!("long a(void) {{ return {name}(\"a\"); }}");
    for name in ["strlen", "strcoll"] {
        assert_eq!(
            beside(files, &code(name)),
            [format!(
                "`{name}` is not declared here: `string.h` gives it + #include <string.h>"
            )]
        );
        let right = format!("#include <string.h>\n{}", code(name));
        assert_eq!(beside(files, &right), [""; 0]);
        // Nobody knows what is in this header.
        let unknown = format!("#include \"config.h\"\n{}", code(name));
        assert_eq!(beside(files, &unknown), [""; 0]);
        for condition in ["_WIN32", "HAVE_IT"] {
            let elsewhere = format!("#ifdef {condition}\n{}\n#endif", code(name));
            assert_eq!(beside(files, &elsewhere), [""; 0]);
        }
        let here = format!("#ifdef __GNUC__\n{}\n#endif", code(name));
        assert_eq!(beside(files, &here).len(), 1);
    }
    // A word of C23.
    assert_eq!(beside(files, "int a(void) { return true; }"), [""; 0]);
}

/// What another file does with the same name.
#[test]
fn names_that_are_also_somewhere_else() {
    let code = "int a(void) { return len; }";
    let wrong = ["`len` is not declared anywhere + "];
    for files in [
        // A parameter, a local variable, or the text of a macro.
        "// file: /usr/include/string.h\nlong strlen(const char *len);\n// file: b.c\n#include <string.h>",
        "// file: b.c\nint b(void) { int len = 1; return len; }",
        "// file: b.h\n#define END (len + 1)\n// file: b.c\n#include \"b.h\"",
    ] {
        assert_eq!(beside(files, code), wrong, "{files}");
    }
    // Something gives it to this one.
    let files = "// file: b.c\nint b(void) { return len; }";
    assert_eq!(beside(files, code), [""; 0]);
}

#[test]
fn names_that_a_macro_makes() {
    for code in [
        "#define GET(name) int tsd_##name##_get(void) { return 1; }\nGET(size)\nint a(void) { return tsd_size_get(); }",
        "#define LIST(ITEM) ITEM(E_ONE) ITEM(E_TWO)\n#define VALUE(a) a,\nenum e { LIST(VALUE) };\nint a(void) { return E_TWO; }",
    ] {
        assert_eq!(beside("", code), [""; 0], "{code}");
    }
    // Nothing says what these macros are.
    for code in [
        "int a(void) { IF_BIG(long long) int b = 0; return b; }",
        "int a(void) { IF_BIG(char *b;) return *b; }",
    ] {
        let found = beside("", code);
        assert!(!found.iter().any(|one| one.contains("`b`")), "{found:?}");
    }
    let other = "#define GET(name) int tsd_##name##_get(void);\nGET(size)\nint a(void) { return tsd_len_get(); }";
    assert_eq!(beside("", other).len(), 1);
}

/// What is said of the unknown names, when the file was opened with `old`.
fn since(old: &str, code: &str, gone: &str) -> Vec<String> {
    since_with("", old, code, gone)
}

fn since_with(others: &str, old: &str, code: &str, gone: &str) -> Vec<String> {
    let files = read(&format!("{others}\n// file: a.c\n{code}\n"));
    let last = files.last().unwrap();
    let found = World::new(&files).ask(|asked| {
        let before = Before {
            text: old.as_bytes(),
            is_gone: &|name| name == gone,
        };
        diagnostics_since(asked, "a.c", last.code.as_bytes(), Some(before))
    });
    let found = found.into_iter();
    let found = found.filter(|one| one.kind == DiagnosticKind::UnknownName);
    found.map(|one| last.code[one.range].to_owned()).collect()
}

#[test]
fn names_that_are_new() {
    let code = |inside: &str| format!("#include \"made.h\"\nint a(void) {{ {inside} }}");
    let old = code("return lib_open();");
    let look = |inside: &str| since(&old, &code(inside), "");
    // The header isn't there: it gives the names that the file already had.
    assert_eq!(look("return lib_open();"), [""; 0]);
    assert_eq!(look("return lib_open() + conter;"), ["conter"]);
    // It can give this one too.
    assert_eq!(look("return lib_open() + lib_close();"), [""; 0]);
    // Many mistakes at the same time.
    let many = look("lib_open(); return one + two + three + four + five + six;");
    assert_eq!(many.len(), 6);
    // Without its declaration.
    let declared = "int a(void) { int b = 1; return b; }";
    assert_eq!(since(declared, "int a(void) { return b; }", ""), ["b"]);
    let defined = "static int b;\nint a(void) { return b; }";
    assert_eq!(since(defined, "int a(void) { return b; }", ""), ["b"]);
    // Another file had it.
    assert_eq!(since(&old, &old, "lib_open"), ["lib_open"]);
    // Nothing is missing, so it was already a mistake when the file was opened.
    let used = "int a(void) { return b; }";
    assert_eq!(since(used, used, ""), ["b"]);
    // It is right without the header that declares the structure.
    let pointer = "int a(void) { struct d *b = 0; return b != 0; }";
    let others = "// file: d.h\nstruct d { int a; };\n// file: e.c\n#include \"d.h\"\nstruct d e;";
    assert_eq!(since_with(others, pointer, pointer, ""), [""; 0]);
}

/// Their function declares them, so a header that is missing changes nothing.
#[test]
fn variables_out_of_their_block() {
    let look = |code: &str| {
        let code = format!("#include \"made.h\"\nint a(int c) {{\n{code}\n}}");
        let found = beside("", &code).into_iter();
        let found = found.filter(|one| one.contains("not declared"));
        found.collect::<Vec<_>>()
    };
    let other = "`i` is not declared here: the one of line 3 is in another block + ";
    for code in [
        "for (int i = 0; i < c; i++) { c--; }\nreturn i;",
        "for (int i = 0; i < c; i++) c--;\nreturn i;",
        "if (c) { int i = 1; c = i; }\nreturn i;",
        "#ifdef A\n#endif\nreturn 0;\n{ int b = c; }\n",
    ] {
        let expected: &[&str] = if code.contains("return i") {
            &[other]
        } else {
            &[]
        };
        assert_eq!(look(code), expected, "{code}");
    }
    assert_eq!(
        look("i = 1;\nint i;\nreturn i;"),
        ["`i` is not declared yet: its declaration is at line 4 + "]
    );
    for right in [
        "int i; for (i = 0; i < c; i++) { int i = 2; c = i; } return i;",
        "#ifdef A\nint i;\n#else\nlong i;\n#endif\nreturn i;",
        "for (int i = 0; i < c; i++) for (int j = i; j; j--) c += i + j;\nreturn c;",
        "for (int i = 0; i < c; i++) if (c) { c--; } else { c = i; }\nreturn c;",
        "switch (c) { case 1:; int i = 2; c = i; break; case 2: i = 1; return i; }\nreturn c;",
    ] {
        assert_eq!(look(right), [""; 0], "{right}");
    }
}

#[test]
fn names_under_an_if() {
    let old = "#ifdef HAVE_POLL\n#include <none/poll.h>\n#endif\n";
    let look = |when: &str, name: &str| {
        let code = format!("{old}#{when}\nint a(void) {{ return {name}; }}\n#endif");
        since(old, &code, "")
    };
    assert_eq!(look("ifdef FAST", "conter"), ["conter"]);
    assert_eq!(look("ifndef FAST", "conter"), ["conter"]);
    // The header that is missing for the same reason can give it.
    assert_eq!(look("ifdef HAVE_POLL", "conter"), [""; 0]);
    assert_eq!(look("ifdef HAVE_CONTER", "conter"), [""; 0]);
    assert_eq!(look("ifdef _WIN32", "conter"), [""; 0]);
    assert_eq!(look("ifdef __other_system", "conter"), [""; 0]);
}

#[test]
fn names_in_a_header() {
    let look = |users: &str, code: &str| {
        let files = read(&format!("// file: a.h\n{code}\n{users}"));
        let text = &files[0].code;
        let found = World::new(&files).ask(|asked| {
            let before = Before {
                text: b"",
                is_gone: &|_| false,
            };
            diagnostics_since(asked, "a.h", text.as_bytes(), Some(before))
        });
        let found = found.into_iter();
        let found = found.filter(|one| one.kind == DiagnosticKind::UnknownName);
        found
            .map(|one| text[one.range].to_owned())
            .collect::<Vec<_>>()
    };
    let user = "// file: b.c\n#include \"a.h\"\nint b(void) { return a(); }";
    let code = "static inline int a(void) { return conter; }";
    assert_eq!(look(user, code), ["conter"]);
    // What includes it can give it.
    let gives = "// file: b.c\nstatic int conter;\n#include \"a.h\"";
    assert_eq!(look(gives, code), [""; 0]);
    let inside = "// file: b.c\nvoid b(void) {\nint conter;\n#include \"a.h\"\n}";
    assert_eq!(look(inside, code), [""; 0]);
    assert_eq!(look(user, "struct s { PRIVATE(size); };"), [""; 0]);
}

/// Nothing can see them from here.
#[test]
fn names_of_another_file() {
    let other = "// file: b.c\nstatic int hide(void) { return 1; }\nenum { ONE };\nint b(void) { return hide() + ONE; }";
    let old = "int a(void) { return 1; }";
    let look = |code: &str| since_with(other, old, code, "");
    assert_eq!(look("int a(void) { return hide(); }"), ["hide"]);
    assert_eq!(look("int a(void) { return ONE; }"), ["ONE"]);
    assert_eq!(look("int b(void);\nint a(void) { return b(); }"), [""; 0]);
    // Another file has it from somewhere else.
    let more = format!("{other}\n// file: c.c\nint c(void) {{ return ONE; }}");
    let found = since_with(&more, old, "int a(void) { return ONE; }", "");
    assert_eq!(found, [""; 0]);
}

/// A header that is missing on all the sides of an `#if`.
#[test]
fn headers_that_are_always_missing() {
    let code = |other: &str| {
        format!(
            "#ifdef NEW\n#include <one.h>\n#else\n{other}\n#endif\nint a(void) {{ return zz; }}"
        )
    };
    assert_eq!(beside("", &code("#include <two.h>")), [""; 0]);
    assert_eq!(beside("", &code("int b;")).len(), 1);
}

#[test]
fn includes() {
    let files = "// file: queue.h
void push(int a);
// file: b.c
#include \"queue.h\"
// file: a.c
#include \"quue.h\"
#include \"config.h\"
";
    let found = ask(files);
    let [(code, one)] = &found[..] else {
        panic!("{found:?}");
    };
    assert_eq!(
        (&**code, &*one.message),
        ("quue.h", "`quue.h` is not found: is it `queue.h`?")
    );
    assert_eq!(
        one.fix.as_ref().unwrap().edits,
        [(one.range.clone(), "queue.h".into())]
    );
}

const HEADERS: &str = "// file: a.h
#ifndef A_H
#define A_H
void a(void);
#endif
// file: b.h
#ifndef B_H
#define B_H
void b(void);
#endif
// file: main.c
";

/// What compiles, and does nothing.
#[test]
fn useless() {
    let nothing = [] as [&str; 0];
    let wrong = |code: &str| wrong(&format!("{HEADERS}{code}"));
    assert_eq!(wrong("#include \"a.h\"\nvoid f(void) { a(); }\n"), nothing);
    assert_eq!(
        wrong("#include \"a.h\"\n#include \"b.h\" // b\nvoid f(void) { a(); }\n"),
        ["#include \"b.h\": nothing needs `b.h` here"]
    );
    assert_eq!(
        wrong("#include \"a.h\"\n#include \"a.h\"\nvoid f(void) { a(); }\n"),
        ["#include \"a.h\": `a.h` is already included"]
    );
    // It can be for another build.
    let code = "#include \"b.h\"\nvoid f(void) {\n#ifdef FAST\n    b();\n#endif\n}\n";
    assert_eq!(wrong(code), nothing);
    let found = ask(&format!(
        "{HEADERS}#include \"b.h\"\nint f(void) {{ return 1; }}\n"
    ));
    let fix = found[0].1.fix.as_ref().unwrap();
    assert_eq!(fix.edits, [(0..15, String::new())]);
    // Functions.
    assert_eq!(
        wrong("static void g(void) { }\nstatic void h(void) { }\nvoid f(void) { h(); }\n"),
        ["g: nothing uses `g`, in any build"]
    );
    for used in [
        "#ifdef FAST\nvoid f(void) { g(); }\n#endif\n",
        "#define module_init(a) int a##_there;\nmodule_init(g);\n",
        "#define CALL() g()\nvoid f(void) { CALL(); }\n",
    ] {
        let code = format!("static void g(void) {{ }}\n{used}");
        assert_eq!(wrong(&code), nothing, "{used}");
    }
    // The sides of an `#if`.
    let sides = "#ifndef A\nint a;\n#endif\n#if 0\nint b;\n#endif\n#ifdef B\nint c;\n#endif\n";
    assert_eq!(
        wrong(&format!("#ifdef A\n{sides}#endif\n")),
        ["#ifndef A: this is never compiled: it is inside `defined(A)`"]
    );
}

/// The files that include the header count on it too.
#[test]
fn useless_in_a_header() {
    let wrong = |user: &str, more: &str| {
        let user = format!("// file: user.c\n#include \"c.h\"\n{user}\n");
        let own = format!(
            "// file: c.h\n#ifndef C_H\n#define C_H\n#include \"a.h\"\n#include \"b.h\"\n{more}void c(void);\n#endif\n"
        );
        let headers = HEADERS.replace("// file: main.c\n", "");
        wrong(&format!("{headers}{user}{own}"))
    };
    let (a, b) = (
        "#include \"a.h\": nothing needs `a.h` here",
        "#include \"b.h\": nothing needs `b.h` here",
    );
    assert_eq!(wrong("void f(void) { c(); }", ""), [a, b]);
    assert_eq!(wrong("void f(void) { a(); }", ""), [b]);
    // Another build.
    assert_eq!(
        wrong("void f(void) {\n#ifdef X\n    b();\n#endif\n}", ""),
        [a]
    );
    // The user has it by itself.
    assert_eq!(wrong("#include \"a.h\"\nvoid f(void) { a(); }", ""), [a, b]);
    // After a mistake, nothing is sure.
    let found = wrong("", "int x = ;\n");
    assert_eq!(found.len(), 3, "{found:?}");
}

/// What a header brings from outside the project can be used by the files that include it.
#[test]
fn useful_for_the_system() {
    let wrong = |user: &str| {
        wrong(&format!(
            "// file: z.h\n#ifndef Z_H\n#define Z_H\n#include <zlib.h>\nvoid z(void);\n#endif\n// file: user.c\n#include \"c.h\"\n{user}\n// file: c.h\n#ifndef C_H\n#define C_H\n#include \"z.h\"\nvoid c(void);\n#endif\n"
        ))
    };
    assert_eq!(wrong("void f(void) { inflate(); }"), [""; 0]);
}

#[test]
fn guard_that_protects_nothing() {
    let code = "#ifndef QUEUE_H\n#define QUEU_H\nvoid a(void);\n#endif\n";
    let found = ask(&format!("// file: queue.h\n{code}"));
    let [(code, one)] = &found[..] else {
        panic!("{found:?}");
    };
    assert_eq!(code, "#ifndef QUEUE_H");
    assert_eq!(
        one.message,
        "`QUEUE_H` is never defined: this doesn't protect the header"
    );
    assert_eq!(
        one.fix.as_ref().unwrap().edits,
        [(24..30, "QUEUE_H".into())]
    );
    let code = "// file: a.h\n#ifndef A_H\n#define A_H\nvoid a(void);\n#endif\n";
    assert_eq!(wrong(code), [] as [&str; 0]);
}

/// `[[...]]` is what nothing uses. Gives the text of the file once all the repairs are done.
#[track_caller]
fn without_unused(code: &str) -> String {
    let files = read(&format!(
        "// file: a.h\n#define USE(a) use(a, hidden)\n#define CHECK(a) if (a) goto cleanup\nint use(int, ...);\n// file: a.c\n#include \"a.h\"\n{code}\n"
    ));
    let file = &files[1];
    let found = World::new(&files).ask(|asked| diagnostics(asked, "a.c", file.code.as_bytes()));
    let found: Vec<_> = found
        .into_iter()
        .filter(|one| one.kind == DiagnosticKind::Unused)
        .collect();
    let words: Vec<_> = found.iter().map(|one| one.range.clone()).collect();
    assert_eq!(words, file.expected, "{found:?}");
    let mut text = file.code.clone();
    for one in found.iter().rev() {
        for (range, new) in one.fix.iter().flat_map(|fix| &fix.edits) {
            text.replace_range(range.clone(), new);
        }
    }
    text["#include \"a.h\"\n".len()..].trim_end().to_owned()
}

#[test]
fn unused_variables() {
    let left = without_unused(
        "void f(int a) {\n  int [[b]];\n  int c = 1, [[d]] = 2, e;\n  char *[[g]], *h;\n  use(c, e, h);\n}",
    );
    assert_eq!(
        left,
        "void f(int a) {\n  int c = 1, e;\n  char *h;\n  use(c, e, h);\n}"
    );
    assert_eq!(
        without_unused("void f(void) {\n  int [[unused]];\n}"),
        "void f(void) {\n}"
    );
    // The call stays.
    let code = "void f(void) {\n  int [[b]] = use(1);\n}";
    assert_eq!(
        without_unused(code),
        code.replace("[[", "").replace("]]", "")
    );
    let left = without_unused("int f(void) {\n  int a = 1;\n[[end]]:\n  return a;\n}");
    assert_eq!(left, "int f(void) {\n  int a = 1;\n  return a;\n}");
}

#[test]
fn variables_that_something_uses() {
    for code in [
        "void f(int a) { int hidden = 1; USE(1); }",
        "void f(void) { int a;\n#ifdef FAST\n a = 1;\n#endif\n}",
        "void f(void) { int a __attribute__((unused)); (void)0; }",
        "void f(void) { enum { A, B }; struct s { int x; }; typedef int t; int g(void); extern int h; }",
        "void f(void (*g)(int b)) { asm(\"%0\" : : \"r\"(1) : : out); out: ; }",
        "void f(void) { int a; use(sizeof(a)); { int b; for (int i = 0; b = i; ) ; } }",
        "#define G(x) int x\nvoid f(void) { G(a); }",
        "int f(a) int a; { return 1; }",
        "typedef struct a a; a *get(void); void f(void) { a *(*g)(b *); g = (a *(*)(b *))get(); }",
        "#define av_unused __attribute__((unused))\nvoid f(void) { int a av_unused; }",
        "void f(int a) { CHECK(a); cleanup: ; }",
        "void f(int a) { ASSERT_THAT(a); end: ; }",
        "void f(int a) { VerifyOrExit(a); end: ; }",
        "void f(int a) { int ret; ASSERT_THAT(a); }",
        "#define SHOW(a) use(1, k_##a)\nvoid f(void) { int k_size; SHOW(size); }",
        "#define SHOW(a) use(a, first)\nvoid f(void) { int first; SHOW(1); }",
        "void f(int a) { USE({ b = { audio: true }; }); }",
    ] {
        without_unused(code);
    }
}

/// The code with the repair that is offered, when there is one.
fn repaired(code: &str) -> Option<String> {
    let files = read(&format!(
        "// file: a.h\nstruct item {{ int size; int count; }};\ntypedef struct item item_t;\nint compute(int a);\nint uart1(void);\nenum {{ SMALL_ONE, LARGE_ONE }};\n// file: a.c\n#include \"a.h\"\n{code}\n"
    ));
    let file = &files[1];
    let found = World::new(&files).ask(|asked| diagnostics(asked, "a.c", file.code.as_bytes()));
    let mut fixes = found.into_iter().filter_map(|one| one.fix);
    let fix = fixes.find(|fix| !fix.title.starts_with("remove"))?;
    let mut text = file.code.clone();
    for (range, new) in fix.edits {
        text.replace_range(range, &new);
    }
    Some(text["#include \"a.h\"\n".len()..].trim_end().to_owned())
}

#[test]
fn repairs() {
    for (code, wrong, right) in [
        ("int f(int counter) { return @; }", "conter", "counter"),
        ("int f(void) { return @(1); }", "comptue", "compute"),
        ("int f(struct item *i) { return i->@; }", "cuont", "count"),
        ("int f(void) { return @; }", "SMAL_ONE", "SMALL_ONE"),
        ("int f(int a) { @ (a) a = 0; return a; }", "whlie", "while"),
        ("int f(struct @ *i) { return 1; }", "itme", "item"),
        ("int f(int a) { a = 1@\n  return a; }", "", ";"),
    ] {
        let found = repaired(&code.replace('@', wrong));
        assert_eq!(found, Some(code.replace('@', right)), "{code}");
    }
    // Not everything is known here: only a local name is sure enough.
    let unknown = |code: &str| repaired(&format!("#include <none.h>\n{code}"));
    let found = unknown("int f(int counter) { return conter; }").unwrap();
    assert!(found.ends_with("return counter; }"), "{found}");
    assert_eq!(unknown("int f(void) { return comptue(1); }"), None);
    // Another number is another thing, and two names are as good.
    assert_eq!(repaired("int f(void) { return uart2(); }"), None);
    assert_eq!(repaired("int f(int cat, int car) { return cab; }"), None);
    assert_eq!(repaired("int f(void) { return zz; }"), None);
}

/// The names that macros make are all looked for at once, and each one has its own answer.
#[test]
fn names_that_macros_make() {
    let code = "// file: made.h
#define GET(name) int get_##name(void)
#define FLAG(name) FLAG_##name##_ON
GET(size);
GET(count);
// WIDE is only written here.
// file: a.c
#include \"made.h\"
int f(void) { return get_size() + get_count() + FLAG_WIDE_ON + get_siez() + FLAG_TALL_ON; }
";
    let found = about(code);
    let unknown: Vec<&str> = found
        .iter()
        .filter_map(|one| one.split(':').next())
        .collect();
    assert_eq!(unknown, ["get_siez", "FLAG_TALL_ON"], "{found:?}");
}
