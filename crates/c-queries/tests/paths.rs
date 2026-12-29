//! How the program arrives at a function.

mod common;

use c_queries::{Threads, paths};

use common::{World, cursor, read};

struct Alone;

impl Threads for Alone {
    fn all<T: Send>(&self, count: usize, ask: &(dyn Fn(usize) -> T + Sync)) -> Option<Vec<T>> {
        Some((0..count).map(ask).collect())
    }
}

/// `main > run > (ops.start) go`: each function with the way to the next one.
fn found(text: &str) -> Vec<String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let found = paths(code, &file.path, file.code.as_bytes(), offset, &Alone).unwrap();
        let list = found.list.iter().map(|path| {
            let mut text = String::new();
            let mut through = None;
            for step in &path.steps {
                text += &through.map_or_else(String::new, |through| format!("({through}) "));
                text += &format!("{} > ", step.function.name);
                let code = &files
                    .iter()
                    .find(|file| file.path == step.function.path)
                    .unwrap()
                    .code;
                assert!(
                    step.function.range.contains(&step.word.start),
                    "{}",
                    &code[step.word.clone()]
                );
                through = step.through.clone();
            }
            text += &through.map_or_else(String::new, |through| format!("({through}) "));
            text += &found.name;
            for (path, word) in &path.given {
                let code = &files.iter().find(|file| file.path == *path).unwrap().code;
                let start = code[..word.start].rfind('\n').map_or(0, |at| at + 1);
                text += &format!(" | {}", code[start..].lines().next().unwrap());
            }
            text
        });
        list.collect()
    })
}

#[test]
fn from_main() {
    let code = "// file: a.h
void work(void); void step(void); int loop(void);
// file: main.c
#include \"a.h\"
int main(void) { loop(); }
static void unused(void) { step(); }
// file: loop.c
#include \"a.h\"
int loop(void) { for (;;) step(); }
void step(void) { work(); }
// file: work.c
#include \"a.h\"
void wo^rk(void) { }
// file: tests/work_test.c
#include \"a.h\"
int main(void) { work(); }
";
    assert_eq!(found(code), ["main > loop > step > work", "main > work"]);
}

/// Nothing calls it by its name.
#[test]
fn through_a_pointer() {
    let code = "// file: a.c
struct command { int (*run)(int a); };
static int get_value(int a) { return a; }
static int get(int a) { return get_^value(a); }
static struct command all[] = { { get } };
static void process(int a) { all[a].run(1); }
#define PROCESS(a) process(a)
int main(void) { PROCESS(2); }
";
    let code = code
        .replace("get_^value(a)", "get_value(a)")
        .replace("static int get_value", "static int get_^value");
    assert_eq!(
        found(&code),
        ["main > PROCESS > process > (command.run) get > get_value"]
    );
}

/// Where the first function is given, when nothing is known to call it.
#[test]
fn from_outside() {
    let code = "// file: a.c
void module_init(void *a);
static void fi^rst(void) { }
static void start(void) { first(); }
static void again(void) { first(); again(); }
void setup(void) { module_init(start); }
";
    let expected = [
        "start > first | void setup(void) { module_init(start); }",
        "again > first",
    ];
    assert_eq!(found(code), expected);
    // As `device_initcall` in Linux.
    let macros = "// file: a.c
typedef int (*call_t)(void);
#define INIT(f) static_assert(__builtin_types_compatible_p(call_t, typeof(&f)));
static int st^art(void) { return 0; }
INIT(start);
";
    assert_eq!(found(macros), ["start | INIT(start);"]);
    let alone = "// file: a.c\nvoid al^one(void) { }\n";
    assert_eq!(found(alone), ["alone"]);
}
