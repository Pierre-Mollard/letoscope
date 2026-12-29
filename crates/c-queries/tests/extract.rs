//! Some code in a variable or in a function of its own.

mod common;

use c_queries::{Extracted, extract_function, extract_variable};
use common::{World, read};

type Extract = fn(&c_queries::Code, &str, &[u8], std::ops::Range<usize>) -> Option<Extracted>;

/// The last file after the change. The selection is between `[[` and `]]`.
fn found(text: &str, extract: Extract) -> Option<String> {
    let files = read(text);
    let file = files.iter().find(|file| !file.expected.is_empty()).unwrap();
    let selected = file.expected[0].clone();
    let change =
        World::new(&files).ask(|code| extract(code, &file.path, file.code.as_bytes(), selected))?;
    let mut out = file.code.clone();
    for (range, new) in change.edits.iter().rev() {
        out.replace_range(range.clone(), new);
    }
    assert!(out[change.at..].starts_with(&change.name), "{out}");
    Some(out)
}

const HEADER: &str = "// file: a.h
struct item { int size; const char *name; struct item *next; unsigned long big; char text[10]; int (*run)(int); struct item *all[3]; };
typedef struct item item_t;
typedef unsigned char small_t;
#define LIMIT 10
#define MORE(a) ((a)++)
#define CHECK(a) do { if (!(a)) return 0; } while (0)
enum color { RED, BLUE };
static const char *name_of(const item_t *item, int number);
unsigned int count;
size_t strlen(const char *s);
int f(int a, int b);
// file: a.c
#include \"a.h\"
int g(struct item *item, int number, small_t s)
{
\tint a = 1, b[3];
";

/// The line that is added, and the one that changes.
fn variable(line: &str) -> Option<String> {
    let text = format!("{HEADER}\t{line}\n\treturn 0;\n}}\n");
    let found = found(&text, extract_variable)?;
    let lines: Vec<&str> = found.lines().skip(4).map(str::trim).collect();
    let end = lines.iter().position(|line| *line == "return 0;").unwrap();
    Some(lines[..end].join(" "))
}

#[test]
fn variables() {
    let expected = [
        (
            "f([[number + 1]], 2);",
            "int extracted = number + 1; f(extracted, 2);",
        ),
        (
            "f([[item->next->size]], 2);",
            "int extracted = item->next->size; f(extracted, 2);",
        ),
        (
            "a = strlen([[item->name]]);",
            "const char *extracted = item->name; a = strlen(extracted);",
        ),
        (
            "a = [[strlen(item->name)]] > 3;",
            "size_t extracted = strlen(item->name); a = extracted > 3;",
        ),
        (
            "a = [[(number + LIMIT)]] * 2;",
            "int extracted = number + LIMIT; a = extracted * 2;",
        ),
        (
            "if ([[name_of(item, 1)]] == 0) { }",
            "const char *extracted = name_of(item, 1); if (extracted == 0) { }",
        ),
        (
            "a = [[item->big + 1]];",
            "unsigned long extracted = item->big + 1; a = extracted;",
        ),
        (
            "a = f(1, [[&number]]);",
            "int *extracted = &number; a = f(1, extracted);",
        ),
        (
            "a = f(1, [[item->text]]);",
            "char *extracted = item->text; a = f(1, extracted);",
        ),
        (
            "a = f(1, [[*item->name]]);",
            "const char extracted = *item->name; a = f(1, extracted);",
        ),
        (
            "a = [[(int)item->big]];",
            "int extracted = (int)item->big; a = extracted;",
        ),
        (
            "a = [[sizeof(*item)]];",
            "size_t extracted = sizeof(*item); a = extracted;",
        ),
        (
            "a = [[number > 2 && a]];",
            "int extracted = number > 2 && a; a = extracted;",
        ),
        (
            "a = [[count * 2u]] + b[1];",
            "unsigned int extracted = count * 2u; a = extracted + b[1];",
        ),
        (
            "return [[item->all[1]->next]];",
            "struct item *extracted = item->all[1]->next; return extracted;",
        ),
        (
            "a = f([[(a ? RED : BLUE)]], 1);",
            "int extracted = a ? RED : BLUE; a = f(extracted, 1);",
        ),
    ];
    for (line, expected) in expected {
        assert_eq!(variable(line).as_deref(), Some(expected), "{line}");
    }
}

/// The program could do something else, or the type isn't clear.
#[test]
fn not_a_variable() {
    let all = [
        // Not a whole value.
        "a = b[1] * [[number + 1]];",
        "a = number - [[1 - number]];",
        "[[a]] = 1;",
        "[[f]](1, 2);",
        "a = item->[[size]];",
        "a = [[item]]->size;",
        "f([[1, 2]]);",
        "a = -[[number + 1]];",
        "[[item_t]] *c;",
        "int c, [[d[2]]];",
        "int c, [[*d]];",
        "int d[ [[1 + 2]] ];",
        "int d[] = { [ [[1 + 2]] ] = 1 };",
        "enum own { A = [[1 + 2]] };",
        "a = f[[(1, 2)]];",
        "a = number [[- 1]];",
        "a++, [[a]]++;",
        "int [[c]] = 1;",
        // It isn't always read, or not only once.
        "a = item && [[item->size]];",
        "a = item ? [[item->size]] : 0;",
        "while ([[item->size]]) { }",
        "for (a = 0; a < [[item->size]]; a++) { }",
        "if (a) { } else if ([[item->size]]) { }",
        "if (a) f([[item->size]], 1);",
        "a = sizeof([[item->size]]);",
        "CHECK([[item->size]]);",
        "int c = 1, d = [[c + 1]];",
        "a = (a = 2, [[a + 1]]);",
        "static int c = [[1 + 2]];",
        "switch (a) { case [[1 + 2]]: break; }",
        // Nothing says its type.
        "a = [[unknown(1)]];",
        "a = [[item->run]](1);",
        "f(1, [[*item]]);",
        "a = [[s + unknown]];",
        "a = [[a = 2]];",
        "item_t *item_t = item; f([[item_t]], 1);",
    ];
    for line in all {
        assert_eq!(variable(line), None, "{line}");
    }
}

/// The new function and the function that calls it, without their shape.
fn function(lines: &str) -> Option<String> {
    let text = format!("{HEADER}\t{lines}\n\treturn a;\n}}\n");
    let found = found(&text, extract_function)?;
    let words: Vec<&str> = found.split_whitespace().skip(2).collect();
    let words = words.join(" ");
    let (new, old) =
        words.split_once("int g(struct item *item, int number, small_t s) { int a = 1, b[3]; ")?;
    Some(format!(
        "{} | {}",
        new.trim(),
        old.strip_suffix(" return a; }")?
    ))
}

#[test]
fn functions() {
    let expected = [
        // Nothing is given back.
        (
            "[[f(number, a);]]",
            "static void extracted(int number, int a) { f(number, a); } | extracted(number, a);",
        ),
        (
            "[[f(1, 2);]]",
            "static void extracted(void) { f(1, 2); } | extracted();",
        ),
        // One value.
        (
            "[[a = a + number;]]",
            "static int extracted(int number, int a) { a = a + number; return a; } | a = extracted(number, a);",
        ),
        // Its first value isn't needed.
        (
            "[[a = number; f(a, 1);]]",
            "static int extracted(int number) { int a; a = number; f(a, 1); return a; } | a = extracted(number);",
        ),
        // Declared there, and used after.
        (
            "[[int c = f(number, 1);]] f(c, 2);",
            "static int extracted(int number) { int c = f(number, 1); return c; } | int c = extracted(number); f(c, 2);",
        ),
        // Only used there.
        (
            "[[int c = f(number, 1); f(c, 2);]]",
            "static void extracted(int number) { int c = f(number, 1); f(c, 2); } | extracted(number);",
        ),
        // Two values.
        (
            "[[a++; number += 2;]] f(number, a);",
            "static void extracted(int *number, int *a) { (*a)++; *number += 2; } | extracted(&number, &a); f(number, a);",
        ),
        // It has no value before, and nothing reads it after.
        (
            "int i; f(1, 2); [[for (i = 0; i < number; i++) f(i, 1);]]",
            "static void extracted(int number) { int i; for (i = 0; i < number; i++) f(i, 1); } | int i; f(1, 2); extracted(number);",
        ),
        (
            "int c; [[if (number) c = 1; else c = 2;]] f(c, 1);",
            "static int extracted(int number) { int c; if (number) c = 1; else c = 2; return c; } | int c; c = extracted(number); f(c, 1);",
        ),
        // The field can be an array, that the function changes.
        (
            "struct item own = *item; [[f(own.size, own.text[0]);]]",
            "static void extracted(struct item *own) { f(own->size, own->text[0]); } | struct item own = *item; extracted(&own);",
        ),
        // The macro changes it.
        (
            "[[MORE(a);]]",
            "static int extracted(int a) { MORE(a); return a; } | a = extracted(a);",
        ),
        // What a pointer has, and an array, are the same for both.
        (
            "[[item->size = 1; b[1] = 2;]] f(b[1], 1);",
            "static void extracted(struct item *item, int *b) { item->size = 1; b[1] = 2; } | extracted(item, b); f(b[1], 1);",
        ),
        // A `break` and a `continue` that stay inside.
        (
            "[[for (;;) { if (number) break; else continue; }]]",
            "static void extracted(int number) { for (;;) { if (number) break; else continue; } } | extracted(number);",
        ),
        // The only statement of an `if`.
        (
            "if (a) [[f(number, 1);]] else f(1, 2);",
            "static void extracted(int number) { f(number, 1); } | if (a) extracted(number); else f(1, 2);",
        ),
        // The braces are the ones of the function.
        (
            "if (a) [[{ f(number, 1); f(2, 3); }]]",
            "static void extracted(int number) { f(number, 1); f(2, 3); } | if (a) extracted(number);",
        ),
        // In a loop, the next turn reads it.
        (
            "while (f(1, 2)) { [[number++; f(number, 1);]] }",
            "static int extracted(int number) { number++; f(number, 1); return number; } | while (f(1, 2)) { number = extracted(number); }",
        ),
    ];
    for (lines, expected) in expected {
        assert_eq!(function(lines).as_deref(), Some(expected), "{lines}");
    }
}

#[test]
fn not_a_function() {
    let all = [
        // Not whole statements.
        "[[a = 1]];",
        "a = [[f(1, 2);]]",
        "if (a) [[f(1, 2); f(2, 3);]]",
        "[[if (a) f(1, 2);]] else f(2, 3);",
        "[[f(1, 2); }]]",
        "a = a ? 1 : [[2;]]",
        "int c[2] = { 1, 2 }[[; f(1, 2);]]",
        // It goes out.
        "do { a = 2; } [[while (a > 3);]]",
        "do [[MORE(a) while (a < 3);]]",
        "[[if (a) return 1;]]",
        "[[CHECK(a);]]",
        "[[if (a) goto end;]] end: f(1, 2);",
        "while (a) { [[if (number) break;]] }",
        "while (a) { [[switch (number) { case 1: continue; }]] }",
        "goto end; [[end: f(1, 2);]]",
        // The size of the array is lost.
        "b[0] = 1; [[f(sizeof(b), 1);]]",
        // Two names are declared there, and used after.
        "[[int c = 1; int d = 2;]] f(c, d);",
        // A type that is only in the function.
        "struct own { int a; } own; own.a = 1; [[f(own.a, 1);]]",
        "[[f(unknown_type, 1);\n#ifdef A\n\tf(1, 2);\n#endif\n]]",
    ];
    for lines in all {
        assert_eq!(function(lines), None, "{lines}");
    }
}

/// Tabs and spaces are mixed, and the code starts after a brace.
#[test]
fn strange_spaces() {
    let text = "// file: a.c
int f(int a);
int g(int a)
{
    {   [[if (a)
\t    f(a);
        f(1);]]
    }
    return a;
}
";
    let found = found(text, extract_function).unwrap();
    let new = "{\n    if (a)\n        f(a);\n    f(1);\n}\n\nint g(int a)\n{\n    {   extracted(a);\n    }\n";
    assert!(found.contains(new), "{found}");
}

/// What is around the function, or around the lines, and that the new one needs too.
#[test]
fn around_a_function() {
    let text = "// file: a.c
#define __init __attribute__((section(\".init\")))
#define __used __attribute__((used))
void f(int a);
__used __init static void g(int a)
{
#ifdef A
\tf(1);
#elif B > 2
\t[[f(a);]]
#endif
}
";
    let found = found(text, extract_function).unwrap();
    let new = "#if !defined(A) && B > 2
__init static void extracted(int a)
{
\tf(a);
}
#endif

__used __init static void g(int a)
";
    assert!(found.contains(new), "{found}");
    // It is the first place of its name.
    let text = "// file: a.c\nint f(int a)\n{\n\t[[f(a - 1);]]\n\treturn a;\n}\n";
    assert_eq!(self::found(text, extract_function), None);
    let text = text.replace("int f", "int f(int a);\nint f");
    assert!(self::found(&text, extract_function).is_some());
}

/// The lines keep their shape, with the spaces of a function.
#[test]
fn shape_of_a_function() {
    let text = "// file: a.c
int f(int a);

/* What it does. */
int g(int a)
{
\tint i;

\tif (a) {
\t\t/* One. */
\t\t[[for (i = 0; i < a; i++) {

\t\t\tf(i);
\t\t}]]
\t}
\treturn a;
}
";
    let expected = "int f(int a);

static void extracted(int a)
{
\tint i;
\tfor (i = 0; i < a; i++) {

\t\tf(i);
\t}
}

/* What it does. */
int g(int a)
{

\tif (a) {
\t\t/* One. */
\t\textracted(a);
\t}
\treturn a;
}
";
    let found = found(text, extract_function).unwrap();
    assert_eq!(found.trim_end(), expected.trim_end());
}
