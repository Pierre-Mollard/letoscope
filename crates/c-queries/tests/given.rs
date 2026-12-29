//! What the `#include`s give to a file.

mod common;

use c_queries::{IncludeUses, uses_of_include};
use common::{World, cursor, read};

/// `[[...]]` are the places that must be found. Gives the names.
#[track_caller]
fn check(text: &str) -> Vec<(String, usize)> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    let code = file.code.as_bytes();
    let found = World::new(&files).ask(|code_| uses_of_include(code_, &file.path, code, offset));
    let IncludeUses { places, names, .. } = found.expect("there is an `#include`");
    assert_eq!(places, file.expected);
    names
}

const HEADERS: &str = "
// file: /usr/include/bits/file.h
typedef struct file FILE;
// file: /usr/include/stdio.h
#include <bits/file.h>
int printf(const char *, ...);
// file: base.h
#define MAX 3
typedef int number;
// file: queue.h
#include \"base.h\"
#include <stdio.h>
struct queue { int count; };
void push(struct queue *);
// file: queue.c
#include \"queue.h\"
void push(struct queue *q) { }
";

#[test]
fn names_of_a_header() {
    let main = "// file: main.c\n#include \"que^ue.h\"\nint a[ [[MAX]] ];\nint f(struct [[queue]] *q) { int queue; [[push]](q); [[push]](q); [[printf]](\"\"); return q->count; }";
    let names = check(&format!("{HEADERS}{main}"));
    let expected = [("push", 2), ("MAX", 1), ("queue", 1), ("printf", 1)];
    assert_eq!(
        names,
        expected.map(|(name, count)| (name.to_owned(), count))
    );
}

/// What another line gives too only counts for the header that declares it.
#[test]
fn names_that_two_lines_give() {
    let main = "\n#include \"queue.h\"\n#include \"base.h\"\nint a[MAX]; void f(void) { push(0); }";
    let of = |marked: &str| check(&format!("{HEADERS}// file: main.c{marked}"));
    let first = main
        .replace("queue.h", "^queue.h")
        .replace("push(0)", "[[push]](0)");
    of(&first);
    let second = main
        .replace("base.h", "^base.h")
        .replace("[MAX]", "[ [[MAX]] ]");
    of(&second);
}

/// `struct queue;` says nothing of it.
#[test]
fn types_that_are_only_announced() {
    let files = "
// file: a.h
struct queue;
struct other;
// file: b.h
struct queue { int a; };
// file: main.c
#include \"^a.h\"
#include \"b.h\"
void f(struct queue *a, struct [[other]] *b);
";
    check(files);
}

#[test]
fn names_of_the_system() {
    let main =
        "// file: main.c\n#include <^stdio.h>\nvoid f([[FILE]] *a) { [[printf]](\"\"); g(); }";
    check(&format!("{HEADERS}{main}"));
}

#[test]
fn elsewhere() {
    let files = read("// file: a.c\n#include \"none.h\"\nint ^a;\n");
    let (file, offset) = cursor(&files);
    let code = file.code.as_bytes();
    let found = World::new(&files).ask(|all| uses_of_include(all, "a.c", code, offset));
    assert_eq!(found, None);
}

/// The line that gives the name under the cursor.
#[test]
fn hover_says_the_line() {
    let include = |main: &str| {
        let files = read(&format!("{HEADERS}// file: main.c\n{main}"));
        let (file, offset) = cursor(&files);
        let found = World::new(&files)
            .ask(|code| c_queries::hover(code, &file.path, file.code.as_bytes(), offset));
        found.unwrap().include
    };
    let queue = Some("#include \"queue.h\"".to_owned());
    assert_eq!(include("#include \"queue.h\"\nint a = MA^X;"), queue);
    assert_eq!(
        include("#include \"queue.h\"\nvoid f(void) { print^f(\"\"); }"),
        queue
    );
    // It is defined in `queue.c`.
    assert_eq!(
        include("#include \"queue.h\"\nvoid f(void) { pus^h(0); }"),
        queue
    );
    let file = Some("#include <stdio.h>".to_owned());
    assert_eq!(include("#include <stdio.h>\nFI^LE *a;"), file);
    // Two lines bring it: none of them is the right one.
    let both = "// file: other.h\n#include \"base.h\"\n// file: main.c\n#include \"queue.h\"\n#include \"other.h\"\nint a = MA^X;";
    let files = read(&format!("{HEADERS}{both}"));
    let (file, offset) = cursor(&files);
    let found = World::new(&files)
        .ask(|code| c_queries::hover(code, &file.path, file.code.as_bytes(), offset));
    assert_eq!(found.unwrap().include, None);
    // The path already says it.
    assert_eq!(
        include("#include \"queue.h\"\n#include \"base.h\"\nint a = MA^X;"),
        None
    );
    assert_eq!(
        include("#include \"queue.h\"\nint a = 1;\nint b = ^a;"),
        None
    );
}
