use c_parser::{CFile, Source, UseKind};

/// Every use, such as `call f` or `value a in .field`. The types are written without their kind
/// when nothing else is expected.
fn list(code: &str) -> Vec<String> {
    let source = Source::new(code.as_bytes());
    let file = CFile::read(&source);
    assert_eq!(file.uses.problems, [], "{code}");
    let text = |token: &c_parser::Token| String::from_utf8_lossy(&source.text(token)).into_owned();
    let describe = |used: &c_parser::Use| {
        let kind = format!("{:?}", used.kind).to_lowercase();
        let local = if used.is_local { "local " } else { "" };
        let field = used.field.map(|field| format!(" in .{}", text(&field)));
        let field = field.unwrap_or_default();
        format!("{local}{kind} {}{field}", text(&used.name))
    };
    file.uses.list.iter().map(describe).collect()
}

#[track_caller]
fn check(code: &str, expected: &[&str]) {
    assert_eq!(list(code), expected, "{code}");
}

/// Checks what the code of a function uses.
#[track_caller]
fn check_body(body: &str, expected: &[&str]) {
    check(&format!("void f(int a, char *b) {{ {body} }}"), expected);
}

#[test]
fn calls() {
    check_body("g(a); return h(b, 1);", &["call g", "call h"]);
    check_body("if (g(a)) h(); else i();", &["call g", "call h", "call i"]);
    check("int g(int); void f(void) { (g)(1); }", &["call g"]);
    // Or the conversion of `a` to the type `g`.
    check_body("(g)(a);", &["valueortype g"]);
    check_body("a = g(h(a) + i());", &["call g", "call h", "call i"]);
    check_body("b->g(a); b->c.h(a);", &["fieldcall g", "fieldcall h"]);
    check_body("(*b->g)(a); b->g[1](a);", &["fieldcall g", "fieldcall g"]);
    check_body(
        "a(1); (*b)(2);",
        &["local pointercall a", "local pointercall b"],
    );
    check_body("(*g)(1); h[2](3);", &["pointercall g", "pointercall h"]);
    check("int (*g)(int); void f(void) { g(1); }", &["pointercall g"]);
}

#[test]
fn values() {
    check_body("a = X + y;", &["value X", "value y"]);
    check_body("g(h, &i);", &["call g", "value h", "value i"]);
    check_body("b->c = d; b->e;", &["value d in .c"]);
    check_body("goto end; end: a = 1;", &[]);
    check_body(
        "switch (a) { case X: break; default: g(); }",
        &["value X", "call g"],
    );
    check_body("a ? x : y;", &["value x", "value y"]);
}

#[test]
fn values_outside_functions() {
    check(
        "static struct ops o = { .read = my_read, .size = sizeof(struct t), };",
        &["struct ops", "value my_read in .read", "struct t"],
    );
    check(
        "struct ops o = { read: my_read, .write = (fn_t)&my_write };",
        &[
            "struct ops",
            "value my_read in .read",
            "type fn_t",
            "value my_write in .write",
        ],
    );
    check(
        "int a[N] = { [X] = f, g };",
        &["value N", "value X", "value f", "value g"],
    );
    check("EXPORT(f);", &["call EXPORT", "value f"]);
    check("enum { A = X, B };", &["value X"]);
    check(
        "static_assert(sizeof(struct a) == N);",
        &["struct a", "value N"],
    );
}

#[test]
fn local_names_are_not_uses() {
    check(
        "int NAME(f)(int a) { return a; }",
        &["call NAME", "value f"],
    );
    check_body("int c = X; c = a;", &["value X"]);
    check_body("foo_t c, *d; g(c, d);", &["type foo_t", "call g"]);
    check_body(
        "foo *c = b; bar d; c(d);",
        &["type foo", "type bar", "local pointercall c"],
    );
    check_body("for (int i = 0; i < N; i++) g(i);", &["value N", "call g"]);
    check_body("{ int c; } c = 1;", &["value c"]);
    check_body("extern int c; c = 1;", &["value c"]);
    check_body("enum { X, Y } c = X;", &[]);
    check_body("typedef struct { int x; } t; t *c = (t *)b;", &[]);
    check_body(
        "int (*c)(int) = g; c(1);",
        &["value g", "local pointercall c"],
    );
    // A parameter without a type, in an old function.
    check(
        "int f(a, b) int a; char *b; { return a + c; }",
        &["value c"],
    );
    check("DEFINE(f, int, a) { return a; }", &["call DEFINE"]);
}

#[test]
fn types() {
    check(
        "foo f(bar *a, struct c d);",
        &["type foo", "type bar", "struct c"],
    );
    check(
        "struct a { foo b; union c d; enum e f; };",
        &["type foo", "union c", "enum e"],
    );
    check("struct a;", &[]);
    check_body("a = (foo)b; a = (foo *)b;", &["type foo", "type foo"]);
    check_body("a = (NAME) + 1;", &["value NAME"]);
    check_body("a = (__force foo)(b);", &["macro __force", "type foo"]);
    check_body("a = sizeof(foo);", &["valueortype foo"]);
    check_body("foo *c; a = sizeof(foo);", &["type foo", "type foo"]);
    check_body(
        "va_arg(b, foo); offsetof(bar, c);",
        &["call va_arg", "type foo", "call offsetof", "type bar"],
    );
    check_body("typeof(a) c = a;", &[]);
    check_body(
        "a = ((struct c){ .d = g }).d;",
        &["struct c", "value g in .d"],
    );
}

#[test]
fn macros() {
    // The other uses say that `foo` is the type, and not `quick`.
    check(
        "static foo quick f(foo *a) { }",
        &["type foo", "macro quick", "type foo"],
    );
    check("static int __init f(void) { }", &["macro __init"]);
    check(
        "static __init foo f(void) { }",
        &["macro __init", "type foo"],
    );
    check(
        "static __printf(1, 2) int f(char *a) { }",
        &["call __printf"],
    );
    check(
        "__attribute__((x(1))) static int f(int a) { return a; }",
        &[],
    );
    check_body("each(c, a) { g(a); }", &["call each", "value c", "call g"]);
    check_body("a = ({ int c = g(); c; });", &["call g"]);
}

#[test]
fn both_sides_of_an_if() {
    check(
        "void f(int a) {\n#ifdef A\n if (g(a)) {\n#else\n if (h(a)) {\n#endif\n i(a); } }\nint k = l;",
        &["call g", "call h", "call i", "value l"],
    );
    check(
        "#ifdef A\nint f(int a)\n#else\nint f(int b)\n#endif\n{ return a + b + c; }",
        &["value c"],
    );
    check("void f(void) {\n#if 0\n g();\n#endif\n h(); }", &["call h"]);
    check(
        "void f(void) {\n#ifdef A\n int a;\n#else\n int b;\n#endif\n a = b; }",
        &[],
    );
}

#[test]
fn uses_of_a_declaration() {
    let source = Source::new(b"int a = b; int c(void) { d(); }");
    let file = CFile::read(&source);
    let body = file.declarations.list[1].body.clone().unwrap();
    let used = file.uses.within(&body);
    assert_eq!(used.len(), 1);
    assert_eq!(used[0].kind, UseKind::Call);
}

#[test]
fn a_mistake_stays_in_its_declaration() {
    let source = Source::new(b"void f(void) { g(; }\nvoid h(int a) { i(a); }");
    let uses = CFile::read(&source).uses;
    assert_eq!(uses.problems.len(), 1);
    assert_eq!(&*source.text(&uses.list.last().unwrap().name), b"i");
}

#[test]
fn types_of_a_function() {
    check_body("struct s { t c; } *d = (struct s *)b;", &["type t"]);
    check_body(
        "struct s { int c; }; g(sizeof(struct s), s);",
        &["call g", "value s"],
    );
    check(
        "void f(void) { struct s { int c; } d; } struct s *g;",
        &["struct s"],
    );
}

#[test]
fn values_in_attributes() {
    check("int a __attribute__((aligned(SIZE)));", &["value SIZE"]);
    check("int f(int a) __attribute__((format(printf, 1, 2)));", &[]);
    check(
        "struct __attribute__((__aligned__(SIZE * 2))) s { t a; };",
        &["value SIZE", "type t"],
    );
    check_body(
        "t *c __attribute__((cleanup(end))) = g(a); c->d = 1;",
        &["type t", "value end", "call g"],
    );
}

#[test]
fn macros_beside_a_star() {
    check(
        "void f(t *RESTRICT const a) { a->b = 1; }",
        &["type t", "macro RESTRICT"],
    );
    check("void f(t *RESTRICT, int);", &["type t", "macro RESTRICT"]);
}

#[test]
fn arguments_that_can_be_types() {
    check_body("a = (t[]){ 1, x };", &["type t", "value x"]);
    // `new` can be a macro: its argument doesn't say what `t` is.
    check_body(
        "b = new(t); a = sizeof(t);",
        &["call new", "value t", "valueortype t"],
    );
}

#[test]
fn types_beside_macros() {
    check("t (CDECL *a)(u *);", &["type t", "macro CDECL", "type u"]);
    check(
        "struct s { t (__cdecl *a)(u *, int); };",
        &["type t", "macro __cdecl", "type u"],
    );
    check("t a __b;", &["type t", "macro __b"]);
    check_body(
        "a = (__force __sum16)b;",
        &["macro __force", "type __sum16"],
    );
    check(
        "struct s { t *__aligned(1) *a; };",
        &["type t", "call __aligned"],
    );
}

#[test]
fn type_after_an_attribute_in_a_conversion() {
    check_body("a = (__force __sum)b;", &["macro __force", "type __sum"]);
}

#[test]
fn conversion_to_a_type_in_upper_case() {
    check("U32 a; int b = (U32)(1 << 2);", &["type U32", "type U32"]);
    check_body("a = (MAX)(1, 2);", &["call MAX"]);
}

#[test]
fn type_that_is_not_written() {
    check_body("const auto c = d; c->e = 1;", &["value d"]);
}

#[test]
fn function_as_a_parameter() {
    check(
        "void f(int g(int a), int b) { g(b); }",
        &["local pointercall g"],
    );
}

#[test]
fn macros_in_an_enum() {
    check("enum { A, LIST(b) C, D };", &["call LIST", "value b"]);
    check("enum {\nNAMES\nC,\n};", &["macro NAMES"]);
}

#[test]
fn generic() {
    check_body(
        "a = _Generic(b, t: g, default: h)(b);",
        &["type t", "value g", "value h"],
    );
    check_body("X(c:1, d:2);", &["call X", "value c", "value d"]);
}

#[test]
fn attributes_hidden_by_macros() {
    check(
        "extern __visible __wsum f(__wsum a, __wsum b);",
        &[
            "macro __visible",
            "type __wsum",
            "type __wsum",
            "type __wsum",
        ],
    );
    check(
        "static inline __quick __u64 __f(__u64 a);",
        &["macro __quick", "type __u64", "type __u64"],
    );
    check(
        "struct s { struct { int a; } __packed; int __must (*b)(t); };",
        &["macro __packed", "macro __must", "type t"],
    );
    check("struct s { t X(a); };", &["type t", "call X", "value a"]);
    check("int a asm(NAME);", &["value NAME"]);
}

#[test]
fn types_in_the_arguments_of_a_macro() {
    // `t` is given to the macro, but `t c` shows that it is not a variable.
    check(
        "DEFINE(f, t, a) { t c = a; return c; }",
        &["call DEFINE", "type t"],
    );
    check_body("g(b_t);", &["call g", "valueortype b_t"]);
}

#[test]
fn labels_as_values() {
    check_body("void *c = &&end; end: goto *c;", &[]);
    check_body("if (a && c) { }", &["value c"]);
}

#[test]
fn rare_declarators() {
    check("int (*f(u64 a))(int b) { return a; }", &["type u64"]);
    check(
        "void f(t (g)(int), int a) { g(a); }",
        &["type t", "local pointercall g"],
    );
    check_body("t *(*c)(int); c(1);", &["type t", "local pointercall c"]);
    check_body("t (*c)[2] = d; c[0];", &["type t", "value d"]);
    check_body("(*(b->g))(a);", &["fieldcall g"]);
    check_body("TYPE(int) c; c = 1;", &["call TYPE"]);
    check_body("b = (void *)NAME;", &["value NAME"]);
    check_body("return (t) (long)NAME;", &["valueortype t", "value NAME"]);
    check_body("return (u64)c;", &["type u64", "value c"]);
    check_body("a = __has_attribute(b);", &["call __has_attribute"]);
    check("struct s { TYPE(int) a; };", &["call TYPE"]);
}

#[test]
fn macro_that_defines_a_function() {
    // `g` is not one of its arguments.
    check("DEFINE(g, a) { return g(a); }", &["call DEFINE", "call g"]);
}

#[test]
fn assembly_outside_the_functions() {
    check("asm(\"a\" NAME \"b\");", &["value NAME"]);
}
