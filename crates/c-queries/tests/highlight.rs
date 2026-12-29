//! What goes with the word under the cursor.

mod common;

use c_queries::{Access, highlights};
use common::{World, cursor, read};

/// `[[...]]` are the places. Gives how each one is used.
#[track_caller]
fn check(text: &str) -> String {
    let files = read(&format!("// file: a.c\n{text}\n"));
    let (file, offset) = cursor(&files);
    let code = file.code.as_bytes();
    let found = World::new(&files).ask(|project| highlights(project, &file.path, code, offset));
    let words: Vec<_> = found.iter().map(|one| one.word.clone()).collect();
    assert_eq!(words, file.expected, "{text}");
    let access = found.iter().map(|one| match one.access {
        Some(Access::Read) => 'r',
        Some(Access::Write) => 'w',
        None => '-',
    });
    access.collect()
}

/// The places of the same file, for the name under the cursor.
#[test]
fn highlights_of_a_name() {
    for text in [
        // Another `i` is in another function.
        "
// file: a.c
int f(int [[i]]) { [[i^]]++; return [[i]]; }
int g(int i) { return i; }
",
        // All the sides, and nothing from the other files.
        "
// file: a.h
void push(int a);
// file: a.c
#include \"a.h\"
#ifdef FAST
void [[push]](int a) { }
#else
void [[push]](int a) { }
#endif
void f(int push_more) { [[p^ush]](1); }
",
        // The same field, and not one with the same name.
        "
// file: a.c
struct a { int [[size]]; };
struct b { int size; };
int f(struct a *a, struct b *b) { return a->[[^size]] + b->size; }
",
        // Another word for the same thing.
        "
// file: a.c
void [[zmalloc]](int a) { }
#define s_malloc [[zmalloc]]
void f(void) { s_malloc(1); [[zmalloc^]](2); }
",
        "
// file: a.c
void f(void) { ^; }
",
    ] {
        let files = read(text);
        let (file, offset) = cursor(&files);
        let code = file.code.as_bytes();
        let found = World::new(&files).ask(|project| highlights(project, &file.path, code, offset));
        let words: Vec<_> = found.into_iter().map(|one| one.word).collect();
        assert_eq!(words, file.expected, "{text}");
    }
}

#[test]
fn written_or_read() {
    let used = check(
        "void g(int *);\nvoid f(void) {\n  int [[a]] = 1, b;\n  [[a]] = [[a]] + 1; [[^a]]++; --[[a]]; [[a]] <<= 2;\n  b = [[a]]; g(&[[a]]);\n  if ([[a]] == 1 && b) b = -[[a]];\n}",
    );
    assert_eq!(used, "wwrwwwrrrr");
    assert_eq!(
        check("int [[a]];\nint f(void) { [[^a]] = 2; return [[a]]; }"),
        "-wr"
    );
    let field = "struct s { int [[a]]; int *b; };\nint f(struct s *s) { s->[[^a]] = 1; ++s->b[0]; return s->[[a]]; }\nstruct s all = { .[[a]] = 3 };";
    assert_eq!(check(field), "-wrw");
    assert_eq!(
        check("static int [[t]][2] = { 1 };\nint f(void) { ++[[^t]][1]; return *[[t]]; }"),
        "wrr"
    );
    // A function is neither.
    assert_eq!(check("void [[f]](void);\nvoid g(void) { [[^f]](); }"), "--");
}

#[test]
fn keywords() {
    for text in [
        "int f(int a) { [[^if]] (a) { if (a) ; } [[else]] [[if]] (a > 1) return 1; [[else]] return 2; }",
        "int f(int a) { [[return]] 1; { [[retu^rn]] 2; } }\nint g(void) { return 3; }",
        "void f(int a) { [[for]] (;;) { while (a) break; if (a) [[break^]]; [[continue]]; } }",
        "void f(int a) { [[do]] { if (a) [[continue]]; } [[^while]] (a); while (a) ; }",
        "void f(int a) {\n  while (a) [[^switch]] (a) {\n  [[case]] 1: [[break]];\n  [[case]] A ? 2 : 3: { [[break]]; }\n  [[default]]: continue;\n  }\n}",
        "void f(int a) { [[while]] (a) switch (a) { case 1: [[^continue]]; default: break; } }",
        // The loops of the kernel are macros.
        "void f(int a) { while (a) { [[list_for_each]](p, a) { if (a) [[^break]]; } break; } }",
        "int f(int a) { int b[] = { 1, 2 }; int c = ({ [[^if]] (a) ; [[else]] ; 1; }); return c; }",
        // The label.
        "int f(int a) { if (a) ^goto [[end]]; a = 1; [[end]]: return a; }",
        "// a comment with if^\nint a;",
        "int a; if^",
        "void f(void) { [[bre^ak]]; }",
    ] {
        check(text);
    }
}

#[test]
fn sides_of_an_if() {
    let text = "[[#if]] A\nint a;\n# if B\n# endif\n[[#^elif]] C\n[[#else]]\n[[#  endif]] // A\nint b;\n#if D\n#endif";
    check(text);
    check("#if A\n[[#^ifdef]] B\n[[#endif]]\n#endif");
    // On the name of the condition, it is the name.
    check("#define [[LOG]] 1\n#if [[LO^G]]\n#endif");
}

/// What is being written can be anything.
#[test]
fn broken_code() {
    for code in [
        "{",
        "void f(void) { if (",
        "void f(void) { switch (a) { case",
        "do",
        "void f(void) { goto",
        "#if",
        "#else\n#endif",
        "}}}",
    ] {
        for (at, _) in code.char_indices() {
            let files = read(&format!("// file: a.c\n{code}\n"));
            World::new(&files).ask(|project| highlights(project, "a.c", code.as_bytes(), at));
        }
    }
}
