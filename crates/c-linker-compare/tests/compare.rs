use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Writes a project where each `.c` file is compiled.
fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let mut commands = Vec::new();
    for (path, code) in files {
        fs::write(folder.join(path), code).unwrap();
        if path.ends_with(".c") {
            let object = Path::new(path).with_extension("o");
            commands.push(format!(
                r#"{{"directory": {folder:?}, "file": "{path}",
                    "arguments": ["cc", "-c", "{path}", "-o", {object:?}]}}"#
            ));
        }
    }
    let commands = format!("[{}]", commands.join(","));
    fs::write(folder.join("compile_commands.json"), commands).unwrap();
    folder
}

/// The report, and whether everything is explained. `None` when libclang is not installed.
fn report(output: Output) -> Option<(String, bool)> {
    let error = String::from_utf8_lossy(&output.stderr);
    if error.contains("libclang is not installed") {
        eprintln!("skipped: {error}");
        return None;
    }
    let report = String::from_utf8_lossy(&output.stdout).into_owned();
    Some((report + &error, output.status.success()))
}

fn uses(name: &str, files: &[(&str, &str)]) -> Option<(String, bool)> {
    let folder = project(name, files);
    let mut program = Command::new(env!("CARGO_BIN_EXE_c-linker-compare"));
    report(
        program
            .arg("uses")
            .args([&folder, &folder])
            .output()
            .unwrap(),
    )
}

/// The number at the end of the line that starts with a text.
fn count(report: &str, start: &str) -> usize {
    let line = report.lines().find(|line| line.starts_with(start));
    let line = line.unwrap_or_else(|| panic!("no line {start}: {report}"));
    line.split_whitespace().last().unwrap().parse().unwrap()
}

const HEADER: (&str, &str) = (
    "queue.h",
    "#define SIZE 3\nstruct queue { int a; };\nvoid push(struct queue *q);\n",
);
const PUSH: (&str, &str) = (
    "queue.c",
    "#include \"queue.h\"\nvoid push(struct queue *q) { }\n",
);

#[test]
fn same_answers() {
    let main = "#include \"queue.h\"\nstruct queue q;\nint f(void) { push(&q); return SIZE; }\n";
    let Some((report, is_explained)) = uses("same", &[("main.c", main), HEADER, PUSH]) else {
        return;
    };
    assert!(is_explained, "{report}");
    assert!(report.contains("Not compiled by clang: 0"), "{report}");
    // In `main.c`, `queue`, `push`, `q` and `SIZE`. In the two others, `queue`.
    assert_eq!(count(&report, "same "), 6, "{report}");
    assert_eq!(count(&report, "differences not explained"), 0, "{report}");
}

#[test]
fn one_answer_for_each_build() {
    let main = "#ifdef A\n#define NAME 1\n#else\n#define NAME 2\n#endif\nint a = NAME;\n";
    let Some((report, is_explained)) = uses("builds", &[("main.c", main)]) else {
        return;
    };
    assert!(is_explained, "{report}");
    let line = "clang's answer is one of ours, which depend on the build";
    assert_eq!(count(&report, line), 1, "{report}");
}

#[test]
fn difference_with_a_known_reason() {
    let main = "void f(void) { extern int total; total = 1; }\n";
    let other = "int total;\n";
    let Some((report, is_explained)) = uses("reason", &[("main.c", main), ("a.c", other)]) else {
        return;
    };
    assert!(is_explained, "{report}");
    let line = "declared inside a function: we look in the rest of the project";
    assert_eq!(count(&report, line), 1, "{report}");
}

/// In `(push)(1)`, the parentheses prevent the macro from being used. The linker doesn't know it.
#[test]
fn difference_without_a_reason() {
    let main = "#include \"push.h\"\nvoid f(void) { (push)(1); }\n";
    let header = "void push(int a);\n#define push(a) push((a) + 1)\n";
    let Some((report, is_explained)) = uses("macro", &[("main.c", main), ("push.h", header)])
    else {
        return;
    };
    assert!(!is_explained, "{report}");
    assert!(
        report.contains("main.c:2: push: we are certain of another answer"),
        "{report}"
    );
}

/// Like `lockdep_is_held` in Linux: a macro in some builds, and a function in the others.
#[test]
fn declared_for_the_other_builds() {
    let main = "#include \"held.h\"\nint g(int a) { return is_held(a); }\n";
    let held = "#ifdef DEBUG\n#define is_held(a) (a)\n#else\nint is_held(int a);\n#endif\n";
    let Some((report, is_explained)) = uses("held", &[("main.c", main), ("held.h", held)]) else {
        return;
    };
    assert!(is_explained, "{report}");
    let line = "clang's answer is one of ours, which depend on the build";
    assert_eq!(count(&report, line), 1, "{report}");
}

/// `None` when there is no compiler, or no libclang.
fn symbols(name: &str, files: &[(&str, &str)], programs: &[&[&str]]) -> Option<(String, bool)> {
    let folder = project(name, files);
    let cc = |arguments: &[&str]| {
        let mut cc = Command::new("cc");
        cc.current_dir(&folder)
            .args(arguments)
            .status()
            .is_ok_and(|status| status.success())
    };
    for (path, _) in files.iter().filter(|(path, _)| path.ends_with(".c")) {
        if !cc(&["-c", path]) {
            eprintln!("skipped: no C compiler");
            return None;
        }
    }
    let mut program = Command::new(env!("CARGO_BIN_EXE_c-linker-compare"));
    program.arg("symbols").args([&folder, &folder]);
    for (number, objects) in programs.iter().enumerate() {
        let out = format!("program{number}");
        assert!(cc(&[&["-o", &out], *objects].concat()));
        program.arg(folder.join(out));
    }
    report(program.output().unwrap())
}

#[test]
fn symbols_of_a_build() {
    let main = "#include \"queue.h\"\nint main(void) { push(0); return 0; }\n";
    let Some((report, is_explained)) = symbols("symbols", &[("main.c", main), HEADER, PUSH], &[])
    else {
        return;
    };
    assert!(is_explained, "{report}");
    assert_eq!(count(&report, "objects"), 2, "{report}");
    assert_eq!(count(&report, "same "), 1, "{report}");
}

/// Each program has its own `push`.
#[test]
fn symbols_of_two_programs() {
    let main = "#include \"queue.h\"\nint main(void) { push(0); return 0; }\n";
    let files = [("main.c", main), HEADER, PUSH, ("other.c", PUSH.1)];
    let programs: &[&[&str]] = &[&["main.o", "queue.o"], &["main.o", "other.o"]];
    let Some((report, is_explained)) = symbols("programs", &files, programs) else {
        return;
    };
    assert!(is_explained, "{report}");
    let line = "the right one is one of ours, and we can't tell which one";
    assert_eq!(count(&report, line), 1, "{report}");
}

/// The name is made of two parts: we see what the macro gives.
#[test]
fn symbol_with_a_name_in_two_parts() {
    let main = "#define CALL(a) pu##a(0)\nvoid push(int a);\nvoid f(void) { CALL(sh); }\n";
    let push = "void push(int a) { }\n";
    let files = [("main.c", main), ("push.c", push)];
    let Some((report, is_explained)) = symbols("pasted", &files, &[]) else {
        return;
    };
    assert!(is_explained, "{report}");
    assert_eq!(count(&report, "same "), 1, "{report}");
}
