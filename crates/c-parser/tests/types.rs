//! What the types and the expressions are, without following the names to other files.

use c_parser::{
    Argument, Base, Derived, Expression, FieldOf, Macros, Placed, PlacedIn, Source, Type, Types,
};

fn kind(kind: &Type) -> String {
    let base = match &kind.base {
        Base::Other => "other".into(),
        Base::Structure(at) => format!("{{{at}}}"),
        Base::Tag(name) => format!("struct {}", name.name),
        Base::Enum(_) => "enum".into(),
        Base::Name(name) => name.name.to_string(),
        Base::Of(inside) => format!("typeof({})", value(inside)),
    };
    let around = kind.derived.iter().map(|one| match one {
        Derived::Pointer => "pointer to ",
        Derived::Array => "array of ",
        Derived::Function => "function giving ",
    });
    around.collect::<String>() + &base
}

fn value(one: &Expression) -> String {
    match one {
        Expression::Unknown => "?".into(),
        Expression::Name(name) => name.name.to_string(),
        Expression::Typed(own) => format!("<{}>", kind(own)),
        Expression::Field(inside, name) => format!("{}.{name}", value(inside)),
        Expression::Target(inside) => format!("*({})", value(inside)),
        Expression::Address(inside) => format!("&({})", value(inside)),
        Expression::Element(inside, number) => format!("{}#{number}", value(inside)),
        Expression::Call(function, arguments) => {
            let argument = |one: &Argument| match &one.kind {
                Some(own) if one.word.is_none() => kind(own),
                _ => value(&one.value),
            };
            let arguments: Vec<_> = arguments.iter().map(argument).collect();
            format!("{}({})", value(function), arguments.join(", "))
        }
    }
}

fn read(code: &str) -> Types {
    Types::read(&Source::new(code.as_bytes()), "a.c", &Macros::default())
}

/// The type of the last name that is declared.
fn declared(code: &str) -> String {
    let types = read(code);
    let last = types.declared.iter().max_by_key(|one| one.at);
    let last = last.unwrap_or_else(|| panic!("nothing is declared in {code}"));
    format!("{}: {}", last.name, kind(&last.kind))
}

/// The structure of the last field that is used.
fn structure(code: &str) -> String {
    let types = read(code);
    let last = types.fields.iter().max_by_key(|one| one.name.start());
    match &last.unwrap_or_else(|| panic!("no field in {code}")).of {
        FieldOf::Value(inside) => value(inside),
        FieldOf::Argument(call, number) => format!("{number} in {}", value(&types.calls[*call])),
    }
}

#[test]
fn declarations() {
    for (code, expected) in [
        ("int a;", "a: other"),
        ("static const foo_t *a;", "a: pointer to foo_t"),
        (
            "struct b *a[3][4];",
            "a: array of array of pointer to struct b",
        ),
        ("struct b (*a)[3];", "a: pointer to array of struct b"),
        (
            "foo_t *(*a)(int, char);",
            "a: pointer to function giving pointer to foo_t",
        ),
        ("foo_t *a(int);", "a: function giving pointer to foo_t"),
        (
            "foo_t (*(*a)(int))(void);",
            "a: pointer to function giving pointer to function giving foo_t",
        ),
        ("struct { int c; } a;", "a: {0}"),
        ("typedef struct b { int c; } *a;", "a: pointer to {15}"),
        ("union b a = { 1 };", "a: struct b"),
        ("enum b { C } a;", "a: struct b"),
        ("extern __typeof__(b) a;", "a: typeof(b)"),
        ("_Atomic(foo_t *) a;", "a: pointer to foo_t"),
        ("struct SIZE a;", "a: struct SIZE"),
        ("struct __packed b a;", "a: struct b"),
        ("__init foo_t *a;", "a: pointer to foo_t"),
        ("foo_t a __attribute__((aligned(8)));", "a: foo_t"),
        ("foo_t b = { 1, 2 }, *a;", "a: pointer to foo_t"),
        (
            "foo_t *b = (foo_t *) c, *a = (foo_t *) d;",
            "a: pointer to foo_t",
        ),
        ("foo_t *b = c(d), *a;", "a: pointer to foo_t"),
        ("extern \"C\" foo_t a;", "a: foo_t"),
        ("extern \"C\" {\nfoo_t a;\n}", "a: foo_t"),
        (
            "void f(void) { for (foo_t *b = 0, *a; ; ) ; }",
            "a: pointer to foo_t",
        ),
        ("void f(foo_t **a) { }", "a: pointer to pointer to foo_t"),
        ("void f(foo_t a[]) { }", "a: array of foo_t"),
        ("void f(b, a) int b; foo_t *a; { }", "a: pointer to foo_t"),
        ("void f(void) { if (1) { } foo_t a; }", "a: foo_t"),
        (
            "void f(void) { b: ; foo_t *(a[3]); }",
            "a: array of pointer to foo_t",
        ),
        ("void f(void) { auto a = b->c; }", "a: typeof(*(b).c)"),
    ] {
        assert_eq!(declared(code), expected, "{code}");
    }
}

#[test]
fn expressions() {
    let with = |inside: &str| structure(&format!("void f(void) {{ x = {inside}; }}"));
    for (code, expected) in [
        ("a.z", "a"),
        ("a->z", "*(a)"),
        ("a->b.c->z", "*(*(a).b.c)"),
        ("a[1][b->c].z", "*(*(a))"),
        ("(*a).z", "*(a)"),
        ("(&a)->z", "*(&(a))"),
        ("f(1, a)->z", "*(f(?, a))"),
        ("((foo_t *)a)->z", "*(<pointer to foo_t>)"),
        ("((struct b *)a + 1)->z", "*(<pointer to struct b>)"),
        ("(*(foo_t **)a)->z", "*(*(<pointer to pointer to foo_t>))"),
        ("(foo_t *)a->z", "*(a)"),
        ("-a->z", "*(a)"),
        ("b * a->z", "*(a)"),
        ("(a + 1)->z", "*(a)"),
        ("(1 + a)->z", "*(a)"),
        ("(a = b)->z", "*(a)"),
        ("(b, a)->z", "*(a)"),
        ("(b ? a : c)->z", "*(a)"),
        ("(b ? 0 : c)->z", "*(c)"),
        ("(a ?: c)->z", "*(a)"),
        ("a++->z", "*(a)"),
        ("(++a)->z", "*(a)"),
        ("({ b; a; })->z", "*(a)"),
        ("__builtin_expect(a, 1)->z", "*(a)"),
        ("(a && b)->z", "*(?)"),
        ("\"a\".z", "?"),
        ("g(b, z)", "1 in g(b, z)"),
        ("__builtin_offsetof(struct b, z)", "<struct b>"),
        ("__builtin_offsetof(struct b, c[2].z)", "*(<struct b>.c)"),
    ] {
        assert_eq!(with(code), expected, "{code}");
    }
    let after_if = "void f(void) { if (b) (a)->z = 1; }";
    assert_eq!(structure(after_if), "*(a)");
}

#[test]
fn initializers() {
    for (code, expected) in [
        ("foo_t a = { .z = 1 };", "<foo_t>"),
        ("foo_t a[] = { { 1 }, { .z = 1 } };", "<array of foo_t>#1"),
        ("foo_t a = { .b = { .z = 1 } };", "<foo_t>.b"),
        ("foo_t a = { .b.z = 1 };", "<foo_t>.b"),
        ("foo_t a[] = { [2] = { .z = 1 } };", "*(<array of foo_t>)"),
        ("foo_t a[] = { [2].z = 1 };", "*(<array of foo_t>)"),
        ("void f(void) { g((foo_t){ .z = 1 }); }", "<foo_t>"),
        ("void f(void) { a = (foo_t){ 1 }.z; }", "<foo_t>"),
    ] {
        assert_eq!(structure(code), expected, "{code}");
    }
}

#[test]
fn fields_of_a_structure() {
    let code =
        "struct a { int b, *c : 3; struct { foo_t d; }; union e { int f; } g; int (*h)(int i); };";
    let types = read(code);
    let names = |number: usize| {
        let fields = types.structures[number].fields.iter();
        let fields = fields.map(|one| one.name.as_deref().unwrap_or("-"));
        fields.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(types.structures.len(), 3);
    assert_eq!(
        (names(0), names(1), names(2)),
        ("b c - g h".into(), "d".into(), "f".into())
    );
    assert_eq!(types.structures[2].name.as_deref(), Some("e"));
}

#[test]
fn both_sides_of_a_condition() {
    // The brackets of each side are counted alone.
    let code = "
void f(foo_t *a) {
#ifdef A
    if (a) {
#else
    if (!a) {
#endif
        a->b = 1;
    }
}
foo_t c = { .z = 1 };
";
    assert_eq!(structure(code), "<foo_t>");
    let code = "struct a {\n#ifdef A\n int b;\n#else\n long b;\n#endif\n int c; };";
    assert_eq!(read(code).structures[0].fields.len(), 3);
}

#[test]
fn values_of_macros() {
    let types =
        read("#define A(b, c) ((b *)(c))->d\n#define E f()\n#define G struct h\n#define I\n");
    let shown = types.macros.iter().map(|one| {
        let kind = one.value.kind.as_ref().map(kind).unwrap_or_default();
        format!("{} {kind}", value(&one.value.value))
    });
    let shown: Vec<_> = shown.collect();
    assert_eq!(shown, ["*(<pointer to b>).d ", "f() ", "? struct h", "? "]);
    assert_eq!(types.macros[0].fields.len(), 1);
}

#[test]
fn code_that_is_not_finished() {
    for code in [
        "",
        "}",
        ")",
        "a->",
        "->b",
        ".b",
        "struct",
        "struct {",
        "struct a { int",
        "int (*",
        "f(a->",
        "= { .a",
        "a = { .b = { ",
        "typeof(",
        "({",
        "((((a)",
        "[",
        "a[",
        "].b",
        ")->b",
        "}.b",
        "#define A(",
        "#define A ->b",
        "offsetof(",
        "offsetof(a, ",
        "va_arg(",
        "enum {",
        "for (",
        "? :",
        "a ? b",
        "extern \"C\" {",
        "(a)(b)(c)->d",
    ] {
        read(code);
        read(&format!("void f(void) {{ {code}"));
        read(&format!("int a = {code}; int b;"));
    }
}

/// zlib writes its types like this. All the definitions of a macro are there, one after the other.
#[test]
fn type_that_is_a_macro() {
    let define = "#ifdef PREFIX\n#define Bytef z_Bytef\n#endif\n#ifdef SMALL\n#define Bytef Byte FAR\n#endif\n";
    let code =
        format!("{define}struct z {{ Bytef *next, last; const Bytef **all; }};\nBytef *a;\n");
    let types = read(&code);
    let fields = types.structures[0].fields.iter();
    let fields: Vec<_> = fields
        .map(|field| field.name.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(fields, ["next", "last", "all"]);
    assert_eq!(declared(&code), "a: pointer to Byte");
}

/// As `DECLARE_FLEX_ARRAY` in Linux.
#[test]
fn field_of_a_macro_with_several_definitions() {
    let define = "#ifdef __cplusplus\n#define FLEX(T, a) T a[0]\n#else\n#define FLEX(T, a) struct { struct { } empty_ ## a; T a[]; }\n#endif\n";
    let types = read(&format!(
        "{define}struct z {{ int first; union {{ FLEX(char, one); FLEX(int, two); }}; int last; }};\n"
    ));
    let all = types.structures.iter().flat_map(|one| &one.fields);
    let all: Vec<_> = all.filter_map(|field| field.name.as_deref()).collect();
    for name in ["first", "one", "two", "last"] {
        assert!(all.contains(&name), "{name} {all:?}");
    }
}

#[test]
fn generic_selection() {
    let code = "int f(void) { return _Generic(a, const foo_t *: g(1), default: ((bar_t *)a))->b; }";
    assert_eq!(structure(code), "*(<pointer to bar_t>)");
    // Without a default, the last one.
    let code = "int f(void) { return _Generic(a, int: 1, const foo_t *: ((bar_t *)a))->b; }";
    assert_eq!(structure(code), "*(<pointer to bar_t>)");
}

/// What comes after it is still outside the functions.
#[test]
fn function_with_two_first_lines() {
    let first = "#if A\nint f(int a) {\n#elif B\nint f(char a) {\n#else\nint f(void) {\n#endif\n    return 0;\n}\n";
    assert_eq!(
        declared(&format!("{first}struct s *g;\n")),
        "g: pointer to struct s"
    );
    let nested = "#if A\n#if B\nint f(int a) {\n#else\nint f(char a) {\n#endif\n#else\nint f(void) {\n#endif\n    return 0;\n}\n";
    assert_eq!(
        declared(&format!("{nested}struct s *g;\n")),
        "g: pointer to struct s"
    );
    let block = "int f(int a) {\n#if A\n    if (a) {\n#else\n    while (a) {\n#endif\n        a = 0;\n    }\n}\n";
    assert_eq!(
        declared(&format!("{block}struct s *g;\n")),
        "g: pointer to struct s"
    );
}

/// The names that go in a structure: `run` is the field, or the number of the value.
fn placed_in(header: &str, code: &str) -> Vec<String> {
    let mut macros = Macros::default();
    macros.add("a.h", &Source::new(header.as_bytes()));
    let code = format!("#include \"a.h\"\n{code}\n");
    let types = Types::read(&Source::new(code.as_bytes()), "a.c", &macros);
    let mut placed: Vec<_> = types
        .placed
        .iter()
        .map(|one| show(one, code.as_bytes()))
        .collect();
    placed.sort();
    placed
}

fn show(one: &Placed, code: &[u8]) -> String {
    let word = &code[one.name.start()..one.name.end()];
    let name = one
        .full
        .as_deref()
        .map_or_else(|| String::from_utf8_lossy(word), |full| full.into());
    let field = match &one.field {
        PlacedIn::Number(number) => number.to_string(),
        PlacedIn::Field(field) => field.name.to_string(),
    };
    format!("{name}: {field} of {}", value(&one.of))
}

#[test]
fn placed_in_a_list() {
    let code = "struct s a[] = { { 1, f }, { &g, (foo_t)h, SIZE, i(1), j + k }, { [2] = l } };";
    let found = [
        "f: 1 of <array of struct s>#0",
        "g: 0 of <array of struct s>#1",
        "h: 1 of <array of struct s>#1",
        "l: 0 of <array of struct s>#2",
    ];
    assert_eq!(placed_in("", code), found);
    // The field is written in the file: [`Types::fields`] has it.
    assert!(placed_in("", "struct s a = { .run = f };").is_empty());
    // Each side of the `#if` starts from the same number.
    let code = "struct s a = { 1,\n#if A\n    2, f,\n#else\n    g,\n#endif\n    3 };";
    assert_eq!(
        placed_in("", code),
        ["f: 2 of <struct s>", "g: 1 of <struct s>"]
    );
}

/// Only the macro says which field it is.
#[test]
fn placed_by_a_macro() {
    let header = "#define __ATTR(_name, _show) { .attr = { .name = #_name }, .show = (_show) }\n\
                  #define ATTR(_name, _show) struct attr attr_##_name = __ATTR(_name, _show)\n\
                  #define ATTR_RO(_name) ATTR(_name, _name##_show)\n\
                  #define VALUES(name, function, count) name, count, function\n\
                  #define set_run(a, f) do { (a)->run = f; } while (0)\n\
                  #define call(f) run((f), 1)\n#define both(a, f) ((a) == f)\n";
    let check =
        |code: &str, expected: &[&str]| assert_eq!(placed_in(header, code), expected, "{code}");
    check("static ATTR(a, f);", &["f: show of <struct attr>"]);
    check("static ATTR_RO(a);", &["a_show: show of <struct attr>"]);
    check(
        "struct s a = { 1, __ATTR(b, f) };",
        &["f: show of <struct s>#1"],
    );
    check(
        "struct s a[] = { { VALUES(\"a\", f, 1), g } };",
        &[
            "f: 2 of <array of struct s>#0",
            "g: 3 of <array of struct s>#0",
        ],
    );
    check(
        "void f(struct s *a) { set_run(&a->b, g); }",
        &["g: run of *(&(*(a).b))"],
    );
    // They are not in a structure.
    check("void f(struct s *a) { call(g); both(a, g); }", &[]);
    // Of several definitions, the first one that stores it.
    let header = "#if A\n#define RUN(f) { }\n#elif B\n#define RUN(f) { 1, f }\n#else\n#define RUN(f) { f }\n#endif\n";
    let found = placed_in(header, "struct s a = RUN(f);");
    assert_eq!(found, ["f: 1 of <struct s>"]);
}

/// The file that includes it has the macros.
#[test]
fn placed_after_the_includer() {
    let before =
        "#include \"a.h\"\nint a = 1;\n#ifdef B\n#define ENTRY(a, f) a, f\n#define TABLE s\n";
    let code = "struct TABLE table[] = {\n{ENTRY(1, f)},\n};\n";
    let (source, before) = (Source::new(code.as_bytes()), Source::new(before.as_bytes()));
    let placed = Types::placed_after(&source, &before, "a.c", &Macros::default());
    let placed: Vec<_> = placed
        .iter()
        .map(|one| show(one, code.as_bytes()))
        .collect();
    // `TABLE` can be followed from where it is written.
    assert_eq!(placed, ["f: 1 of <array of struct TABLE>#0"]);
}
