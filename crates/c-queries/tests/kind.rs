//! From a name to its type.

mod common;

use c_queries::{Sure, type_definition};
use common::{World, cursor, expected, in_order, read};

/// Checks the places of the type.
#[track_caller]
fn check(sure: Sure, text: &str) {
    let files = read(text);
    let (file, offset) = cursor(&files);
    let world = World::new(&files);
    let found = world.ask(|code| type_definition(code, &file.path, file.code.as_bytes(), offset));
    let found = found.expect("the type is known");
    let places = found.places.iter();
    let places = in_order(places.map(|one| (one.path.clone(), one.word.clone())));
    assert_eq!(places, expected(&files), "{found:?}");
    assert_eq!(found.sure, sure, "{found:?}");
}

const HEADER: &str = "
// file: /usr/include/stdio.h
struct [[SYSTEM]] { int flags; };
typedef struct _IO_FILE FILE;
extern FILE *stdout;
// file: queue.h
struct [[QUEUE]] { struct queue *next; enum color color; int count; };
typedef struct queue queue_t;
typedef queue_t list_t;
enum [[COLOR]] { RED, BLUE };
typedef struct { int a; } [[POINT]];
typedef unsigned [[SIZE]];
queue_t *first(size_type a);
// file: main.c
#include <stdio.h>
#include \"queue.h\"
";

/// Only this one is expected.
#[track_caller]
fn check_one(name: &str, code: &str) {
    let mut header = HEADER.to_owned();
    for (mark, word) in [
        ("SYSTEM", "_IO_FILE"),
        ("QUEUE", "queue"),
        ("COLOR", "color"),
        ("POINT", "point_t"),
        ("SIZE", "size_type"),
    ] {
        let own = if mark == name {
            format!("[[{word}]]")
        } else {
            word.to_owned()
        };
        header = header.replace(&format!("[[{mark}]]"), &own);
    }
    check(Sure::Certain, &format!("{header}{code}\n"));
}

#[test]
fn from_each_kind_of_name() {
    check_one("QUEUE", "struct queue *all; void f(void) { a^ll = 0; }");
    check_one("QUEUE", "void f(const struct queue *q) { ^q->count = 0; }");
    check_one("QUEUE", "void f(struct queue *q) { q->ne^xt = 0; }");
    check_one("COLOR", "void f(struct queue *q) { q->col^or = 0; }");
    check_one("QUEUE", "void f(int n, list_t *q) { ^q = 0; }");
    check_one("QUEUE", "void f(void) { fir^st(1); }");
    check_one(
        "QUEUE",
        "void f(void) { int a; static const list_t list[2], *ot^her; }",
    );
    check_one("QUEUE", "li^st_t *a;");
    check_one("COLOR", "int a = BL^UE;");
    check_one("POINT", "point_t poi^nt;");
    check_one("SIZE", "size_type si^ze;");
    check_one("SYSTEM", "void f(void) { std^out; }");
}

#[test]
fn one_type_for_each_build() {
    check(
        Sure::DependsOnBuild,
        "
// file: a.c
#ifdef FAST
struct [[lock]] { int a; };
#else
struct [[lock]] { long a; };
#endif
void f(struct lock *own) { ^own = 0; }
",
    );
    check(
        Sure::DependsOnBuild,
        "
// file: a.c
struct [[fast]] { int a; };
struct [[slow]] { int a; };
#ifdef FAST
extern struct fast lock;
#else
extern struct slow lock;
#endif
void f(void) { l^ock; }
",
    );
}

#[test]
fn without_any_type() {
    for code in [
        "int ^a;",
        "#define A 1\nint a = ^A;",
        "void ^f(void);",
        "int a; void f(void) { goto en^d; end: a = 1; }",
    ] {
        let files = read(&format!("// file: a.c\n{code}\n"));
        let (file, offset) = cursor(&files);
        let world = World::new(&files);
        let found =
            world.ask(|code| type_definition(code, &file.path, file.code.as_bytes(), offset));
        assert_eq!(found, None, "{code}");
    }
}
