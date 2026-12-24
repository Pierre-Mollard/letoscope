use std::time::{Duration, Instant};

use c_parser::{CFile, ProblemKind, Source};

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
    assert_eq!(coverage("{ 1, 2 }"), 0.0);
    // An unknown directive is skipped too.
    assert_eq!(coverage("int a;\n#foo"), 0.5);
    // The directives inside a skipped part are still understood.
    assert_eq!(coverage("{ 1,\n#define A\n2 }\nint a;"), 0.5);
}

#[test]
fn parts_that_follow_each_other_are_joined() {
    assert_eq!(skipped("{ 1 },\n/* a */\n{ 2 },\nint a;").len(), 1);
    assert_eq!(skipped("{ 1 }\nint a;\n{ 2 }").len(), 2);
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
