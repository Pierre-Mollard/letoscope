//! The `#else` and the `#endif` that are far from their `#if`.

use c_queries::far_branches;

/// `...` is 20 lines. Gives the line of each hint, cut where it is, and what it says.
fn hints(path: &str, code: &str) -> Vec<String> {
    let code = code.replace("...", &"int a;\n".repeat(20));
    let found = far_branches(path, code.as_bytes()).into_iter();
    let found = found.map(|one| {
        let start = code[..one.end].rfind('\n').map_or(0, |at| at + 1);
        format!("{} -> {}", &code[start..one.end], one.when)
    });
    found.collect()
}

#[test]
fn far_from_the_if() {
    for (code, expected) in [
        ("#ifdef A\n...\n#endif\n", &["#endif -> A"][..]),
        // It is still on the screen.
        ("#ifdef A\nint a;\n#endif\n", &[]),
        // An `#elif` says it.
        (
            "#if defined(A) && !defined(B)\n...\n#elif C > 2\n#else\n  #  endif  \n",
            &["#else -> !(A && !B) && !(C > 2)", "  #  endif -> A && !B"],
        ),
        // The two sides are counted from the `#if`.
        (
            "#ifndef A\n...\n#else\nint b;\n#endif\n",
            &["#else -> A", "#endif -> !A"],
        ),
        // The one inside doesn't say what is around it.
        (
            "#ifdef A\n#if B\n...\n#endif\n#endif\n",
            &["#endif -> B", "#endif -> A"],
        ),
        // Someone has already written it.
        ("#ifdef A\n...\n#endif /* A */\n", &[]),
        ("#ifdef A\n...\n#endif // A\n", &[]),
        ("#ifdef A\n...\n#endif A\n", &[]),
        (
            "#if 0\n...\n#else\n#endif\r\n",
            &["#else -> 1", "#endif -> 0"],
        ),
        ("#if 0\n...\n#endif", &["#endif -> 0"]),
        // Code that is not finished.
        ("#ifdef A\n...\n", &[]),
        ("...\n#else\n#endif\n", &[]),
        ("", &[]),
    ] {
        assert_eq!(hints("a.c", code), expected, "{code}");
    }
}

/// Everybody knows what is at the end of a header.
#[test]
fn guard_of_a_header() {
    let code = "#ifndef A_H\n#define A_H\n#ifdef B\n...\n#endif\n#endif\n";
    assert_eq!(hints("a.h", code), ["#endif -> B"]);
}
