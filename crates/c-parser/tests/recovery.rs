use std::time::{Duration, Instant};

use c_parser::{CFile, ProblemKind, Source, UseKind};

fn names(code: &str) -> Vec<String> {
    let source = Source::new(code.as_bytes());
    let file = CFile::read(&source);
    let names = file.declarations.list.iter().filter_map(|found| found.name);
    names
        .map(|name| String::from_utf8_lossy(&source.text(&name)).into_owned())
        .collect()
}

/// The skipped lines, first and last, and why.
fn skipped(code: &str) -> Vec<(usize, usize, ProblemKind)> {
    let source = Source::new(code.as_bytes());
    let parts = CFile::read(&source).info.skipped;
    let line = |offset| source.position(offset).line;
    parts
        .iter()
        .map(|part| (line(part.range.start), line(part.range.end - 1), part.kind))
        .collect()
}

fn coverage(code: &str) -> f64 {
    CFile::read(&Source::new(code.as_bytes()))
        .info
        .lines
        .coverage()
}

const NEXT: &str = "\n\nint next(void)\n{\n}\n";

#[test]
fn reading_continues_after_a_strange_part() {
    use ProblemKind::*;
    // Assembly has no semicolon: without care, it swallows what follows.
    let assembly = format!(".macro a, b\n\tmov r0, r1\n.endm{NEXT}");
    assert_eq!(names(&assembly), ["next"]);
    assert_eq!(skipped(&assembly), [(1, 3, NotUnderstood)]);

    let missing = format!("int f(int a;{NEXT}");
    assert_eq!(names(&missing), ["next"]);
    assert_eq!(skipped(&missing), [(1, 1, NotUnderstood)]);

    let extra = format!("int f(int a));{NEXT}");
    assert_eq!(names(&extra), ["next"]);
    assert_eq!(skipped(&extra), [(1, 1, UnexpectedClosing)]);
}

#[test]
fn cpp_block_without_condition() {
    let code = "extern \"C\" {\nint a(void);\nint b(void);\n}\nint c;";
    assert_eq!(names(code), ["a", "b", "c"]);
    assert_eq!(skipped(code).len(), 2);
}

#[test]
fn coverage_counts_lines_of_code() {
    assert_eq!(coverage(""), 1.0);
    assert_eq!(coverage("/* only a comment */"), 1.0);
    assert_eq!(coverage("int a;\nint b;"), 1.0);
    assert_eq!(coverage("int a;\n\n/* b */\n{ 1, 2 }"), 0.5);
    assert_eq!(coverage(") 1, 2;"), 0.0);
    // An unknown directive is skipped too.
    assert_eq!(coverage("int a;\n#foo"), 0.5);
    // The directives inside a skipped part are still understood.
    assert_eq!(coverage("int b;\n{ 1,\n#define A\n2 }"), 0.5);
}

#[test]
fn parts_that_follow_each_other_are_joined() {
    assert_eq!(skipped("int b;\n{ 1 },\n/* a */\n{ 2 },\nint a;").len(), 1);
    assert_eq!(skipped("int b;\n{ 1 }\nint a;\n{ 2 }").len(), 2);
}

/// Without the condition of the head, nobody compiles the code.
#[test]
fn functions_cut_by_conditions() {
    // `timer_proc` in Vim: the three heads have no `#else`.
    let heads = "#if A\nstatic void f(int a)\n#elif B\nstatic int f(void)\n#endif\n{\n    g();\n#if B\n    return 1;\n#endif\n}";
    assert_eq!(names(&format!("{heads}{NEXT}")), ["f", "f", "next"]);
    assert_eq!(skipped(heads), []);
    // Its end is under the same condition, and the variable in the middle isn't.
    let end = "#if A\nint f(int a)\n{\n    int b = a;\n#endif\n    int c = 0;\n#if A\n    if (b) { c = 1; }\n    return c;\n}\n#endif";
    assert_eq!(names(&format!("{end}{NEXT}")), ["f", "next"]);
    assert_eq!(skipped(end), []);
    // The values of the tests aren't known: `KIND == 2` could be true without the head.
    let tests = "#if KIND != 0\nvoid f(void)\n{\n#endif\n#if KIND == 1\n    g();\n#elif KIND == 2\n    for (;;) { g(); }\n#endif\n#if KIND != 0\n    return;\n}\n#endif";
    assert_eq!(names(&format!("{tests}{NEXT}")), ["f", "next"]);
    assert_eq!(skipped(tests), []);
    // A mistake is still one.
    let wrong = "int f(int a);\n{\n    return a;\n}";
    assert_eq!(skipped(wrong), [(2, 4, ProblemKind::NotUnderstood)]);
}

/// A file that another one includes in the middle of a function, or of a table.
#[test]
fn files_that_start_with_a_brace() {
    let read = |code: &str| {
        let source = Source::new(code.as_bytes());
        let file = CFile::read(&source);
        let text = |range: std::ops::Range<usize>| code[range].to_owned();
        let uses = file.uses.list.iter();
        let uses: Vec<_> = uses
            .map(|one| (text(one.name.start()..one.name.end()), one.kind))
            .collect();
        let are_code: Vec<bool> = file
            .declarations
            .fragments
            .iter()
            .map(|one| one.is_code)
            .collect();
        assert_eq!(file.info.skipped.len(), 0, "{code}");
        (uses, are_code)
    };
    let used = |name: &str, kind| (name.to_owned(), kind);
    let code = "/* a */\n#define N 1\n{\n    struct rs *rs = first;\n    if (rs->n) { run(rs); }\n    return N;\n}\n";
    let expected = [
        used("rs", UseKind::Struct),
        used("first", UseKind::Value),
        used("run", UseKind::Call),
        used("N", UseKind::Value),
    ];
    assert_eq!(read(code), (expected.to_vec(), vec![true]));
    let table = "{\n    \"a\",\n    .run = my_run,\n    .list = { ONE(2), },\n},\n#ifdef B\n{ .run = other },\n#endif\n{ 0 }\n";
    let expected = [
        used("my_run", UseKind::Value),
        used("ONE", UseKind::Call),
        used("other", UseKind::Value),
    ];
    assert_eq!(read(table), (expected.to_vec(), vec![false; 3]));
    // What comes after the code is normal.
    assert_eq!(names(&format!("{{\n    run();\n}}{NEXT}")), ["next"]);
}

#[test]
fn files_cut_anywhere() {
    let code = "#ifndef A_H\n#define A_H\n#if defined(B) && (C > 2)\nstatic int f(int a,\n#else\n\
        int f(\n#endif\n  char *b) { if (b) { \"s\\\"\"; } }\n#endif\nstruct a { int b; } c = { 1 };\n\
        int g(a, b) int a; char *b; { }\nDEFINE(x, y)\n/* end */ #define D(x, ...) x \\\n y\n";
    for end in 0..=code.len() {
        CFile::read(&Source::new(&code.as_bytes()[..end]));
        CFile::read(&Source::new(&code.as_bytes()[end..]));
    }
}

#[test]
fn extreme_files_stay_fast() {
    let repeated = [
        "(",
        ")",
        "{",
        "}",
        "[",
        "a(",
        "a{",
        "{{\n}",
        "(;",
        "a(b) ",
        "a(b)\nc ",
        "int a, ",
        "struct a {",
        "int f(a) int a; ",
        "a = {",
        "\"",
        "/*",
        "'",
        "\\\n",
        "*",
        "a ",
        "a\n\n",
        "x(\n\n",
        "extern \"C\" {",
        "#if A\n",
        "#if A\n{\n",
        "#if A\n#else\n",
        "#if A\na\n#endif\n",
        "#if A\na\n#else\nb\n#endif\n",
        "#else\n",
        "#endif\n",
        "#define A(",
    ];
    let mut files: Vec<_> = repeated.iter().map(|part| part.repeat(300)).collect();
    files.push(format!("#if {}", "(".repeat(50_000)));
    files.push(format!("#if {}1{}", "(".repeat(50_000), ")".repeat(50_000)));
    files.push(format!("#if {}A", "!".repeat(50_000)));
    files.push(format!("int a{};", "[(".repeat(50_000)));
    files.push(format!(
        "int {}a{};",
        "(".repeat(50_000),
        ")".repeat(50_000)
    ));
    let depth = 20_000;
    let (open, close) = ("struct s {".repeat(depth), "} b;".repeat(depth));
    files.push(format!("{open}int a;{close}"));
    for file in files {
        let start = Instant::now();
        CFile::read(&Source::new(file.as_bytes()));
        let time = start.elapsed();
        let name: String = file.chars().take(20).collect();
        assert!(time < Duration::from_secs(5), "{name:?} took {time:?}");
    }
}
