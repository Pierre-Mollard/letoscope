//! The parameters of a function changed.

mod common;

use std::sync::Arc;

use c_queries::changed_parameters;

use common::{File, World, cursor, read};

/// What each file becomes when the first line `old` was in the last commit, with the changes that are sure. Then what is left.
fn change(
    text: &str,
    old: (&str, &str),
    values: &[&str],
) -> Result<(Vec<File>, Vec<String>), String> {
    let mut files = read(text);
    let (path, offset) = {
        let (file, offset) = cursor(&files);
        (file.path.clone(), offset)
    };
    let values: Vec<String> = values.iter().map(|value| value.to_string()).collect();
    let committed = |file: &File| file.code.replace(old.1, old.0);
    let world = World::new(&files);
    let found = world.ask(|code| {
        let own = files.iter().find(|file| file.path == path).unwrap();
        let old_text = committed(own);
        let found = changed_parameters(
            code,
            &path,
            own.code.as_bytes(),
            offset,
            old_text.as_bytes(),
        );
        let Some(found) = found else {
            return Err("nothing changed".to_owned());
        };
        let read_old = |path: &str| -> Option<Arc<[u8]>> {
            let file = files.iter().find(|file| file.path == path)?;
            Some(committed(file).into_bytes().into())
        };
        let changes = (0..found.count()).map(|number| found.in_file(number, &values, &read_old));
        let changes: Result<Vec<_>, String> = changes.collect();
        Ok((changes?, found.added(), found.still_used().to_vec()))
    });
    let (changes, added, still_used) = found?;
    let mut said: Vec<String> = Vec::new();
    said.extend(
        added
            .iter()
            .map(|one| format!("new {}: {}", one.text, one.default)),
    );
    said.extend(still_used.iter().map(|one| format!("still used: {one}")));
    for one in &changes {
        for (range, new) in one.sure.iter().rev() {
            let file = files.iter_mut().find(|file| file.path == one.path).unwrap();
            file.code.replace_range(range.clone(), new);
        }
        if one.unsure_calls > 0 {
            said.push(format!("{}: {} not sure", one.path, one.unsure_calls));
        }
        said.extend(
            one.left
                .iter()
                .map(|(_, why)| format!("{}: {why}", one.path)),
        );
    }
    Ok((files, said))
}

#[track_caller]
fn check(text: &str, old: (&str, &str), values: &[&str], expected: &[(&str, &str)], said: &[&str]) {
    let (files, found) = change(text, old, values).unwrap();
    for (path, line) in expected {
        let file = files.iter().find(|file| file.path == *path).unwrap();
        assert!(file.code.contains(line), "{line}\n{}", file.code);
    }
    assert_eq!(found, said);
}

const QUEUE: &str = "// file: queue.h
struct queue;
/* Adds it. */
int push(struct queue *queue, int value);
struct ops { int (*add)(struct queue *queue, int value); };
#define PUSH(q) push(q, 1)
// file: queue.c
#include \"queue.h\"
NEW
{
	return value;
}
// file: main.c
#include \"queue.h\"
int go(struct queue *q, int a)
{
	push(q, push(q, a + 1));
	push(q,
		(a, 2));
	return PUSH(q);
}
";

const OLD: &str = "int push(struct queue *queue, int value)\n{";

fn queue(new: &str) -> String {
    QUEUE.replace("NEW\n{", &new.replacen("push", "pu^sh", 1))
}

#[test]
fn one_more() {
    let new = "int push(struct queue *queue, int value, bool wait)\n{";
    check(
        &queue(new),
        (OLD, new),
        &["false"],
        &[
            (
                "queue.h",
                "int push(struct queue *queue, int value, bool wait);\nstruct ops { int (*add)(struct queue *queue, int value); };",
            ),
            ("queue.h", "#define PUSH(q) push(q, 1, false)"),
            (
                "main.c",
                "	push(q, push(q, a + 1, false), false);\n	push(q,\n		(a, 2), false);\n	return PUSH(q);",
            ),
        ],
        &["new bool wait: false"],
    );
}

#[test]
fn one_less_and_another_place() {
    let new = "int push(int value)\n{";
    check(
        &queue(new),
        (OLD, new),
        &[],
        &[
            ("queue.h", "int push(int value);"),
            ("main.c", "	push(push(a + 1));\n	push((a, 2));"),
        ],
        &[],
    );
    let new = "int push(int value, struct queue *queue)\n{";
    check(
        &queue(new),
        (OLD, new),
        &[],
        &[
            ("queue.h", "int push(int value, struct queue *queue);"),
            ("queue.h", "push(1, q)"),
            ("main.c", "	push(push(a + 1, q), q);\n	push((a, 2), q);"),
        ],
        &[],
    );
    // It is still used in the function.
    let new = "int push(struct queue *queue)\n{";
    check(
        &queue(new),
        (OLD, new),
        &[],
        &[("main.c", "	push(q);\n	push(q);")],
        &["still used: value"],
    );
}

/// The calls don't change, and each declaration keeps its own style.
#[test]
fn only_the_declarations() {
    let new = "int push(struct queue *queue, long value)\n{";
    check(
        &queue(new),
        (OLD, new),
        &[],
        &[
            ("queue.h", "int push(struct queue *queue, long value);"),
            ("main.c", "push(q, push(q, a + 1));"),
        ],
        &[],
    );
    let new = "int push(struct queue *all, int value)\n{";
    check(
        &queue(new),
        (OLD, new),
        &[],
        &[("queue.h", "int push(struct queue *all, int value);")],
        &[],
    );
    let without_names = queue("int push(struct queue *queue, int value, bool wait)\n{").replacen(
        "push(struct queue *queue, int value);",
        "push(struct queue *, int);",
        1,
    );
    let new = "int push(struct queue *queue, int value, bool wait)\n{";
    check(
        &without_names,
        (OLD, new),
        &["0"],
        &[("queue.h", "int push(struct queue *, int, bool);")],
        &["new bool wait: false"],
    );
}

/// The other side of an `#if`, a pointer, and a function without any parameter.
#[test]
fn everywhere() {
    let code = "// file: a.c
#ifdef FAST
int r^un(int level) { return level; }
#else
int run(void) { return 0; }
#endif
int (*hook)(void) = run;
static int go(void) { return run(); }
";
    let old = (
        "int run(void) { return level; }",
        "int run(int level) { return level; }",
    );
    check(
        code,
        old,
        &["2"],
        &[
            ("a.c", "#else\nint run(int level) { return 0; }"),
            ("a.c", "return run(2); }"),
        ],
        &[
            "new int level: 0",
            "a.c: it is given or stored, and not called",
        ],
    );
    // Back to nothing.
    let code = code
        .replace(
            "r^un(int level) { return level; }",
            "r^un(void) { return 1; }",
        )
        .replace(
            "int run(void) { return 0; }",
            "int run(int a) { return a; }",
        )
        .replace("run();", "run( 3 );");
    let old = (
        "int run(int a) { return 1; }",
        "int run(void) { return 1; }",
    );
    check(
        &code,
        old,
        &[],
        &[
            ("a.c", "#else\nint run(void) { return a; }"),
            ("a.c", "return run(); }"),
        ],
        &["a.c: it is given or stored, and not called"],
    );
}

/// With as many parameters as before, a call that is not in the last commit is maybe already right.
#[test]
fn already_changed() {
    let code = "// file: a.c
static int ad^d(int b, int a) { return a - b; }
int go(void) { return add(1, 2) + add(3, 4); }
";
    let old = (
        "add(int a, int b) { return a - b; }\nint go(void) { return add(1, 2) + add(4, 3)",
        "add(int b, int a) { return a - b; }\nint go(void) { return add(1, 2) + add(3, 4)",
    );
    check(
        code,
        old,
        &[],
        &[("a.c", "add(2, 1) + add(3, 4)")],
        &["a.c: 1 not sure"],
    );
    assert_eq!(
        change(code, ("x", "y"), &[]).err().unwrap(),
        "nothing changed"
    );
}

#[test]
fn some_arguments_more() {
    let code = "// file: a.c
static void s^ay(int level, const char *text, ...) { }
#define SAY(...) say(__VA_ARGS__)
void go(void) { say(\"a, b\"); say(\"%d\", 1, 2); SAY(\"\"); }
";
    let old = (
        "say(const char *text, ...)",
        "say(int level, const char *text, ...)",
    );
    check(
        code,
        old,
        &["3"],
        &[(
            "a.c",
            "{ say(3, \"a, b\"); say(3, \"%d\", 1, 2); SAY(\"\"); }",
        )],
        &["new int level: 0", "a.c: its arguments come from a macro"],
    );
}
