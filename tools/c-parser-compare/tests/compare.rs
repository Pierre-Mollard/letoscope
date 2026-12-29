use std::fs;
use std::path::Path;
use std::process::Command;

/// Compares a project of one file. Gives the report and whether everything is explained, or
/// `None` when libclang is not installed.
fn compare(name: &str, code: &str) -> Option<(String, bool)> {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("a.c"), code).unwrap();
    let commands = format!(
        r#"[{{"directory": {folder:?}, "file": "a.c", "arguments": ["clang", "-c", "a.c"]}}]"#
    );
    fs::write(folder.join("compile_commands.json"), commands).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_c-parser-compare"))
        .arg(&folder)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains("libclang is not installed") {
        eprintln!("skipped: {error}");
        return None;
    }
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    Some((report, output.status.success()))
}

#[test]
fn same_result() {
    let code = "struct s { int a; };\nint g(struct s *b);\nint f(struct s *b) { return g(b); }\n";
    let Some((report, is_explained)) = compare("same", code) else {
        return;
    };
    assert!(is_explained, "{report}");
    assert!(report.contains("Not compiled by clang: 0"), "{report}");
    let is_same = |kind: &str| {
        let line = report.lines().find(|line| line.starts_with(kind)).unwrap();
        line.split_whitespace().rev().take(2).eq(["1", "1"])
    };
    assert!(is_same("function declared"), "{report}");
    assert!(is_same("use: call"), "{report}");
}

#[test]
fn difference_with_a_known_reason() {
    // Clang only sees the second definition.
    let code =
        "#ifdef A\n#define USE(a) g(a)\n#else\n#define USE(a)\n#endif\nvoid f(void) { USE(b); }\n";
    let Some((report, is_explained)) = compare("explained", code) else {
        return;
    };
    assert!(is_explained, "{report}");
    let line = "  a.c:6:20: b: clang: nothing; ours: use: value";
    assert!(report.contains(line), "{report}");
}

/// Nothing in the file says that `t` is a type, because a macro hides it.
#[test]
fn difference_without_a_reason() {
    let code = "#define DEFINE typedef int t;\nDEFINE\nint f(void) { return (int)sizeof(t[2]); }\n";
    let Some((report, is_explained)) = compare("unexplained", code) else {
        return;
    };
    assert!(!is_explained, "{report}");
    assert!(report.contains("Not explained: 1"), "{report}");
}
