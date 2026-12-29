//! What a macro becomes, step by step.

mod common;

use c_queries::macro_steps;

use common::{World, cursor, read};

/// For each definition, `when: A -> text -> ...`, with the macros that each step replaces.
fn steps(files: &str) -> Vec<String> {
    let files = read(files);
    let (file, offset) = cursor(&files);
    let world = World::new(&files);
    let found = world.ask(|code| macro_steps(code, &file.path, file.code.as_bytes(), offset));
    let all = found.map_or_else(Vec::new, |(_, all)| all).into_iter();
    let all = all.map(|one| {
        let steps = one
            .steps
            .iter()
            .map(|step| format!("[{}] {}", step.replaced.join(" "), step.text));
        let steps: Vec<_> = steps.collect();
        let when = one
            .when
            .map_or_else(String::new, |when| format!("{when}: "));
        format!("{when}{}", steps.join(" -> "))
    });
    all.collect()
}

const MACROS: &str = "// file: a.h\n#define SIZE 4\n#define ADD(a, b) ((a) + (b))\n#define TWICE(a) ADD(a, a)\n#define NAME(a) var_##a\n#define TEXT(a) #a\n#define LAST(a, ...) f(a, ##__VA_ARGS__)\n#define PAIR 1, 2\n#define SUM(a) ADD(a)\n#define SELF(a) SELF(a) + a\n// file: a.c\n#include \"a.h\"\n";

fn in_macros(code: &str) -> Vec<String> {
    steps(&format!("{MACROS}int x = {code};\n"))
}

#[test]
fn one_level_at_a_time() {
    assert_eq!(
        in_macros("TWI^CE(SIZE)"),
        ["[TWICE] ADD(SIZE, SIZE) -> [ADD] ((SIZE) + (SIZE)) -> [SIZE] ((4) + (4))"]
    );
    assert_eq!(in_macros("SI^ZE"), ["[SIZE] 4"]);
    // A macro given to itself is still replaced, but not the one that writes itself.
    assert_eq!(
        in_macros("AD^D(ADD(1, 2), SIZE)"),
        ["[ADD] ((ADD(1, 2)) + (SIZE)) -> [ADD SIZE] ((((1) + (2))) + (4))"]
    );
    assert_eq!(
        in_macros("SE^LF(SIZE)"),
        ["[SELF] SELF(SIZE) + SIZE -> [SIZE] SELF(4) + 4"]
    );
    // `#` and `##` take the argument as it is written.
    assert_eq!(in_macros("TE^XT(SIZE)"), ["[TEXT] \"SIZE\""]);
    assert_eq!(in_macros("NA^ME(SIZE)"), ["[NAME] var_SIZE"]);
    assert_eq!(in_macros("LA^ST(SIZE)"), ["[LAST] f(SIZE) -> [SIZE] f(4)"]);
}

/// The end is what the preprocessor gives, even when a step can't show it.
#[test]
fn an_argument_that_becomes_several() {
    let found = in_macros("SU^M(PAIR)");
    assert!(found[0].ends_with("((1) + (2))"), "{found:?}");
}

#[test]
fn each_definition() {
    let files = "// file: a.c\n#ifdef FAST\n#define GO(a) a\n#else\n#define GO(a) slow(a)\n#endif\nint x = G^O(1);\n";
    assert_eq!(
        steps(files),
        ["defined(FAST): [GO] 1", "!defined(FAST): [GO] slow(1)"]
    );
    assert_eq!(
        steps("// file: a.c\nint f(int a);\nint x = f^(1);\n"),
        [""; 0]
    );
}
