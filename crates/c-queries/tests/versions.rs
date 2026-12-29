//! The versions of a name, side by side.

mod common;

use c_queries::versions;

use common::{World, cursor, read};

/// `+a.c, when X: text`, with a `+` for the one under the cursor.
fn found(text: &str) -> Vec<String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let Some(found) = versions(code, &file.path, file.code.as_bytes(), offset) else {
            return Vec::new();
        };
        let all = found.all.iter().enumerate().map(|(number, one)| {
            let own = if found.own == Some(number) { "+" } else { "" };
            let when = one
                .when
                .as_ref()
                .map_or_else(String::new, |when| format!(", when {when}"));
            let file = files.iter().find(|file| file.path == one.path).unwrap();
            let name = &file.code[one.word.clone()];
            assert_eq!(name, found.name);
            format!(
                "{own}{}{when}: {}",
                one.path,
                file.code[one.range.clone()].replace('\n', "|")
            )
        });
        all.collect()
    })
}

const LOCK: &str = "
// file: lock.h
#ifdef DEBUG
#define lock(a) lock_debug(a)
#else
void lock(int a);
#endif
// file: lock.c
#include \"lock.h\"
#ifndef RT
#ifndef DEBUG
/* Takes it.
 * It can sleep. */
void lock(int a)
{
	wait(a);
}
#endif
#endif
// file: rt.c
#include \"lock.h\"
#if defined(RT) && !defined(DEBUG)
void lock(int a) { wait_rt(a); }
#endif
// file: other.c
static void lock(int a) { }
";

#[test]
fn from_a_call_and_from_a_definition() {
    let all = [
        "lock.h, when defined(DEBUG): #define lock(a) lock_debug(a)",
        "lock.c, when !defined(RT) && !defined(DEBUG): /* Takes it.| * It can sleep. */|void lock(int a)|{|	wait(a);|}",
        "rt.c, when defined(RT) && !defined(DEBUG): void lock(int a) { wait_rt(a); }",
    ];
    let sorted = |mut found: Vec<String>| {
        found.sort();
        found
    };
    let call = "// file: use.c\n#include \"lock.h\"\nvoid go(void) { lo^ck(1); }\n";
    assert_eq!(
        sorted(found(&format!("{LOCK}{call}"))),
        sorted(all.map(String::from).to_vec())
    );
    // The one under the cursor is marked. The `static` one of another file has nothing to do with it.
    let at = LOCK.replace("void lock(int a) { wait_rt", "void ^lock(int a) { wait_rt");
    let mut marked = all.map(String::from).to_vec();
    marked[2].insert(0, '+');
    assert_eq!(sorted(found(&at)), sorted(marked));
    let at = LOCK.replace("static void lock", "static void l^ock");
    assert_eq!(found(&at), ["+other.c: static void lock(int a) { }"]);
}

#[test]
fn types_and_locals() {
    let code = "// file: a.c
#ifdef WIDE
struct item { long value; };
#else
struct item { int value; };
#endif
int item(void) { struct it^em one; return 0; }
";
    let expected = [
        "a.c, when defined(WIDE): struct item { long value; };",
        "a.c, when !defined(WIDE): struct item { int value; };",
    ];
    assert_eq!(found(code), expected);
    assert!(found(&code.replace("it^em one", "item o^ne")).is_empty());
}

/// Two files with the same `static` functions: another one includes one of them, or the other.
#[test]
fn in_files_that_are_included() {
    let code = "// file: ae.c
#ifdef HAVE_EPOLL
#include \"ae_epoll.c\"
#else
#include \"ae_select.c\"
#endif
void go(void) { poll_it(); }
// file: ae_epoll.c
static void poll_it(void) { epoll(); }
// file: ae_select.c
static void po^ll_it(void) { select(); }
int main(void) { }
// file: b.c
int main(void) { }
";
    let expected = [
        "+ae_select.c, when !defined(HAVE_EPOLL): static void poll_it(void) { select(); }",
        "ae_epoll.c, when defined(HAVE_EPOLL): static void poll_it(void) { epoll(); }",
    ];
    assert_eq!(found(code), expected);
    let main = code.replace('^', "").replacen("main", "m^ain", 1);
    assert_eq!(found(&main), ["+ae_select.c: int main(void) { }"]);
}
