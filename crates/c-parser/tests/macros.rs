use c_parser::{CFile, DeclarationKind, Macros, ProblemKind, Source, Token};

/// Reads the first file with the macros of the others: each one is a path and its code. A header
/// is there twice.
fn with_file<T>(files: &[(&str, &str)], look: impl Fn(&Source, &CFile) -> T) -> T {
    let mut macros = Macros::default();
    for (path, code) in &files[1..] {
        // Joined one by one, as when several threads read them.
        let mut found = Macros::default();
        found.add(path, &Source::new(code.as_bytes()));
        macros.join(found);
    }
    let source = Source::new(files[0].1.as_bytes());
    look(&source, &CFile::read_with(&source, files[0].0, &macros))
}

/// Such as `function f` or `variable a declared at 2:5`, with the full name when a macro makes it.
fn declarations(files: &[(&str, &str)]) -> Vec<String> {
    with_file(files, |source, file| {
        let describe = |declaration: &c_parser::Declaration| {
            let name = name(source, &declaration.name?, declaration.full_name.as_deref());
            let is_macro = declaration.kind == DeclarationKind::MacroUse;
            let declared = if declaration.defined || is_macro {
                ""
            } else {
                " declared"
            };
            let kind = format!("{:?}", declaration.kind).to_lowercase();
            Some(format!("{kind} {name}{declared}"))
        };
        file.declarations.list.iter().filter_map(describe).collect()
    })
}

/// Such as `call f`.
fn uses(files: &[(&str, &str)]) -> Vec<String> {
    with_file(files, |source, file| {
        let describe = |used: &c_parser::Use| {
            let name = name(source, &used.name, used.full_name.as_deref());
            format!("{:?} {name}", used.kind).to_lowercase()
        };
        file.uses.list.iter().map(describe).collect()
    })
}

fn problems(files: &[(&str, &str)]) -> Vec<(ProblemKind, usize)> {
    with_file(files, |source, file| {
        let problems = file.declarations.problems.iter().chain(&file.uses.problems);
        let line = |offset| source.position(offset).line;
        problems
            .map(|problem| (problem.kind, line(problem.offset)))
            .collect()
    })
}

fn name(source: &Source, name: &Token, full: Option<&str>) -> String {
    full.map_or_else(
        || String::from_utf8_lossy(&source.text(name)).into_owned(),
        |full| full.to_owned(),
    )
}

#[track_caller]
fn check(code: &str, expected: &[&str]) {
    assert_eq!(declarations(&[("a.c", code)]), expected, "{code}");
}

/// Checks what the code of a function uses.
#[track_caller]
fn check_uses(macros: &str, body: &str, expected: &[&str]) {
    let code = format!("{macros}\nvoid f(void) {{ {body} }}");
    assert_eq!(uses(&[("a.c", &code)]), expected, "{code}");
}

const SYSCALL: &str = "\
#define __MAP0(m, ...)
#define __MAP1(m, t, a, ...) m(t, a)
#define __MAP2(m, t, a, ...) m(t, a), __MAP1(m, __VA_ARGS__)
#define __MAP(n, ...) __MAP##n(__VA_ARGS__)
#define __DECL(t, a) t a
#define SYSCALL_DEFINE2(name, ...) SYSCALL_DEFINEx(2, _##name, __VA_ARGS__)
#define SYSCALL_DEFINEx(x, name, ...) \\
\tlong sys##name(__MAP(x, __DECL, __VA_ARGS__)); \\
\tstatic long do_sys##name(__MAP(x, __DECL, __VA_ARGS__))
";

#[test]
fn function_with_a_name_made_by_a_macro() {
    let code =
        "SYSCALL_DEFINE2(open, char *, path, int, flags)\n{\n\treturn walk(path, flags, a);\n}\n";
    let code = format!("{SYSCALL}{code}");
    let files = [("a.c", code.as_str())];
    assert_eq!(
        declarations(&files),
        ["function do_sys_open", "function sys_open declared"]
    );
    // The parameters are not global names.
    assert_eq!(
        uses(&files),
        ["call syscall_define2", "call walk", "value a"]
    );
    with_file(&files, |source, file| {
        let found = file.declarations.list.first().unwrap();
        assert!(found.is_static);
        let place = |offset| {
            let position = source.position(offset);
            (position.line, position.column)
        };
        assert_eq!(place(found.offset()), (10, 17));
        assert_eq!(place(found.range.start), (10, 1));
        assert_eq!(place(found.body.as_ref().unwrap().start), (11, 1));
        assert_eq!(place(found.range.end - 1), (13, 1));
    });
}

#[test]
fn variables_and_types() {
    check(
        "#define DEFINE_LOCK(a) struct lock a = { 0 }\nstatic DEFINE_LOCK(b);",
        &["variable b"],
    );
    check(
        "#define STRUCT(a) struct a\nSTRUCT(b) { int c; };",
        &["struct b"],
    );
    check(
        "#define LIST(t) typedef struct { t *first; } t##_list\nLIST(foo);",
        &["typedef foo_list"],
    );
    // Nothing is declared.
    check("#define LICENSE(a)\nLICENSE(b);", &["macrouse LICENSE"]);
    check(
        "int f(void);\n#define EXPORT(a) extern typeof(a) a\nEXPORT(f);\nEXPORT(g);",
        &[
            "function f declared",
            "function f declared",
            "macrouse EXPORT",
        ],
    );
}

#[test]
fn words_that_are_macros() {
    check(
        "#define __init __attribute__((cold))\n#define PACKED\nstatic int __init f(void) { }\nstruct PACKED a { int b; };",
        &["function f", "struct a"],
    );
    check("#define API extern\nAPI int a;", &["variable a declared"]);
    let casts = "#define FORCE\ntypedef int t;";
    check_uses(
        casts,
        "a = (FORCE t)(b);",
        &["value a", "macro force", "type t", "value b"],
    );
}

#[test]
fn syntax() {
    check_uses(
        "#define for_each(p, l) for (p = first(l); p; p = p->next)",
        "for_each(a, b) g(a);",
        &["call for_each", "value a", "value b", "call g", "value a"],
    );
    check_uses(
        "#define BEGIN {\n#define END }",
        "if (a) BEGIN g(); END",
        &["value a", "macro begin", "call g", "macro end"],
    );
    // A local variable declared by a macro.
    check_uses(
        "#define LOCAL(a) int a = 0",
        "LOCAL(b); b++; g(b);",
        &["call local", "call g"],
    );
}

#[test]
fn arguments() {
    let list = "#define offsetof(t, m) __builtin_offsetof(t, m)
#define container_of(p, t, m) ((t *)((char *)(p) - offsetof(t, m)))
#define NEW(t) ((t *)alloc(sizeof(t)))
#define CALL(f, a) f(a)
#define STR(a) #a";
    // A type, and the name of a field.
    check_uses(
        list,
        "x = container_of(a, struct b, c);",
        &["value x", "call container_of", "value a", "struct b"],
    );
    check_uses(list, "x = NEW(foo);", &["value x", "call new", "type foo"]);
    check_uses(list, "CALL(g, a);", &["call call", "call g", "value a"]);
    check_uses(list, "g(STR(a));", &["call g", "call str"]);
}

#[test]
fn several_definitions() {
    let code = "\
#ifdef A
#define DEFINE(a) int a##_one(void)
#else
#define DEFINE(a) int a##_two(void)
#endif
DEFINE(f) { }
";
    let files = [("a.c", code)];
    assert_eq!(declarations(&files), ["function f_one", "function f_two"]);
    // Which definition was used is not a condition of the file.
    with_file(&files, |_, file| {
        for found in &file.declarations.list {
            assert_eq!(found.condition.to_string(), "always");
        }
    });
    // Another name for a macro.
    check(
        "#define A(a) int a;\n#define N(a)\n#ifdef X\n#define B A\n#else\n#define B N\n#endif\nB(c)",
        &["variable c"],
    );
}

/// `DEFINE(a, int)` alone looks like a function named `DEFINE`.
#[test]
fn macro_that_looks_like_a_function() {
    let header = (
        "a.h",
        "#define DEFINE(a, t) t get_##a(t b)\n#define NAME(a) name_##a\n",
    );
    let code =
        "#include <a.h>\nDEFINE(one, int) { }\nint NAME(two)(void) { }\nDEFINE(three, int *) { }\n";
    assert_eq!(
        declarations(&[("a.c", code), header]),
        [
            "function get_one",
            "function name_two",
            "function get_three"
        ]
    );
}

/// Under the other condition, it is the function of the header.
#[test]
fn macro_or_function() {
    let header = ("a.h", "int f(int a, int b);\n");
    let code =
        "#include <a.h>\n#ifdef A\n#define f(a, b) 0\n#endif\nint g(void) { return f(x, y); }\n";
    assert_eq!(
        uses(&[("a.c", code), header]),
        ["call f", "value x", "value y"]
    );
}

#[test]
fn definition_at_this_place() {
    check(
        "#define D(a) int a\nD(b);\n#undef D\n#define D(a) typedef int a\nD(c);\n#undef D\nD(d);",
        &["variable b", "typedef c", "macrouse D"],
    );
}

#[test]
fn definitions_in_headers() {
    // The two headers define the same name: only one is included.
    let one = ("one/lock.h", "#define DEFINE(a) int a\n");
    let two = ("two/lock.h", "#define DEFINE(a) int a##_two\n");
    let user = ("include/user.h", "#include \"../one/lock.h\"\n");
    let read = |code| declarations(&[("src/a.c", code), one, two, user]);
    assert_eq!(read("#include <one/lock.h>\nDEFINE(b);"), ["variable b"]);
    assert_eq!(
        read("#include <two/lock.h>\nDEFINE(b);"),
        ["variable b_two"]
    );
    assert_eq!(read("#include <user.h>\nDEFINE(b);"), ["variable b"]);
    // Nothing says which one it is.
    assert_eq!(read("DEFINE(b);"), ["variable b", "variable b_two"]);
    // The closest one.
    let close = declarations(&[("two/a.c", "#include <lock.h>\nDEFINE(b);"), one, two]);
    assert_eq!(close, ["variable b_two"]);
}

#[test]
fn definition_for_the_included_files() {
    let list = ("colors.h", "COLOR(red)\n");
    let user = (
        "paint.h",
        "#define COLOR(a) int a##_color;\n#include \"colors.h\"\n#undef COLOR\n",
    );
    assert_eq!(declarations(&[list, list, user]), ["variable red_color"]);
    // It is removed at the end of the header.
    let after = ("a.c", "#include \"paint.h\"\nCOLOR(red)\n");
    assert_eq!(declarations(&[after, user]), ["macrouse COLOR"]);
}

#[test]
fn default_definition() {
    let common = (
        "common.h",
        "#include <arch.h>\n#ifndef WRAP\n#define WRAP(a) int a\n#endif\n#define DEFINE(a) WRAP(a)\n",
    );
    let arch = ("arch.h", "#define WRAP(a) int arch_##a\n");
    let file = ("a.c", "#include <common.h>\nDEFINE(b);");
    assert_eq!(
        declarations(&[file, common, arch]),
        ["variable b", "variable arch_b"]
    );
}

#[test]
fn inside_definitions() {
    let code = "#define A(a) g(a, B, sizeof(struct s))\n";
    with_file(&[("a.c", code)], |source, file| {
        let used = file.uses.in_macros.iter();
        let used: Vec<_> = used
            .map(|used| format!("{:?} {}", used.kind, name(source, &used.name, None)))
            .collect();
        assert_eq!(used, ["Call g", "Value B", "Struct s"]);
    });
}

#[test]
fn reported() {
    let header = ("a.h", "#define BAD(a) }}} a\n");
    let read = |code| problems(&[("a.c", code), header]);
    // The rest of the file is still read.
    let code = "\nBAD(b);\nint c;";
    assert_eq!(read(code), [(ProblemKind::MacroNotUnderstood, 2)]);
    let found = declarations(&[("a.c", code), header]);
    assert_eq!(found, ["macrouse BAD", "variable c"]);

    assert_eq!(read("UNKNOWN(b);"), [(ProblemKind::UnknownMacro, 1)]);
    // Without the project, nobody can know.
    assert_eq!(problems(&[("a.c", "UNKNOWN(b);")]), []);
}

#[test]
fn macros_that_never_end() {
    check(
        "#define A(a) A(a)\n#define B C\n#define C B\nint B;\nA(b);",
        &["variable B", "macrouse A"],
    );
    // Each one doubles the length.
    let mut code = String::from("#define M0(a) int a;\n");
    for level in 1..40 {
        code += &format!("#define M{level}(a) M{0}(a##x) M{0}(a##y)\n", level - 1);
    }
    code += "M39(b)";
    assert_eq!(
        problems(&[("a.c", &code)]),
        [(ProblemKind::MacroNotUnderstood, 41)]
    );
}
