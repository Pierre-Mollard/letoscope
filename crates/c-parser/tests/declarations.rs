use c_parser::{CFile, Condition, DeclarationKind, Declarations, Directives, ProblemKind, Source};

fn read<T>(code: &str, look: impl Fn(&Source, &Declarations) -> T) -> T {
    let source = Source::new(code.as_bytes());
    let tokens = source.tokens();
    let found = Declarations::read(&source, &tokens, &Directives::read(&source, &tokens));
    look(&source, &found)
}

/// Everything that is declared, such as `function f` or `variable x declared when A`.
fn list(code: &str) -> Vec<String> {
    read(code, |source, found| {
        assert_eq!(found.problems, [], "{code}");
        let describe = |declaration: &c_parser::Declaration| {
            let mut out = format!("{:?}", declaration.kind).to_lowercase();
            if let Some(name) = declaration.name {
                out = format!("{out} {}", String::from_utf8_lossy(&source.text(&name)));
            }
            if !declaration.defined && declaration.kind != DeclarationKind::MacroUse {
                out += " declared";
            }
            if declaration.condition != Condition::Always {
                out = format!("{out} when {}", declaration.condition);
            }
            out
        };
        found.list.iter().map(describe).collect()
    })
}

#[test]
fn attributes_of_one_name() {
    let weak = |code: &str| -> Vec<bool> {
        let file = CFile::read(&Source::new(code.as_bytes()));
        let list = file.declarations.list.iter();
        list.map(|declaration| declaration.is_weak).collect()
    };
    let code = "void a(void) __attribute__((weak)), b(void);";
    assert_eq!(weak(code), [true, false]);
    let code = "int a = 1, b __attribute__((weak)) = 2, c;";
    assert_eq!(weak(code), [false, true, false]);
    let code = "__attribute__((weak)) int a, b;";
    assert_eq!(weak(code), [true, true]);
    assert_eq!(weak("[[gnu::weak]] void a(void) { }"), [true]);
}

#[test]
fn weak_and_alias() {
    let attributes = |code: &str| {
        read(code, |_, found| {
            let declaration = &found.list[0];
            (declaration.is_weak, declaration.alias.clone())
        })
    };
    let alias = |name: &str| Some(name.into());
    assert_eq!(attributes("void a(void) { }"), (false, None));
    assert_eq!(
        attributes("void __attribute__((weak)) a(void) { }"),
        (true, None)
    );
    assert_eq!(
        attributes("void a(void) __attribute__((__weak__, __alias__(\"b\")));"),
        (true, alias("b"))
    );
    assert_eq!(
        attributes("extern int a __attribute__((alias(\"b\" \"_c\"), used));"),
        (false, alias("b_c"))
    );
    // For some compilers, `__weak` is a word of the language.
    assert_eq!(attributes("__weak void a(void) { }"), (true, None));
    assert_eq!(attributes("void weak(int alias);"), (false, None));
}

fn problems(code: &str) -> Vec<ProblemKind> {
    read(code, |_, found| {
        found.problems.iter().map(|problem| problem.kind).collect()
    })
}

#[track_caller]
fn check(code: &str, expected: &[&str]) {
    assert_eq!(list(code), expected, "{code}");
}

#[test]
fn functions() {
    check("API foo_t (f)(bar_t *a, int b);", &["function f declared"]);
    check("typedef foo_t (f)(bar_t *a, int b);", &["typedef f"]);
    check("int f(void);", &["function f declared"]);
    check("int f(void) { if (a) { b(); } }", &["function f"]);
    check(
        "static inline struct a *f(struct a *b, int c[3]) { }",
        &["function f"],
    );
    check("foo_t f(bar_t, baz_t);", &["function f declared"]);
    check(
        "const char *const *f(int (*callback)(void *), ...);",
        &["function f declared"],
    );
    check(
        "void f(void), g(int a);",
        &["function f declared", "function g declared"],
    );
    check("int (f)(int a) { }", &["function f"]);
    check(
        "void (*signal(int n, void (*f)(int)))(int);",
        &["function signal declared"],
    );
    check("int f(void) { };\nint x;", &["function f", "variable x"]);
}

#[test]
fn variables() {
    check(
        "int a, *b, c[3] = {1, 2, 3}, d = 4;",
        &["variable a", "variable b", "variable c", "variable d"],
    );
    check("extern foo_t a;", &["variable a declared"]);
    check("extern int a = 1;", &["variable a"]);
    check(
        "int (*f)(int), (*g[3])(void);",
        &["variable f", "variable g"],
    );
    check("foo_t (*f)(int);", &["variable f"]);
    check(
        "static const struct a b = { .c = d, .e = { 1 } };",
        &["variable b"],
    );
    check(
        "struct a { int b; } c, *d;",
        &["struct a", "variable c", "variable d"],
    );
    check("unsigned long __x;", &["variable __x"]);
    check("__u32 __x;", &["variable __x"]);
    check("typeof(a) b;", &["variable b"]);
    check("int a = ({ int b = 1; b; });", &["variable a"]);
}

#[test]
fn macros_that_look_like_functions() {
    check("param(int, a, 0, \"text\");", &["macrouse param"]);
    check("__aligned DEFINE_LOCK(a);", &["macrouse DEFINE_LOCK"]);
    check("__u32 NAME(foo_t);", &["function NAME declared"]);
}

#[test]
fn types() {
    check("END\nstruct a;", &["struct a declared"]);
    check("struct a;", &["struct a declared"]);
    check("struct a { int b; };", &["struct a"]);
    check(
        "enum a { B, C = D(1, 2), E(1), };",
        &["enum a", "enumvalue B", "enumvalue C"],
    );
    check(
        "struct a { enum { B,\n#ifdef X\nC,\n#endif\n} d; } e;",
        &[
            "struct a",
            "variable e",
            "enumvalue B",
            "enumvalue C when defined(X)",
        ],
    );
    check("enum a b = { C };", &["variable b"]);
    check(
        "typedef struct a a_t, *a_p;",
        &["typedef a_t", "typedef a_p"],
    );
    check("typedef struct { int b; } a_t;", &["struct", "typedef a_t"]);
    check("typedef int (*f)(int);", &["typedef f"]);
    check("typedef void f(int);", &["typedef f"]);
    check(
        "struct a { struct b { int c; } d; union { int e; }; };",
        &["struct a", "struct b"],
    );
    check("struct a f(void) { }", &["function f"]);
}

#[test]
fn attributes_and_macros_around() {
    check("static int __init f(void) { }", &["function f"]);
    check(
        "__printf(1, 2) void f(const char *a, ...);",
        &["function f declared"],
    );
    check(
        "__printf(1, 2)\nvoid f(const char *a, ...);",
        &["function f declared"],
    );
    check(
        "static __printf(1, 2) void f(const char *a, ...) { }",
        &["function f"],
    );
    check(
        "void f(int a) __attribute__((noreturn));",
        &["function f declared"],
    );
    check("int f(int a) __acquires(b) { }", &["function f"]);
    check("void __user *f(int a);", &["function f declared"]);
    check("int x __read_mostly = 5;", &["variable x"]);
    check("static int __read_mostly x;", &["variable x"]);
    check("struct a x __aligned(8);", &["variable x"]);
    check("static u8 x[4] __aligned(8);", &["variable x"]);
    check("struct a { int b; } __packed __aligned(4);", &["struct a"]);
    check("struct a { int b; } __packed;", &["struct a"]);
    check("struct a { int b; } __aligned(4);", &["struct a"]);
    check(
        "typedef struct { int b; } A __packed;",
        &["struct", "typedef A"],
    );
    check("struct __packed a { int b; };", &["struct a"]);
    check(
        "struct __attribute__((packed)) a { int b; } x;",
        &["struct a", "variable x"],
    );
    check(
        "asm(\"nop\");\n_Static_assert(1, \"a\");\nint x asm(\"y\");",
        &["variable x"],
    );
}

#[test]
fn macros() {
    check(
        "BEGIN\nFIELD(a, 4)\nFIELD(b, 4)\nEND\nint f(void) { }",
        &["macrouse FIELD", "macrouse FIELD", "function f"],
    );
    check(
        "INLINE DEFINE_F(a)\nINLINE void\nf(int b) { }",
        &["macrouse DEFINE_F", "function f"],
    );
    check("struct HEADER(1) a = { 1 };", &["variable a"]);
    check("MODULE_LICENSE(\"GPL\");", &["macrouse MODULE_LICENSE"]);
    check(
        "EXPORT_SYMBOL(f)\nint x;",
        &["macrouse EXPORT_SYMBOL", "variable x"],
    );
    check(
        "module_init(f)\nmodule_exit(g)",
        &["macrouse module_init", "macrouse module_exit"],
    );
    check(
        "TRACE(a, F(int b; int c;), if (d) { e(); })\nint x;",
        &["macrouse TRACE", "variable x"],
    );
    check(
        "__CALL(1, a)\n__CALL(2, b)",
        &["macrouse __CALL", "macrouse __CALL"],
    );
    check("static DEFINE_MUTEX(a);", &["macrouse DEFINE_MUTEX"]);
    check("DEFINE_PER_CPU(int, a) = 5;", &["macrouse DEFINE_PER_CPU"]);
    check(
        "SYSCALL_DEFINE2(open, const char *, a, int, b)\n{ return 1; }\nint x;",
        &["macrouse SYSCALL_DEFINE2", "variable x"],
    );
}

#[test]
fn old_style() {
    check("main() { }", &["function main"]);
    check(
        "int f(a, b)\nint a;\nchar *b;\n{ }\nint x;",
        &["function f", "variable x"],
    );
    check("f(a, b)\nint a;\nchar *b;\n{ }", &["function f"]);
    check("static f(a) { }", &["function f"]);
    check("int f P((int a, char b));", &["function f declared"]);
    check("int f(a), b;", &["function f declared", "variable b"]);
    check(
        "DECLARE(a)\nint b;\nint f(void) { }",
        &["macrouse DECLARE", "variable b", "function f"],
    );
}

#[test]
fn every_side_is_read() {
    check(
        "#if __cplusplus\nextern \"C\" {\n#endif\nint y;",
        &["variable y"],
    );
    check(
        "#ifdef A\nint x;\n#else\nchar *x;\n#endif\nint y;",
        &[
            "variable x when defined(A)",
            "variable x when !defined(A)",
            "variable y",
        ],
    );
    check("#if 0\nnot C at all }\n#endif\nint y;", &["variable y"]);
    check(
        "#ifndef __ASSEMBLER__\nint y;\n#else\n.macro a\n#endif",
        &["variable y when !defined(__ASSEMBLER__)"],
    );
    check(
        "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint y;\n#ifdef __cplusplus\n}\n#endif",
        &["variable y"],
    );
}

#[test]
fn declarations_cut_by_conditions() {
    // The side that swallows `int b;` doesn't come before the second `#ifdef A`.
    check(
        "#ifdef A\nint\n#endif\nb;\n#ifdef A\nint c;\n#endif",
        &[
            "variable b when defined(A)",
            "macrouse b when !defined(A)",
            "variable c when defined(A)",
        ],
    );
    let repeated = "#ifdef A\na\n#endif\n".repeat(20);
    assert!(
        !list(&repeated)
            .iter()
            .any(|found| found.contains("!defined(A)"))
    );
    // Many sides without code don't count.
    let empty = "#ifdef A\n#define B\n#else\n#define C\n#endif\n".repeat(100);
    check(&format!("int\n{empty}x;"), &["variable x"]);
    // Two first lines for the same function.
    check(
        "#ifdef A\nint f(int a)\n#else\nint f(void)\n#endif\n{ }\nint y;",
        &[
            "function f when defined(A)",
            "function f when !defined(A)",
            "variable y",
        ],
    );
    // Inside the arguments.
    check(
        "int f(int a,\n#ifdef A\nint b,\n#endif\nint c)\n{ }",
        &["function f when defined(A)", "function f when !defined(A)"],
    );
    // The start of the declaration is only on one side.
    check(
        "#ifdef A\nstatic\n#endif\nint x;\nint y;",
        &[
            "variable x when defined(A)",
            "variable x when !defined(A)",
            "variable y",
        ],
    );
    // An attribute changes nothing.
    check(
        "int f(void)\n#ifdef A\n__attribute__((unused))\n#endif\n{ }",
        &["function f"],
    );
    // A value changes nothing either.
    check(
        "char a[] = \"b\"\n#ifdef A\n\"c\"\n#endif\n;",
        &["variable a"],
    );
    check(
        "int a =\n#ifdef A\n1;\nint b;\n#else\n2;\n#endif",
        &["variable a", "variable b when defined(A)"],
    );
    // Another function on each side, with the same code.
    check(
        "int\n#ifdef A\nf\n#else\ng\n#endif\n(void) { }",
        &["function f when defined(A)", "function g when !defined(A)"],
    );
    check(
        "struct a {\n#ifdef A\nstruct b { int c; } d;\n#endif\n};",
        &["struct a", "struct b when defined(A)"],
    );
}

#[test]
fn braces_cut_by_conditions() {
    check(
        "void f(void) {\n#ifdef A\nif (a) {\n#else\nif (b) {\n#endif\n}\n}\nint y;",
        &["function f", "variable y"],
    );
    check(
        "void f(void) {\n#ifdef A\nif (a) {\n#endif\nb();\n#ifdef A\n}\n#endif\n}\nint y;",
        &["function f", "variable y"],
    );
    check(
        "#ifdef A\nvoid f(void) {\n#else\nvoid g(void) {\n#endif\n}\nint y;",
        &[
            "function f when defined(A)",
            "function g when !defined(A)",
            "variable y",
        ],
    );
}

#[test]
fn mistakes_are_reported() {
    use ProblemKind::*;
    assert_eq!(problems("int f(void) {"), [BraceNeverClosed]);
    assert_eq!(problems("}\nint x;"), [UnexpectedClosing]);
    assert_eq!(problems("return 1;"), [StatementOutsideFunction]);
    // The rest of the file is still read.
    read("int f(void) { {\n}\nint x;", |_, found| {
        assert_eq!(found.problems.len(), 1);
        assert_eq!(found.list.len(), 2);
    });
}

#[test]
fn random_code_never_breaks_it() {
    let pieces = [
        "int ",
        "f",
        "(",
        ")",
        "{",
        "}",
        ";",
        ",",
        "=",
        "struct ",
        "a ",
        "*",
        "[",
        "]",
        "\n#if A\n",
        "\n#else\n",
        "\n#endif\n",
        "\n#elif B\n",
        "typedef ",
        "FOO",
        "1",
        "\"s\"",
        ":",
        "enum ",
        "\n#ifdef __cplusplus\n",
        "\n#error\n",
        "static ",
        "\n#if 0\n",
        "__x ",
        "asm",
    ];
    let mut state = 7u64;
    for length in 0..4000 {
        let code: String = (0..length % 40)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                pieces[(state >> 33) as usize % pieces.len()]
            })
            .collect();
        read(&code, |_, _| {});
    }
}

#[test]
fn names_that_look_like_macros() {
    check("unsigned int __a __b;", &["variable __a"]);
    check("t __a __b = ~0;", &["variable __a"]);
    check("typedef __u32 __b __a;", &["typedef __a"]);
    check(
        "extern void __error(\"text\") __a(void);",
        &["function __a declared"],
    );
    check(
        "char *__printf(3, 0) __malloc a(int b, char *c);",
        &["function a declared"],
    );
    check("typedef t (__cdecl *a)(int);", &["typedef a"]);
    check("typedef int __b(2, 3) (*a)(int);", &["typedef a"]);
    check("typedef MAP(int, x) a;", &["typedef a"]);
    check("static __b u64 __a;", &["variable __a"]);
    // No parameter is a number.
    check(
        "static void printflike(1, 0)\nf(const char *a, int b) { }",
        &["function f"],
    );
    check(
        "void printflike(1, 2) f(const char *a, ...);",
        &["function f declared"],
    );
    check("typedef t (CDECL * a) (int);", &["typedef a"]);
}

/// `enum e : int`, since C23.
#[test]
fn type_of_the_values_of_an_enum() {
    check("enum e : int;\nint z;", &["enum e declared", "variable z"]);
    check(
        "enum [[deprecated]] e : unsigned long;\nenum f : u8 { A } g;",
        &["enum e declared", "enum f", "variable g", "enumvalue A"],
    );
    check(
        "struct s { enum e : int { A } a; struct t { enum f : u8 { B } b; } c; };",
        &[
            "struct s",
            "enum e",
            "enumvalue A",
            "struct t",
            "enum f",
            "enumvalue B",
        ],
    );
    // The size of a field.
    check(
        "struct s { enum e a : 3; enum e : 2; enum e : SIZE; struct t { int b; } c; };",
        &["struct s", "struct t"],
    );
}

#[test]
fn attributes_before_the_name_of_a_type() {
    check(
        "struct s { struct [[gnu::packed]] t { int a[2]; } b; union [[deprecated(\"}{\")]] u { int c; } d; };",
        &["struct s", "struct t", "union u"],
    );
}

#[test]
fn separators_in_an_enum() {
    check(
        "enum e { A = 1'000, B };\nint z;",
        &["enum e", "enumvalue A", "enumvalue B", "variable z"],
    );
}

#[test]
fn macros_in_an_enum() {
    check(
        "enum e { A, LIST(b) C, D };",
        &["enum e", "enumvalue A", "enumvalue C", "enumvalue D"],
    );
    check(
        "enum e {\nLIST\nA,\nB\n};",
        &["enum e", "enumvalue A", "enumvalue B"],
    );
}

#[test]
fn macro_before_a_storage_word() {
    check(
        "LIST_xxx\nEND(a)\n\nstatic const struct b c = {\n.d = 1,\n};",
        &["macrouse END", "variable c"],
    );
}

#[test]
fn old_values() {
    // Before 1978, there was no `=`.
    check("int a 5;", &["variable a"]);
    check(
        "int a 1, b 2, *c 0;",
        &["variable a", "variable b", "variable c"],
    );
    check("int a[] { 1, 2 };", &["variable a"]);
    check("char a[4] { 'a' }, b;", &["variable a", "variable b"]);
    check("int a -1; int *b &a;", &["variable a", "variable b"]);
    check(
        "struct s { int a; } b[] { { 1 }, { 2 } };",
        &["struct s", "variable b"],
    );
    check("struct s { int a; };", &["struct s"]);
    // In C++.
    let class = "class a { int b; void f(int c); };";
    assert_eq!(problems(class), [ProblemKind::NotUnderstood]);
}

#[test]
fn types_that_are_not_written() {
    check(
        "*a; (*b)(); *c[3];",
        &["variable a", "variable b", "variable c"],
    );
    check("f() { } static g(a) { }", &["function f", "function g"]);
}

#[test]
fn types_inside_old_arguments() {
    check(
        "f(a, b) struct { int c; } *a; union u { int d; } b; { }",
        &["function f"],
    );
    // A macro can write all of them.
    check("f(a)\nARGS;\n{ }\nint b;", &["function f", "variable b"]);
    check(
        "NAME(a)\nOTHER;\nint b;",
        &["macrouse NAME", "macrouse OTHER", "variable b"],
    );
}

#[test]
fn gnu_declarations() {
    check(
        "int (__attribute__((const)) f)(a, b) int a; int b; { }",
        &["function f"],
    );
    check(
        "int __attribute__((noinline)) f(a) int a; { }",
        &["function f"],
    );
    check(
        "_Float64x a; unsigned _BitInt(3) b;",
        &["variable a", "variable b"],
    );
    check("struct A B() { }", &["function B"]);
    check("const struct a;", &["struct a declared"]);
    check(
        "int alignas(16) a; struct s alignas(8) b;",
        &["variable a", "variable b"],
    );
    check("struct EMPTY() s { int a; };", &["struct s"]);
    check("struct s ALIGNED() { int a; };", &["struct s"]);
    check("struct SIX_BYTES SIX_ZEROS() { }", &["function SIX_ZEROS"]);
}

#[test]
fn words_added_to_c_later() {
    check("int inline, bool;", &["variable inline", "variable bool"]);
    check("struct a *inline(b) int b; { }", &["function inline"]);
    check("const(a, b) int *a; { }", &["function const"]);
    check("static inline bool f(void) { }", &["function f"]);
    check(
        "typedef float _Float32; typedef struct { float a; } _Float64x; _Float32 b;",
        &[
            "typedef _Float32",
            "struct",
            "typedef _Float64x",
            "variable b",
        ],
    );
}

#[test]
fn old_and_rare_forms() {
    check("NAME(p) int *p; { }", &["function NAME"]);
    check(
        "f(void (*const (g)(int)), const long a) { }",
        &["function f"],
    );
    check("volatile a; const b;", &["variable a", "variable b"]);
    check("extern struct s;", &["struct s declared"]);
    check(
        "enum { A } __f();",
        &["enum", "function __f declared", "enumvalue A"],
    );
    check(
        "typedef int f_t(int); f_t f; f_t *g;",
        &["typedef f_t", "function f declared", "variable g"],
    );
}

/// Each branch follows what is before the `#if`, not the other branches.
#[test]
fn branches_in_an_enum() {
    let expected = [
        "enum e",
        "enumvalue A",
        "enumvalue B when defined(X)",
        "enumvalue C when !defined(X)",
    ];
    check(
        "enum e { A,\n#ifdef X\n B\n#else\n C\n#endif\n};",
        &expected,
    );
    check(
        "enum e { A,\n#ifdef X\n B = 1\n#else\n C = 2\n#endif\n};",
        &expected,
    );
    check(
        "enum e { A\n#ifdef X\n , B\n#else\n , C\n#endif\n};",
        &expected,
    );
    // `LIST` is a macro: a name follows it in both branches, or after them.
    check(
        "enum e {\nLIST\n#ifdef X\n B,\n#else\n C,\n#endif\n D };",
        &[
            "enum e",
            "enumvalue B when defined(X)",
            "enumvalue C when !defined(X)",
            "enumvalue D",
        ],
    );
    check(
        "enum e { A,\n#ifdef X\n LIST_X\n#else\n LIST_Y\n#endif\n D };",
        &["enum e", "enumvalue A", "enumvalue D"],
    );
}
