//! The small changes of the code: a macro by its text, the two sides of an operator or of an `if`, and the code of a function between a
//! header and its `.c` file.

mod common;

use c_queries::{Rewrite, rewrites};
use common::{World, cursor, read};

fn ask(marked: &str) -> (Vec<Rewrite>, World, Vec<common::File>) {
    let files = read(marked);
    let world = World::new(&files);
    let found = {
        let (file, offset) = cursor(&files);
        world.ask(|code| rewrites(code, &file.path, file.code.as_bytes(), offset))
    };
    (found, world, files)
}

/// The text of each file that changes.
fn changed(marked: &str, title: &str) -> Vec<String> {
    let (found, _, files) = ask(marked);
    let titles: Vec<&str> = found.iter().map(|one| &*one.title).collect();
    let one = found.iter().find(|one| one.title.starts_with(title));
    let one = one.unwrap_or_else(|| panic!("no `{title}` in {titles:?}"));
    let text = |path: &str| {
        let file = files.iter().find(|file| file.path == *path).unwrap();
        file.code.clone()
    };
    let changes = one.changes.iter().map(|(path, edits)| {
        let mut text = text(path);
        let mut edits = edits.clone();
        edits.sort_by_key(|(range, _)| range.start);
        for (range, new) in edits.into_iter().rev() {
            text.replace_range(range, &new);
        }
        text.trim_end().to_owned() + "\n"
    });
    changes.collect()
}

const START: &str = "// file: a.c
#define MAX 10
#define SUM(a, b) ((a) + (b))
#define NAME(a) #a
#define DOUBLE(a) SUM(a, a)
int run(int a);
int f(int a, int b, int *p)
{
    ";

fn inside(code: &str) -> String {
    format!("{START}{code}\n    return 0;\n}}\n")
}

/// The statement after a change.
fn becomes(code: &str, title: &str) -> String {
    let found = changed(&inside(code), title).remove(0);
    let start = START.split_once('\n').unwrap().1;
    let end = "\n    return 0;\n}\n";
    found[start.len()..].strip_suffix(end).unwrap().to_owned()
}

fn has(code: &str, title: &str) -> bool {
    let (found, ..) = ask(&inside(code));
    found.iter().any(|one| one.title.starts_with(title))
}

#[test]
fn sides_of_an_operator() {
    for (code, expected) in [
        ("if (a ^== 1) b = 2;", "if (1 == a) b = 2;"),
        ("b = a ^< b && a;", "b = b > a && a;"),
        ("b = a + 1 ^>= b * 2;", "b = b * 2 <= a + 1;"),
        ("return a ^+ b;", "return b + a;"),
        ("b = a - b ^+ 3;", "b = 3 + (a - b);"),
        ("b = p[0] ^* (a + 1);", "b = (a + 1) * p[0];"),
        ("run(a ^| 1);", "run(1 | a);"),
        ("b = a ? a ^!= b : 2;", "b = a ? b != a : 2;"),
        ("b = -a ^== *p;", "b = *p == -a;"),
        ("b = run(a) ^== 3;", "b = 3 == run(a);"),
    ] {
        assert_eq!(becomes(code, "swap"), expected, "{code}");
    }
    for code in [
        // The order of the calls would change.
        "b = run(1) ^+ run(2);",
        "b = a ^- 1;",
        "b = a ^&& b;",
        "b = (int)^*p;",
        "b = a == b ^== 1;",
        "b = ^&a - p;",
    ] {
        assert!(!has(code, "swap"), "{code}");
    }
}

#[test]
fn sides_of_an_if() {
    for (code, expected) in [
        (
            "^if (a) { run(1); } else { run(2); }",
            "if (!a) { run(2); } else { run(1); }",
        ),
        (
            "if (a == b) run(1); ^else run(2);",
            "if (a != b) run(2); else run(1);",
        ),
        (
            "^if (!a) run(1); else { b = 2; }",
            "if (a) { b = 2; } else run(1);",
        ),
        (
            "^if (!(a < b)) run(1); else run(2);",
            "if (a < b) run(2); else run(1);",
        ),
        (
            "^if (a < b) run(1); else run(2);",
            "if (!(a < b)) run(2); else run(1);",
        ),
        (
            "^if (a && b) run(1); else run(2);",
            "if (!(a && b)) run(2); else run(1);",
        ),
    ] {
        assert_eq!(becomes(code, "invert"), expected, "{code}");
    }
    for code in [
        "^if (a) run(1);",
        "^if (a) run(1); else if (b) run(2); else run(3);",
        "^if (a) {\n#ifdef X\n    run(1);\n#endif\n    } else run(2);",
    ] {
        assert!(!has(code, "invert"), "{code}");
    }
}

#[test]
fn macro_by_its_text() {
    for (code, expected) in [
        ("b = M^AX;", "b = 10;"),
        ("b = S^UM(a, 2 * b) + 1;", "b = ((a) + (2 * b)) + 1;"),
        ("b = D^OUBLE(MAX);", "b = SUM(MAX, MAX);"),
        ("run(N^AME(a b)[0]);", "run(\"a b\"[0]);"),
    ] {
        assert_eq!(becomes(code, "replace"), expected, "{code}");
    }
    assert!(!has("b = r^un(1);", "replace"));
    // Each side of an `#if` has its own one.
    let two = "// file: a.c\n#ifdef X\n#define A 1\n#else\n#define A 2\n#endif\nint b = ^A;\n";
    assert!(ask(two).0.is_empty());
}

#[test]
fn code_from_a_header() {
    let files = "// file: a.c\n#include \"a.h\"\nint g(void) { return size(1); }\n\
                 // file: a.h\n#define ONE 1\n/* How big. */\nstatic inline int si^ze(int a)\n{\n    return a + ONE;\n}\n";
    let expected = [
        "#define ONE 1\n/* How big. */\nint size(int a);\n",
        "#include \"a.h\"\nint g(void) { return size(1); }\n\nint size(int a)\n{\n    return a + ONE;\n}\n",
    ];
    assert_eq!(changed(files, "move the code of `size` to `a.c`"), expected);
}

#[test]
fn code_to_a_header() {
    let files = |code: &str| {
        format!(
            "// file: a.h\nstruct s {{ int a; }};\nstruct hidden;\n#define ONE 1\n/* How big. */\nint size(struct s *s);\n\
             // file: a.c\n#include \"a.h\"\nstruct hidden {{ int b; }};\nstatic int own;\n\nint si^ze(struct s *s)\n{{\n    {code}\n}}\n\nint g(void) {{ return 1; }}\n"
        )
    };
    let expected = [
        "#include \"a.h\"\nstruct hidden { int b; };\nstatic int own;\n\nint g(void) { return 1; }\n",
        "struct s { int a; };\nstruct hidden;\n#define ONE 1\n/* How big. */\nstatic inline int size(struct s *s)\n{\n    return s->a + ONE;\n}\n",
    ];
    let found = changed(
        &files("return s->a + ONE;"),
        "move the code of `size` to `a.h`",
    );
    assert_eq!(found, expected);
    // Something that only the `.c` file has.
    for code in ["return s->a + own;", "return ((struct hidden *)s)->b;"] {
        assert!(ask(&files(code)).0.is_empty(), "{code}");
    }
}
