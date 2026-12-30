//! The sizes and the values in `K`. The answers are those of GCC.

mod common;

use std::sync::Arc;

use c_linker::GivenBuild;
use c_queries::Measured;
use common::{World, cursor, read};

/// What is known of the name under the cursor. `bits` are those of the selected build.
fn measured(marked: &str, bits: Option<u8>) -> Vec<Measured> {
    let files = read(marked);
    let (file, offset) = cursor(&files);
    let mut world = World::new(&files);
    world.build = bits.map(|bits| {
        Arc::new(GivenBuild {
            bits: Some(bits),
            ..GivenBuild::default()
        })
    });
    let found = world.hover(&file.path, offset);
    let found = found.unwrap_or_else(|| panic!("nothing for {marked}"));
    found.shown[0].measured.clone()
}

/// `12`, or `16 on 64 bits, 8 on 32 bits`.
fn shown(marked: &str, what: impl Fn(&Measured) -> Option<i128>) -> String {
    let found = measured(marked, None);
    let found = found.iter().filter_map(|one| {
        let value = what(one)?;
        Some(match one.bits {
            Some(bits) => format!("{value} on {bits} bits"),
            None => value.to_string(),
        })
    });
    found.collect::<Vec<_>>().join(", ")
}

/// The size and the alignment of a variable `^a`, after some code.
fn size(code: &str) -> String {
    let marked = format!("// file: a.c\n{code}");
    let size = shown(&marked, |one| Some(one.size?.size.into()));
    let align = shown(&marked, |one| Some(one.size?.align.into()));
    format!("{size} / {align}")
}

fn value(expression: &str) -> String {
    let code = "struct point { char c; int x[2]; struct point *next; };\n\
                enum color { RED, GREEN = 4, BLUE, LAST = BLUE * 2 + 1 };\n\
                static const unsigned half = 100 / 3;\nstatic short table[] = { 1, 2, 3 };\nchar text[] = \"abc\\n\";\n\
                #define COUNT(a) (sizeof(a) / sizeof((a)[0]))\n";
    let marked = format!("// file: a.c\n{code}#define ONE ({expression})\nint b = O^NE;\n");
    shown(&marked, |one| one.value)
}

#[test]
fn numbers_and_pointers() {
    assert_eq!(size("unsigned long long ^a;"), "8 / 8");
    assert_eq!(size("const short int ^a;"), "2 / 2");
    assert_eq!(
        size("long ^a;"),
        "8 on 64 bits, 4 on 32 bits / 8 on 64 bits, 4 on 32 bits"
    );
    assert_eq!(
        size("char *(*^a[3])(int);"),
        size("struct { void *b, *c, *d; } ^a;")
    );
    assert_eq!(size("char (*^a)[3];"), size("long ^a;"));
    assert_eq!(size("char ^a[3][4];"), "12 / 1");
    assert_eq!(size("int ^a[] = { 1, 2, 3 };"), "12 / 4");
    assert_eq!(size("char ^a[] = \"ab\" ;"), "3 / 1");
    assert_eq!(
        size("typedef int four __attribute__((vector_size(16)));\nfour ^a;"),
        "16 / 16"
    );
    // Nothing gives this type.
    assert_eq!(size("gint ^a;"), " / ");
}

#[test]
fn structures() {
    assert_eq!(size("struct { char b; int c; char d; } ^a;"), "12 / 4");
    assert_eq!(size("union { char b[5]; int c; } ^a;"), "8 / 4");
    assert_eq!(
        size("struct __attribute__((packed)) { char b; int c; } ^a;"),
        "5 / 1"
    );
    assert_eq!(
        size("struct { char b; int c; } __attribute__((packed, aligned(2))) ^a;"),
        "6 / 2"
    );
    assert_eq!(
        size("#define PACKED __attribute__((__packed__))\nstruct { char b; int c PACKED; } ^a;"),
        "5 / 1"
    );
    assert_eq!(
        size(
            "#pragma pack(push, 1)\nstruct b { char b; int c; };\n#pragma pack(pop)\nstruct b ^a;"
        ),
        "5 / 1"
    );
    assert_eq!(
        size(
            "#pragma pack(push, 1)\n#pragma pack(pop)\nstruct b { char b; int c; };\nstruct b ^a;"
        ),
        "8 / 4"
    );
    assert_eq!(
        size("struct { char b; char c __attribute__((aligned(8))); } ^a;"),
        "16 / 8"
    );
    assert_eq!(size("struct { int count; char rest[]; } ^a;"), "4 / 4");
    // It contains a pointer to itself.
    assert_eq!(
        size("struct b { struct b *next; };\nstruct b ^a[2];"),
        size("long ^a[2];")
    );
    // Words that aren't known: most of them change nothing.
    assert_eq!(
        size("struct { char __user *b; __weird int c __guarded; } ^a[4];"),
        size("long ^a[8];")
    );
    assert_eq!(
        size("struct { char b; int c ____cacheline_aligned; } ^a;"),
        " / "
    );
    assert_eq!(size("struct { char b; FIELDS; } ^a;"), " / ");
    // Bits.
    assert_eq!(size("struct { unsigned a : 3, b : 30; } ^a;"), "8 / 4");
    assert_eq!(
        size("struct { unsigned char a : 3, : 0, b : 5; } ^a;"),
        "2 / 1"
    );
    assert_eq!(size("struct { char a; unsigned b : 24; } ^a;"), "4 / 4");
    assert_eq!(size("struct { char a; unsigned b : 25; } ^a;"), "8 / 4");
}

#[test]
fn constants() {
    assert_eq!(value("LAST"), "11");
    assert_eq!(
        value("sizeof(struct point)"),
        "24 on 64 bits, 16 on 32 bits"
    );
    assert_eq!(value("__builtin_offsetof(struct point, x[1])"), "8");
    assert_eq!(
        value("(unsigned long)&((struct point *)0)->next"),
        "16 on 64 bits, 12 on 32 bits"
    );
    assert_eq!(value("half + BLUE"), "38");
    assert_eq!(value("COUNT(table) + sizeof text"), "8");
    assert_eq!(value("(unsigned char)-1 + 'a'"), "352");
    assert_eq!(value("-1 < sizeof(int)"), "0");
    assert_eq!(value("~0u"), "4294967295");
    assert_eq!(value("0x80000000 >> 4 | 1 << 2"), "134217732");
    assert_eq!(value("sizeof(int) == 4 ? 7 : unknown()"), "");
    // A variable is not a constant.
    assert_eq!(value("b + 1"), "");
}

#[test]
fn of_an_enum() {
    let ask = |marked: &str| shown(marked, |one| one.value);
    assert_eq!(ask("// file: a.h\nenum { A = 1 << 3, B, ^C };"), "10");
    // Nobody knows if `B` is there.
    let files =
        "// file: a.h\nenum {\n\tA,\n#ifdef HAVE_B\n\tB,\n#endif\n\tC,\n\tD = 9,\n\tE\n};\n";
    let found = measured(&files.replace("C,", "^C,"), None);
    assert_eq!(
        (found[0].value, found[0].depends_on_build),
        (None, Some("value"))
    );
    assert_eq!(ask(&files.replace("E\n", "^E\n")), "10");
    // Where `B` is there, `A` is too.
    assert_eq!(ask(&files.replace("B,\n", "^B,\n")), "1");
}

#[test]
fn places_of_the_fields() {
    let code = "// file: a.c\nstruct a {\n\tchar one;\n\tstruct { short two; union { int three; char four; }; } in;\n\
                \tunsigned five : 3;\n\tunsigned six : 4;\n\tlong seven;\n};\nint f(struct a *a) { return a->NAME; }\n";
    let place = |name: &str, bits: u8| {
        let marked = code.replace("NAME", &format!("^{name}"));
        let found = measured(&marked, Some(bits));
        let field = found[0].field.clone().unwrap();
        (field.start, field.length, found[0].hole)
    };
    assert_eq!(place("one", 64), (0, 8, 24));
    assert_eq!(place("five", 64), (96, 3, 0));
    assert_eq!(place("six", 64), (99, 4, 25));
    assert_eq!(place("seven", 64), (128, 64, 0));
    assert_eq!(place("seven", 32), (128, 32, 0));
    let found = measured(&code.replace("struct a {", "struct ^a {"), Some(64));
    let layout = found[0].layout.as_ref().unwrap();
    let names: Vec<_> = layout
        .fields
        .iter()
        .map(|one| (&*one.name, one.start / 8))
        .collect();
    let expected = [
        ("one", 0),
        ("in", 4),
        ("in.two", 4),
        ("in.three", 8),
        ("in.four", 8),
        ("five", 12),
        ("six", 12),
        ("seven", 16),
    ];
    assert_eq!(names, expected);
    assert_eq!(layout.size.unwrap().size, 24);
}

/// `#if` in a structure: only the selected build can say it.
#[test]
fn it_depends_on_the_build() {
    let code = "// file: a.c\nstruct ^a {\n\tint one;\n#ifdef CONFIG_A\n\tint two;\n#endif\n\tint three;\n};\n";
    let found = measured(code, None);
    assert_eq!(
        (found[0].size, found[0].depends_on_build),
        (None, Some("size"))
    );
    // The first fields are still known.
    let fields = &found[0].layout.as_ref().unwrap().fields;
    assert_eq!((fields.len(), fields[0].start), (1, 0));
    let code = code.replace("CONFIG_A", "CONFIG_64BIT");
    let sizes: Vec<_> = measured(&code, None)
        .iter()
        .map(|one| (one.bits, one.size.unwrap().size))
        .collect();
    assert_eq!(sizes, [(Some(64), 12), (Some(32), 8)]);
}

/// The headers of the computer say nothing for another processor, except for the names of the standard.
#[test]
fn types_of_the_system() {
    let files = "// file: /usr/include/stdint.h\ntypedef unsigned long uint64_t;\ntypedef long time_t;\n\
                 // file: a.c\n#include <stdint.h>\nTYPE ^a;\n";
    let ask = |name: &str| {
        shown(&files.replace("TYPE", name), |one| {
            Some(one.size?.size.into())
        })
    };
    assert_eq!(ask("uint64_t"), "8");
    assert_eq!(ask("time_t"), "8 on 64 bits");
}

/// `sizeof` itself, also with the local names.
#[test]
fn on_sizeof() {
    let ask = |marked: &str| shown(&format!("// file: a.c\n{marked}"), |one| one.value);
    assert_eq!(
        ask("void f(void) { char buffer[32]; g(size^of(buffer)); }"),
        "32"
    );
    assert_eq!(
        ask("void f(short a[4]) { short b[4]; g(s^izeof(b) / 2); }"),
        "8"
    );
    assert_eq!(
        ask("struct a { int b; short c; };\nint d = _Ali^gnof(struct a);"),
        "4"
    );
}
