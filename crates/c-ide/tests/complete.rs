//! What is proposed at the cursor.

mod common;

use c_ide::{Proposal, ProposalKind, Proposals, complete};

use common::{World, cursor, read};

fn ask(marked: &str) -> Option<Proposals> {
    let files = read(marked);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| complete(code, &file.path, file.code.as_bytes(), offset))
}

fn names(marked: &str) -> Vec<String> {
    let found = ask(marked).unwrap_or_else(|| panic!("nothing in {marked}"));
    found.list.into_iter().map(|one| one.name).collect()
}

fn one(marked: &str, name: &str) -> Proposal {
    let found = ask(marked).unwrap();
    let mut list = found.list.into_iter();
    list.find(|one| one.name == name)
        .unwrap_or_else(|| panic!("{name} is not in {marked}"))
}

const HEADER: &str = "
// file: queue.h
#include <stdio.h>
/* Adds a number. */
void push(int a);
int popular;
typedef struct queue { int size; struct queue *next; union { char *name; long id; }; } queue_t;
struct other { int pushed; };
enum state { PUSHED, PULLED };
#define PUSH_ALL 1
#ifdef CONFIG_FAST
void push_fast(void);
#endif
// file: hidden.h
void push_hidden(void);
// file: b.c
#include \"queue.h\"
static void push_static(void) { push(popular); }
void push_far(void) { }
// file: /usr/include/stdio.h
extern int puts(const char *text);
extern int _put(void);
// file: /usr/include/unused.h
extern int pushy(void);
";

fn in_function(code: &str) -> String {
    format!(
        "{HEADER}// file: a.c\n#include \"queue.h\"\nint f(queue_t *all, int pulse) {{\n{code}\n}}\n"
    )
}

#[test]
fn names_in_a_function() {
    let list = names(&in_function("pu^"));
    // The local name, then what the others use.
    assert_eq!(list[..2], ["pulse", "push"], "{list:?}");
    for name in ["puts", "PUSHED", "PULLED", "PUSH_ALL", "push_fast"] {
        assert!(list.iter().any(|one| one == name), "{name} {list:?}");
    }
    // They can't be used there. A tag needs `struct` before it.
    for name in ["push_static", "push_far", "pushed", "all"] {
        assert!(list.iter().all(|one| one != name), "{name} {list:?}");
    }
    let list = names(&in_function("return pop^"));
    assert_eq!(list, ["popular"]);
    // The words of C.
    assert_eq!(names(&in_function("retu^"))[0], "return");
}

#[test]
fn details_of_a_name() {
    let pulse = one(&in_function("pu^"), "pulse");
    assert_eq!(
        (pulse.kind, pulse.code.as_deref()),
        (ProposalKind::Local, Some("int pulse"))
    );
    assert!(pulse.place.unwrap().is_typed);
    let push = one(&in_function("pu^"), "push");
    assert_eq!(
        (push.kind, push.is_missing, push.when),
        (ProposalKind::Function, false, None)
    );
    let place = push.place.unwrap();
    assert_eq!((&*place.path, place.is_typed), ("queue.h", false));
    let fast = one(&in_function("pu^"), "push_fast");
    assert_eq!(fast.when.as_deref(), Some("defined(CONFIG_FAST)"));
    assert!(one(&in_function("PUS^"), "push_hidden").is_missing);
    assert!(!one(&in_function("pu^"), "puts").is_missing);
}

#[test]
fn part_that_is_replaced() {
    let marked = in_function("    pu^sh(1);");
    let found = ask(&marked).unwrap();
    let files = read(&marked);
    let (file, offset) = cursor(&files);
    assert_eq!(found.word, offset - 2..offset);
    assert_eq!(&file.code[found.word], "pu");
}

#[test]
fn fields() {
    let all = ["size", "next", "name", "id"];
    assert_eq!(names(&in_function("all->^")), all);
    assert_eq!(names(&in_function("all->^\n    push(1);")), all);
    // What the file already uses comes first.
    let used = ["next", "size", "name", "id"];
    assert_eq!(names(&in_function("push(all->next->^")), used);
    assert_eq!(names(&in_function("queue_t one = { .^")), all);
    assert_eq!(names(&in_function("all->n^")), ["next", "name"]);
    assert_eq!(
        names(&in_function("queue_t one; { int size; one.si^")),
        ["size"]
    );
    let size = one(&in_function("all->^"), "size");
    assert_eq!(
        (size.kind, size.code.as_deref()),
        (ProposalKind::Field, Some("int size"))
    );
    // Nothing is known of it.
    assert_eq!(names(&in_function("unknown->^")), [""; 0]);
}

/// A type that is only in the text that is being typed.
#[test]
fn names_that_are_new() {
    let code =
        "// file: a.c\nstruct one { int first; };\nint f(void) { struct one new_one; new_one.^ }\n";
    assert_eq!(names(code), ["first"]);
    let code = "// file: a.c\nint f(void) { int counter; coun^ }\n";
    assert_eq!(names(code), ["counter"]);
    // The next function has other names.
    let code = "// file: a.c\nint f(void) { int counter; }\nint g(void) { coun^ }\n";
    assert_eq!(names(code), [""; 0]);
}

#[test]
fn what_depends_on_the_place() {
    assert_eq!(names(&in_function("struct ^")), ["queue", "other"]);
    assert_eq!(names(&in_function("struct o^")), ["other"]);
    assert_eq!(names(&in_function("enum st^")), ["state"]);
    assert_eq!(
        names(&in_function(
            "goto e^; int c = pulse ? 1 : 2; end: ; else_end: ;"
        )),
        ["end", "else_end"]
    );
    // In an argument, the fields only for the macros that expect one.
    assert_eq!(names(&in_function("push(pul^"))[0], "pulse");
    assert_eq!(
        names(&in_function("return __builtin_offsetof(queue_t, ^)")),
        ["size", "next", "name", "id"]
    );
    let list = names(&format!(
        "{HEADER}// file: a.c\n#include \"queue.h\"\nqu^\n"
    ));
    assert_eq!(list[0], "queue_t");
}

#[test]
fn places_without_names() {
    for code in ["// pu^", "\"pu^\"", "int pu^", "1^"] {
        assert_eq!(ask(&in_function(code)), None, "{code}");
    }
}

#[test]
fn preprocessor() {
    let with = |line: &str| names(&format!("{HEADER}// file: a.c\n{line}\n"));
    assert_eq!(with("#ifdef CONF^"), ["CONFIG_FAST"]);
    assert_eq!(with("#if def^"), ["defined"]);
    assert_eq!(with("#include \"^")[0], "queue.h");
    assert_eq!(with("#include <^")[0], "stdio.h");
    assert_eq!(with("#include <std^"), ["stdio.h"]);
    assert_eq!(with("#define TWICE(number) (num^"), ["number"]);
}

#[test]
fn list_that_is_cut() {
    let many: String = (0..150)
        .map(|number| format!("int name_{number};\n"))
        .collect();
    let found = ask(&format!("// file: a.c\n{many}void f(void) {{ na^ }}\n")).unwrap();
    assert_eq!((found.list.len(), found.is_complete), (100, false));
    // Always in the same order, whatever the order in the memory is.
    assert_eq!(
        ask(&format!("// file: a.c\n{many}void f(void) {{ na^ }}\n")).unwrap(),
        found
    );
}

/// The names of a header that isn't included come with the third letter, and only when they start with the letters.
#[test]
fn names_of_other_headers() {
    let has = |code: &str, name: &str| names(&in_function(code)).iter().any(|one| one == name);
    assert!(!has("pu^", "push_hidden") && !has("pu^", "pushy"));
    assert!(has("pus^", "push_hidden") && has("pus^", "pushy"));
    assert!(!has("hid^", "push_hidden"));
    // The editor has to ask again after the next letter.
    let is_complete = |code: &str| ask(&in_function(code)).unwrap().is_complete;
    assert!(!is_complete("pu^") && is_complete("pus^"));
    assert!(!is_complete("struct ^") && !is_complete("struct ot^"));
}

#[test]
fn local_name_that_hides_another_one() {
    // Many files use the function.
    let others: String = (0..60)
        .map(|n| format!("// file: u{n}.c\n#include \"queue.h\"\nvoid u{n}(void) {{ push(1); }}\n"))
        .collect();
    let code = in_function("int push = 1; pus^");
    let push = one(&format!("{others}{code}"), "push");
    assert_eq!(
        (push.kind, push.code.as_deref()),
        (ProposalKind::Local, Some("int push = 1"))
    );
}

/// `struct both` and the function `both`.
#[test]
fn tag_with_the_name_of_a_function() {
    let header =
        "// file: /usr/include/both.h\nextern int both(int a);\nstruct both { int field; };\n";
    let code = "// file: a.c\n#include <both.h>\nvoid f(void) { ";
    let tag = one(&format!("{header}{code} struct bo^ }}\n"), "both");
    let function = one(&format!("{header}{code} bo^ }}\n"), "both");
    assert_eq!(
        (tag.kind, function.kind),
        (ProposalKind::Struct, ProposalKind::Function)
    );
    assert!(tag.place.unwrap().start > function.place.unwrap().start);
}

/// What `./configure` defines or not: `config.h` is made from it, so it is not a missing header.
#[test]
fn macro_of_a_template() {
    let files = "// file: config.h.in\n#undef HAVE_POLL\n// file: a.c\nint a = HAVE_P^;\n";
    let found = one(files, "HAVE_POLL");
    assert_eq!((found.kind, found.is_missing), (ProposalKind::Macro, false));
}

/// `CONFIG_SMP` is defined nowhere: the build gives it.
#[test]
fn macro_of_the_build() {
    let files = "// file: b.c\n#if CONFIG_SIZE > 2\n#endif\nint b = CONFIG_USED;\n// file: a.c\nint a = CON^;\n";
    assert_eq!(names(files)[..1], ["CONFIG_SIZE"]);
    assert!(names(files).iter().all(|one| one != "CONFIG_USED"));
    assert_eq!(names(&files.replace("int a = CON", "struct CONF")), [""; 0]);
}

/// `#define sk_family common.family` is written as a field.
#[test]
fn fields_that_are_macros() {
    let header = "// file: sock.h\nstruct common { int family; };\nstruct sock {\n    struct common common;\n\
                  #define sk_family common.family\n#define other_family other.family\n#define sk_max 3\n};\n";
    let code = "// file: a.c\n#include \"sock.h\"\nint f(struct sock *sk) { return sk->^ }\n";
    let files = format!("{header}{code}");
    assert_eq!(names(&files), ["common", "sk_family"]);
    let found = one(&files, "sk_family");
    assert_eq!(
        found.code.as_deref(),
        Some("#define sk_family common.family")
    );
}

/// Only the text before the cursor is read: a function can be defined after it.
#[test]
fn function_that_is_defined_later() {
    let code = "// file: a.c\nstruct one { int first; };\nstatic struct one *get(int a);\n\
                int f(void) { return get(1)->^; }\nstatic struct one *get(int a) { return 0; }\n";
    assert_eq!(names(code), ["first"]);
    let code = "// file: a.c\nstruct one { int first; };\nextern struct one all;\n\
                int f(void) { return all.^; }\nstruct one all = { 1 };\n";
    assert_eq!(names(code), ["first"]);
}

/// The project has the text of a few moments ago: the places of its names are not the same.
#[test]
fn text_that_is_newer_than_the_project() {
    let old =
        "struct one { int first; };\nstatic struct one all;\nint f(struct one *a) { return 0; }\n";
    let files = read(&format!("// file: a.c\n{old}"));
    let world = World::new(&files);
    let ask = |new: &str| {
        let offset = new.find('^').unwrap();
        let new = new.replace('^', "");
        let found = world
            .ask(|code| complete(code, "a.c", new.as_bytes(), offset))
            .unwrap();
        let names = found.list.into_iter().map(|one| one.name);
        names.collect::<Vec<_>>()
    };
    let new = format!("/* A new comment. */\nint new_one;\n{old}");
    let first = ["first"];
    assert_eq!(ask(&new.replace("return 0", "return a->^")), first);
    assert_eq!(ask(&new.replace("return 0", "return all.^")), first);
    // A field and a function that the project doesn't know.
    let with_field = new.replace("int first;", "int first, second;");
    assert_eq!(
        ask(&with_field.replace("return 0", "return a->^")),
        ["first", "second"]
    );
    // A name that is not there anymore.
    let without = new
        .replace("static struct one all;\n", "")
        .replace("return 0", "return al^");
    assert_eq!(ask(&without), [""; 0]);
}
