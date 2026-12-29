//! Where names are used.

mod common;

use c_queries::{Use, highlights};

use common::{File, World, cursor, expected, in_order, read};

/// All the uses, with the path of their file.
fn ask(files: &[File]) -> Option<Vec<(String, Use)>> {
    let (file, offset) = cursor(files);
    let found = World::new(files).uses(&file.path, offset)?.into_iter();
    let found = found.flat_map(|(path, found)| {
        let list = found.list.into_iter();
        list.map(move |one| (path.clone(), one))
    });
    Some(found.collect())
}

/// Checks the places, and gives the number of declarations, then of the uses that are not sure.
fn check(text: &str) -> (usize, usize) {
    let files = read(text);
    let found = ask(&files).expect("there is a name under the cursor");
    let places = found.iter();
    let places = in_order(places.map(|(path, one)| (path.clone(), one.word.clone())));
    assert_eq!(places, expected(&files), "{found:?}");
    let count = |is: fn(&Use) -> bool| found.iter().filter(|(_, one)| is(one)).count();
    (count(|one| one.is_declaration), count(|one| !one.is_sure))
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
        assert_eq!(found, file.expected, "{text}");
    }
}

/// The same places are found from any of them.
#[test]
fn from_everywhere() {
    let files = "
// file: queue.h
void [[push]](int a);
// file: queue.c
#include \"queue.h\"
void [[push]](int a) { }
void again(void) { [[push]](2); }
// file: main.c
#include \"queue.h\"
int main(void) { [[push]](1); void (*f)(int) = [[push]]; f(3); }
// file: extern.c
void [[push]](int);
void g(void) { [[push]](4); }
// file: other.c
static void push(int a) { }
void f(void) { push(5); }
";
    for (at, _) in files.match_indices("[[push]]") {
        let mut files = files.to_owned();
        files.insert(at + 3, '^');
        assert_eq!(check(&files), (3, 0));
    }
}

#[test]
fn all_the_builds() {
    let files = "
// file: a.c
#ifdef FAST
static void [[run]](void) { }
#else
static void [[run]](void) { }
#endif
void f(void) { [[r^un]](); }
#ifdef FAST
void g(void) { [[run]](); }
#endif
";
    assert_eq!(check(files), (2, 0));
}

#[test]
fn types_macros_and_tests() {
    let files = "
// file: a.h
typedef struct node { struct [[node]]_list *a; } node_t;
";
    // Another name that starts in the same way.
    assert_eq!(
        ask(&read(&files.replace("[[node]]_list", "node_^list")))
            .unwrap()
            .len(),
        1
    );
    let files = "
// file: a.h
struct [[node]] { struct [[node]] *next; };
#define [[MA^X]] 3
// file: a.c
#include \"a.h\"
struct node a;
int b = MAX;
";
    let both = |name: &str| {
        let plain = files.replace("[[", "").replace("]]", "").replace('^', "");
        let marked = plain.replace(name, &format!("[[{name}]]"));
        marked.replacen(name, &format!("^{name}"), 1)
    };
    assert_eq!(check(&both("node")), (1, 0));
    assert_eq!(check(&both("MAX")), (1, 0));
    let files = "
// file: a.c
#define [[DEBUG]] 1
#if [[DEB^UG]] > 0
#endif
#ifdef [[DEBUG]]
#endif
#define TWICE (2 * [[DEBUG]])
";
    assert_eq!(check(files), (1, 0));
}

#[test]
fn outside_the_project() {
    let files = "
// file: a.c
void f(void) { [[pri^ntf]](\"a\"); }
// file: b.c
int printf(const char *, ...);
void f(void) { [[printf]](\"b\"); }
// file: c.c
static void printf(int a) { }
void f(void) { printf(1); }
";
    let files = files.replace("int printf", "int [[printf]]");
    assert_eq!(check(&files), (1, 0));
}

#[test]
fn what_is_not_sure() {
    // Nothing says which one of the two is called.
    let files = "
// file: one/a.c
void [[ru^n]](void) { }
// file: two/a.c
void run(void) { }
// file: main.c
void f(void) { [[run]](); }
";
    assert_eq!(check(files), (1, 1));
}

/// Only in its function.
#[test]
fn local_names() {
    let files = "
// file: a.c
int f(int [[size]]) { int a[[[size]]]; return a[[[size]] - 1]; }
int g(int size) { return size; }
// file: b.c
int size;
";
    // The marks are next to other brackets.
    let files = files
        .replace("a[[[size]]]", "a[ [[size]] ]")
        .replace("a[[[", "a[ [[");
    for (at, _) in files.match_indices("[[size]]") {
        let mut files = files.clone();
        files.insert(at + 3, '^');
        assert_eq!(check(&files), (1, 0));
    }
}

#[test]
fn nothing_to_search() {
    for code in [
        "int a; ^ int b;",
        "int f(int size) { return size; } // si^ze",
    ] {
        let files = read(&format!("// file: a.c\n{code}\n"));
        assert_eq!(ask(&files), None, "{code}");
    }
}

/// It looks like the macro of a field, but it is one of a variable.
#[test]
fn macro_of_a_variable() {
    let files = "
// file: a.h
struct server { int port; };
extern struct server server;
#define [[server_port]] server.port
// file: a.c
#include \"a.h\"
int f(void) { return [[server_port]] + server.port; }
int g(void) { return [[server_port]]; }
";
    assert_eq!(
        check(&files.replacen("[[server_port", "[[ser^ver_port", 1)),
        (1, 0)
    );
}

/// What uses `s_malloc` really uses `zmalloc`.
#[test]
fn through_another_name() {
    let text = "
// file: zmalloc.h
void *[[zmalloc]](int size);
#define MAX 8
// file: sds.h
#include \"zmalloc.h\"
#define s_malloc [[zmalloc]]
#define LIMIT MAX
// file: sds.c
#include \"sds.h\"
void f(void) { [[s_malloc]](LIMIT); [[z^malloc]](2); }
";
    let files = read(text);
    assert_eq!(check(text), (1, 0));
    let found = ask(&files).unwrap();
    let through = found.iter().filter_map(|(_, one)| one.through.as_deref());
    assert_eq!(through.collect::<Vec<_>>(), ["s_malloc"]);
    // From the other name, only its own uses.
    let text = text
        .replace("[[", "")
        .replace("]]", "")
        .replace("z^malloc", "zmalloc");
    let text = text.replace("define s_malloc", "define [[s_mal^loc]]");
    let text = text.replace("{ s_malloc", "{ [[s_malloc]]");
    assert_eq!(check(&text), (1, 0));
    // A constant that has the value of another one is something else.
    let text = text
        .replace("[[s_mal^loc]]", "s_malloc")
        .replace("[[s_malloc]]", "s_malloc");
    let text = text
        .replace("define MAX", "define [[M^AX]]")
        .replace("LIMIT MAX", "LIMIT [[MAX]]");
    assert_eq!(check(&text), (1, 0));
}

/// A file is only read when it can have the structure. Each way to have it is there, and the other files have the same field in another one.
#[test]
fn files_that_can_have_the_structure() {
    let header = "
// file: a.h
struct [[item]] { int [[na^me]]; int kind; };
typedef struct item item_t;
struct box { int size; struct item *inside, table[2]; };
struct other { int name; struct other *next; };
struct item *first(void);
extern struct item *all;
#define TO_ITEM(a) ((struct item *)(a))
#define CURRENT all
#define DECLARE(a) struct item *a
#define show_name(a) print((a)->[[name]])
";
    let header = header.replace("struct [[item]]", "struct item");
    for (code, count) in [
        // Without the structure: nothing.
        (
            "void f(struct other *a) { a->name = 1; a->next->name = 2; } struct other b = { .name = 1 };",
            0,
        ),
        ("void f(struct item *a) { a->[[name]] = 1; }", 1),
        ("void f(item_t *a) { a->[[name]] = 1; }", 1),
        (
            "void f(struct box *a) { a->inside->[[name]] = a->table[1].[[name]]; }",
            2,
        ),
        (
            "void f(void) { first()->[[name]] = all->[[name]]; all[1].[[name]] = 2; }",
            3,
        ),
        (
            "void f(void *a) { TO_ITEM(a)->[[name]] = CURRENT->[[name]]; }",
            2,
        ),
        ("void f(void *a) { DECLARE(b); b->[[name]] = 1; }", 1),
        (
            "void f(struct box *a) { __typeof__(a->inside) b = a->inside; b->[[name]] = (*a->inside).[[name]]; }",
            2,
        ),
        (
            "struct box a = { .table = { { .[[name]] = 1 }, [1] = { .[[name]] = 2 } } };",
            2,
        ),
        ("struct box a[] = { { 1, 0, { { .[[name]] = 1 } } } };", 1),
        (
            "int f(void) { return __builtin_offsetof(struct box, table[1].[[name]]); }",
            1,
        ),
    ] {
        let text = format!("{header}// file: b.c\n#include \"a.h\"\n{code}\n");
        let files = read(&text);
        let found = ask(&files).expect("there is a name under the cursor");
        let found = found.iter().filter(|(path, _)| path == "b.c").count();
        assert_eq!(found, count, "{code}");
    }
}

/// The types can come from the file that includes this one, or from a header that is not found.
#[test]
fn structure_from_elsewhere() {
    check(
        "
// file: a.h
struct item { int [[na^me]]; };
// file: list.h
TYPE last;
static void clear(TYPE *a) { a->[[name]] = 0; }
// file: b.c
#include \"a.h\"
#define TYPE struct item
#include \"list.h\"
// file: part.c
void g(struct own *a) { a->item.[[name]] = 1; }
// file: c.c
#include \"a.h\"
struct own { struct item item; };
#include \"part.c\"
",
    );
}
