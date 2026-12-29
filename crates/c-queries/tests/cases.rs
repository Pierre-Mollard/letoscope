//! The `case`s that a `switch` doesn't have.

mod common;

use c_queries::missing_cases;
use common::{World, cursor, read};

const HEADER: &str = "// file: a.h
enum color { RED, GREEN = 4, BLUE,
#ifdef FAST
  FAST_ONE, FAST_TWO,
#endif
  LAST = BLUE };
struct car { enum color color; };
// file: a.c
#include \"a.h\"
";

/// The code once they are added.
fn ask(code: &str) -> Option<(usize, String)> {
    let files = read(&format!("{HEADER}{code}\n"));
    let (file, offset) = cursor(&files);
    let text = file.code.as_bytes();
    let found = World::new(&files).ask(|asked| missing_cases(asked, "a.c", text, offset))?;
    let mut new = file.code.clone();
    new.insert_str(found.at, &found.text);
    Some((
        found.count,
        new["#include \"a.h\"\n".len()..].trim_end().to_owned(),
    ))
}

#[track_caller]
fn check(code: &str, count: usize, expected: &str) {
    assert_eq!(ask(code), Some((count, expected.to_owned())));
}

#[test]
fn missing_ones() {
    check(
        "void f(struct car *car) {
    sw^itch (car->color) {
        case RED:
            f(0);
            break;
    }
}",
        4,
        "void f(struct car *car) {
    switch (car->color) {
        case RED:
            f(0);
            break;
        case GREEN:
            break;
        case BLUE:
            break;
#if defined(FAST)
        case FAST_ONE:
            break;
        case FAST_TWO:
            break;
#endif
    }
}",
    );
    // Nothing is there yet, and tabs.
    check(
        "void f(enum color color) {\n\tswitch (co^lor) {\n\t}\n}",
        5,
        "void f(enum color color) {\n\tswitch (color) {\n\tcase RED:\n\t\tbreak;\n\tcase GREEN:\n\t\tbreak;\n\tcase BLUE:\n\t\tbreak;\n#if defined(FAST)\n\tcase FAST_ONE:\n\t\tbreak;\n\tcase FAST_TWO:\n\t\tbreak;\n#endif\n\t}\n}",
    );
}

/// What was the last one must not go on in the new ones.
#[test]
fn after_a_default() {
    let all = "case RED: case GREEN: case FAST_ONE: case FAST_TWO: return;";
    let with = |end: &str| {
        let code = format!(
            "void f(enum color color) {{\n  ^switch (color) {{\n  {all}\n  {end}\n  }}\n}}"
        );
        ask(&code).map(|(_, text)| text.split_once("return;\n  ").unwrap().1.to_owned())
    };
    let added = "\n  case BLUE:\n      break;\n  }\n}";
    assert_eq!(
        with("default: f(1); break;"),
        Some(format!("default: f(1); break;{added}"))
    );
    assert_eq!(
        with("default: f(1);"),
        Some(format!("default: f(1);\n      break;{added}"))
    );
    assert_eq!(
        with("default: if (color) break;"),
        Some(format!("default: if (color) break;\n      break;{added}"))
    );
}

#[test]
fn nothing_to_add() {
    for code in [
        "void f(int a) {\n  ^switch (a) {\n  case 1: ;\n  }\n}",
        "void f(enum color color) {\n  ^switch (color) {\n  case RED ... BLUE: ;\n  }\n}",
        "void f(enum color color) {\n  ^switch (color) { }\n}",
        "void f(enum color color) {\n  ^switch (color) {\n  case COLOR(RED): ;\n  }\n}",
        "void f(enum color color) {\n  ^switch (color) {\n  case RED: ;\n  case 4: ;\n  }\n}",
        "void f(enum color color) {\n  switch (color) {\n  case RED: ^;\n  }\n}",
        "void f(enum color color) {\n  ^switch (color) {\n",
        "void f(enum color color) {\n  ^switch (color) {\n  case RED: case GREEN: case BLUE: case FAST_ONE: case FAST_TWO: ;\n  }\n}",
    ] {
        assert_eq!(ask(code), None, "{code}");
    }
}
