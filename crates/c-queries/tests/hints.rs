//! What is written in grey between the words.

mod common;

use c_queries::parameter_names;
use common::{World, read};

#[test]
fn names_of_parameters() {
    let code = "\
#include \"a.h\"
void f(struct b *b, int size)
{
    push(b, 1, size);
    push(b->list, b->count, SIZE);
    push(&b, /* count */ 3, g(2));
    old(1);
}
";
    let text = format!(
        "// file: a.h\nvoid push(struct b *list, int count, int size);\nvoid old(int);\nint g(int _value);\n// file: a.c\n{code}"
    );
    let code = code.trim_end();
    World::new(&read(&text)).ask(|asked| {
        let found = parameter_names(asked, "a.c", code.as_bytes(), 0..code.len());
        let found = found.iter().map(|one| {
            let line = code[one.start..].lines().next().unwrap();
            format!("{}: {line}", one.name)
        });
        let expected = [
            "list: b, 1, size);",
            "count: 1, size);",
            "list: &b, /* count */ 3, g(2));",
            "size: g(2));",
            "value: 2));",
        ];
        assert_eq!(found.collect::<Vec<_>>(), expected);
        // Only a part.
        let last = code.find("push(&b").unwrap();
        assert_eq!(
            parameter_names(asked, "a.c", code.as_bytes(), last..code.len()).len(),
            3
        );
    });
}

/// The hints of `a.c`, in the text: `run(depth:1)`.
#[track_caller]
fn check(header: &str, expected: &str) {
    let marked = expected;
    let mut code = String::new();
    let mut names = Vec::new();
    for (number, part) in marked.split('<').enumerate() {
        match part.split_once(":>") {
            Some((name, rest)) if number > 0 => {
                names.push((code.len(), name.to_owned()));
                code += rest;
            }
            _ => code += part,
        }
    }
    let files = format!("// file: a.h\n{header}\n// file: a.c\n#include \"a.h\"\n{code}\n");
    let start = "#include \"a.h\"\n".len();
    let files = read(&files);
    let own = &files[1].code;
    let found =
        World::new(&files).ask(|asked| parameter_names(asked, "a.c", own.as_bytes(), 0..own.len()));
    let found = found.into_iter().map(|one| (one.start - start, one.name));
    assert_eq!(found.collect::<Vec<_>>(), names, "{code}");
}

#[test]
fn calls_through_a_pointer() {
    let header = "typedef int (*step_fn)(int depth, void *data);
struct ops { void (*run)(int depth); step_fn step; void (*many[2])(int level); };
extern void (*hook)(int number);";
    check(
        header,
        "void f(struct ops *ops, struct ops o) { ops->run(<depth:>1); o.step(<depth:>2, <data:>0); ops->many[1](<level:>3); hook(<number:>4); (*hook)(5); }",
    );
    check(
        header,
        "void f(void (*own)(int size), step_fn step, int depth) { own(<size:>1); step(depth, <data:>&own); }",
    );
}

#[test]
fn values_of_a_structure() {
    let header = "struct point { int x, y; };
typedef struct { const char *name; struct point at; int flags; } item_t;
struct odd { int a;
#ifdef FAST
int b;
#endif
int c; };";
    check(header, "struct point p = { <x:>1, <y:>2 * 3 };");
    check(
        header,
        "struct point all[] = { { <x:>1, <y:>-2 }, { .x = 1, .y = 2 }, { 0 } };",
    );
    check(
        header,
        "static const item_t items[] = {\n  { <name:>\"a\", { <x:>1, <y:>2 }, <flags:>A | B }, // one\n  { <name:>NULL, .at = { <x:>3, <y:>4 } },\n};",
    );
    check(
        header,
        "void f(int x, int y) { struct point p = { x, y }; p = (struct point){ <x:>y, <y:>g(1) }; }",
    );
    // Nobody knows which one is the third.
    check(header, "struct odd o = { <a:>1, 2, 3 };");
    check(header, "int a[] = { 1, 2 }; int b = 3; enum { A = 1, B };");
    check(header, "struct point p = { /* x */ 1, <y:>2 };");
    check(
        header,
        "struct point get(void) { return (struct point) { <x:>1, <y:>2 }; }\nint g(void) { int a = 1; if (a) { a = 2, a++; } return a; }",
    );
}
