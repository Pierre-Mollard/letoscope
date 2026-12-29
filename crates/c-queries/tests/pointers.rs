//! The calls through a pointer.

mod common;

use c_queries::{callers, calls, stored, with_same_name};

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
        let mut search = search.through_pointers(&addresses);
        let mut all = Vec::new();
        loop {
            let found = (0..search.count()).map(|number| search.in_file(number));
            let (calls, copies): (Vec<_>, Vec<_>) =
                found.map(|one| (one.calls, one.copies)).unzip();
            all.extend(calls.concat());
            match search.with_copies(copies.concat()) {
                Some(next) => search = next,
                None => break,
            }
        }
        let calls = all.into_iter().map(|call| {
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

/// All that can call the function under the cursor through a pointer: `go: ops.run`.
fn found_callers(text: &str) -> Vec<String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let search = callers(code, &file.path, file.code.as_bytes(), offset).unwrap();
        let found = (0..search.count()).flat_map(|number| search.in_file(number).addresses);
        let mut search = search.through_pointers(&found.collect::<Vec<_>>());
        let mut all = Vec::new();
        loop {
            let found = (0..search.count()).map(|number| search.in_file(number));
            let mut copies = Vec::new();
            for one in found {
                let calls = one.calls.into_iter();
                all.extend(
                    calls.map(|call| format!("{}: {}", call.other.name, call.through.unwrap())),
                );
                copies.extend(one.copies);
            }
            match search.with_copies(copies) {
                Some(next) => search = next,
                None => break,
            }
        }
        all.sort();
        all
    })
}

#[test]
fn callers_through_the_type_that_a_function_gives() {
    let code = "// file: hash.h
struct tfm { int a; };
struct alg { int (*export)(int a); };
static inline struct alg *__alg_of(struct tfm *a) { return container_of(a, struct alg, base); }
static inline struct alg *alg_of(struct tfm *tfm) { return __alg_of(tfm); }
// file: nx.c
#include \"hash.h\"
static int nx_ex^port(int a) { return a; }
static struct alg nx = { .export = nx_export, };
// file: shash.c
#include \"hash.h\"
int hash_export(struct tfm *tfm) { struct alg *alg = alg_of(tfm); if (alg->export) return alg->export(1); return 0; }
";
    assert_eq!(found_callers(code), ["hash_export: alg.export"]);
}

const RUN: &str = "// file: run.h
typedef int (*run_t)(int a);
struct ops { int size; run_t run; };
struct job { run_t start; };
// file: ops.c
#include \"run.h\"
int o^ne(int a) { return a; }
struct ops ops = { 1, one };
";

/// `handler = a->run; handler(1);`, and what gives it to another function or to another field.
#[test]
fn callers_through_a_variable() {
    let code = format!(
        "{RUN}// file: use.c
#include \"run.h\"
int direct(struct ops *a) {{ return a->run(1); }}
int kept(struct ops *a, int b) {{ run_t run = b ? a->run : 0; return run(b); }}
static int each(int count, run_t what) {{ return what(count); }}
int given(struct ops *a) {{ return each(3, a->run); }}
static run_t hook;
void set(struct ops *a) {{ hook = a->run; }}
int hooked(void) {{ return hook(1); }}
void copy(struct job *a, struct ops *b) {{ a->start = b->run; }}
int later(struct job *a) {{ return a->start(1); }}
int other(struct ops *a) {{ int run = a->size; return run; }}
"
    );
    let expected = [
        "direct: ops.run",
        "each: ops.run",
        "hooked: ops.run",
        "kept: ops.run",
        "later: job.start",
    ];
    assert_eq!(found_callers(&code), expected);
}

#[test]
fn callers_that_get_it_directly() {
    let code = "// file: a.c
typedef int (*run_t)(int a);
static int o^ne(int a) { return a; }
static int each(int count, run_t what) { return what(count); }
static int twice(run_t todo) { return each(2, todo); }
int go(void) { return twice(one); }
static const run_t all[] = { [0] = one };
int by_number(int a) { return all[a](a); }
int here(void) { run_t run; run = &one; return (*run)(1); }
";
    assert_eq!(
        found_callers(code),
        ["by_number: all", "each: what", "here: run"]
    );
}

/// What the call of a variable reaches.
#[test]
fn functions_of_a_variable() {
    let code = "// file: a.c
typedef int (*run_t)(int a);
struct ops { run_t run; };
int one(int a) { return a; } int two(int a) { return a; } int three(int a) { return a; }
struct ops ops = { .run = three };
int each(run_t what, struct ops *a) { if (!what) what = a->run; return wh^at(1); }
int go(void) { return each(one, 0) + each(two, 0); }
";
    assert_eq!(found(code), ["one", "three", "two"]);
    let local = "// file: a.c\nint one(int a) { return a; }\nint go(void) { int (*run)(int a) = one; return ru^n(1); }\n";
    assert_eq!(found(local), ["one"]);
}

/// Nothing is searched for a field that can't have a function, also behind the name of a type.
#[test]
fn fields_that_are_not_pointers() {
    let is_searched = |field: &str| {
        let text = format!(
            "// file: a.c\ntypedef unsigned char u8;\ntypedef u8 state_t;\ntypedef int run_t(int a);\ntypedef run_t *run_p;\nstruct one {{ {field} }};\n"
        );
        let files = read(&text);
        let (file, offset) = cursor(&files);
        World::new(&files)
            .ask(|code| stored(code, &file.path, file.code.as_bytes(), offset).is_some())
    };
    for field in ["int ^a;", "state_t ^a;", "struct one *^a;", "void *^a;"] {
        assert!(!is_searched(field), "{field}");
    }
    for field in [
        "int (*^a)(int b);",
        "run_t *^a;",
        "run_p ^a;",
        "run_p ^a[2];",
        "unknown_t ^a;",
    ] {
        assert!(is_searched(field), "{field}");
    }
}

/// Only the macros have the name of the field, and the type.
#[test]
fn stored_by_a_macro() {
    let code = format!(
        "{HEADER}
// file: macros.h
#define __IO(_read) {{ .size = 1, .read = _read }}
#define IO(name, _read) struct io io_##name = __IO(_read)
#define IO_RO(name) IO(name, name##_read)
#define WITH(f) IO(all, f)
#define OTHER(f) struct other other_##f = {{ .read = f }}
// file: b.c
#include \"a.h\"
#include \"macros.h\"
int one(int a) {{ return a; }} int two(int a) {{ return a; }} int three(int a) {{ return a; }}
static IO(a, one);
static OTHER(two);
// file: c.c
#include \"a.h\"
#include \"macros.h\"
int four_read(int a) {{ return a; }}
static IO_RO(four);
// file: d.c
#include \"a.h\"
#include \"macros.h\"
static WITH(three);
// file: e.c
#include \"a.h\"
int f(struct loop *a) {{ return a->io->re^ad(1); }}
"
    );
    assert_eq!(found(&code), ["four_read", "one", "three"]);
    let code = code
        .replace("re^ad", "read")
        .replace("int four_read(", "int four_re^ad(");
    assert_eq!(found_callers(&code), ["f: io.read"]);
}

/// A table without any macro nor type by itself, as `commands.def` of Redis.
#[test]
fn stored_in_a_table_of_macros() {
    let code = format!(
        "{HEADER}
// file: table.def
struct TABLE table[] = {{
{{ENTRY(\"one\", one, 1)}},
{{ENTRY(\"two\", two, 2)}},
}};
// file: b.c
#include \"a.h\"
#define ENTRY(name, function, size) size, function
#define TABLE io
#include \"table.def\"
// file: help.c
struct help {{ const char *name; int size; }};
#define ENTRY(name, function, size) name, size
#define TABLE help
#include \"table.def\"
// file: c.c
#include \"a.h\"
int one(int a) {{ return a; }} int two(int a) {{ return a; }}
int f(struct loop *a) {{ return a->io->re^ad(1); }}
"
    );
    assert_eq!(found(&code), ["one", "two"]);
    let code = code
        .replace("re^ad", "read")
        .replace("int one(int a) {", "int o^ne(int a) {");
    assert_eq!(found_callers(&code), ["f: io.read"]);
}

/// The function that uses the macro doesn't have the name of the field, nor the one of the structure.
#[test]
fn stored_by_a_macro_in_a_function() {
    let code = format!(
        "{HEADER}
// file: macros.h
#define SET_IO(_io, f) do {{ (_io)->size = 1; (_io)->read = (f); }} while (0)
// file: b.c
#include \"a.h\"
#include \"macros.h\"
struct own {{ struct io io; }};
int one(int a) {{ return a; }} int two(int a) {{ return a; }}
void other(void) {{ }}
void start(struct own *own) {{ SET_IO(&own->io, one); }}
void other_start(void) {{ struct io a = {{ 1, two }}; }}
// file: c.c
#include \"a.h\"
int f(struct loop *a) {{ return a->io->re^ad(1); }}
"
    );
    assert_eq!(found(&code), ["one", "two"]);
}
