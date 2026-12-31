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

#[test]
fn an_argument_of_a_macro_with_several_stages() {
    // Like `TRACE_EVENT` in Linux: `TEXT` has a definition for each stage.
    let event =
        "#define EVENT(name, args, text) struct s_##name { text }; void f_##name(args) { text }";
    let main = "#include \"event.h\"\n#include \"one.h\"\n#include \"two.h\"\n\
                EVENT(send, ARGS(struct device *dev, int n), TEXT(id, dev->name, n, other))";
    let files = [
        ("a.c", main),
        ("event.h", event),
        (
            "one.h",
            "#define ARGS(a...) a\n#undef TEXT\n#define TEXT(item, from, a, b) char *item;",
        ),
        (
            "two.h",
            "#undef TEXT\n#define TEXT(item, from, a, b) copy(from, a, b);",
        ),
    ];
    let found = uses(&files);
    assert!(found.contains(&"value other".into()), "{found:?}");
    assert!(found.contains(&"struct device".into()), "{found:?}");
    // `dev` and `n` are the arguments of `f_send`.
    let is_argument = |used: &String| used.ends_with(" dev") || used.ends_with(" n");
    assert!(!found.iter().any(is_argument), "{found:?}");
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

/// The weak functions, and those that are another name, such as `a weak = b`.
fn attributes(files: &[(&str, &str)]) -> Vec<String> {
    with_file(files, |source, file| {
        let describe = |declaration: &c_parser::Declaration| {
            let name = name(source, &declaration.name?, declaration.full_name.as_deref());
            let weak = if declaration.is_weak { " weak" } else { "" };
            let alias = declaration.alias.as_ref();
            let alias = alias.map_or(String::new(), |alias| format!(" = {alias}"));
            Some(format!("{name}{weak}{alias}"))
        };
        file.declarations.list.iter().filter_map(describe).collect()
    })
}

#[test]
fn weak_functions_and_aliases() {
    let macros = (
        "attributes.h",
        r#"
        #define __weak __attribute__((__weak__))
        #define API __attribute__((visibility("default")))
        #define API_WEAK API __weak
        #define ALIAS(name) __attribute__((used, alias(#name)))
        #define DEFAULT __attribute__((weak, alias("handler")))
        #define TEXT(a) #a
        #define CALL(name) long sys_##name(void) __attribute__((alias(TEXT(__se_##name))))
        "#,
    );
    let check = |code: &str, expected: &str| {
        let code = format!("#include \"attributes.h\"\n{code}");
        assert_eq!(attributes(&[("a.c", &code), macros]), [expected], "{code}");
    };
    check("void a(void) { }", "a");
    check("__weak void a(void) { }", "a weak");
    check("int __weak a(void);", "a weak");
    check("API_WEAK int a(void) { return 0; }", "a weak");
    check("int a(void) ALIAS(b);", "a = b");
    check("int a(void) __weak ALIAS(b);", "a weak = b");
    check("void a(void) DEFAULT;", "a weak = handler");
    check("extern int a ALIAS(b);", "a = b");
    check("CALL(read);", "sys_read = __se_read");
    check("int a(void) { return weak + alias; }", "a");
}

#[test]
fn weak_in_only_one_definition() {
    let code = "
        #ifdef A
        #define DEFINE(name) __attribute__((weak)) int name = 1
        #else
        #define DEFINE(name) int name = 1
        #endif
        DEFINE(a);";
    assert_eq!(attributes(&[("a.c", code)]), ["a"]);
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
    check_inside(code, &["Call g", "Value B", "Struct s"]);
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

/// What the definitions use, not what the code uses.
#[track_caller]
fn check_inside(code: &str, expected: &[&str]) {
    let used: Vec<String> = with_file(&[("a.c", code)], |source, file| {
        let used = file.uses.in_macros.iter();
        used.map(|used| format!("{:?} {}", used.kind, name(source, &used.name, None)))
            .collect()
    });
    assert_eq!(used, expected, "{code}");
}

#[test]
fn parameters_inside_definitions() {
    check_inside("#define DECL(t, n) t n = init_##n\n", &[]);
    check_inside("#define DECL(t, n) struct t n = { .n = g }\n", &["Value g"]);
    check_inside("#define CALL(a, op) (a)->op(b)\n", &["Value b"]);
    check_inside("#define NEW(t) (t *)g(sizeof(t))\n", &["Call g"]);
    check_inside("#define F(n) BANK_##n * SIZE", &["Value SIZE"]);
    check_inside("#define F(n) foo_##n *a = b", &["Value b"]);
    check_inside("#define FAST inline\n#define FULL const\n", &[]);
    check_inside(
        "#define F(n) n##32##_get(a) + SIZE",
        &["Value a", "Value SIZE"],
    );
}

#[test]
fn function_inside_a_definition() {
    check_inside(
        "#define DEF(name) int do_##name(int a) { return helper(a); }\n",
        &["Call helper"],
    );
    check_inside(
        "#define DEF(attribute, name, t) \\\nattribute void \\\nname ## _do(t *a) { g(a); } \\\nstatic int x##name(t b) { h(b); }\n",
        &["Call g", "Call h"],
    );
    check_inside(
        "#define DEF(name) WHEN(static int name(int a) { g(a); } int b##name(int c) { h(c); })\n",
        &["Call WHEN", "Call g", "Call h"],
    );
}

#[test]
fn definition_removed_under_a_condition() {
    let define = "#define A(x) int x(void) { return helper(); }\n";
    let remove = "#ifdef X\n#undef A\n#endif\n";
    check(&format!("{define}{remove}A(foo)"), &["function foo"]);
    let read = |header: &str, code: &str| {
        let header = ("a.h", header);
        declarations(&[("a.c", &format!("#include <a.h>\n{code}")), header])
    };
    let both = format!("{define}{remove}");
    assert_eq!(read(&both, "A(foo)"), ["function foo"]);
    assert_eq!(read(define, &format!("{remove}A(foo)")), ["function foo"]);
    assert_eq!(read(define, "#undef A\nA(foo)"), ["macrouse A"]);
}

#[test]
fn definitions_of_another_program() {
    // Nothing says that `a.c` sees the macros of `other/b.h`: they are tried, and forgotten when
    // they can't be right, without losing the others.
    let other = "#define VOID x =\n#define error(a) { g(a); continue; }\n";
    let own = "#define IF if (\n#define THEN ) {\n#define FI ; }\n";
    let code = "#include \"own.h\"\nVOID f(a) int a; { IF a THEN h(a) FI }\nerror(a) { }\nint b;";
    let files = [("a/a.c", code), ("a/own.h", own), ("other/b.h", other)];
    assert_eq!(
        declarations(&files),
        ["function f", "function error", "variable b"]
    );
    assert_eq!(problems(&files), []);
    assert!(uses(&files).contains(&"call h".to_owned()));
}

#[test]
fn macros_made_of_one_symbol() {
    check(
        "#define BEGIN {\n#define END }\nvoid f(void) BEGIN g(); END\nint a;",
        &["function f", "variable a"],
    );
    check_uses(
        "#define BEGIN {\n#define END }\n#define AND &&",
        "if (a AND b) BEGIN g(); END",
        &[
            "value a",
            "macro and",
            "value b",
            "macro begin",
            "call g",
            "macro end",
        ],
    );
    // Nothing of the file is after it, but it closes something.
    check(
        "#define START(op) int do_##op(int a) { switch (a) {\n#define END } return 1; }\n\
         #define ONE(op) START(op) case 1: g(a); break; END\nONE(add);",
        &["function do_add"],
    );
}

#[test]
fn attribute_before_a_type() {
    check_uses(
        "#define VECTOR(n, type) __attribute__((vector_size(n))) type",
        "VECTOR(8, short) a = { b }; a = a + 1;",
        &["call vector", "value b"],
    );
    let header = "#define __aligned_u64 __u64 __attribute__((aligned(8)))\n";
    let code = "struct a { __aligned_u64 b; };";
    assert_eq!(
        uses(&[("a.c", code), ("b.h", header)]),
        ["type __aligned_u64"]
    );
    // The argument can be anything.
    check(
        "#ifdef A\n#define ALIGN(a) a __attribute__((aligned(8)))\n#else\n#define ALIGN(a) a\n\
         #endif\nALIGN(static char b[4]);",
        &["variable b"],
    );
    check_uses(
        "#define UNUSED(x) x __attribute__((unused))",
        "int UNUSED(k) = 1; k = 2; h(k);",
        &["call unused", "call h"],
    );
}

/// Each level gives its argument to another macro: looking for what is in it again at each place would double the work each time.
#[test]
fn argument_inside_many_macros() {
    let mut header =
        String::from("#define SKIP(n, ...) __VA_ARGS__\n#define L0(...) SKIP(0, __VA_ARGS__)\n");
    for level in 1..=30 {
        let inside = level - 1;
        header += &format!("#define L{level}(...) SKIP(0, L{inside}(__VA_ARGS__))\n");
    }
    header += "#define MAKE(name, ...) int name(void) { return max(L30(__VA_ARGS__)); }\n";
    let code = "#include \"a.h\"\nMAKE(first, a, b)\nint after(void) { return first(); }\n";
    let files = [("a.c", code), ("a.h", &header)];
    assert_eq!(declarations(&files), ["function first", "function after"]);
    assert_eq!(
        uses(&files),
        ["call make", "value a", "value b", "call first"]
    );
    assert_eq!(problems(&files), []);
}

/// In C, a macro that gives several arguments is replaced before `...` takes them.
#[test]
fn list_given_to_a_variadic_macro() {
    let header = "#define LIST(...) __VA_ARGS__\n#define PAIR one, two\n\
        #define COUNT(a, b, c, n, ...) n\n#define CAT(a, b) CAT_(a, b)\n#define CAT_(a, b) a##b\n\
        #define EACH_1(f, x) f(x)\n\
        #define EACH_2(f, x, ...) f(x) EACH_1(f, __VA_ARGS__)\n\
        #define EACH_3(f, x, ...) f(x) EACH_2(f, __VA_ARGS__)\n\
        #define EACH(f, ...) CAT(EACH_, COUNT(__VA_ARGS__, 3, 2, 1))(f, __VA_ARGS__)\n\
        #define MAKE(name) int name(void) { return 0; }\n";
    let found = |code: &str| declarations(&[("a.c", code), ("a.h", header)]);
    let include = "#include \"a.h\"\n";
    let both = ["function one", "function two"];
    assert_eq!(found(&format!("{include}EACH(MAKE, one, two)\n")), both);
    assert_eq!(
        found(&format!("{include}EACH(MAKE, LIST(one, two))\n")),
        both
    );
    let all = ["function zero", "function one", "function two"];
    let code = format!("{include}EACH(MAKE, zero, LIST(one, two))\n");
    assert_eq!(found(&code), all);
    // Their names are only in the header.
    let code = format!("{include}EACH(MAKE, PAIR)\n");
    let uses = uses(&[("a.c", &code), ("a.h", header)]);
    assert!(uses.contains(&"macro pair".into()), "{uses:?}");
}

/// A list between braces is only one thing.
#[test]
fn braces_given_to_a_variadic_macro() {
    let header = "#define ITEM(a) { .first = a, .second = 1 }\n\
        #define TABLE(name, ...) const struct item name[] = { __VA_ARGS__ }\n";
    let code = "#include \"a.h\"\nTABLE(table, ITEM(one), ITEM(two));\n";
    let uses = uses(&[("a.c", code), ("a.h", header)]);
    assert_eq!(
        uses,
        [
            "call table",
            "call item",
            "value one",
            "call item",
            "value two"
        ]
    );
}

/// What takes a long time is kept, until a header says something else.
#[test]
fn header_that_changes_after_a_long_file() {
    let header = |start: &str| {
        let mut header = String::from(
            "#define SKIP(n, ...) __VA_ARGS__\n#define L0(...) SKIP(0, __VA_ARGS__)\n",
        );
        for level in 1..=20 {
            let inside = level - 1;
            header += &format!("#define L{level}(...) SKIP(0, L{inside}(__VA_ARGS__))\n");
        }
        header
            + &format!("#define MAKE(name) int {start}##name(void) {{ return max(L20(0, 1)); }}\n")
    };
    let calls: String = (0..300).map(|n| format!("MAKE(f{n})\n")).collect();
    let code = format!("#include \"a.h\"\n{calls}");
    let source = Source::new(code.as_bytes());
    let read = |macros: &Macros| {
        format!(
            "{:?}",
            CFile::read_with(&source, "a.c", macros).declarations.list
        )
    };

    let (old, new) = (header("before_"), header("after_"));
    let mut macros = Macros::default();
    macros.add("a.h", &Source::new(old.as_bytes()));
    let first = read(&macros);
    assert_eq!(read(&macros), first);
    assert!(first.contains("before") && !first.contains("after"));

    let changes = macros.replace("a.h", &Source::new(new.as_bytes()), ["a.c"]);
    assert!(changes.is_some());
    let second = read(&macros);
    assert!(second.contains("after") && !second.contains("before"));
}

/// One macro of a function that can't be replaced doesn't change what the others do, even when
/// there are many of them.
#[test]
fn many_macros_that_are_wrong() {
    let lines: String = (0..30).map(|n| format!("W{n}\n")).collect();
    let code =
        format!("#include \"b.h\"\nDEF(foo)\nvoid f(int a) {{\nCLOSE\n{lines}}}\nDEF(bar)\n");
    let own = "#define DEF(x) int x(void) { return 1; }\n";
    let words: String = (0..30)
        .map(|n| format!("#define W{n} int a{n};\n"))
        .collect();
    let other = format!("#define CLOSE g(); }}\n{words}");
    // Included or not: without it, the definitions are only a guess.
    for include in ["", "#include \"c.h\"\n"] {
        let own = format!("{include}{own}");
        let files = [("a.c", &*code), ("b.h", &*own), ("c.h", &*other)];
        assert_eq!(
            declarations(&files),
            ["function foo", "function f", "function bar"]
        );
        assert_ne!(problems(&files), []);
    }
}

/// A problem that has nothing to do with a macro doesn't stop them from being replaced.
#[test]
fn problem_beside_macros() {
    let code = "#define DEF(x) int x(void) { return 1; }\nDEF(foo)\nvoid f(void) {\n#if A\n\
                a1();\n#else\nwhile (x) {\n#endif\nb1();\n#if !A\n}\n#endif\n}\n";
    check(code, &["function foo", "function f"]);
}

/// `define_trace.h` of Linux: a header uses its own macro, and another one changes the macro
/// that is in it.
#[test]
fn macros_changed_by_another_header() {
    let files = [
        ("a.h", "#include <events.h>\n#include <perf.h>\nEVENT(a)"),
        (
            "events.h",
            "#undef CLASS\n#define CLASS(n) int event_##n(void) { return 1; }\n\
             #undef EVENT\n#define EVENT(n) CLASS(n)",
        ),
        (
            "perf.h",
            "#undef CLASS\n#define CLASS(n) int perf_##n(void) { return 1; }",
        ),
        // Nothing includes it here.
        (
            "other.h",
            "#undef CLASS\n#define CLASS(n) int other_##n(void) { return 1; }",
        ),
    ];
    assert_eq!(
        declarations(&files),
        ["function event_a", "function perf_a"]
    );
}

/// The last definition of a header is also there when it includes the list.
#[test]
fn list_included_by_a_header_several_times() {
    let files = [
        ("list.h", "ENTRY(a);"),
        ("list.h", "ENTRY(a);"),
        (
            "use.h",
            "#define ENTRY(n) struct n { int b; }\n#include \"list.h\"\n\
             #undef ENTRY\n#define ENTRY(n) extern int event_##n;\n#include \"list.h\"",
        ),
    ];
    assert_eq!(
        declarations(&files),
        ["struct a", "variable event_a declared"]
    );
}

#[test]
fn header_made_for_the_file() {
    let real = ("include/linux/mm.h", "#define DEF(n) int real_##n;");
    let test = ("tools/test/linux/mm.h", "#define DEF(n) int test_##n;");
    let code = "#include <linux/mm.h>\nDEF(a)";
    assert_eq!(
        declarations(&[("mm/a.c", code), real, test]),
        ["variable real_a"]
    );
    assert_eq!(
        declarations(&[("tools/test/a.c", code), real, test]),
        ["variable test_a"]
    );
    // None is made for this file.
    let one = ("arch/one/include/asm/page.h", "#define DEF(n) int one_##n;");
    let two = ("arch/two/include/asm/page.h", "#define DEF(n) int two_##n;");
    let code = "#include <asm/page.h>\nDEF(a)";
    assert_eq!(
        declarations(&[("mm/a.c", code), one, two]),
        ["variable one_a", "variable two_a"]
    );
}

/// The definition comes from a header that nothing includes here.
#[test]
fn guesses_say_less() {
    let code = "void f(void) { check(page(1), SIZE); }\nint g(char *__unused) { return 0; }";
    let header = "#define check(a, b) 0\n#define __unused __attribute__((unused))";
    assert_eq!(
        uses(&[("a.c", code), ("tools/b.h", header)]),
        ["call check", "call page", "value size"]
    );
    let code = format!("#include \"b.h\"\n{code}");
    assert_eq!(
        uses(&[("a.c", &code), ("b.h", header)]),
        ["call check", "macro __unused"]
    );
}

#[test]
fn macros_for_assembly() {
    check_uses(
        "#define ALIGN .align 4, 0x90",
        "int c = ALIGN(b->d, 4) -\nb->e;",
        &["call align", "value b", "value b"],
    );
    check_uses(
        "#define INIT .a = 1",
        "struct s c = { INIT };",
        &["struct s", "macro init"],
    );
}

#[test]
fn conditions_inside_the_arguments() {
    let event = "#define EVENT(n, args, code) void on_##n(args) { code }\n";
    let code = format!(
        "{event}EVENT(one, int a, g(a);\n#if A\nh(a, X);\n#elif B\ni(a, Y);\n#else\nj(a, Z);\n\
         #endif\nk(a);)\nEVENT(two, void,\n#if 0\ng(X);\n#else\nh(Y);\n#endif\n)"
    );
    check(&code, &["function on_one", "function on_two"]);
    assert_eq!(
        uses(&[("a.c", &code)]),
        [
            "call event",
            "call g",
            "call h",
            "value x",
            "call i",
            "value y",
            "call j",
            "value z",
            "call k",
            "call event",
            "call h",
            "value y"
        ]
    );
    // The end of the arguments depends on the condition: it stays as it is written.
    let code = format!("{event}EVENT(one, int a,\n#if A\ng(a);)\n#else\nh(a);)\n#endif\nint b;");
    check(&code, &["macrouse EVENT", "macrouse EVENT", "variable b"]);
}

#[test]
fn file_that_includes_itself() {
    let code = "#ifndef T\n#define T(n) int f##n(void) { return n; }\n#include \"a.c\"\n#undef T\n\
                #else\nT(1)\nT(2)\n#endif";
    check(code, &["function f1", "function f2"]);
    check(
        &code.replace("\"a.c\"", "__FILE__"),
        &["function f1", "function f2"],
    );
    let twice = "#undef T\n#define T(n) if (f##n() != n) g();\nvoid h(void) {\n\
                 #include \"a.c\"\n}\n#undef T\n#else";
    check(
        &code.replace("#undef T\n#else", twice),
        &["function h", "function f1", "function f2"],
    );
    // Another file: the macro isn't there anymore.
    check(&code.replace("a.c", "b.c"), &["macrouse T", "macrouse T"]);
}

/// `UNPACK x`, where `x` is `(a, b)`.
#[test]
fn arguments_with_their_own_parentheses() {
    let each = "#define UNPACK(...) __VA_ARGS__\n\
                #define DEF_(n, value, field) int get_##n(struct s *a) { return a->field + value; }\n\
                #define DEF__(n, args) DEF_(n, args)\n#define DEF(n, x) DEF__(n, UNPACK x)\n\
                #define EACH(what, n, x) what(n, x)\n#define PAIR(a, b) (a(1), b)\n";
    for call in [
        "DEF(one, (1, b))",
        "EACH(DEF, one, (1, b))",
        "EACH(DEF, one, PAIR(g, b))",
    ] {
        check(&format!("{each}{call}"), &["function get_one"]);
    }
}

#[test]
fn macro_or_function_of_the_same_file() {
    // The macro is always there: it can't be the name of a function.
    check(
        "#define A(...) __attribute__((__VA_ARGS__))\nvoid A (nonnull) f(int [static 1]);",
        &["function f declared"],
    );
    check(
        "#define f(a) ((void)0)\n#ifdef X\n#undef f\nstatic void f(int a) { }\n#endif",
        &["function f"],
    );
    for macro_name in ["#define CHECK WARN", "#define CHECK(a) WARN(a)"] {
        let code = format!("#if A\n{macro_name}\n#else\nstatic int CHECK(int a) {{ }}\n#endif");
        let header = "#define WARN(a) if (a) g()";
        assert_eq!(
            declarations(&[("a.c", &code), ("b.h", header)]),
            ["function CHECK"]
        );
    }
}

#[test]
fn macro_of_an_included_c_file() {
    let list = ("features.h", "FEATURE(one, true)\n");
    let header = (
        "sched.h",
        "#define FEATURE(name, on) static int has_##name(void) { return on; }\n\
         #include \"features.h\"\n#undef FEATURE",
    );
    let debug = (
        "debug.c",
        "#define FEATURE(name, on) #name,\nchar *names[] = {\n#include \"features.h\"\n};",
    );
    // `debug.c` defines the macro for itself.
    let expected = ["function has_one"];
    assert_eq!(declarations(&[list, list, header, debug]), expected);
    // But it is better than nothing.
    let call = ("features.h", "int FEATURE(one, true)\n");
    let debug = (
        "debug.c",
        "#define FEATURE(name, on) name;\n#include \"features.h\"",
    );
    assert_eq!(declarations(&[call, call, debug]), ["variable one"]);
}

#[test]
fn empty_arguments_between_pastes() {
    let define = "#define N(a,b) pre_##a##b\n#define T(a,b,c) a##b##c\n";
    check(
        &format!("{define}int N(,foo) = 1;\nint N(x,foo) = 2;\nint T(p,,q);"),
        &["variable pre_foo", "variable pre_xfoo", "variable pq"],
    );
    check_uses(
        define,
        "g(T(,,r), T(,s,), T(,,));",
        &["call g", "call t", "value r", "call t", "value s", "call t"],
    );
}

#[test]
fn pastes_around_va_opt() {
    let define =
        "#define F(a,...) a##__VA_OPT__(b) + c\n#define G(a,b,...) a##b##__VA_OPT__(z)##b\n";
    check_uses(define, "F(x);", &["call f", "value x"]);
    check_uses(define, "F(x, 1);", &["call f", "value xb"]);
    check_uses(define, "G(x,y);", &["call g", "value xyy"]);
    // Without a parenthesis, it is not C: nothing is removed.
    check_uses("#define H(...) g(__VA_OPT__)", "H(1);", &["call h"]);
}
