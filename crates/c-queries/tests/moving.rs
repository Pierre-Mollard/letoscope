//! A function goes to another file.

mod common;

use c_queries::move_function;
use common::{World, read};

/// The files after the move of the function under `^` to `b.c`, then what is left to do.
fn moved(text: &str) -> Result<String, String> {
    moved_to(text, "b.c")
}

fn moved_to(text: &str, target: &str) -> Result<String, String> {
    let files = read(text);
    let from = files.iter().find(|file| file.cursor.is_some()).unwrap();
    let found = World::new(&files).ask(|code| {
        move_function(
            code,
            &from.path,
            from.code.as_bytes(),
            from.cursor.unwrap(),
            target,
        )
    })?;
    let mut out = String::new();
    for (path, places) in &found.changes {
        let file = files.iter().find(|file| file.path == *path).unwrap();
        let mut code = file.code.clone();
        for (range, new) in places.iter().rev() {
            code.replace_range(range.clone(), new);
        }
        out += &format!("// {path}\n{}\n", code.trim_end());
    }
    for line in &found.left {
        out += &format!("LEFT {line}\n");
    }
    Ok(out)
}

const HEADERS: &str = "// file: b.h
#ifndef B_H
#define B_H
#include \"types.h\"

int b_first(struct item *item);

int b_last(void);
#endif
// file: types.h
struct item { int size; struct inner *inner; };
typedef struct item item_t;
typedef struct entry entry;
// file: inner.h
struct inner { int deep; };
// file: log.h
#define LOG(a) f(a)
int f(int a);
// file: c.c
#include \"log.h\"
#include \"inner.h\"
int c(void) { return LOG(1); }
// file: b.c
#include \"b.h\"

int b_first(struct item *item) { return 0; }
int b_last(void) { return 0; }
";

/// Its comment goes with it, and its file gets the `#include`s.
#[test]
fn with_its_includes() {
    let text = format!(
        "{HEADERS}// file: a.c
#include \"types.h\"
#include \"log.h\"
#include \"inner.h\"

int before(void) {{ return 0; }}

/* What it does. */
static int ^own(item_t *item)
{{
    LOG(1);
    return item->inner->deep;
}}

int after(void) {{ return 0; }}
"
    );
    let expected = "// b.c
#include \"b.h\"
#include \"log.h\"
#include \"inner.h\"

int b_first(struct item *item) { return 0; }
int b_last(void) { return 0; }

/* What it does. */
static int own(item_t *item)
{
    LOG(1);
    return item->inner->deep;
}
// a.c
#include \"types.h\"
#include \"log.h\"
#include \"inner.h\"

int before(void) { return 0; }

int after(void) { return 0; }
";
    assert_eq!(moved(&text).unwrap(), expected);
}

/// Its old file still uses it: it isn't `static` any more, and the header of its new file declares it.
#[test]
fn still_used() {
    let text = format!(
        "{HEADERS}// file: a.c
#include \"types.h\"

static int own(struct item *item);

#ifdef FAST
static inline int
^own(struct item *item)
{{
    return item->size;
}}
#endif

int after(struct item *item) {{ return own(item); }}
"
    );
    let expected = "// b.c
#include \"b.h\"

int b_first(struct item *item) { return 0; }
int b_last(void) { return 0; }

#ifdef FAST
int
own(struct item *item)
{
    return item->size;
}
#endif
// a.c
#include \"types.h\"
#include \"b.h\"

int after(struct item *item) { return own(item); }
// b.h
#ifndef B_H
#define B_H
#include \"types.h\"

int b_first(struct item *item);

int b_last(void);
#ifdef FAST
int
own(struct item *item);
#endif
#endif
";
    assert_eq!(moved(&text).unwrap(), expected);
}

/// A shared one keeps its declaration.
#[test]
fn shared() {
    let text = format!(
        "{HEADERS}// file: a.h
int own(int a);
// file: a.c
#include \"a.h\"
int ^own(int a) {{ return a; }}
int after(void) {{ return own(1); }}
// file: d.c
#include \"a.h\"
int d(void) {{ return own(1); }}
"
    );
    let found = moved(&text).unwrap();
    assert!(
        found.contains("#include \"b.h\"\n#include \"a.h\"\n"),
        "{found}"
    );
    assert!(
        found.contains("// a.c\n#include \"a.h\"\nint after(void)"),
        "{found}"
    );
    assert!(!found.contains("LEFT"), "{found}");
}

#[test]
fn to_a_header() {
    let text = format!(
        "{HEADERS}// file: a.c
#include \"types.h\"
static inline int ^own(item_t *item) {{ return item->size; }}
int after(item_t *item) {{ return own(item); }}
"
    );
    let found = moved_to(&text, "b.h").unwrap();
    let header = "int b_last(void);\n\nstatic inline int own(item_t *item) { return item->size; }\n\n#endif\n";
    assert!(found.contains(header), "{found}");
    assert!(
        found.contains("#include \"types.h\"\n#include \"b.h\"\n"),
        "{found}"
    );
}

/// What a macro says of the function just after it.
#[test]
fn with_its_export() {
    let text = format!(
        "{HEADERS}// file: export.h
#define EXPORT(name) extern int exported_##name
// file: a.c
#include \"export.h\"
int ^own(void)
{{
    return 1;
}}
EXPORT(own);

int after(void) {{ return 0; }}
"
    );
    let found = moved(&text).unwrap();
    assert!(
        found.contains(
            "    return 1;\n}\nEXPORT(own);\n// a.c\n#include \"export.h\"\n\nint after(void)"
        ),
        "{found}"
    );
}

/// The new file only has an `#include`, and the header gives more to a file that asks for it.
#[test]
fn with_a_macro_of_the_file() {
    let text = "// file: all.h
int one(void);
#ifdef ALL_OF_IT
int two(void);
#endif
// file: log.h
int log_it(void);
// file: b.c
#include \"all.h\"
// file: a.c
#define ALL_OF_IT
#include \"all.h\"
#include \"log.h\"
int ^own(void) { return one() + log_it(); }
int other(void) { return two(); }
";
    let found = moved(text).unwrap();
    let new = "// b.c\n#include \"all.h\"\n#include \"log.h\"\n\nint own(void) { return one() + log_it(); }\n";
    assert!(found.starts_with(new), "{found}");
    let text = text.replace("^own", "own").replace("other", "^other");
    assert_eq!(
        moved(&text),
        Err("`other` uses `ALL_OF_IT`, that only a.c has".into())
    );
}

/// A pointer to a type that only its file knows is not a reason to stay.
#[test]
fn only_a_pointer() {
    let text = format!(
        "{HEADERS}// file: a.c
#include \"types.h\"
struct entry {{ int a; }};
entry *^own(entry *one) {{ return one; }}
"
    );
    assert!(
        moved(&text)
            .unwrap()
            .contains("entry *own(entry *one) { return one; }\n// a.c")
    );
}

/// The names in the macros that it uses, the headers that need another one before them, and what a `static` function hides.
#[test]
fn what_headers_need() {
    let text = "// file: base.h
typedef int number_t;
int twice(int a);
#define TWICE(a) twice(a)
// file: list.h
number_t length(number_t a);
int size(void);
// file: d.c
#include \"base.h\"
#include \"list.h\"
int d(void) { return length(1); }
// file: b.c
static int size(void) { return 0; }
int b(void) { return size(); }
// file: a.c
#include \"base.h\"
#include \"list.h\"
int ^own(void) { return length(1) + TWICE(2); }
";
    let found = moved(text).unwrap();
    assert!(
        found.starts_with("// b.c\n#include \"base.h\"\n#include \"list.h\"\n"),
        "{found}"
    );
    assert!(
        found.ends_with("LEFT b.c has its own `size`, and list.h another one\n"),
        "{found}"
    );
}

/// The reason is for the user.
#[test]
fn not_moved() {
    let all = [
        (
            "static int count;\nint ^own(void) { return count; }",
            "`own` uses `count`, that only a.c has",
        ),
        (
            "#define TWO 2\nstatic int g(void) { return 1; }\nint ^own(void) { return g() + TWO; }",
            "`own` uses `TWO` and `g`, that only a.c has: move them first, or put them in a header",
        ),
        (
            "struct own_one { int a; };\nint ^own(struct own_one *one) { return one->a; }",
            "`own` uses `own_one`, that only a.c has",
        ),
        (
            "#define DEFINE(name) int name(void) { return 0; }\nDEFINE(^own)",
            "a macro writes `own`",
        ),
        (
            "#include \"types.h\"\nstruct entry { int a; };\nint ^own(void) { return sizeof(entry); }",
            "`own` uses `entry`, that only a.c has",
        ),
        (
            "#include \"types.h\"\nstruct entry { int a; };\nint ^own(entry *one) { return sizeof(*one); }",
            "`own` uses `entry`, that only a.c has",
        ),
        (
            "int ^main(void) { return 0; }",
            "`main` is the start of its program",
        ),
        (
            "#ifdef A\nint ^own(void) { return 0; }\n#else\nint own(void) { return 1; }\n#endif",
            "a.c has several `own`, one for each side of an `#if`",
        ),
        (
            "#ifdef A\nint ^own(void)\n#else\nint other(void)\n#endif\n{ return 0; }",
            "an `#if` starts or ends inside `own`",
        ),
        (
            "static int ^b_last(void) { return 0; }",
            "b.c already has `b_last`",
        ),
    ];
    for (code, expected) in all {
        let text = format!("{HEADERS}// file: a.c\n{code}\n");
        assert_eq!(moved(&text), Err(expected.to_owned()), "{code}");
    }
    let text = format!("{HEADERS}// file: a.c\nint ^own(void) {{ return 0; }}\n");
    let to = |target: &str| moved_to(&text, target).unwrap_err();
    assert_eq!(to("a.c"), "it is already in this file");
    assert_eq!(to("e.c"), "e.c isn't a C file of this project");
    assert_eq!(
        to("b.h"),
        "`own` isn't `static inline`: it can't be in a header"
    );
}
