//! An option that is always on, or always off.

mod common;

use std::collections::BTreeMap;

use c_queries::{Settling, delete, settle, tested_macro, unused_without};

use common::{World, read};

/// The text once the option is settled, then what is left.
fn settled(text: &str, name: &str, is_on: bool) -> (String, Vec<String>) {
    let settling = Settling {
        name: name.to_owned(),
        is_on,
    };
    let found = settle("a.c", text.as_bytes(), &settling);
    let mut out = text.to_owned();
    for (range, new) in found.edits.iter().rev() {
        out.replace_range(range.clone(), new);
    }
    let left = found.left.iter().map(|(at, why)| {
        let line = text[..*at].matches('\n').count() + 1;
        format!("{line}: {why}")
    });
    (out, left.collect())
}

#[track_caller]
fn check(text: &str, on: &str, off: &str) {
    assert_eq!(
        settled(text, "OLD", true),
        (on.to_owned(), Vec::new()),
        "on"
    );
    assert_eq!(
        settled(text, "OLD", false),
        (off.to_owned(), Vec::new()),
        "off"
    );
}

#[test]
fn sides() {
    check(
        "a;\n#ifdef OLD\nb;\n#endif\nc;\n",
        "a;\nb;\nc;\n",
        "a;\nc;\n",
    );
    check(
        "#ifndef OLD /* no */\nb;\n#else  // OLD\nc;\n#endif /* OLD,\n and more */\nd;\n",
        "c;\nd;\n",
        "b;\nd;\n",
    );
    // The others stay as they are.
    check(
        "#ifdef A\n#  if defined(OLD)\nb;\n#  endif\n#elif B\nc;\n#endif\n",
        "#ifdef A\nb;\n#elif B\nc;\n#endif\n",
        "#ifdef A\n#elif B\nc;\n#endif\n",
    );
    // Only one empty line is left.
    check(
        "a;\n\n#ifdef OLD\nb;\n#endif\n\nc;\n",
        "a;\n\nb;\n\nc;\n",
        "a;\n\nc;\n",
    );
}

#[test]
fn several_sides() {
    let code = "#if A\na;\n#elif defined(OLD)\nb;\n#elif C\nc;\n#else\nd;\n#endif\n";
    check(
        code,
        "#if A\na;\n#else\nb;\n#endif\n",
        "#if A\na;\n#elif C\nc;\n#else\nd;\n#endif\n",
    );
    let code = "#if defined(OLD) && A\na;\n#elif B\nb;\n#else\nd;\n#endif\n";
    check(
        code,
        "#if A\na;\n#elif B\nb;\n#else\nd;\n#endif\n",
        "#if B\nb;\n#else\nd;\n#endif\n",
    );
    let code = "#ifdef OLD\na;\n#elifdef B\nb;\n#endif\n";
    check(code, "a;\n", "#ifdef B\nb;\n#endif\n");
}

#[test]
fn tests() {
    let line = |test: &str| format!("#if {test}\na;\n#endif\n");
    let both = |test: &str, on: &str, off: &str| {
        let show = |found: &str| match found {
            "1" => "a;\n".to_owned(),
            "0" => String::new(),
            other => line(other),
        };
        check(&line(test), &show(on), &show(off));
    };
    both("defined(OLD) && defined(B)", "defined(B)", "0");
    both("defined OLD || B > 2", "1", "B > 2");
    both("(defined(OLD) && A) || B", "A || B", "B");
    both(
        "(defined(OLD) || A) && (B || C)",
        "(B || C)",
        "A && (B || C)",
    );
    both("!(defined(OLD) && (A || B)) && C", "!(A || B) && C", "C");
    both("!defined(OLD) && !(A)", "0", "!(A)");
    both(
        "!(2 < A || (A == 2 && defined(OLD)))",
        "!(2 < A || A == 2)",
        "!(2 < A)",
    );
    both("A && (defined(OLD) || B) && C", "A && C", "A && B && C");
    both("A || (defined(OLD) && (B || C))", "A || (B || C)", "A");
    both(
        "defined(OLD) && \\\n    A(1, 2) && \\\n    B",
        "A(1, 2) && B",
        "0",
    );
    both("IS_ENABLED(OLD) || IS_MODULE(OLD)", "1", "0");
}

#[test]
fn values() {
    // The value of a macro that is on isn't known.
    let code = "#if OLD >= 2 && A\na;\n#endif\nint b = OLD;\n";
    assert_eq!(settled(code, "OLD", false).0, "int b = OLD;\n");
    assert_eq!(
        settled(code, "OLD", true),
        (
            code.to_owned(),
            vec![
                "1: this test isn't clear".to_owned(),
                "4: its value is used there".to_owned()
            ]
        )
    );
    let code = "// The old one, OLD.\nint a;\n";
    assert_eq!(
        settled(code, "OLD", true),
        (code.to_owned(), vec!["1: a comment is about it".to_owned()])
    );
    let code = "#if CONFIG_OLD == 1 || defined(CONFIG_OLD_MODULE)\nint a = IS_ENABLED(CONFIG_OLD) && b;\n#endif\n";
    assert_eq!(settled(code, "CONFIG_OLD", true).0, "int a = 1 && b;\n");
    assert_eq!(settled(code, "CONFIG_OLD", false).0, "");
    let code = "#ifndef OLD\n#define OLD 1\n#endif\n#undef OLD\n#define NEW IS_ENABLED(OLD)\n";
    check(code, "#define NEW 1\n", "#define NEW 0\n");
    assert_eq!(
        settled("#if A ? OLD : B\n#endif\n", "OLD", true).1,
        ["1: this test isn't clear"]
    );
}

#[test]
fn macro_under_the_cursor() {
    let at = |text: &str| {
        let offset = text.find('^').unwrap();
        tested_macro("a.h", text.replace('^', "").as_bytes(), offset)
    };
    assert_eq!(
        at("#if defined(O^LD) && A\n#endif\n").as_deref(),
        Some("OLD")
    );
    assert_eq!(at("#ifdef ^OLD\n#endif\n").as_deref(), Some("OLD"));
    for other in [
        "#if^def OLD\n#endif\n",
        "#if def^ined(OLD)\n#endif\n",
        "int O^LD;\n",
        "#if ^IS(OLD)\n#endif\n",
    ] {
        assert_eq!(at(other), None, "{other}");
    }
    assert_eq!(at("#ifndef A_^H\n#define A_H\nint a;\n#endif\n"), None);
}

const PROJECT: &str = "// file: a.h
void only_old(int a);
void both(void);
// file: old.c
#include \"a.h\"
#define LIMIT 3
static int count, other;

/* Only for the old one. */
void only_old(int a)
{
	count = LIMIT;
	inside();
}

static void inside(void) { inside(); }
void both(void) { }
// file: main.c
#include \"a.h\"
int main(void)
{
#ifdef OLD
	only_old(1);
	both();
#endif
	both();
}
";

/// What only an option used, then what only this used.
#[test]
fn what_nothing_uses_any_more() {
    let files = read(PROJECT);
    let main = &files[2].code;
    let settling = Settling {
        name: "OLD".into(),
        is_on: false,
    };
    let settled = settle("main.c", main.as_bytes(), &settling);
    World::new(&files).ask(|code| {
        let gone = BTreeMap::from([("main.c".to_owned(), settled.gone.clone())]);
        let names = |found: Vec<c_queries::Unused>| {
            let found = found.into_iter().map(|one| format!("{} {} {}", one.what, one.name, one.path));
            found.collect::<Vec<_>>()
        };
        assert_eq!(names(unused_without(code, &gone)), ["function only_old old.c"]);
        let deleted = delete(code, &[("only_old".into(), "old.c".into())]);
        let shown = deleted.iter().map(|(path, own)| {
            let code = &files.iter().find(|file| file.path == *path).unwrap().code;
            let texts = own.ranges.iter().map(|range| code[range.clone()].replace('\n', "|"));
            format!("{path}: {} {:?}", texts.collect::<Vec<_>>().join(" + "), own.left)
        });
        let expected = [
            "a.h: void only_old(int a);| []".to_owned(),
            format!("main.c:  [({}, \"it is still used there\")]", main.find("only_old").unwrap()),
            "old.c: /* Only for the old one. */|void only_old(int a)|{|	count = LIMIT;|	inside();|}|| []".to_owned(),
        ];
        assert_eq!(shown.collect::<Vec<_>>(), expected);
        let mut gone: BTreeMap<_, _> = deleted.into_iter().map(|(path, own)| (path, own.ranges)).collect();
        gone.insert("main.c".into(), settled.gone.clone());
        let expected = ["macro LIMIT old.c", "variable count old.c", "function inside old.c"];
        assert_eq!(names(unused_without(code, &gone)), expected);
        let deleted = delete(code, &[("count".into(), "old.c".into())]);
        assert_eq!(deleted["old.c"].left[0].1, "it is declared with others");
    });
}
