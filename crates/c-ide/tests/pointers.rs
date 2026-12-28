//! The calls through a pointer.

mod common;

use c_ide::{callers, calls, stored, with_same_name};

use common::{World, cursor, read};

/// The functions that the field under the cursor can have.
fn found(text: &str) -> Vec<String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let mut search = stored(code, &file.path, file.code.as_bytes(), offset).expect("a field");
        let mut names = Vec::new();
        loop {
            let found = (0..search.count()).map(|number| search.in_file(number));
            let mut copies = Vec::new();
            for one in found {
                names.extend(
                    one.list
                        .iter()
                        .map(|one| code.project.name_of(one.function).to_owned()),
                );
                copies.extend(one.copies);
            }
            match search.with_copies(copies) {
                Some(next) => search = next,
                None => break,
            }
        }
        names.sort();
        names.dedup();
        names
    })
}

const HEADER: &str = "
// file: a.h
struct io { int size; int (*read)(int a); int (*write)(int a); };
struct other { int (*read)(int a); };
struct loop { struct io *io; int (*run)(int a); };
void loop_set(struct loop *loop, int (*run)(int a));
typedef struct io io_t;
int one(int a); int two(int a); int three(int a);
";

/// The key is the structure, not only the name of the field.
#[test]
fn by_structure() {
    let code = format!(
        "{HEADER}
// file: b.c
#include \"a.h\"
int one(int a) {{ return a; }} int two(int a) {{ return a; }} int three(int a) {{ return a; }}
static struct io a = {{ .size = 1, .read = one }};
static struct other b = {{ .read = two }};
void set(struct io *c, struct other *d) {{ c->read = &three; d->read = two; }}
// file: c.c
#include \"a.h\"
int f(struct loop *a) {{ return a->io->re^ad(1); }}
"
    );
    assert_eq!(found(&code), ["one", "three"]);
}

/// `{ 1, one }`: the position says which field it is.
#[test]
fn by_position() {
    let code = format!(
        "{HEADER}
// file: b.c
#include \"a.h\"
int one(int a) {{ return a; }} int two(int a) {{ return a; }} int three(int a) {{ return a; }}
static struct io a = {{ 1, one, two }};
static const io_t list[] = {{ {{ 1, three, two }}, {{ 2, NULL, two }} }};
int f(struct io *a) {{ return a->re^ad(1) + a->write(1); }}
"
    );
    assert_eq!(found(&code), ["one", "three"]);
}

/// A parameter is what is given to the function, and a field can be copied from another one.
#[test]
fn through_another_place() {
    let code = format!(
        "{HEADER}
// file: loop.c
#include \"a.h\"
void loop_set(struct loop *loop, int (*run)(int a)) {{ loop->run = run; }}
void loop_copy(struct loop *loop, struct io *io) {{ loop->run = io->write; }}
// file: main.c
#include \"a.h\"
int one(int a) {{ return a; }} int two(int a) {{ return a; }} int three(int a) {{ return a; }}
static struct io io = {{ .write = two, .read = three }};
void start(struct loop *a) {{ loop_set(a, one); a->ru^n(1); }}
"
    );
    assert_eq!(found(&code), ["one", "two"]);
}

/// Who can call a function through a pointer.
#[test]
fn possible_callers() {
    let code = format!(
        "{HEADER}
// file: b.c
#include \"a.h\"
int o^ne(int a) {{ return a; }}
static struct io a = {{ .read = one }};
void start(struct loop *a) {{ loop_set(a, one); }}
// file: loop.c
#include \"a.h\"
void loop_set(struct loop *loop, int (*run)(int a)) {{ loop->run = run; }}
void turn(struct loop *a) {{ a->run(1); a->run(2); }}
// file: c.c
#include \"a.h\"
int f(struct loop *a) {{ return a->io->read(1); }}
int g(struct other *a) {{ return a->read(1); }}
"
    );
    let files = read(&code);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let search = callers(code, &file.path, file.code.as_bytes(), offset).unwrap();
        let found = (0..search.count()).flat_map(|number| search.in_file(number).addresses);
        let addresses: Vec<_> = found.collect();
        let search = search.through_pointers(&addresses);
        let calls = (0..search.count()).flat_map(|number| search.in_file(number));
        let calls = calls.map(|call| {
            assert!(call.is_possible);
            format!(
                "{} {} {}",
                call.other.name,
                call.places.len(),
                call.through.unwrap()
            )
        });
        let mut calls: Vec<_> = calls.collect();
        calls.sort();
        assert_eq!(calls, ["f 1 io.read", "turn 2 loop.run"]);
    });
}

/// What a function calls through a pointer, when it is not too long.
#[test]
fn possible_calls() {
    let code = format!(
        "{HEADER}
// file: b.c
#include \"a.h\"
int one(int a) {{ return a; }}
static struct io a = {{ .read = one }};
int f^(struct io *a, struct loop *b) {{ return a->read(1) + a->read(2) + b->run(1); }}
"
    );
    let files = read(&code);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let found = calls(code, &file.path, file.code.as_bytes(), offset - 1).unwrap();
        let [one] = &found.list[..] else {
            panic!("{found:?}");
        };
        assert_eq!((&*one.other.name, one.places.len()), ("one", 2));
        assert_eq!(one.through.as_deref(), Some("io.read"));
        assert_eq!(found.through_pointers, 1);
    });
    // Without any structure, the name is all that is left.
    let text = "// file: a.c\nstruct a { int (*run)(int); };\nint one(int a) { return a; }\nstatic struct a a = { .run = one };\nint f(void *b) { return b->ru^n(1); }\n";
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        assert_eq!(with_same_name(code, &file.path, offset).len(), 1);
    });
}

/// A `.c` file that another one includes sees what is included before it there.
#[test]
fn file_that_is_a_part() {
    let files = "// file: ops.h\nstruct ops { void (*run)(void); };\n// file: rt.c\nstatic void run_rt(void) { }\nstruct ops rt = { .run = run_rt };\n// file: all.c\n#include \"ops.h\"\n#include \"rt.c\"\nvoid go(struct ops *a) { a->ru^n(); }\n";
    assert_eq!(found(files), ["run_rt"]);
}
