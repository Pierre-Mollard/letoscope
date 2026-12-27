//! What can be written at a place, while it is being typed: `^` is the cursor, and what follows is often broken.

use c_parser::{Cursor, CursorKind, Expression, FieldOf, Macros};

fn read(marked: &str) -> Option<Cursor> {
    let offset = marked.find('^').expect("the cursor is there");
    let code = marked.replacen('^', "", 1);
    Cursor::read(code.as_bytes(), offset, "a.c", &Macros::default())
}

/// The local names, the last one first.
fn locals(marked: &str) -> String {
    let found = read(marked).unwrap_or_else(|| panic!("nothing in {marked}"));
    // An argument can also be a field, for some macros.
    let is_name = matches!(
        found.kind,
        CursorKind::Name | CursorKind::Field(FieldOf::Argument(..))
    );
    assert!(is_name, "{:?} in {marked}", found.kind);
    let names = found.locals.iter().map(|one| &*one.name);
    names.collect::<Vec<_>>().join(" ")
}

fn kind(marked: &str) -> String {
    let Some(found) = read(marked) else {
        return "nothing".into();
    };
    match found.kind {
        CursorKind::Name => "name".into(),
        CursorKind::Field(FieldOf::Value(Expression::Unknown)) => "field of ?".into(),
        CursorKind::Field(FieldOf::Value(_)) => "field".into(),
        CursorKind::Field(FieldOf::Argument(..)) => "argument".into(),
        CursorKind::Tag(kind) => format!("{kind:?}"),
        CursorKind::Label(names) => format!("labels {}", names.join(" ")),
        CursorKind::Condition => "condition".into(),
        CursorKind::Include { is_local } => format!("include {is_local}"),
    }
}

#[test]
fn local_names() {
    for (code, expected) in [
        ("int f(int a) { int b; ^ }", "b a"),
        ("int f(int a) { int b; b = a^", "b a"),
        ("int f(int a) { int b; ^\n int c; return c; }", "b a"),
        ("int f(int a) { { int b; } { int c; g(^", "c a"),
        ("int f(int a) { for (int i = 0; ^", "i a"),
        (
            "int f(int a) { for (int i = 0; i < 2; i++) { int b; } ^",
            "a",
        ),
        ("int f(int a) { if (a) { char a; ^", "a"),
        ("int f(int a) { typedef int b; ^", "b a"),
        ("int f(int a) { extern int b; ^", "a"),
        ("int f(int a) { int b = ^", "b a"),
        ("int f(int a) { struct s b = { .c = ^", "b a"),
        ("int f(int a) { b(c[^", "a"),
        ("int f(int a) { }\nint g(void) { int b; ^", "b"),
        ("int f(int a) { }\n^", ""),
        ("^", ""),
        ("#define F(a, b) ((a) + ^", "a b"),
    ] {
        assert_eq!(locals(code), expected, "{code}");
        // What is written after the cursor changes nothing.
        assert_eq!(
            locals(&format!("{code} ) }} ]\nint z(int y) {{ }}\n")),
            expected,
            "{code}"
        );
    }
}

#[test]
fn conditions_that_are_open() {
    let code = "int f(int a) {\n#ifdef A\n    if (a) {\n        int b;\n#else\n    if (!a) {\n        int c;\n        ^";
    assert_eq!(locals(code), "c a");
    assert_eq!(locals(&code.replace('^', "\n#endif\n^")), "c b a");
    assert_eq!(
        locals("#ifdef A\nint f(int a) {\n#ifdef B\n int b; ^"),
        "b a"
    );
}

#[test]
fn part_of_a_word() {
    let found = read("int f(int size) { return si^ze; }").unwrap();
    assert_eq!(found.word, 25..27);
    assert_eq!(found.locals[0].declared, [10]);
}

#[test]
fn what_can_be_there() {
    for (code, expected) in [
        ("int f(struct s *a) { a->^", "field"),
        ("int f(struct s *a) { a->b^ = 1; }", "field"),
        ("int f(struct s *a) { a->^\n    g(a);\n}", "field"),
        ("int f(struct s *a) { g(a->b.^", "field"),
        ("struct s a = { .^", "field"),
        ("int f(void) { return ).^", "field of ?"),
        ("int a = offsetof(struct s, ^", "field"),
        ("int f(void) { return g(a, ^", "argument"),
        ("struct ^", "Struct"),
        ("int f(void) { struct a^", "Struct"),
        ("int f(enum ^", "Enum"),
        ("int f(void) { goto ^", "labels "),
        (
            "int f(int a) { goto e^; b: a = a ? 1 : 2; { end: ; } }\nint g(void) { other: ; }",
            "labels b end",
        ),
        (
            "extern \"C\" {\nint f(void) { a: ; }\nint g(void) { goto ^; b: ; }\n}",
            "labels b",
        ),
        ("#if ^", "condition"),
        ("#ifdef A^", "condition"),
        ("#if A\n#elif defined(^", "condition"),
        ("#include <^", "include false"),
        ("#include \"a/b^", "include true"),
        ("  # include_next <a^", "include false"),
        ("#include <a>^", "nothing"),
        ("// a^", "nothing"),
        ("/* a^", "nothing"),
        ("char *a = \"b^", "nothing"),
        ("char a = 'b^", "nothing"),
        ("int a = 12^", "nothing"),
        ("int a = 0x1f^", "nothing"),
        // Something new.
        ("int ^", "nothing"),
        ("int f(foo_t a^", "nothing"),
        ("enum a { B^", "nothing"),
        ("enum a { B, ^", "nothing"),
        ("#define A^", "nothing"),
        ("static ^", "name"),
        ("enum a { B = ^", "name"),
        ("int f(^", "argument"),
        ("int f(void) { return ^", "name"),
        ("int f(void) { case ^", "name"),
        ("#define A(b) ^", "name"),
    ] {
        assert_eq!(kind(code), expected, "{code}");
    }
}

/// None of them is a reason to stop.
#[test]
fn everywhere() {
    let code = "#include <a.h>\n#define A(b) ((b) + 1)\nstruct s { int a; union { int b[2]; } c; };\n\
                static int f(struct s *a, int (*b)(int)) {\n#if A(1) > 2\n    for (int i = 0; i < 2; i++) {\n#else\n    {\n#endif\n\
                goto end; } end: return b(a->c.b[1]) + A(sizeof(struct s)); }\nstruct s x = { .c = { .b = { 1, 2 } } };\n";
    for offset in 0..=code.len() {
        let _ = Cursor::read(code.as_bytes(), offset, "a.c", &Macros::default());
        let _ = Cursor::read(
            &code.as_bytes()[..offset],
            offset,
            "a.c",
            &Macros::default(),
        );
    }
    assert!(Cursor::read(b"a", 2, "a.c", &Macros::default()).is_none());
}

/// The code of the other functions is skipped, but not what they declare.
#[test]
fn what_is_before() {
    let read = |code: &str| {
        let found = read(code).unwrap();
        let names = found.types.declared.iter().map(|one| one.name.to_string());
        // They are in no order.
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    };
    let before =
        "static int one(int a) { int hidden; }\nDEFINE(two, int) { int hidden; }\nint three;\n";
    assert_eq!(
        read(&format!("{before}int f(int b) {{ int c; ^")),
        ["a", "b", "c", "f", "one", "three"]
    );
    // It isn't a function.
    let before = "struct __attribute__((packed)) { int d; } one;\nDECLARE(two) { int e; };\n#if A\nint f(int a) {\n#else\nint f(void) {\n#endif\n int hidden; }\n";
    let found = read(&format!("{before}int g(void) {{ ^"));
    assert!(
        found.iter().any(|one| one == "one") && found.iter().any(|one| one == "g"),
        "{found:?}"
    );
}
