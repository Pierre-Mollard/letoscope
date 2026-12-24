use c_parser::{Condition, DirectiveKind, Directives, Include, ProblemKind, Source};

/// The full condition of the first `x` in the code.
fn condition_of_x(code: &str) -> String {
    let source = Source::new(code.as_bytes());
    let tokens = source.tokens();
    let x = tokens
        .iter()
        .find(|token| *source.text(token) == *b"x")
        .expect("no x");
    Directives::read(&source, &tokens)
        .condition_at(x.start())
        .to_string()
}

fn problems(code: &str) -> Vec<ProblemKind> {
    let source = Source::new(code.as_bytes());
    let found = Directives::read(&source, &source.tokens());
    found.problems.iter().map(|problem| problem.kind).collect()
}

#[test]
fn every_side_is_kept() {
    let code = |place: &str| {
        ["a", "b", "c", "d", "e"].iter().fold(
            "a\n#if A\nb\n#elif defined B\nc\n#else\nd\n#endif\ne\n".to_string(),
            |code, name| {
                if *name == place {
                    code.replace(&format!("{name}\n"), "x\n")
                } else {
                    code
                }
            },
        )
    };
    assert_eq!(condition_of_x(&code("a")), "always");
    assert_eq!(condition_of_x(&code("b")), "A");
    assert_eq!(condition_of_x(&code("c")), "!A && defined(B)");
    assert_eq!(condition_of_x(&code("d")), "!A && !defined(B)");
    assert_eq!(condition_of_x(&code("e")), "always");
}

#[test]
fn nested_conditions() {
    assert_eq!(
        condition_of_x("#ifdef A\n# ifndef B\n#  if C > 2\nx\n#  endif\n# endif\n#endif"),
        "defined(A) && !defined(B) && C > 2"
    );
    assert_eq!(
        condition_of_x("#ifdef A\n#ifdef B\n#endif\nx\n#endif"),
        "defined(A)"
    );
    assert_eq!(
        condition_of_x("#if 0\n#ifdef A\nx\n#endif\n#endif"),
        "never"
    );
    assert_eq!(condition_of_x("#if 0\n#else\nx\n#endif"), "always");
}

#[test]
fn expressions() {
    let read = |test: &str| condition_of_x(&format!("int a;\n#if {test}\nx\n#endif"));
    assert_eq!(
        read("defined A||defined ( B )&&!C"),
        "defined(A) || (defined(B) && !C)"
    );
    assert_eq!(read("(A || B) && C"), "(A || B) && C");
    assert_eq!(read("!(A && B)"), "!(A && B)");
    assert_eq!(read("!!defined(A)"), "defined(A)");
    assert_eq!(
        read("A>=KERNEL_VERSION( 2,6 , 1 )"),
        "A >= KERNEL_VERSION(2, 6, 1)"
    );
    assert_eq!(read("!A == 1"), "!A == 1");
    assert_eq!(read("A ? B || C : D"), "A ? B || C : D");
    assert_eq!(read("A /* why */ && \\\n B // because"), "A && B");
    assert_eq!(read("1 || A"), "always");
    assert_eq!(read("0x0UL"), "never");
}

#[test]
fn guards() {
    assert_eq!(
        condition_of_x("/* a */\n#ifndef A_H\n#define A_H\nx\n#endif"),
        "always"
    );
    assert_eq!(
        condition_of_x("#pragma once\n#if !defined(A_H)\n#define A_H 1\nx\n#endif"),
        "always"
    );
    assert_eq!(
        condition_of_x("#if !defined(A_H) || defined(B)\n#define A_H\nx\n#endif\n#include <b>"),
        "always"
    );
    assert_eq!(
        condition_of_x("#undef B\n#define B 1\n#include <b>\n#ifndef A_H\n#define A_H\nx\n#endif"),
        "always"
    );
    // Not guards: another macro, an `#else`, code before, code after, only a default value.
    assert_eq!(
        condition_of_x("#ifndef A\n#define A\nx\n#endif\nint a;"),
        "!defined(A)"
    );
    assert_eq!(
        condition_of_x("#ifndef A\n#define B\nx\n#endif"),
        "!defined(A)"
    );
    assert_eq!(
        condition_of_x("#ifndef A\n#define A\nx\n#else\n#endif"),
        "!defined(A)"
    );
    assert_eq!(
        condition_of_x("int a;\n#ifndef A\n#define A\nx\n#endif"),
        "!defined(A)"
    );
    assert_eq!(
        condition_of_x("#ifndef A\n#define A x\n#endif"),
        "!defined(A)"
    );
}

#[test]
fn includes() {
    let code =
        "#include <a.h>\n#include \"b.h\"\n#include_next <c.h>\n# include A(b)\n%:include <d.h>";
    let source = Source::new(code.as_bytes());
    let tokens = source.tokens();
    let found = Directives::read(&source, &tokens);
    let names: Vec<_> = found
        .list
        .iter()
        .map(|directive| match &directive.kind {
            DirectiveKind::Include(Include::System(name) | Include::Local(name)) => {
                String::from_utf8_lossy(&source.text(name)).into_owned()
            }
            DirectiveKind::Include(Include::Computed(range)) => format!("{} tokens", range.len()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(names, ["<a.h>", "\"b.h\"", "<c.h>", "4 tokens", "<d.h>"]);
}

#[test]
fn macros() {
    let describe = |code: &str| {
        let source = Source::new(code.as_bytes());
        let tokens = source.tokens();
        let found = Directives::read(&source, &tokens);
        let DirectiveKind::Define(found) = &found.list[0].kind else {
            panic!("{found:?}")
        };
        let body: Vec<u8> = tokens[found.body.clone()]
            .iter()
            .flat_map(|token| source.text(token).into_owned())
            .collect();
        (
            found.parameters.as_ref().map(Vec::len),
            found.variadic,
            String::from_utf8(body).unwrap(),
        )
    };
    assert_eq!(describe("#define A"), (None, false, "".into()));
    assert_eq!(describe("#define A (x) // no"), (None, false, "(x)".into()));
    assert_eq!(describe("#define A(x) (x)"), (Some(1), false, "(x)".into()));
    assert_eq!(
        describe("#define A\\\n(x, y) do { \\\n} while (0)"),
        (Some(2), false, "do { } while (0)".into())
    );
    assert_eq!(describe("#define A() b"), (Some(0), false, "b".into()));
    assert_eq!(describe("#define A(f, ...) f"), (Some(1), true, "f".into()));
    assert_eq!(
        describe("#define A(f, a...) f"),
        (Some(2), true, "f".into())
    );
}

#[test]
fn a_comment_can_continue_a_directive() {
    assert_eq!(
        condition_of_x("#ifdef A /* a\n b */\nx\n#endif"),
        "defined(A)"
    );
}

#[test]
fn mistakes_are_reported() {
    use ProblemKind::*;
    assert_eq!(
        problems("#endif\n#else\n#elif A"),
        [WithoutIf, WithoutIf, WithoutIf]
    );
    assert_eq!(
        problems("#if A\n#else\n#else\n#elif B\n#endif"),
        [AfterElse, AfterElse]
    );
    assert_eq!(problems("#if A\n#ifdef B"), [IfNeverClosed, IfNeverClosed]);
    assert_eq!(
        problems("#if\n#endif\n#if (A\n#endif\n#if A &&\n#endif"),
        [InvalidCondition; 3]
    );
    assert_eq!(
        problems("#ifdef\n#endif\n#define\n#undef\n#include"),
        [MissingName; 4]
    );
    assert_eq!(
        problems("#define A(\n#define B(1)\n#define C(..., a)"),
        [InvalidParameters; 3]
    );
    assert_eq!(
        problems("#foo\n#\n#pragma a\n#error don't\n# 1 \"a.c\""),
        [UnknownDirective]
    );
    // Old C allowed words after these.
    assert_eq!(problems("#ifdef A\n#else A\n#endif A"), []);
}

#[test]
fn conditions_simplify() {
    let test = || Condition::Test("A".into());
    assert_eq!(Condition::all([Condition::Always, test()]), test());
    assert_eq!(
        Condition::any([Condition::Always, test()]),
        Condition::Always
    );
    assert_eq!(test().negated().negated(), test());
}
