//! What is shown around the code.

mod common;

use c_queries::{FoldKind, NameKind, around, folds, hover, includes, kinds};

use common::{World, cursor, read};

/// What the macro under the cursor becomes, and its value.
fn becomes(text: &str) -> (String, Option<i128>) {
    let files = read(text);
    let (file, offset) = cursor(&files);
    World::new(&files).ask(|code| {
        let found = hover(code, &file.path, file.code.as_bytes(), offset).expect("a name");
        let one = found.shown.into_iter().next().expect("a definition");
        let measured = one.measured.first().and_then(|one| one.value);
        let value = measured.or(one.value.map(i128::from));
        (one.becomes.unwrap_or_default(), value)
    })
}

#[test]
fn macros() {
    let becomes_text = |text: &str| becomes(text).0;
    let code = "#define A(x, y) B(x) + y * x\n#define B(z) (z z)\nint a = ^A(1 , f(2, 3));\n";
    assert_eq!(
        becomes_text(&format!("// file: a.c\n{code}")),
        "(1 1) + f(2, 3) * 1"
    );
    // `#`, `##`, and the arguments that are left.
    let code = "#define N(a, ...) int a##_##a = f(#a, ##__VA_ARGS__);\n^N(b)\nN(c, 1, \"d\")\n";
    assert_eq!(
        becomes_text(&format!("// file: a.c\n{code}")),
        "int b_b = f(\"b\");"
    );
    let code = "#define N(a, ...) int a##_##a = f(#a, ##__VA_ARGS__);\nN(b)\n^N(c, 1, \"d\")\n";
    assert_eq!(
        becomes_text(&format!("// file: a.c\n{code}")),
        "int c_c = f(\"c\", 1, \"d\");"
    );
    // An argument is replaced before, except with `#` and `##`.
    let code = "#define ONE 1\n#define P(a) a b##a #a\nint x[] = { ^P(ONE) };\n";
    assert_eq!(
        becomes_text(&format!("// file: a.c\n{code}")),
        "1 bONE \"ONE\""
    );
    // It never replaces itself.
    let code = "#define f(a) f(a + 1)\nint x = ^f(f(2));\n";
    assert_eq!(
        becomes_text(&format!("// file: a.c\n{code}")),
        "f(f(2 + 1) + 1)"
    );
    // A block is on several lines.
    let code = "#define SWAP(a, b) do { int c = a; a = b; b = c; } while (0)\nvoid g(void) { ^SWAP(x, y); }\n";
    let block = "do {\n    int c = x;\n    x = y;\n    y = c;\n} while (0)";
    assert_eq!(becomes_text(&format!("// file: a.c\n{code}")), block);
}

#[test]
fn values() {
    let text = "// file: a.h\n#define SHIFT 12\n#define SIZE (1UL << SHIFT)\n// file: a.c\n#include \"a.h\"\nint a = SI^ZE;\n";
    assert_eq!(becomes(text), ("(1UL << 12)".into(), Some(4096)));
    let text = "// file: a.c\n#define SIZE 12\nint a = SI^ZE;\n";
    assert_eq!(becomes(text), (String::new(), None));
    // Nothing says which one is inside.
    let text = "// file: a.c\n#ifdef A\n#define SHIFT 1\n#else\n#define SHIFT 2\n#endif\n#define SIZE (1 << SHIFT)\nint a = SI^ZE;\n";
    assert_eq!(becomes(text), (String::new(), None));
}

#[test]
fn what_can_be_folded() {
    let code = "\
// one
// two
#include <a.h>
#include <b.h>
int f(void) {
#ifdef A
  g(1,
    2);
#else
  h();
#endif
  int a[] = { 1 };
}
/* a
 */
";
    let found = folds("a.c", code.as_bytes());
    let line = |offset: usize| code[..offset].matches('\n').count() + 1;
    let found = found
        .iter()
        .map(|one| (line(one.range.start), line(one.range.end), one.kind));
    use FoldKind::{Code, Comment, Includes};
    let expected = [
        (1, 2, Comment),
        (3, 4, Includes),
        (5, 13, Code),
        (6, 8, Code),
        (9, 10, Code),
        (14, 15, Comment),
    ];
    assert_eq!(found.collect::<Vec<_>>(), expected);
}

#[test]
fn step_by_step() {
    let code = "int f(void) {\n  a = 1;\n  if (b) {\n    g(1, h(x + yy), 2);\n  }\n}\nint c;\n";
    let found = around("a.c", code.as_bytes(), code.find("yy").unwrap() + 1);
    let found: Vec<&str> = found.into_iter().map(|range| &code[range]).collect();
    let block = &code[code.find("{\n    g").unwrap()..code.find("  }\n}").unwrap() + 3];
    let function = &code[..code.find("int c").unwrap() - 1];
    let expected = [
        "yy",
        "x + yy",
        "(x + yy)",
        "h(x + yy)",
        "1, h(x + yy), 2",
        "(1, h(x + yy), 2)",
        "g(1, h(x + yy), 2);",
        block,
        &format!("if (b) {block}"),
        &function["int f(void) {\n  ".len()..function.len() - 2],
        &function["int f(void) ".len()..],
        function,
        code,
    ];
    assert_eq!(found, expected);
}

#[test]
fn links_and_colors() {
    let code = "#include \"a.h\"\n#include <stdio.h>\n#include \"none.h\"\nnumber_t f(int a) { int b = max(a, RED); return b; }\n";
    let text = format!(
        "// file: /usr/include/stdio.h\nint puts(const char *a);\n// file: a.h\n#define max(a, b) ((a) > (b) ? (a) : (b))\nenum color {{ RED }};\ntypedef int number_t;\n// file: a.c\n{code}"
    );
    World::new(&read(&text)).ask(|asked| {
        let text = code.trim_end().as_bytes();
        let found = includes(asked, "a.c", text).into_iter();
        let found: Vec<_> = found.map(|(range, path)| (&code[range], path)).collect();
        assert_eq!(
            found,
            [
                ("a.h", "a.h".to_owned()),
                ("stdio.h", "/usr/include/stdio.h".to_owned())
            ]
        );
        let found = kinds(asked, "a.c", text).into_iter();
        let found: Vec<_> = found.map(|one| (&code[one.word], one.kind)).collect();
        let expected = [
            ("number_t", NameKind::Type),
            ("f", NameKind::Function),
            ("a", NameKind::Parameter),
            ("max", NameKind::Macro),
            ("a", NameKind::Parameter),
            ("RED", NameKind::EnumValue),
        ];
        assert_eq!(found, expected);
    });
}

/// `constant static system`
#[test]
fn marks_of_the_names() {
    let code = "#include \"a.h\"\n#include <stdio.h>\nstatic const char *name;\nstatic int run(const int a, struct s *b)\n\
                {\n\tname = *table + b->size + limit + a;\n\tputs(name);\n\treturn run(1, b);\n}\n";
    let text = format!(
        "// file: /usr/include/stdio.h\nint puts(const char *a);\n\
         // file: a.h\nextern char *const table[4];\nextern const int limit;\nstruct s {{ int size; }};\n// file: a.c\n{code}"
    );
    World::new(&read(&text)).ask(|asked| {
        let text = code.trim_end().as_bytes();
        let shown = kinds(asked, "a.c", text).into_iter().map(|one| {
            let marks = [
                (one.marks.is_constant, " constant"),
                (one.marks.is_static, " static"),
                (one.marks.is_system, " system"),
            ];
            let marks = marks.iter().filter(|(is_there, _)| *is_there);
            let marks: String = marks.map(|(_, text)| *text).collect();
            format!("{} {:?}{marks}", &code[one.word], one.kind)
        });
        let mut shown: Vec<String> = shown.collect();
        shown.sort();
        shown.dedup();
        let expected = [
            "a Parameter constant",
            "b Parameter",
            "limit Variable constant",
            "name Variable static",
            "puts Function system",
            "run Function static",
            "size Field",
            "table Variable constant",
        ];
        assert_eq!(shown, expected);
    });
}

#[test]
fn regions() {
    let code = "#pragma region One\nint a;\n#  pragma region Two\nint b;\n#pragma endregion\n#pragma endregion One\n";
    let found = folds("a.c", code.as_bytes()).into_iter();
    let found: Vec<_> = found.map(|one| code[one.range].lines().count()).collect();
    assert_eq!(found, [6, 3]);
}
