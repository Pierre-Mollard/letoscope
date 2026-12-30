//! What is proposed at the cursor.

mod common;

use c_queries::{Proposal, ProposalKind, Proposals, complete};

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

/// Those that nobody includes yet too.
#[test]
fn headers_to_include() {
    let with = |line: &str| {
        let files = read(&format!(
            "// file: inc/net/sock.h\n// file: inc/other.h\n// file: src/own.h\n// file: src/deep/far.h\n// file: src/b.c\n#include \"net/used.h\"\n// file: inc/net/used.h\n// file: test/hidden.h\n// file: src/a.c\n{line}\n"
        ));
        let (file, offset) = cursor(&files);
        let mut world = World::with_folders(&files, &["inc"]);
        world.installed = ["stdio.h", "sys/socket.h"].map(Into::into).to_vec();
        let found = world.ask(|code| complete(code, &file.path, file.code.as_bytes(), offset));
        let found = found.unwrap().list.into_iter();
        found.map(|one| one.name).collect::<Vec<_>>()
    };
    let all = with("#include \"^");
    assert_eq!(all[0], "net/used.h");
    let mut others = all[1..].to_vec();
    others.sort();
    assert_eq!(others, ["deep/far.h", "net/sock.h", "other.h", "own.h"]);
    assert_eq!(with("#include \"ow^"), ["own.h"]);
    assert_eq!(with("#include \"soc^"), ["net/sock.h"]);
    assert_eq!(with("#include <so^"), ["net/sock.h", "sys/socket.h"]);
    assert_eq!(with("#include <hid^"), [""; 0]);
}

/// After `case`: the values of the enum, first those that are not there yet.
#[test]
fn values_of_a_switch() {
    let world = |code: &str| {
        let files = "
// file: color.h
enum color { RED, GREEN = 4, BLUE, OTHER_RED };
typedef enum { OPEN, CLOSED } door_t;
typedef door_t front_door_t;
struct car { enum color color; front_door_t door; enum { FAST, SLOW } speed; int number; };
enum color color_of(struct car *car);
int redder, reduce;
// file: a.c
#include \"color.h\"
enum own { FIRST, SECOND };
void f(struct car *car, struct car cars[], enum own own) {
    enum color local = RED;
";
        names(&format!("{files}    {code}\n    }}\n}}\n"))
    };
    let colors = ["RED", "GREEN", "BLUE", "OTHER_RED"];
    for value in [
        "car->color",
        "local",
        "color_of(car)",
        "cars[0].color",
        "(*car).color",
    ] {
        let list = world(&format!("switch ({value}) {{ case ^"));
        assert_eq!(list[..4], colors, "{value}");
    }
    assert_eq!(
        world("switch (car->door) { case ^")[..2],
        ["OPEN", "CLOSED"]
    );
    assert_eq!(world("switch (car->speed) { case ^")[..2], ["FAST", "SLOW"]);
    assert_eq!(world("switch (own) { case ^")[..2], ["FIRST", "SECOND"]);
    // Those of this `switch`, before and after.
    let list = world("switch (local) { case RED: break; case ^\n    case BLUE: break;");
    assert_eq!(list[..2], ["GREEN", "OTHER_RED"]);
    // The letters choose, and the other names come after.
    let list = world("switch (local) { case red^");
    assert_eq!(list[..2], ["RED", "OTHER_RED"]);
    assert!(list.contains(&"redder".into()), "{list:?}");
    // An `int`: the other cases say it.
    let list = world("switch (car->number) { case GREEN: break; case ^");
    assert_eq!(list[..3], ["RED", "BLUE", "OTHER_RED"]);
    let list = world("switch (car->number) { case SLOW: break; case ^");
    assert_eq!(list[0], "FAST");
    let list = world("switch (car->number) { case ^");
    assert!(!list.contains(&"BLUE".into()), "{list:?}");
}

/// The names of the type that is expected come first.
#[test]
fn names_of_the_right_type() {
    let world = |code: &str| {
        let files = "
// file: node.h
enum color { RED, GREEN, BLUE };
struct node { struct node *next; enum color color; int count; char *name; };
struct node *node_new(int count);
int node_count(struct node *node);
void node_free(struct node *node);
void node_paint(struct node *node, enum color color, const char *name);
// file: a.c
#include \"node.h\"
int apply(int n_count, char *n_text, struct node *n_node, struct node n_plain) {
";
        names(&format!("{files}    {code}\n}}\n"))
    };
    let first = |code: &str| world(code)[0].clone();
    // A variable, a field, an argument, a comparison, and what the function returns.
    for (code, expected) in [
        ("int a = n^", "n_count"),
        ("char *a = n^", "n_text"),
        ("struct node *a = n^", "n_node"),
        ("struct node a = n^", "n_plain"),
        ("n_node->next = n^", "n_node"),
        ("n_node->name = n^", "n_text"),
        ("if (n_node->count == n^", "n_count"),
        ("node_free(n^", "n_node"),
        ("node_free(&n^", "n_plain"),
        ("node_paint(n_node, RED, n^", "n_text"),
        ("return n^", "n_count"),
        ("struct node a = { .name = n^", "n_text"),
        ("*n_text = 1; char *b[2]; b[1] = n^", "n_text"),
    ] {
        assert_eq!(first(code), expected, "{code}");
    }
    // The functions too, by what they return.
    let before = |code: &str, one: &str, other: &str| {
        let list = world(code);
        let place = |name: &str| list.iter().position(|own| own == name).expect(name);
        assert!(place(one) < place(other), "{code} {list:?}");
    };
    before("struct node *a = node_^", "node_new", "node_count");
    before("int a = node_^", "node_count", "node_new");
    before("int a = node_^", "node_count", "node_free");
    // The values of an enum, before any letter.
    let colors = ["RED", "GREEN", "BLUE"];
    for code in [
        "n_node->color = ^",
        "node_paint(n_node, ^",
        "if (n_node->color == ^",
        "enum color a = ^",
    ] {
        assert_eq!(world(code)[..3], colors, "{code}");
    }
    // A variable isn't in its own value.
    assert_eq!(first("int n_a = n^"), "n_count");
    // Nothing is taken away.
    assert!(world("struct node *a = n^").contains(&"n_count".into()));
    let list = world("node_paint(n_node, ^");
    for name in ["n_count", "n_text", "sizeof"] {
        assert!(list.contains(&name.into()), "{name} {list:?}");
    }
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

/// `push(|)` for a name that is accepted, or `-` for the name alone.
fn form(marked: &str, name: &str) -> String {
    let form = one(marked, name).form;
    form.map_or("-".to_owned(), |form| form.0.join("|"))
}

#[test]
fn parentheses_of_a_call() {
    let ask = |code: &str| {
        let head = "// file: a.h\nvoid push(int a);\nint now(void);\n#define MAX(a, b) ((a) > (b))\n#define SIZE (4)\n\
                    typedef void (*handler_t)(int a);\nvoid on_event(int kind, handler_t run);\nvoid sort(int (*compare)(int a));\n\
                    struct ops { void (*run)(int a); };\n// file: a.c\n#include \"a.h\"\n";
        let name = code.split('^').next().unwrap();
        let start = name
            .rfind(|one: char| !one.is_alphanumeric())
            .map_or(0, |at| at + 1);
        let full = match &name[start..] {
            "pu" => "push",
            "no" => "now",
            "MA" => "MAX",
            _ => "SIZE",
        };
        form(&format!("{head}{code}\n"), full)
    };
    assert_eq!(ask("void f(void) { pu^ }"), "push(|)");
    assert_eq!(ask("void f(void) { int a = 1 + no^; }"), "now()|");
    assert_eq!(ask("void f(void) { if (MA^) { } }"), "MAX(|)");
    assert_eq!(
        ask("void f(int a) { while (a) { a = a & no^; } }"),
        "now()|"
    );
    // Not a call.
    assert_eq!(ask("void f(void) { int a = SI^; }"), "-");
    assert_eq!(ask("void f(void) { pu^(1); }"), "-");
    assert_eq!(ask("void f(void) { void *a = &pu^; }"), "-");
    assert_eq!(ask("void f(void) { on_event(1, pu^); }"), "-");
    assert_eq!(ask("void f(void) { sort(pu^); }"), "-");
    assert_eq!(ask("struct ops all = { .run = pu^ };"), "-");
    assert_eq!(ask("void f(void) { struct ops one = { pu^ }; }"), "-");
    // But the size of an event is one.
    assert_eq!(ask("void f(void) { on_event(no^, 0); }"), "now()|");
}

#[test]
fn statements_with_their_form() {
    let shown = |code: &str| {
        let found = ask(&in_function(code)).unwrap().list.into_iter();
        let found = found.filter(|one| one.kind == ProposalKind::Statement);
        found
            .map(|one| one.form.unwrap().shown())
            .collect::<Vec<_>>()
    };
    assert_eq!(shown("whi^"), ["while () { }"]);
    assert_eq!(shown("if (pulse) fo^"), ["for (; ; ) { }"]);
    assert_eq!(shown("switc^"), ["switch () { case : break; }"]);
    // The word alone is there too, and comes first.
    let list = names(&in_function("whi^"));
    assert_eq!(list[..2], ["while", "while"]);
    // Not in a value.
    assert_eq!(shown("pulse = whi^"), [""; 0]);
}

#[test]
fn directives() {
    let list = |code: &str| names(&format!("// file: a.c\n{code}\n"));
    assert_eq!(list("#^")[..2], ["include", "define"]);
    assert_eq!(list("  # inc^"), ["include"]);
    assert_eq!(list("#ifdef A\n#e^")[..2], ["endif", "else"]);
    assert_eq!(list("#ifdef A\n#endif\n#e^"), ["error"]);
    assert_eq!(list("#if^")[0], "if");
    assert!(list("#pra^").contains(&"pragma once".to_owned()));
    // `#` in a macro is something else.
    assert!(ask("// file: a.c\n#define A(b) #^b\n").is_none_or(|found| {
        let mut list = found.list.iter();
        list.all(|one| one.kind != ProposalKind::Directive)
    }));
}

#[test]
fn attributes() {
    let list = |code: &str| names(&format!("// file: a.c\n{code}\n"));
    assert_eq!(list("static int a __attribute__((unu^")[0], "unused");
    let two = "struct a { int b; } __attribute__((packed, alig^))";
    assert_eq!(
        form(&format!("// file: a.c\n{two};\n"), "aligned"),
        "aligned(|)"
    );
    assert_eq!(list("[ [nodis^] ] int f(void);"), ["nodiscard"]);
    // Inside an attribute, it is a value.
    let value =
        ask("// file: a.c\n#define ALIGNMENT 4\nint a __attribute__((aligned(ALI^)));\n").unwrap();
    assert_eq!(value.list[0].name, "ALIGNMENT");
}

/// The C library, when no file of the project includes the header.
#[test]
fn names_of_the_c_library() {
    let files = read(
        "// file: /usr/include/stdio.h\nint puts(const char *a);\n// file: a.c\n#include <stdio.h>\n\nint main(void)\n{\n\treturn EXIT_F^;\n}\n",
    );
    let (file, offset) = cursor(&files);
    let mut world = World::new(&files);
    world.installed = vec!["stdlib.h".into()];
    let ask = |text: &str, offset: usize| {
        let found = world.ask(|code| complete(code, &file.path, text.as_bytes(), offset));
        found.unwrap().list
    };
    let found = ask(&file.code, offset);
    assert_eq!(found[0].name, "EXIT_FAILURE");
    assert_eq!(
        found[0].include.as_ref().unwrap().text,
        "#include <stdlib.h>\n"
    );
    let text = file.code.replace("EXIT_F", "mallo_");
    let text = text.replace("mallo_", "malloc");
    let found = ask(&text, offset);
    assert_eq!(found[0].form.as_ref().unwrap().0, ["malloc(", ")"]);
    // It is not installed.
    let text = text.replace("malloc", "sigact");
    assert!(ask(&text, offset).iter().all(|one| one.include.is_none()));
}
