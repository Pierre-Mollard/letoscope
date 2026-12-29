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
    // C23
    check_body(
        "a = (static foo[]){ g } + (constexpr struct c){ .d = h }.d;",
        &["type foo", "value g", "struct c", "value h in .d"],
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
fn arguments_for_all_the_parts_of_a_macro() {
    check(
        "EVENT(name, PROTO(struct s *a, int b), ARGS(a, b), CODE(c->d = b; g(a);));\nint d = X(b);",
        &[
            "call EVENT",
            "value name",
            "call PROTO",
            "struct s",
            "call ARGS",
            "call CODE",
            "value c",
            "call g",
            "call X",
            "value b",
        ],
    );
    // Only for the macro: `g` is called with something global.
    check(
        "int d = X(Y(int a), a) + g(b);",
        &["call X", "call Y", "call g", "value b"],
    );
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

#[test]
fn variable_of_a_loop() {
    let check = |body: &str, expected: &[&str]| {
        check(&format!("int g; int f(void) {{ {body} }}"), expected);
    };
    check("for (int g = 0;;) h(g); return g;", &["call h", "value g"]);
    check(
        "for (int g = 0;;) { h(g); } return g;",
        &["call h", "value g"],
    );
    check("for (int g = 0; g < 3; g++); return g;", &["value g"]);
    check(
        "for (int g = 0;;) if (g) h(g); else if (g) i(g); else { j(g); } return g;",
        &["call h", "call i", "call j", "value g"],
    );
    check(
        "for (int g = 0;;) if (g) h(g); g++;",
        &["call h", "value g"],
    );
    check(
        "for (int g = 0;;) do h(g); while (g); g++;",
        &["call h", "value g"],
    );
    check(
        "for (int g = 0;;) while (g) h(g); g++;",
        &["call h", "value g"],
    );
    check(
        "for (int g = 0;;) for (int i = 0;;) h(g, i); g = i;",
        &["call h", "value g", "value i"],
    );
    check(
        "for (int i = 0;;) if (i) for (int g = 0;;) h(g); else j(g, i);",
        &["call h", "call j", "value g"],
    );
    // The variable of the function comes back.
    check("int g; for (int g = 0;;) h(g); return g;", &["call h"]);
}

#[test]
fn function_inside_a_function() {
    check(
        "int a; void f(void) { int g(int a) { return h(a); } return g(1) + a; }",
        &["call h", "value a"],
    );
    check(
        "void f(void) {\n#ifdef A\nint g(int a) { return a; }\n#endif\nint (*h)(int) = 0;\n\
         #ifndef A\nint g(int a) { return a; }\n#endif\nh(1); g(2); }",
        &["local pointercall h"],
    );
}

#[test]
fn gnu_types() {
    for name in [
        "__int128",
        "_Float128",
        "__float128",
        "_Decimal64",
        "_BitInt(12)",
        "__complex__ double",
        "__typeof_unqual__(a)",
    ] {
        check_body(
            &format!("{name} c = X; c = ({name})Y;"),
            &["value X", "value Y"],
        );
    }
    check_body("a = __real__ X + __imag__ y;", &["value X", "value y"]);
    check_body("__SIZE_TYPE__ c; c = 1;", &["type __SIZE_TYPE__"]);
}

#[test]
fn gnu_labels() {
    check_body(
        "__label__ c, d; c: g(); goto d; d: h();",
        &["call g", "call h"],
    );
    check_body("void *c = &&end; goto *c; end: ;", &[]);
    check_body("goto *g; goto *h(a);", &["value g", "call h"]);
    check_body(
        "switch (a) { case X ... Y: g(); }",
        &["value X", "value Y", "call g"],
    );
    check_body(
        "asm goto(\"jmp %l1\" : : \"r\"(X) : \"cc\" : end); end: g();",
        &["value X", "call g"],
    );
    check_body("a = ({ int c = X; g(c); c; });", &["value X", "call g"]);
}

/// The type of the values of an enum, and an attribute before the name of a type: both since C23.
#[test]
fn types_of_c23() {
    check("enum e : foo_t;", &["type foo_t"]);
    check("enum [[deprecated]] e : foo_t { A };", &["type foo_t"]);
    check(
        "struct s { enum e : foo_t { A } a; enum g b : X; enum g : Y; };",
        &["type foo_t", "enum g", "value X", "enum g", "value Y"],
    );
    check(
        "struct s { struct [[gnu::packed]] t { foo_t a; } b; };",
        &["type foo_t"],
    );
    check("struct s { struct [[gnu::packed]] t b; };", &["struct t"]);
    check_body("enum e : int; enum h : foo_t { A } c = A;", &["type foo_t"]);
    check_body(
        "struct [[deprecated]] t { int c; } d = { 1 }; d.c = u8'a';",
        &[],
    );
}

#[test]
fn attributes_everywhere() {
    check_body(
        "foo_t c __attribute__((aligned(X))) = Y;",
        &["type foo_t", "value X", "value Y"],
    );
    check_body("__attribute__((vector_size(16))) int c = {1}; c = c;", &[]);
    check_body("alignas(foo_t) char c[8]; c[0] = 1;", &["type foo_t"]);
    check_body("foo_t alignas(8) c; c = 1;", &["type foo_t"]);
    check(
        "int f(int a) [[gnu::pure]]; [[nodiscard(\"g\")]] int h(void) { return X; }",
        &["value X"],
    );
    check(
        "int (__attribute__((const)) f)(a, b) int a; int b; { return a + b; }",
        &[],
    );
    check(
        "enum e { A [[deprecated]], B = X, C [[gnu::unused]] = 2 };",
        &["value X"],
    );
    check(
        "void f(void) { union { int a; } __b; __b.a = X; }",
        &["value X in .a"],
    );
    // An attribute, or a variable.
    check_body(
        "struct s { int c; } __packed; struct s d;",
        &["macro __packed"],
    );
    check_body("struct { int c; } __d; __d.c = 1;", &[]);
    check_body("char alignas(16) c[4]; g(c);", &["call g"]);
}

#[test]
fn called_values() {
    check_body("(a ? g : h)(1);", &["value g", "value h"]);
    check_body(
        "((foo_t)g)(1); ((foo_t)a)(1);",
        &["type foo_t", "value g", "type foo_t"],
    );
    // Not the ones inside brackets, nor a field of what is converted.
    check_body(
        "(*((struct s *)a)->g)(1); (*b[a ? 0 : 1].h)(2); (*i[a ? 0 : 1])(3);",
        &["struct s", "fieldcall g", "fieldcall h", "pointercall i"],
    );
}

#[test]
fn parameters_without_a_name() {
    check("int f(int a, foo_t) { return a; }", &["type foo_t"]);
    check("int f(a, b) { return a + b; }", &[]);
    check(
        "typedef char *str; int f(str) char *str; { *str = 1; return g(str); }",
        &["call g"],
    );
}

#[test]
fn old_values() {
    check("int a[] { X, Y };", &["value X", "value Y"]);
    check("int *a &b;", &["value b"]);
    check(
        "struct s { int c; } a[] { { X }, { g } };",
        &["value X", "value g"],
    );
}

#[test]
fn types_that_are_not_written() {
    check_body("register c; c = X;", &["value X"]);
    check_body("register c, d; auto e[2]; c = d + e[1];", &[]);
    check("*a; (*b)(); int f(void) { return X; }", &["value X"]);
}

#[test]
fn words_added_to_c_later() {
    check(
        "int inline, bool; void f(void) { inline = bool + X; bool = 1; }",
        &["value inline", "value bool", "value X", "value bool"],
    );
    check("inline() { } void f(void) { inline(); }", &["call inline"]);
    check(
        "const(a, b) int a; { return a; } void f(void) { const char *c; const(c, 1); }",
        &["call const"],
    );
    check_body(
        "struct { int restrict; } c; c.restrict = 1; b->typeof = X;",
        &["value X in .typeof"],
    );
    // They keep their meaning everywhere else.
    check("static inline bool f(bool a) { return a; }", &[]);
    check_body("bool c = a; typeof(a) d = c; asm(\"nop\");", &[]);
    check(
        "int bool; void f(int a) { a = bool * 2; g(bool); a = (bool); }",
        &["value bool", "call g", "value bool", "value bool"],
    );
}

#[test]
fn global_names_declared_in_a_function() {
    check_body("int c = 1; { extern int c; a = c; } a = c;", &["value c"]);
    check_body(
        "int (*c(void))[3]; int *(*d)(void); g(c, d);",
        &["call g", "value c"],
    );
}

#[test]
fn functions_from_a_typedef() {
    check(
        "typedef void g_t(int); typedef void (*h_t)(int); g_t g, i; extern g_t *j; h_t h;\n\
         void f(void) { g(1); i(2); j(3); h(4); }",
        &[
            "type g_t",
            "type g_t",
            "type h_t",
            "call g",
            "call i",
            "pointercall j",
            "pointercall h",
        ],
    );
}

#[test]
fn macros_in_attributes() {
    check(
        "struct __attribute__((scalar_storage_order(ORDER))) s { int a; };\n\
         int f(int a __attribute__((deprecated(TEXT)))) { return a; }",
        &["value ORDER", "value TEXT"],
    );
}

/// A macro with a definition for each place gives statements to a structure too.
#[test]
fn statements_in_a_structure() {
    check(
        "struct s { b->c = X; d |= 1; g_t e; h_t *i; };\n\
         void f(void) { b->c = 1; d = 2; g_t j; }",
        &[
            "value b",
            "value X in .c",
            "value d",
            "type g_t",
            "type h_t",
            "value b",
            "value d",
            "type g_t",
        ],
    );
}
