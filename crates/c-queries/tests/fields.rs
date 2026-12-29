//! The fields: which `b` is the one of `a->b`. Each test tries `gd` from every use, and `gr` from every place.

mod common;

use c_queries::Sure;

use common::{World, cursor, expected, in_order, read};

/// `[[b]]` is where the field is declared, and `«b»` where it is used.
fn check(marked: &str) {
    check_sure(Sure::Certain, marked);
}

fn check_sure(sure: Sure, marked: &str) {
    let plain = marked.replace(['«', '»'], "");
    let mut starts: Vec<usize> = marked
        .match_indices('«')
        .map(|(at, _)| at + '«'.len_utf8())
        .collect();
    assert!(!starts.is_empty(), "nothing is used in {marked}");
    // From each use to the declaration.
    for &start in &starts {
        let with_cursor = format!("{}^{}", &marked[..start], &marked[start..]);
        let files = read(&with_cursor.replace(['«', '»'], ""));
        let (file, offset) = cursor(&files);
        let around = marked[start..].lines().next().unwrap_or_default();
        let found = World::new(&files).definition(&file.path, offset);
        let found = found.unwrap_or_else(|| panic!("nothing for {around}\n{plain}"));
        let places = found.places.iter();
        let places = in_order(places.map(|one| (one.path.clone(), one.word.clone())));
        assert_eq!(places, expected(&files), "from {around}\n{plain}");
        assert_eq!(found.sure, sure, "from {around}\n{plain}");
    }
    // From each place to all of them.
    let all = marked.replace('«', "[[").replace('»', "]]");
    let declared = marked.match_indices("[[").map(|(at, _)| at + 2);
    starts.extend(declared);
    for start in starts {
        let before = marked[..start].replace('«', "[[").replace('»', "]]");
        let with_cursor = format!("{before}^{}", &all[before.len()..]);
        let files = read(&with_cursor);
        let (file, offset) = cursor(&files);
        let found = World::new(&files).uses(&file.path, offset);
        let found = found.unwrap_or_else(|| panic!("nothing to search\n{with_cursor}"));
        let found = found.into_iter().flat_map(|(path, found)| {
            assert_eq!(found.unknown, 0, "{with_cursor}");
            let list = found.list.into_iter();
            list.map(move |one| (path.clone(), one.word))
        });
        assert_eq!(in_order(found), expected(&files), "{with_cursor}");
    }
}

const TWO: &str = "
// file: a.h
struct one { int [[size]]; struct one *next; };
struct two { int size; };
typedef struct one one_t;
";

fn with_two(code: &str) {
    check(&format!("{TWO}// file: a.c\n#include \"a.h\"\n{code}\n"));
}

#[test]
fn from_a_variable() {
    with_two("int f(struct one *a, struct two *b) { return a->«size» + b->size; }");
    with_two("int f(void) { struct one a; struct two b; b.size = 1; return a.«size»; }");
    with_two(
        "static one_t a[3], *b; int f(void) { return a[1].«size» + b->«size» + (*b).«size»; }",
    );
    with_two("extern one_t *a; int f(void) { return a->«size»; }");
    // Each function has its own one.
    with_two("int f(struct one *a) { return a->«size»; } int g(struct two *a) { return a->size; }");
    with_two("int f(struct two *a) { { struct one *a; a->«size» = 1; } return a->size; }");
    // Old functions.
    with_two("int f(b, a) struct two *b; one_t *a; { return a->«size» + b->size; }");
    with_two("int f(one_t *a UNUSED, one_t *const b) { return a->«size» + b->«size»; }");
}

#[test]
fn from_an_expression() {
    with_two("int f(struct one *a) { return a->next->next->«size» + (a->next)->«size»; }");
    with_two("struct one *g(int); int f(void) { return g(1)->«size» + (*g(2)).«size»; }");
    with_two("int f(void *a) { return ((struct one *)a)->«size» + ((one_t *)a + 1)->«size»; }");
    with_two(
        "int f(one_t *a, int b) { return (b ? a : 0)->«size» + (&a[b])->«size» + (a++)->«size»; }",
    );
    with_two("one_t *(*g)(int); int f(void) { return g(1)->«size» + (*g)(1)->«size»; }");
    with_two("int f(one_t **a) { if (a) (*a)->«size»++; return a[0]->«size» * (*a[1]).«size»; }");
    with_two("int f(void) { typedef struct one own; own a; return a.«size»; }");
    with_two(
        "int f(one_t *a) { __typeof__(*a) b; typeof(a->next) c; return b.«size» + c->«size»; }",
    );
    with_two("int f(one_t *a) { __auto_type b = a->next; return b->«size»; }");
    with_two("int f(va_list l) { return va_arg(l, one_t *)->«size»; }");
}

#[test]
fn from_an_initializer() {
    with_two("struct one a = { .«size» = 1 }; struct two b = { .size = 1 };");
    with_two("one_t a[] = { { .«size» = 1 }, [3] = { .«size» = 2 }, [4].«size» = 3 };");
    with_two("struct { struct two b; one_t a; } c = { .b = { .size = 1 }, .a = { .«size» = 1 } };");
    with_two("struct { struct two b; one_t a; } c = { { .size = 1 }, { .«size» = 1 } };");
    with_two("struct { one_t a; } c = { .a.«size» = 1 };");
    with_two("void g(one_t *); void f(void) { g(&(one_t){ .«size» = 1 }); }");
    with_two("int f(void) { one_t a = { 0 }, b = { .«size» = 1 }; return b.«size»; }");
}

#[test]
fn structures_inside_others() {
    let check_in = |fields: &str, code: &str| {
        let struct_ = format!("struct a {{ {fields} }};");
        check(&format!(
            "// file: a.c\n{struct_}\nvoid f(struct a *a) {{ {code} }}\n"
        ));
    };
    check_in(
        "union { int [[b]]; struct { int c; }; }; int d;",
        "a->«b» = a->c;",
    );
    check_in("union { struct { int [[c]]; }; int b; };", "a->«c» = a->b;");
    check_in("struct { int [[b]]; } in; int b;", "a->in.«b» = a->b;");
    check_in(
        "struct a *in, *out; int (*[[run]])(int), c;",
        "a->in->«run»(1); (*a->out->«run»)(2);",
    );
    check_in("unsigned [[b]] : 3, : 2, c : 1;", "a->«b» = a->c;");
    check_in("struct in { int c; } b; int [[c]];", "a->«c» = a->b.c;");
}

#[test]
fn both_sides_of_a_condition() {
    let files = "
// file: a.c
struct a {
#ifdef BIG
    long [[size]];
#else
    int [[size]];
#endif
};
long f(struct a *a) { return a->«size»; }
";
    check(files);
    // The variable has two types.
    let files = "
// file: a.c
struct one { int [[size]]; };
struct two { int [[size]]; };
int f(void) {
#ifdef BIG
    struct one a;
#else
    struct two a;
#endif
    return a.^size;
}
";
    let files = read(files);
    let (_, offset) = cursor(&files);
    let found = World::new(&files).definition("a.c", offset).unwrap();
    assert_eq!((found.sure, found.places.len()), (Sure::DependsOnBuild, 2));
}

/// As they are in Linux.
const LISTS: &str = "
// file: list.h
struct list_head { struct list_head *next, *prev; };
#define offsetof(TYPE, MEMBER) __builtin_offsetof(TYPE, MEMBER)
#define container_of(ptr, type, member) ({ \\
    void *__mptr = (void *)(ptr); \\
    ((type *)(__mptr - offsetof(type, member))); })
#define list_entry(ptr, type, member) container_of(ptr, type, member)
#define list_first_entry(ptr, type, member) list_entry((ptr)->next, type, member)
#define list_next_entry(pos, member) list_entry((pos)->member.next, typeof(*(pos)), member)
#define list_entry_is_head(pos, head, member) (&pos->member == (head))
#define list_for_each_entry(pos, head, member) \\
    for (pos = list_first_entry(head, typeof(*pos), member); \\
         !list_entry_is_head(pos, head, member); \\
         pos = list_next_entry(pos, member))
#define READ_ONCE(x) (*(const volatile typeof(x) *)&(x))
";

#[test]
fn macros_of_linux() {
    let with = |structure: &str, code: &str| {
        let code = format!("#include \"list.h\"\n{structure}\n{code}\n");
        check(&format!("{LISTS}// file: a.c\n{code}"));
    };
    let size = "struct job { int [[size]]; struct list_head list; }; struct other { int size; };";
    with(
        size,
        "int f(struct list_head *l) { return container_of(l, struct job, list)->«size»; }",
    );
    with(
        size,
        "int f(struct list_head *l) { struct job *j = list_entry(l, struct job, list); return j->«size»; }",
    );
    with(
        size,
        "void f(struct list_head *h) { struct job *j; list_for_each_entry(j, h, list) j->«size»++; }",
    );
    with(
        size,
        "int f(struct list_head *h) { return list_first_entry(h, struct job, list)->«size»; }",
    );
    with(
        size,
        "int f(struct job *j) { return READ_ONCE(j)->«size» + READ_ONCE(j->«size»); }",
    );
    with(
        size,
        "int f(struct job *j) { return list_next_entry(j, list)->«size»; }",
    );
    // The name of a field alone in the arguments.
    let list = "struct job { int size; struct list_head [[list]]; }; struct other { struct list_head list; };";
    with(
        list,
        "void *f(struct list_head *l) { return container_of(l, struct job, «list»); }",
    );
    with(
        list,
        "void *f(struct list_head *l) { return list_first_entry(l, struct job, «list»); }",
    );
    with(
        list,
        "void f(struct list_head *h) { struct job *j; list_for_each_entry(j, h, «list») g(&j->«list»); }",
    );
    with(
        list,
        "int a = offsetof(struct job, «list»), b = offsetof(struct job, «list».next);",
    );
}

#[test]
fn types_from_macros() {
    // A macro declares the variable.
    check(
        "
// file: a.c
struct wait { int [[count]]; };
#define DEFINE_WAIT(name) struct wait name = { 0 }
int f(void) { DEFINE_WAIT(w); return w.«count»; }
",
    );
    // A macro is another name for something.
    check(
        "
// file: a.c
struct task { int [[pid]]; };
struct task *get_current(void);
#define current get_current()
#define task_t struct task
int f(task_t *a) { return current->«pid» + a->«pid»; }
",
    );
    // In a macro, when its arguments don't matter.
    check(
        "
// file: a.c
struct task { int [[pid]]; };
#define PID(x) (((struct task *)(x))->«pid»)
#define SET(x, field) ((struct task *)(x))->field = 1
int f(void *a) { SET(a, «pid»); return PID(a); }
",
    );
    // A macro gives the type of what it declares, and its name.
    check(
        "
// file: a.c
struct driver { int [[id]]; };
#define DRIVER(name) struct driver driver_##name
DRIVER(uart) = { .«id» = 1 };
",
    );
    // A macro uses a variable that nobody gives to it.
    check_sure(
        Sure::CantTell,
        "
// file: a.c
struct task { int [[pid]]; };
#define self (*context)
int f(struct task **context) { return self->«pid»; }
",
    );
}

#[test]
fn header_for_two_languages() {
    let files = "
// file: a.h
#ifdef __cplusplus
extern \"C\" {
#endif
typedef struct a { int [[b]]; } a_t;
a_t *get(void);
#ifdef __cplusplus
}
#endif
// file: a.c
#include \"a.h\"
int f(void) { return get()->«b»; }
";
    check(files);
}

fn find(marked: &str) -> Option<(Sure, usize)> {
    let files = read(marked);
    let (file, offset) = cursor(&files);
    let found = World::new(&files).definition(&file.path, offset)?;
    Some((found.sure, found.places.len()))
}

#[test]
fn type_that_is_not_known() {
    // All the fields with this name.
    let files = "
// file: a.c
struct one { int size; };
struct two { int size; };
int f(foo_t *a) { return a->si^ze; }
";
    assert_eq!(find(files), Some((Sure::CantTell, 2)));
    // None has it.
    assert_eq!(
        find("// file: a.c\nint f(foo_t *a) { return a->si^ze; }\n"),
        None
    );
    // The uses in an unknown structure are only counted.
    let files = read(&files.replace("int f", "int g(struct one *a) { return a->size; }\nint f"));
    let found = World::new(&files).uses("a.c", 17).unwrap();
    let (_, found) = &found[0];
    assert_eq!((found.list.len(), found.unknown), (2, 1));
}

#[test]
fn types_that_contain_themselves() {
    for code in [
        "typedef foo_t foo_t; int f(foo_t *a) { return a->^b; }",
        "#define a a\nint f(void) { return a->^b; }",
        "#define g(x) g(x)\nint f(void) { return g(1)->^b; }",
        "int f(void) { typeof(a) a; return a->^b; }",
        "struct a { struct a; int c; }; int f(struct a *a) { return a->^b; }",
        "int f(void) { return ((((->^b",
    ] {
        assert_eq!(find(&format!("// file: a.c\n{code}\n")), None, "{code}");
    }
}

#[test]
fn what_is_shown() {
    let files = "
// file: a.h
typedef struct {
    /* How many. */
    int size, count;
    union {
        char *name; // Of the user.
    };
} one_t;
// file: a.c
#include \"a.h\"
int f(one_t *a) { return a->si^ze; }
";
    let shown = |marked: &str| {
        let files = read(marked);
        let (file, offset) = cursor(&files);
        let found = World::new(&files).hover(&file.path, offset).unwrap();
        let one = &found.shown[0];
        let (code, comment, inside) = (&one.code, &one.comment, &one.inside);
        (
            code.clone(),
            comment.clone().unwrap_or_default(),
            inside.clone().unwrap_or_default(),
        )
    };
    let size = ("int size, count", "How many.", "one_t");
    let size = (size.0.to_owned(), size.1.to_owned(), size.2.to_owned());
    assert_eq!(shown(files), size);
    let name = (
        "char *name".to_owned(),
        "Of the user.".to_owned(),
        "one_t".to_owned(),
    );
    assert_eq!(shown(&files.replace("si^ze", "na^me")), name);
}

/// As the sockets of Linux.
const SOCK: &str = "
// file: sock.h
struct common { int family; struct common *next; };
struct sock {
    struct common common;
#define [[sk_family]] common.family
#define sk_next common.next
#define sk_far sk_next->next
    int own;
};
struct other { int sk_family; };
";

#[test]
fn field_that_is_a_macro() {
    let with = |code: &str| {
        check(&format!(
            "{SOCK}// file: a.c\n#include \"sock.h\"\n{code}\n"
        ))
    };
    with("int f(struct sock *sk, struct other *b) { return sk->«sk_family» + b->sk_family; }");
    // Through the macros, to a real field.
    let next = SOCK
        .replace("[[sk_family]]", "sk_family")
        .replace("{ int family;", "{ int [[family]];");
    let through = |code: &str| {
        let code = format!("{next}// file: a.c\n#include \"sock.h\"\n{code}\n");
        assert_eq!(find(&code), Some((Sure::Certain, 1)), "{code}");
    };
    through("int f(struct sock *sk) { return sk->sk_next->fam^ily; }");
    through("int f(struct sock *sk) { return sk->sk_far->fam^ily; }");
    // This macro is not inside that structure.
    let other = format!(
        "{SOCK}// file: a.c\n#include \"sock.h\"\nint f(struct common *a) {{ return a->sk_fam^ily; }}\n"
    );
    assert_ne!(find(&other).map(|(sure, _)| sure), Some(Sure::Certain));
}

/// `struct elfhdr` is `elf32_hdr` or `elf64_hdr`.
#[test]
fn tag_that_is_a_macro_with_several_definitions() {
    let files = "
// file: elf.h
struct elf32_hdr { int [[size]]; };
struct elf64_hdr { int [[size]]; };
#if CLASS == 32
#define elfhdr elf32_hdr
#else
#define elfhdr elf64_hdr
#endif
// file: a.c
#include \"elf.h\"
int f(struct elfhdr *a) { return a->si^ze; }
";
    assert_eq!(find(files), Some((Sure::DependsOnBuild, 2)));
}
