//! What is wrong in the types and the values: a pointer for a number, the arguments of `printf`, an index too large...

mod common;

use c_queries::{DiagnosticKind, diagnostics, types_of_auto};
use common::{World, read};

const FILES: &str = "// file: /usr/include/stdio.h
typedef unsigned long size_t;
extern int printf(const char *__restrict format, ...);
extern int snprintf(char *text, size_t size, const char *format, ...);
extern int sscanf(const char *text, const char *format, ...);
extern void *memset(void *s, int c, size_t n);
extern void *memcpy(void *to, const void *from, size_t n);
extern size_t strlen(const char *s);
extern int abs(int n);
#define strncpy(to, from, n) __check(strncpy, to, from, n)
// file: a.h
#include <stdio.h>
#define NULL ((void *)0)
#define LOG(...) do { printf(__VA_ARGS__); } while (0)
#define COUNT 4
#define PAIR(a) (a), (sizeof(a) - 1)
#define BIT(n) (1 << (n))
#define r2 2
#define PRIVATE(name) private_##name
typedef unsigned char byte;
typedef struct { int x, y; } point_t;
struct item { int id; char *name; const char *label; int list[4]; char rest[1]; unsigned size : 3;
    struct item *next; int (*run)(struct item *it); int PRIVATE(key); const char *PRIVATE(text); };
struct other { int id; struct { char *id; int in; } inner; };
struct bits { unsigned two : 2; int one : 1; unsigned char byte; unsigned short half; };
enum color { RED, GREEN };
typedef enum { LEFT, RIGHT } side_t;
enum mode { OFF, ON };
int add(struct item *it, int n);
int put(const char *text);
int move(point_t *p);
void take(void *any);
int two(const char *text, size_t length, struct item *it);
struct item *find(int id);
struct item get(void);
__attribute__((format(printf, 2, 3))) void say(int level, const char *format, ...);
extern const int fixed;
extern int table[3];
// file: a.c
#include \"a.h\"
";

/// Each one with the code that is underlined, and its kind.
fn found(code: &str) -> Vec<(DiagnosticKind, String)> {
    let files = read(&format!("{FILES}{code}\n"));
    let last = files.last().unwrap();
    let found = World::new(&files).ask(|code| diagnostics(code, &last.path, last.code.as_bytes()));
    // Those that are not about types have their own tests.
    let others = [
        DiagnosticKind::UselessInclude,
        DiagnosticKind::UnknownName,
        DiagnosticKind::Unused,
        DiagnosticKind::NoValue,
        DiagnosticKind::MissingReturn,
        DiagnosticKind::DoesNothing,
    ];
    found
        .iter()
        .filter(|one| !others.contains(&one.kind))
        .filter(|one| one.kind.is_usual() || one.kind == DiagnosticKind::SignCompared)
        .map(|one| {
            let code = &last.code[one.range.clone()];
            (one.kind, format!("{code}: {}", one.message))
        })
        .collect()
}

/// In a function that has a few variables.
fn inside(code: &str) -> Vec<(DiagnosticKind, String)> {
    found(&format!(
        "int f(struct item *it, struct item s, int n, unsigned u, long l, char *c, const char *k, double d, point_t *p, size_t z)\n{{\n{code}\nreturn 0;\n}}"
    ))
}

#[track_caller]
fn wrong(kind: DiagnosticKind, cases: &[(&str, &str)]) {
    for (code, expected) in cases {
        assert_eq!(inside(code), [(kind, expected.to_string())], "{code}");
    }
}

#[track_caller]
fn right(cases: &[&str]) {
    for code in cases {
        assert_eq!(inside(code), [], "{code}");
    }
}

#[test]
fn texts_of_printf() {
    wrong(
        DiagnosticKind::Format,
        &[
            (
                "printf(\"%d\\n\", l);",
                "l: `%d` wants an `int`, and this is a `long`",
            ),
            (
                "LOG(\"%s\", n);",
                "n: `%s` wants a text, and this is an `int`",
            ),
        ],
    );
    wrong(
        DiagnosticKind::Format,
        &[
            (
                "printf(\"%d\", z);",
                "z: `%d` wants an `int`, and this is a `size_t`",
            ),
            (
                "printf(\"%d %d\", n);",
                "\"%d %d\": `%d` has no argument: the text wants 2, and only 1 is given",
            ),
            (
                "printf(\"%d\", n, u);",
                "u: the text of `printf` doesn't use this argument",
            ),
            (
                "say(1, \"%s\", it);",
                "it: `%s` wants a text, and this is a `struct item *`",
            ),
            (
                "printf(\"%*d\", l, n);",
                "l: `*` wants an `int`, and this is a `long`",
            ),
            (
                "printf(\"%f\", n);",
                "n: `%f` wants a `double`, and this is an `int`",
            ),
            (
                "sscanf(k, \"%d\", n);",
                "n: `%d` wants the address of an `int`, and this is an `int`",
            ),
            (
                "sscanf(k, \"%d\", &l);",
                "&l: `%d` wants the address of an `int`, and this is a `long *`",
            ),
        ],
    );
    right(&[
        "printf(\"%d %u %x %c %5.2f %s %p %% %.*s\\n\", n, u, n, 'a', d, k, it, n, c);",
        "printf(\"%ld %lu %zu\", l, z, sizeof(n));",
        "printf(\"%s\", s.name); printf(\"%d\", it->list[1]); printf(\"%hhu\", (byte)n);",
        "printf(\"%d\", ON); printf(k, n, l); printf(\"%\" UNKNOWN, l);",
        "sscanf(k, \"%d %*d %s %[a-z]\", &n, c, c);",
        "if (0) printf(\"%d\", l);",
    ]);
}

#[test]
fn what_goes_in_what() {
    wrong(
        DiagnosticKind::WrongPointer,
        &[
            (
                "add(it, it);",
                "it: this is a `struct item *`, and `add` wants an `int`",
            ),
            (
                "add(c, 1);",
                "c: this is a `char *`, and `add` wants a `struct item *`",
            ),
            ("c = n;", "n: this is an `int`, and `c` is a `char *`"),
            (
                "char *a = u + 1;",
                "u + 1: this is an `unsigned int`, and `a` is a `char *`",
            ),
            ("n = k;", "k: this is a `const char *`, and `n` is an `int`"),
            (
                "it->next = p;",
                "p: this is a `point_t *`, and `it->next` is a `struct item *`",
            ),
            (
                "return it;",
                "it: this is a `struct item *`, and the function gives an `int`",
            ),
            (
                "int *a = &l;",
                "&l: this is a `long *`, and `a` is an `int *`",
            ),
        ],
    );
    wrong(
        DiagnosticKind::WrongType,
        &[
            ("n = s;", "s: this is a `struct item`, and `n` is an `int`"),
            (
                "struct other o; o = s;",
                "s: this is a `struct item`, and `o` is a `struct other`",
            ),
        ],
    );
    wrong(
        DiagnosticKind::ConstRemoved,
        &[
            (
                "c = k;",
                "k: this is `const`, and `c` is a `char *`: it could be changed",
            ),
            (
                "take(k);",
                "k: this is `const`, and `take` wants a `void *`: it could be changed",
            ),
        ],
    );
    right(&[
        "c = NULL; c = 0; it = find(1); take(it); it = (void *)c; k = c;",
        "void *a = it; it = a; add(&s, 'a'); add(it->next, (int)l);",
        "put(\"a\"); c = \"a\"; k = n ? \"a\" : NULL; c = (char *)k; n = l; d = n;",
        "int a[3]; int *b = a; b = &a[1]; b = it->list; byte *e = (byte *)c; e = NULL;",
        "unsigned *a = &n; signed char *b; c = b; _Bool e = it; n = !it; n = it == NULL;",
        "point_t q; move(&q); *p = q; s = get(); s = *it; n = it->run(it); c = it ? it->name : 0;",
        "n = it->PRIVATE(key); k = it->PRIVATE(text); two(PAIR(\"abc\"), it);",
        "const char *a[2]; k = a[0]; char **b = &c; void **e; void **g = e;",
        "struct item { char *id; } a; n = 1; c = a.id; it = unknown(); c = it->unknown;",
        "struct item *r2 = it; r2 = &it[1]; r2->id = 1; add(r2, n);",
        "c = memmove(c, k, 1); n = memcmp(c, k, 2);",
        "struct other o; o.inner.id = c; o.id = n;",
        "MISSING(c = n); c = MISSING(n); missing_t a = c; n = a; n = (missing_t)c;",
    ]);
}

#[test]
fn fields_and_pointers() {
    wrong(
        DiagnosticKind::NotAPointer,
        &[
            (
                "s->id = 1;",
                "s: this is a `struct item`, and not a pointer: its fields need a `.`",
            ),
            (
                "it.id = 1;",
                "it: this is a `struct item *`: its fields need a `->`",
            ),
            ("*n = 1;", "n: `*` needs a pointer, and this is an `int`"),
            ("n[1] = 1;", "n: `[` needs a pointer, and this is an `int`"),
        ],
    );
    wrong(
        DiagnosticKind::NotAPlace,
        &[
            (
                "5 = 3;",
                "5: `5` is only a value: nothing can be written in it",
            ),
            (
                "n + 1 = 2;",
                "n + 1: `n + 1` is only a value: nothing can be written in it",
            ),
            (
                "add(it, 1) = 2;",
                "add(it, 1): `add(it, 1)` is only a value: nothing can be written in it",
            ),
            (
                "ON++;",
                "ON: `ON` is only a value: nothing can be written in it",
            ),
        ],
    );
    wrong(
        DiagnosticKind::NotANumber,
        &[
            (
                "n = s + 1;",
                "s: `+` needs a number, and this is a `struct item`",
            ),
            (
                "n = 1 == s;",
                "s: `==` needs a number, and this is a `struct item`",
            ),
            (
                "n = !*it;",
                "*it: `!` needs a number, and this is a `struct item`",
            ),
        ],
    );
    wrong(
        DiagnosticKind::NotAFunction,
        &[
            ("n(3);", "n: this is an `int`, and not a function"),
            (
                "n = it->id(3);",
                "it->id: this is an `int`, and not a function",
            ),
            ("s(3);", "s: this is a `struct item`, and not a function"),
        ],
    );
    right(&[
        "(n) = 1; *c = 1; c[1] = 2; (*p).x = 3; it->list[0]++; s = *it; (*it->run)(it); it->run(it);",
        "r2 = 1; COUNT = 2; MISSING(n) = 3; int LOG = 1; LOG(\"a\");",
        "point_t q = (point_t){ 1, 2 }; (point_t){ 1, 2 }.x = 1; *find(1) = s; find(1)->id = 2;",
    ]);
    wrong(
        DiagnosticKind::ConstWritten,
        &[
            ("*k = 1;", "*k: `*k` is `const`: nothing can change it"),
            (
                "fixed++;",
                "fixed: `fixed` is `const`: nothing can change it",
            ),
            (
                "const struct item *a = it; a->id = 1;",
                "a->id: `a->id` is `const`: nothing can change it",
            ),
            (
                "char *const a = c; a = c;",
                "a: `a` is `const`: nothing can change it",
            ),
        ],
    );
    right(&[
        "k = c; it->label = k; k++; char *const a = c; *a = 1; a[1] = 2;",
        "const struct item *a = it; a = it; a->next->id = 1; a->name[0] = 1;",
        "1[c] = 2; (*it).id = 1; (&s)->id = 1; it->list[0] = 1; (*it->run)(it);",
    ]);
}

#[test]
fn values_that_do_not_fit() {
    wrong(
        DiagnosticKind::TooBig,
        &[
            (
                "unsigned char a = 300;",
                "300: 300 is too big for an `unsigned char`",
            ),
            ("it->name[0] = 0x1ff;", "0x1ff: 511 is too big for a `char`"),
        ],
    );
    wrong(
        DiagnosticKind::OutOfArray,
        &[
            (
                "int a[3]; a[3] = 1;",
                "3: the array has 3 elements: the last one is 2",
            ),
            (
                "n = it->list[COUNT];",
                "COUNT: the array has 4 elements: the last one is 3",
            ),
            (
                "n = table[-1];",
                "-1: this is before the start of the array",
            ),
            (
                "char a[] = \"ab\" \"c\"; n = a[4];",
                "4: the array has 4 elements: the last one is 3",
            ),
        ],
    );
    wrong(
        DiagnosticKind::DividedByZero,
        &[
            ("n = n / 0;", "0: this divides by zero"),
            ("n %= (1 - 1);", "(1 - 1): this divides by zero"),
        ],
    );
    wrong(
        DiagnosticKind::LongShift,
        &[
            (
                "n = n << 40;",
                "40: this shifts by 40 bits, and the value only has 32",
            ),
            ("n = 1 << -1;", "-1: this shifts by less than 0 bits"),
        ],
    );
    wrong(
        DiagnosticKind::PointerSize,
        &[
            (
                "memset(it, 0, sizeof(it));",
                "sizeof(it): this is the size of the pointer `it`, and not of what it points to",
            ),
            (
                "memcpy(c, it->name, sizeof it->name);",
                "sizeof it->name: this is the size of the pointer `it->name`, and not of what it points to",
            ),
        ],
    );
    // Its header isn't known.
    wrong(
        DiagnosticKind::PointerSize,
        &[
            (
                "memmove(it, p, sizeof(p));",
                "sizeof(p): this is the size of the pointer `p`, and not of what it points to",
            ),
            (
                "strncpy(c, k, sizeof(c));",
                "sizeof(c): this is the size of the pointer `c`, and not of what it points to",
            ),
        ],
    );
    right(&[
        "unsigned char a = -1; char b = 0xff; a = 255; _Bool e = 2; unsigned g = -1;",
        "int a[3]; int *b = &a[3]; n = it->rest[2]; n = sizeof(a[9]); n = c[9]; a[2] = 1;",
        "n = l << 40; unsigned long long g = 1ull << 63; d = d / 0; n = 0 && (1 / 0); n = 1 ? n : 1 / 0; n = BIT(3);",
        "if (sizeof(int) == 2) { n = n << 40; } l = 1ll << (sizeof(long) * 8); char a[4]; memset(a, 0, sizeof(a)); memset(&it, 0, sizeof(it));",
    ]);
}

#[test]
fn addresses_that_go_away() {
    let of = |code: &str| found(&format!("int *f(int n, int *p)\n{{\n{code}\n}}"));
    let expected = |code: &str, name: &str| {
        let message = format!("{code}: `{name}` goes away at the end of the function");
        vec![(DiagnosticKind::ReturnedLocal, message)]
    };
    assert_eq!(of("int a = 1; return &a;"), expected("&a", "a"));
    assert_eq!(of("int a[2]; return a + 1;"), expected("a + 1", "a"));
    assert_eq!(of("return &n;"), expected("&n", "n"));
    assert_eq!(of("struct item s; return s.list;"), expected("s.list", "s"));
    for code in [
        "static int a; return &a;",
        "return p;",
        "return &p[1];",
        "struct item *s = find(1); return s->list;",
        "return table;",
        "STORAGE int a; return &a;",
    ] {
        assert_eq!(of(code), [], "{code}");
    }
}

#[test]
fn signs() {
    let less =
        "n < u: `n` can be less than 0, and `u` can't: a value under 0 becomes a very large one";
    wrong(DiagnosticKind::SignCompared, &[("return n < u;", less)]);
    right(&[
        "return u > 3 && n < 3 && z > u && n < (int)u;",
        "for (int i = 0; i < z; i++) add(it, i);",
        "return u == -1; return l < u; return (byte)n < u; return (int)u < n;",
    ]);
}

#[test]
fn types_that_do_not_go_together() {
    wrong(
        DiagnosticKind::NotANumber,
        &[
            ("n = it + it;", "it + it: two pointers can't be added"),
            (
                "n = 1 - it;",
                "1 - it: a pointer can't be taken from a number",
            ),
            (
                "n = it * 2;",
                "it: `*` needs a number, and this is a `struct item *`",
            ),
            (
                "n = ~it;",
                "it: `~` needs a number, and this is a `struct item *`",
            ),
            (
                "n = d % 2;",
                "d: `%` needs a whole number, and this is a `double`",
            ),
            (
                "n = ~d;",
                "d: `~` needs a whole number, and this is a `double`",
            ),
            (
                "n = 1 << d;",
                "d: `<<` needs a whole number, and this is a `double`",
            ),
            (
                "if (s) n = 1;",
                "s: a test needs a number, and this is a `struct item`",
            ),
            (
                "switch (it) { default: break; }",
                "it: a `switch` needs a whole number, and this is a `struct item *`",
            ),
            (
                "switch (d) { default: break; }",
                "d: a `switch` needs a whole number, and this is a `double`",
            ),
        ],
    );
    wrong(
        DiagnosticKind::VoidValue,
        &[
            ("n = take(it);", "take(it): `take(it)` gives no value"),
            (
                "if (take(it)) n = 1;",
                "take(it): `take(it)` gives no value",
            ),
            ("n = 1 + take(it);", "take(it): `take(it)` gives no value"),
            ("void *v = it; n = *v;", "*v: `*v` gives no value"),
        ],
    );
    wrong(
        DiagnosticKind::Arguments,
        &[
            (
                "n = it->run(it, 1);",
                "it->run: `it->run` takes 1 argument, and not 2",
            ),
            (
                "int (*g)(int, int) = 0; n = g(1);",
                "g: `g` takes 2 arguments, and not 1",
            ),
        ],
    );
    wrong(
        DiagnosticKind::WrongPointer,
        &[
            (
                "it->run = add;",
                "add: this function takes 2 arguments, and `it->run` is one that takes 1 argument",
            ),
            (
                "struct item t = { c };",
                "c: this is a `char *`, and `id` is an `int`",
            ),
            (
                "struct item t = { .name = \"a\", .run = add };",
                "add: this function takes 2 arguments, and `run` is one that takes 1 argument",
            ),
        ],
    );
    wrong(
        DiagnosticKind::NotAPlace,
        &[
            ("int *q = &5;", "5: this is only a value: it has no address"),
            (
                "int **q = & &n;",
                "&n: this is only a value: it has no address",
            ),
            (
                "it->list = 0;",
                "it->list: `it->list` is an array: only its values can change",
            ),
        ],
    );
    wrong(
        DiagnosticKind::NotAConstant,
        &[(
            "switch (n) { case n: break; }",
            "n: a `case` needs a constant, and `n` is a variable",
        )],
    );
    wrong(
        DiagnosticKind::WrongDeclaration,
        &[
            ("void v;", "v: `v` can't be a `void`: nothing has this type"),
            ("int a[];", "a: the size of `a` is missing"),
            ("int a[-1];", "-: an array can't have less than 0 values"),
        ],
    );
    wrong(
        DiagnosticKind::NotAFunction,
        &[(
            "n = it->name(1);",
            "it->name: this is a `char *`, and not a function",
        )],
    );
    wrong(
        DiagnosticKind::WrongType,
        &[(
            "int a[3] = table;",
            "table: an array can't be copied: its values need braces",
        )],
    );
    right(&[
        "n = it - it; n = &it[2] - it; it += 2; it -= n; it = it + n; it = n + it;",
        "if (it) n = 1; if (!it || c) n = 1; while (d) d = d / 2; switch (ON) { default: break; }",
        "take(it); (void)take(it); n ? take(it) : take(p);",
        "it->run = 0; n = it->run(it); n = (*it->run)(it); int (*g)() = add; n = g(1);",
        "struct item t = { 1, c, .run = 0, .list = { 1, 2 } }; struct other o = { 1, { c, 2 } }, q = { 1, c, 2 };",
        "char a[] = \"b\", e[] = { \"b\" }, *m[] = { \"b\", c }; extern int w[]; static int y[] = { 1 };",
        "int *q = &table[1], *r = &(int){ 1 }; switch (n) { case ON: case COUNT: break; }",
    ]);
    // Outside the functions.
    let table = "struct item t[] = { { .name = 1 }, { .run = add } };";
    let found = found(table);
    assert_eq!(found.len(), 2, "{found:?}");
}

#[test]
fn code_that_looks_like_something_else() {
    let order = |first: &str, sign: &str| {
        format!("`{first}` is done before this `{sign}`: parentheses would say it")
    };
    for (code, at, message) in [
        ("if (n & 1 == 0) n = 1;", "1 == 0", order("==", "&")),
        ("n = 1 << n + 1;", "n + 1", order("+", "<<")),
        ("if (n || u && l) n = 1;", "u && l", order("&&", "||")),
        ("if (!n == u) n = 1;", "!n", order("!", "==")),
    ] {
        let expected = (DiagnosticKind::Order, format!("{at}: {message}"));
        assert_eq!(inside(code), [expected], "{code}");
    }
    wrong(
        DiagnosticKind::AlwaysSame,
        &[
            (
                "if (1 < n < 3) n = 1;",
                "1 < n < 3: this compares the result of the first `<`, that is 0 or 1",
            ),
            (
                "if (n != 1 || n != 2) n = 1;",
                "n != 1 || n != 2: always true: `n` has only one value. Is it `&&`?",
            ),
            (
                "if (it->id == 1 && it->id == 2) n = 1;",
                "it->id == 1 && it->id == 2: always false: `it->id` has only one value. Is it `||`?",
            ),
        ],
    );
    wrong(
        DiagnosticKind::TextCompared,
        &[(
            "if (c == \"b\") n = 1;",
            "c == \"b\": this compares where the texts are, and not their letters",
        )],
    );
    wrong(
        DiagnosticKind::NoOrder,
        &[
            (
                "n = n++ + n;",
                "n++ + n: `n` changes here, and C doesn't say if it is before or after",
            ),
            (
                "n = n++;",
                "n = n++: `n` changes here, and C doesn't say if it is before or after",
            ),
            (
                "table[n] = n++;",
                "table[n] = n++: `n` changes here, and C doesn't say if it is before or after",
            ),
        ],
    );
    right(&[
        "if ((n & 1) == 0 || (u && l) || !!n == u || !n == !u || (n == 1) & (u == 1)) n = 1;",
        "if (n != 1 && n != 2 || n == 1 && u == 2) n = 1;"
            .replace(
                "n != 1 && n != 2 || n == 1 && u == 2",
                "(n != 1 && n != 2) || (n == 1 && u == 2)",
            )
            .as_str(),
        "n = (1 << n) + 1; n = 1 << (n + 1); if (c == NULL || \"b\" == NULL) n = 1;",
        "n = put(&c[n++]); *c++ = *k++; table[n++] = u++; n++ && n; n = n++ ? 1 : 2;"
            .replace(" n = n++ ? 1 : 2;", "")
            .as_str(),
        "for (n = 0, u = 1; n < 3; n++, u--) l = n; n = add(it, n++);",
    ]);
}

/// A function is always somewhere, unless it is weak.
#[test]
fn functions_that_are_tested() {
    let of = |code: &str| {
        let found = found(&format!(
            "int own(void) {{ return 1; }}\n__attribute__((weak)) int weak(void) {{ return 1; }}\nint f(void) {{ {code} return 0; }}"
        ));
        found.into_iter().map(|(_, text)| text).collect::<Vec<_>>()
    };
    let message = "own: `own` is a function, and is always true: is it `own()`?";
    assert_eq!(of("if (own) return 1;"), [message]);
    assert_eq!(of("if (own() && weak) return 1;"), [""; 0]);
}

/// Those that are on, and what looks like them.
#[test]
fn numbers_that_lose_something() {
    wrong(
        DiagnosticKind::Overflow,
        &[
            (
                "n = 2147483647 + 1;",
                "2147483647 + 1: 2147483648 is too large for an `int`, and this is calculated as one",
            ),
            (
                "l = 1000000 * 1000000;",
                "1000000 * 1000000: 1000000000000 is too large for an `int`, and this is calculated as one",
            ),
        ],
    );
    let early = |code: &str, sign: &str, kind: &str| {
        format!(
            "{code}: this `{sign}` is calculated as an `{kind}`, and can be too large for it: it only becomes larger after"
        )
    };
    for (code, expected) in [
        ("l = n * u;", early("n * u", "*", "unsigned int")),
        ("l = n * n;", early("n * n", "*", "int")),
        ("l = (long)(n * n);", early("(n * n)", "*", "int")),
        ("z = n * n * sizeof(int);", early("n * n", "*", "int")),
        ("z = 1 << n;", early("1 << n", "<<", "int")),
        ("memset(c, 0, n * n);", early("n * n", "*", "int")),
        (
            "unsigned long long v = (c[0] & 1) + ((byte *)k)[0]; byte *b = (byte *)k; v = b[0] << 24;",
            early("b[0] << 24", "<<", "int"),
        ),
    ] {
        assert_eq!(
            inside(code),
            [(DiagnosticKind::EarlyOverflow, expected)],
            "{code}"
        );
    }
    wrong(
        DiagnosticKind::LostValue,
        &[
            (
                "n = 1.5;",
                "1.5: 1.5 loses what is after its point in an `int`",
            ),
            (
                "struct bits b; b.two = 5;",
                "5: 5 is too large for 2 bits: the largest value is 3",
            ),
        ],
    );
    wrong(
        DiagnosticKind::SizeLost,
        &[(
            "struct bits b; b.half = strlen(k);",
            "strlen(k): this is a `size_t`, and `b.half` is an `unsigned short`: a large size is cut",
        )],
    );
    wrong(
        DiagnosticKind::CutPointer,
        &[(
            "n = (int)it;",
            "it: a pointer has 8 bytes, and only 4 are kept",
        )],
    );
    wrong(
        DiagnosticKind::UselessAbs,
        &[(
            "n = abs(u);",
            "u: `abs` does nothing here: this is never less than 0",
        )],
    );
    right(&[
        "n = 2147483647; l = 1000000L * 1000000; u = 4000000000u * 2; n = 1 << 31;",
        // Nobody can do it after: the size was tested, or both are small.
        "if (n > 100) return 1; l = n * n; z = 1 << n;",
        "if (n < 32) l = 1 << n; l = (long)n * n; n = n * n; l = n * 4;",
        "byte a = 1, b = 2; l = a * b; l = (n & 0xff) * (u % 100);",
        "n = 2.0; d = 1.5; float g = 1.5; n = (int)1.5;",
        "struct bits b; b.two = 3; b.one = 1; b.one = -1; b.byte = z & 0xff; b.byte = z >> 8; b.half = sizeof(struct item);",
        "l = (long)it; z = (size_t)it; n = (int)(c - k); n = (int)&((struct item *)0)->name; n = (int)l;",
    ]);
}

#[test]
fn kinds_that_are_mixed() {
    let other = "these are not of the same `enum`";
    wrong(
        DiagnosticKind::MixedEnums,
        &[
            (
                "enum mode m = RED;",
                "RED: this is from another `enum`, and `m` is an `enum mode`",
            ),
            (
                "enum mode m = ON; enum color o = m;",
                "m: this is from another `enum`, and `o` is an `enum color`",
            ),
            (
                "side_t m = RED;",
                "RED: this is from another `enum`, and `m` is a `side_t`",
            ),
            (
                "enum mode m = ON; if (m == GREEN) n = 1;",
                &format!("m == GREEN: {other}"),
            ),
        ],
    );
    wrong(
        DiagnosticKind::PointerCompared,
        &[
            (
                "if (it == 5) n = 1;",
                "it == 5: this compares a pointer with a number",
            ),
            (
                "if (it == c) n = 1;",
                "it == c: this compares a `struct item *` with a `char *`",
            ),
        ],
    );
    right(&[
        "enum mode m = ON; enum color o = GREEN; side_t t = LEFT; if (m == OFF || o != RED || t == RIGHT) n = 1;",
        "enum mode m = 1; m = n; n = RED; n = ON + RED; m = (enum mode)RED;",
        "if (it == NULL || it == 0 || c == k || (void *)it == c || it->next == it) n = 1;",
    ]);
}

/// A test that only depends on the types.
#[test]
fn tests_that_never_change() {
    wrong(
        DiagnosticKind::AlwaysSame,
        &[
            (
                "if (u < 0) n = 1;",
                "u < 0: always false: `u` is never less than 0",
            ),
            (
                "if (0 <= z) n = 1;",
                "0 <= z: always true: `z` is never less than 0",
            ),
            (
                "byte b = n; if (b == 300) n = 1;",
                "b == 300: always false: `b` is always from 0 to 255",
            ),
            (
                "if (*c == 200) n = 1;",
                "*c == 200: always false: `*c` is always from -128 to 127 where a `char` has a sign",
            ),
            (
                "if ((n & 3) == 4) n = 1;",
                "(n & 3) == 4: always false: `(n & 3)` is always from 0 to 3",
            ),
        ],
    );
    right(&[
        "if (u == -1 || u > 0 || n < 0 || n == 0xffffffff || l > 0xffffffff) n = 1;",
        "byte b = n; if (b == 255 || b > 0 || *c == '\\xff' || *c < 0) n = 1;",
        "if (n == -1) n = 1; n = 1; while (n < 0) n++;",
        "int i = 0; LOG(\"%p\", (void *)&i); if (i == -1) n = 1;",
    ]);
}

/// Those that are only shown when the project asks for it.
#[test]
fn conversions_that_are_asked() {
    let all = |code: &str| {
        let text = format!(
            "{FILES}int f(struct item *it, int n, unsigned u, long l, char *c, const char *k, double d, size_t z)\n{{\n{code}\nreturn 0;\n}}\n"
        );
        let files = read(&text);
        let last = files.last().unwrap();
        let found =
            World::new(&files).ask(|code| diagnostics(code, &last.path, last.code.as_bytes()));
        let found = found.into_iter().filter(|one| !one.kind.is_usual());
        found
            .map(|one| (one.kind, last.code[one.range].to_owned()))
            .collect::<Vec<_>>()
    };
    use DiagnosticKind::*;
    for (code, kind, at) in [
        ("n = l;", LossyConversion, "l"),
        ("*c = n;", LossyConversion, "n"),
        ("n = d;", LossyConversion, "d"),
        ("n = strlen(k);", LossyConversion, "strlen(k)"),
        ("u = n;", SignConversion, "n"),
        ("n = u;", SignConversion, "u"),
        ("z = n;", SignConversion, "n"),
        ("byte *b = c;", PointerSign, "c"),
        ("c = (char *)k;", ConstCast, "k"),
        ("int *p = (int *)c;", CastAlign, "c"),
    ] {
        assert_eq!(all(code), [(kind, at.to_owned())], "{code}");
    }
    for code in [
        "*c = n & 0x7f; *c = n & 0xff; n = l % 100; n = (int)l; u = (unsigned)n; l = n; l = u; d = n; z = u;",
        "if (n == ON) n = 1; *c = 'a'; n = 'a' + 1; u = n == 1; c = (char *)it->name; void *v = c; c = (char *)v;",
    ] {
        assert_eq!(all(code), [], "{code}");
    }
}

#[test]
fn letters_that_mean_nothing() {
    let message = r"\q: `\q` means nothing in a text".to_owned();
    let one = (DiagnosticKind::UnknownEscape, message);
    assert_eq!(found(r#"const char *a = "a\qb";"#), [one.clone()]);
    assert_eq!(found(r"int a = '\q';"), [one]);
    assert_eq!(found(r#"const char *a = "\n\x1b\033\"\\\u00e9\e";"#), []);
}

#[test]
fn code_that_comes_from_macros() {
    // The whole call is underlined.
    let message = "BIT(3): this is an `int`, and `c` is a `char *`".to_owned();
    assert_eq!(
        inside("c = BIT(3);"),
        [(DiagnosticKind::WrongPointer, message)]
    );
}

#[test]
fn sides_of_an_if() {
    let code = "int f(long l)\n{\n#ifdef FAST\n    l = 1 << 40;\n#endif\n    return 0;\n}";
    let message = "40: this shifts by 40 bits, and the value only has 32, when defined(FAST)";
    assert_eq!(
        found(code),
        [(DiagnosticKind::LongShift, message.to_owned())]
    );
    // The variable isn't the same on the two sides.
    let code = "int f(char *c)\n{\n#ifdef FAST\n    char *a;\n#else\n    int a;\n#endif\n    a = c;\n    return 0;\n}";
    let message = "c: this is a `char *`, and `a` is an `int`, when !defined(FAST)";
    assert_eq!(
        found(code),
        [(DiagnosticKind::WrongPointer, message.to_owned())]
    );
    // The macro is something else after it.
    let code = "#define SHIFT 40\n#undef SHIFT\nint f(void) { return 1 << SHIFT; }";
    assert_eq!(found(code), []);
}

#[test]
fn what_auto_is() {
    let code = "int f(struct item *it)\n{\n    auto a = 1ul;\n    const auto b = it->label;\n    __auto_type c = missing();\n    auto d = it;\n    int e = 1;\n    return add(d, e);\n}";
    let files = read(&format!("{FILES}{code}\n"));
    let last = files.last().unwrap();
    let found = World::new(&files)
        .ask(|code| types_of_auto(code, "a.c", last.code.as_bytes(), 0..last.code.len()));
    let found = found.iter().map(|(end, kind)| {
        let before = &last.code[..*end];
        format!("{}: {kind}", before.rsplit(' ').next().unwrap())
    });
    let expected = ["a: unsigned long", "b: const char *", "d: struct item *"];
    assert_eq!(found.collect::<Vec<_>>(), expected);
}
