//! The parameters of what is called.

mod common;

use common::{World, cursor, read};

/// `void push(int a, <int b>) when defined(A)`: the parameter that is being written is between `<` and `>`.
fn ask(text: &str) -> Vec<String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    let found = World::new(&files).signatures(&file.path, offset);
    let found = found.into_iter().flatten().map(|one| {
        let mut shown = one.label.clone();
        if let Some(active) = one.active {
            let range = &one.parameters[active];
            shown.insert(range.end, '>');
            shown.insert(range.start, '<');
        }
        if let Some(when) = one.when {
            shown += &format!(" when {when}");
        }
        if let Some(comment) = one.comment {
            shown += &format!(" // {comment}");
        }
        shown
    });
    found.collect()
}

const FILES: &str = "
// file: queue.h
struct queue;
/* Adds something. */
void push(struct queue *q, int a, ...);
int none(void);
#define EACH(a, list) for (a = list; a; a = a->next)
#define s_push push
typedef int (*run_t)(int size,
                     char *text); /* the end */
typedef run_t other_run_t;
struct ops {
    int (*start)(struct queue *q, int); // Starts it.
    run_t run;
    other_run_t other;
    int (*list[2])(int number);
};
extern run_t stored;
// file: queue.c
#include \"queue.h\"
void push(struct queue *q, int a, ...) { }
// file: main.c
#include \"queue.h\"
static int twice(int first,
                 int second)
{ return first + second; }
void f(struct ops *ops, run_t given, void (*own)(int a, char b)) {
    HERE
}
";

#[test]
fn functions_and_macros() {
    let at = |call: &str| ask(&FILES.replace("HERE", call));
    let push = "void push(<struct queue *q>, int a, ...) // Adds something.";
    assert_eq!(at("push(^"), [push]);
    assert_eq!(at("push(^);"), [push]);
    let push = "void push(struct queue *q, int a, <...>) // Adds something.";
    assert_eq!(at("push(q, 1, 2, (3, 4), ^"), [push]);
    assert_eq!(
        at("push(q, twice(1, ^"),
        ["static int twice(int first, <int second>)"]
    );
    // Too many arguments.
    assert_eq!(
        at("twice(1, 2, ^"),
        ["static int twice(int first, int second)"]
    );
    assert_eq!(at("none(^"), ["int none(void)"]);
    assert_eq!(at("EACH(a, ^"), ["#define EACH(a, <list>)"]);
    // Another name for the same function.
    assert_eq!(
        at("s_push(^")[0],
        "void push(<struct queue *q>, int a, ...) // Adds something."
    );
    for call in [
        "^",
        "push(1); ^",
        "if (^",
        "unknown(^",
        "/* push(^",
        "sizeof(^",
    ] {
        assert!(at(call).is_empty(), "{call}");
    }
}

#[test]
fn pointers() {
    let at = |call: &str| ask(&FILES.replace("HERE", call));
    assert_eq!(
        at("ops->start(q, ^"),
        ["int (*start)(struct queue *q, <int>) // Starts it."]
    );
    assert_eq!(
        at("(*ops->start)(^"),
        ["int (*start)(<struct queue *q>, int) // Starts it."]
    );
    assert_eq!(at("ops->list[1](^"), ["int (*list[2])(<int number>)"]);
    assert_eq!(at("own(1, ^"), ["void (*own)(int a, <char b>)"]);
    // The type says it.
    let run = "typedef int (*run_t)(int size, <char *text>); // the end";
    for call in [
        "ops->run(1, ^",
        "ops->other(1, ^",
        "given(1, ^",
        "stored(1, ^",
    ] {
        assert_eq!(at(call), [run], "{call}");
    }
}

#[test]
fn macro_that_is_removed_after() {
    let text = "
// file: a.c
#define STEP(a, b) a = b
void f(void) { STEP(1, ^ }
#undef STEP
";
    assert_eq!(ask(text), ["#define STEP(a, <b>)"]);
}

#[test]
fn sides_of_an_if() {
    let text = "
// file: a.c
#ifdef A
void push(int a) { }
void same(int a) { }
#else
void push(int a, int b) { }
void same(int a) { }
#endif
void f(void) { HERE }
";
    let expected = [
        "void push(<int a>) when defined(A)",
        "void push(<int a>, int b) when !defined(A)",
    ];
    assert_eq!(ask(&text.replace("HERE", "push(^")), expected);
    assert_eq!(ask(&text.replace("HERE", "same(^")), ["void same(<int a>)"]);
}

#[test]
fn names_of_the_system() {
    let text = "
// file: /usr/include/stdio.h
extern int fprintf(FILE *stream, const char *format, ...);
// file: a.c
#include <stdio.h>
void f(void) { fprintf(stderr, ^
";
    assert_eq!(
        ask(text),
        ["extern int fprintf(FILE *stream, <const char *format>, ...)"]
    );
}
