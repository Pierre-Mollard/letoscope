//! Who calls a function, what it calls, and where it is announced.

mod common;

use c_queries::{Call, Calls, Sure};

use common::{World, cursor, read};

/// `main main.c x2` for each function around the calls, then how many times the address is taken.
fn callers(text: &str) -> Option<(Vec<String>, usize)> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    let found = World::new(&files).callers(&file.path, offset)?;
    let addresses = found.iter().map(|one| one.addresses.len()).sum();
    let calls = found.iter().flat_map(|one| &one.calls);
    Some((calls.map(show).collect(), addresses))
}

fn show(call: &Call) -> String {
    let mut shown = format!("{} {}", call.other.name, call.other.path);
    if call.places.len() > 1 {
        shown += &format!(" x{}", call.places.len());
    }
    if call.sure != Sure::Certain {
        shown += &format!(" {:?}", call.sure);
    }
    if let Some(name) = &call.through {
        shown += &format!(" through {name}");
    }
    if let Some(when) = &call.other.when {
        shown += &format!(" when {when}");
    }
    shown
}

fn calls(text: &str) -> Option<Calls> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).calls(&file.path, offset)
}

fn declarations(text: &str) -> Vec<String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    let found = World::new(&files).declaration(&file.path, offset);
    let places = found.into_iter().flat_map(|found| found.places);
    places
        .map(|place| format!("{}:{}", place.path, place.word.start))
        .collect()
}

const QUEUE: &str = "
// file: queue.h
void push(int a);
#define PUSH(a) push(a)
// file: queue.c
#include \"queue.h\"
void push(int a) { }
void both(void) { push(1); push(2); }
// file: main.c
#include \"queue.h\"
int main(void) { push(1); PUSH(2); }
struct ops { void (*run)(int); } ops = { .run = push };
int size = sizeof(push(1));
// file: other.c
static void push(int a) { }
void other(void) { push(3); }
";

#[test]
fn who_calls_a_function() {
    let expected = [
        "PUSH queue.h",
        "both queue.c x2",
        "main main.c",
        "size main.c",
    ];
    for (place, cursor) in [
        ("void push(int a);", "void pu^sh(int a);"),
        (
            "void push(int a) { }\nvoid both",
            "void ^push(int a) { }\nvoid both",
        ),
        ("{ push(1); PUSH", "{ push^(1); PUSH"),
    ] {
        let text = QUEUE.replacen(place, cursor, 1);
        let (found, addresses) = callers(&text).unwrap();
        assert_eq!(
            (found, addresses),
            (expected.map(str::to_owned).to_vec(), 1)
        );
    }
    // The macro calls it for others.
    let text = QUEUE.replacen("PUSH(2)", "PU^SH(2)", 1);
    assert_eq!(callers(&text).unwrap().0, ["main main.c"]);
    let text = QUEUE.replacen("int size", "int si^ze", 1);
    assert_eq!(callers(&text), None);
}

#[test]
fn calls_through_another_name() {
    let text = "
// file: zmalloc.h
void *zma^lloc(int size);
#define s_malloc zmalloc
// file: sds.c
#include \"zmalloc.h\"
void f(void) { s_malloc(1); zmalloc(2); s_malloc(3); }
void *(*stored)(int) = s_malloc;
";
    let expected = ["f sds.c x2 through s_malloc", "f sds.c Outside"].map(str::to_owned);
    // Only declared in the project. The `#define` itself doesn't store it.
    assert_eq!(callers(text).unwrap(), (expected.to_vec(), 1));
}

#[test]
fn what_a_function_calls() {
    let text = "
// file: a.h
void push(int a);
void only_declared(void);
struct ops { void (*run)(int); };
#define TWICE(a) push(a); push(a)
// file: a.c
#include \"a.h\"
#ifdef SMP
void lock(void) { }
#else
void lock(void) { }
#endif
void push(int a) { }
void ma^in(struct ops *ops, void (*given)(int)) {
#define LOCAL(a) other_one(a)
    lock();
    push(1); push(2);
    ops->run(1); given(2); (*given)(3);
    only_declared();
    unknown(4);
    TWICE(5);
}
";
    let found = calls(text).unwrap();
    let shown: Vec<String> = found.list.iter().map(show).collect();
    let expected = [
        "lock a.c DependsOnBuild when defined(SMP)",
        "lock a.c DependsOnBuild when !defined(SMP)",
        "push a.c x2",
        "only_declared a.h Outside",
        "TWICE a.h",
    ];
    assert_eq!(shown, expected);
    assert_eq!(found.through_pointers, 3);
    assert_eq!(found.unknown, ["unknown"]);
    // From the macro: what it calls itself.
    let text = text
        .replace("ma^in", "main")
        .replace("define TWICE", "define TWI^CE");
    let found = calls(&text).unwrap();
    assert_eq!(
        found.list.iter().map(show).collect::<Vec<_>>(),
        ["push a.c x2"]
    );
    // A prototype has no code.
    let text = text
        .replace("TWI^CE", "TWICE")
        .replace("void only_", "void on^ly_");
    assert_eq!(calls(&text), None);
}

#[test]
fn where_a_name_is_announced() {
    let files = "
// file: a.h
void push(int a);
extern int count;
// file: a.c
#include \"a.h\"
void push(int a) { count++; }
int count;
// file: b.c
#include \"a.h\"
void run(void) { push(1); }
// file: c.c
extern int count;
void push(int a);
void again(void) { push(2); hidden(); }
static void hidden(void) { hidden(); }
";
    let at = |place: &str, cursor: &str| declarations(&files.replacen(place, cursor, 1));
    // What the file sees.
    assert_eq!(at("{ push(1)", "{ pu^sh(1)"), ["a.h:5"]);
    assert_eq!(at("{ push(2)", "{ pu^sh(2)"), ["c.c:23"]);
    // From the definition, then from one of the declarations.
    assert_eq!(at("void push(int a) {", "void pu^sh(int a) {"), ["a.h:5"]);
    assert_eq!(
        at(
            "extern int count;\n// file: a.c",
            "extern int cou^nt;\n// file: a.c"
        ),
        ["c.c:11"]
    );
    // Without any, the definition.
    assert_eq!(at("{ hidden", "{ hid^den"), ["c.c:88"]);
}

/// The functions that use a variable, or a value of an `enum`, make a tree too.
#[test]
fn users_of_a_variable() {
    let files = "// file: a.h\nextern int count;\nenum { RED, BLUE };\n// file: a.c\n#include \"a.h\"\n\
                 int co^unt = RED;\nvoid add(void) { count++; count += BLUE; }\n\
                 // file: b.c\n#include \"a.h\"\nint read(void) { return count; }\nint *where = &count;\n";
    let users = |marked: &str| {
        let files = read(marked);
        let (file, offset) = cursor(&files);
        let world = World::new(&files);
        world.ask(|code| {
            let search = c_queries::users(code, &file.path, file.code.as_bytes(), offset)?;
            let found = (0..search.count()).flat_map(|number| search.in_file(number).calls);
            Some(found.map(|call| show(&call)).collect::<Vec<_>>())
        })
    };
    assert_eq!(
        users(files).unwrap(),
        ["add a.c x2", "read b.c", "where b.c"]
    );
    let plain = files.replace('^', "");
    assert_eq!(
        users(&plain.replace("+= BLUE", "+= BL^UE")).unwrap(),
        ["add a.c"]
    );
    // A function has its callers.
    assert!(users(&plain.replace("int read", "int re^ad")).is_none());
}
