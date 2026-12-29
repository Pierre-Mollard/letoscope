//! What changed in a file, and the other versions that were forgotten.

mod common;

use c_parser::Macros;
use c_queries::{FileVersions, How, Version, forgotten, names_left, touched};

use common::{World, read};

/// `+` is new, `-` is gone, and `~` has changed.
fn changes(old: &str, new: &str) -> Vec<String> {
    let macros = Macros::default();
    let read = |text: &str| Version::read("a.c", text.as_bytes(), &macros);
    let (old, new) = (read(old), read(new));
    let found = old
        .changes(&new)
        .into_iter()
        .map(|one| match (one.old, one.new) {
            (Some(_), Some(new)) => format!("~{}", new.name),
            (None, Some(new)) => format!("+{}", new.name),
            (Some(old), None) => format!("-{}", old.name),
            (None, None) => unreachable!(),
        });
    found.collect()
}

#[test]
fn what_changes() {
    let old =
        "#define SIZE 1\nint a;\nstruct s { int a; };\nvoid f(void) { a(); }\nvoid g(void);\n";
    assert_eq!(changes(old, old), [""; 0]);
    // The spaces, the comments and the order are not a change.
    let same = "/* new */\nint  a;\n#define SIZE  1\nvoid g(void);\nstruct s {\n    int a; // b\n};\nvoid f(void)\n{\n    a();\n}\n";
    assert_eq!(changes(old, same), [""; 0]);
    let new = "#define SIZE 2\nstruct s { int a, b; };\nvoid f(void) { b(); }\nvoid g(void);\nvoid g(void) { }\n";
    assert_eq!(changes(old, new), ["~SIZE", "~s", "~f", "+g", "-a"]);
    // Only the right side of an `#if`.
    let sides = |fast: &str, slow: &str| {
        format!(
            "#ifdef FAST\nvoid f(void) {{ {fast} }}\n#else\nvoid f(void) {{ {slow} }}\n#endif\n"
        )
    };
    let version = |text: &str| Version::read("a.c", text.as_bytes(), &Macros::default());
    let (old, new) = (
        version(&sides("a();", "a();")),
        version(&sides("a();", "b();")),
    );
    let found = old.changes(&new);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].new.unwrap().when.to_string(), "!defined(FAST)");
}

/// What is said when the first file was `old`.
fn said(old: &str, files: &str) -> Vec<String> {
    let files = read(files);
    let (path, text) = (&*files[0].path, files[0].code.as_bytes());
    let found = World::new(&files).ask(|code| forgotten(code, path, old.as_bytes(), text));
    let found = found.into_iter().map(|one| {
        format!(
            "{}: {}",
            String::from_utf8_lossy(&text[one.range]),
            one.message
        )
    });
    found.collect()
}

const SIDES: &str = "#ifdef FAST\nint size(int a) {\n    int size = compute(a);\n    return size;\n}\n#else\nint size(int a) {\n    int size = compute(a);\n    slow_down();\n    return size;\n}\n#endif\n";

#[test]
fn the_other_side() {
    let message = "size: another version of `size` still has the code that changed here: a.c:7";
    let one = SIDES.replacen("compute(a)", "compute(a + 1)", 1);
    assert_eq!(said(SIDES, &format!("// file: a.c\n{one}")), [message]);
    // Something that is only added, after a line that both have.
    let added = SIDES.replacen(
        "compute(a);\n",
        "compute(a);\n    check_the_size(size);\n",
        1,
    );
    assert_eq!(said(SIDES, &format!("// file: a.c\n{added}")), [""; 0]);
    let same = SIDES.replace("    slow_down();\n", "");
    let added = same.replacen(
        "compute(a);\n",
        "compute(a);\n    check_the_size(size);\n",
        1,
    );
    let found = said(&same, &format!("// file: a.c\n{added}"));
    assert_eq!(found, [message.replace("a.c:7", "a.c:8")]);
    // Both, and the one that was repaired after the other.
    let both = SIDES.replace("compute(a)", "compute(a + 1)");
    assert_eq!(said(SIDES, &format!("// file: a.c\n{both}")), [""; 0]);
    assert_eq!(said(&one, &format!("// file: a.c\n{both}")), [""; 0]);
    // A line that the other one never had.
    let own = SIDES.replace("slow_down()", "slow_down(2)");
    assert_eq!(said(SIDES, &format!("// file: a.c\n{own}")), [""; 0]);
    assert_eq!(said(SIDES, &format!("// file: a.c\n{SIDES}")), [""; 0]);
}

#[test]
fn another_file() {
    let code = "int size(int a) {\n    return compute(a);\n}\n";
    let new = code.replace("compute(a)", "compute(a + 1)");
    let files = |others: &[(&str, &str)]| {
        let others = others
            .iter()
            .map(|(path, code)| format!("// file: {path}\n{code}"));
        format!("// file: arm/size.c\n{new}{}", others.collect::<String>())
    };
    let message =
        "size: another version of `size` still has the code that changed here: x86/size.c:1";
    assert_eq!(said(code, &files(&[("x86/size.c", code)])), [message]);
    assert_eq!(said(code, &files(&[("x86/size.c", &new)])), [""; 0]);
    let own = format!("static {code}");
    assert_eq!(said(code, &files(&[("x86/size.c", &own)])), [""; 0]);
    // The entry of many programs.
    let many = ["b.c", "c.c", "d.c", "e.c"].map(|path| (path, code));
    assert_eq!(said(code, &files(&many)), [""; 0]);
}

#[test]
fn several_files() {
    let macros = Macros::default();
    let file = |path: &str, old: &str, new: &str| FileVersions {
        path: path.to_owned(),
        old: Version::read(path, old.as_bytes(), &macros),
        new: Version::read(path, new.as_bytes(), &macros),
    };
    let files = [
        file(
            "a.h",
            "void f(void);\nvoid h(void);\nextern int size;\n",
            "void f(int a);\nvoid h(void);\nextern long size;\n",
        ),
        file(
            "a.c",
            "void f(void) { g(); }\nvoid moved(void) { }\nint old;\n",
            "void f(int a) { h(); }\n",
        ),
        file("b.c", "", "void moved(void) { }\nvoid added(void) { }\n"),
    ];
    let found = touched(&files).into_iter().map(|one| {
        let how = match one.how {
            How::Changed => '~',
            How::New => '+',
            How::Gone => '-',
        };
        format!(
            "{how}{} {} {}",
            one.thing.name,
            one.thing.kind_name(),
            one.path
        )
    });
    let found: Vec<_> = found.collect();
    // `f` is there once, and `moved` is the same.
    let expected = [
        "~size variable a.h",
        "~f function a.c",
        "-old variable a.c",
        "+added function b.c",
    ];
    assert_eq!(found, expected);
    assert_eq!(names_left(&files), ["g"]);
}
