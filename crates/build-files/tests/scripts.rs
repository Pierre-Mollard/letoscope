//! What a build script does, without running it.

mod common;

use common::{Files, build, commands};

/// The files that are compiled, then the programs with their files.
fn found(files: Files) -> Vec<String> {
    let build = build(files);
    let mut found = commands(&build);
    for product in &build.products {
        let files = product.files.iter().map(|(_, file)| &**file);
        let files: Vec<&str> = files.collect();
        let mut text = format!("{} <- {}", product.path, files.join(" "));
        let when = product.when.to_string();
        if when != "always" {
            text += &format!(" when {when}");
        }
        found.push(text);
    }
    found
}

#[track_caller]
fn check(files: Files, expected: &[&str]) {
    assert_eq!(found(files), expected);
}

/// `cc` in the script itself.
#[track_caller]
fn check_script(script: &str, expected: &[&str]) {
    let files: Files = &[("build.sh", script), ("a.c", ""), ("src/b.c", "")];
    check(files, expected);
}

#[test]
fn commands_of_a_script() {
    check_script(
        "#!/bin/sh\nset -e\ncc -DA -o prog a.c src/*.c\n",
        &["a.c: -DA=1", "src/b.c: -DA=1", "prog <- a.c src/b.c"],
    );
    let script = "CC=gcc\nFLAGS=\"-Iinc -DN=1\"\nmkdir -p out\n$CC $FLAGS -c a.c -o out/a.o || exit 1\n\
                  (cd src && ${CC} -c b.c)\nar rcs out/liba.a out/a.o src/b.o\n";
    check_script(
        script,
        &["a.c: -Iinc, -DN=1", "src/b.c", "out/liba.a <- a.c src/b.c"],
    );
}

#[test]
fn variables_follow_the_order() {
    let script = "F=-DA\ncc $F -c a.c\nF=\"$F -DB\"\ncc $F -c src/b.c # $F\n";
    check_script(script, &["a.c: -DA=1", "src/b.c: -DA=1, -DB=1"]);
    check_script(
        "cc ${F:--DX} -c a.c\n",
        &["a.c: -DX=1 when F is empty, $(F) when F is not empty"],
    );
}

#[test]
fn both_sides_of_an_if() {
    let script = "if [ \"$1\" = release ]; then\n  F=-O2\n  cc -DFAST -c a.c\nelif [ -n \"$DEBUG\" ]\nthen cc -DSLOW -c a.c\nelse\n  cc -c a.c\nfi\n";
    check_script(
        script,
        &[
            "a.c when $1 = release: -DFAST=1",
            "a.c when $1 != release and DEBUG is not empty: -DSLOW=1",
            "a.c when $1 != release and DEBUG is empty",
        ],
    );
    let script = "case \"$1\" in\n  arm|x86) cc -DARCH -c a.c ;;\n  \"\") exit 1;;\n  *)\n    cc -c a.c\nesac\ncc -c src/b.c\n";
    let found = found(&[("build.sh", script), ("a.c", ""), ("src/b.c", "")]);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[2].contains("$1 is not empty"), "{found:?}");
}

#[test]
fn loops_and_functions() {
    let script = "one() {\n  local name=$1\n  cc -D$name -c \"$2\"\n}\nfor f in a.c src/b.c; do\n  one T $f\ndone\n";
    check_script(script, &["a.c: -DT=1", "src/b.c: -DT=1"]);
    let script = "cat <<END\ncc -c a.c\nEND\ncc -c src/b.c; exit\ncc -c a.c\n";
    check_script(script, &["src/b.c"]);
}

/// The options of the script can be given together.
#[test]
fn options_of_the_script() {
    let body = "case $1 in\n-d) F=\"$F -DDEBUG\";;\n-s|--slow) F=\"$F -DSLOW\"\nesac";
    for (start, end) in [
        ("while [ $# -gt 0 ]; do", "shift; done"),
        ("for i in \"$@\"; do", "done"),
    ] {
        let script = format!("F=\n{start}\n{body}\n{end}\ncc $F -c a.c\n");
        let found = found(&[("build.sh", &script), ("a.c", "")]);
        let expected = "a.c: -DDEBUG=1 when an argument is -d, \
                        -DSLOW=1 when an argument is -s or an argument is --slow";
        assert_eq!(found, [expected]);
    }
    check_script(
        "f() {\n  n=$1; shift\n  cc -D$n -c $1\n}\nf A a.c\n",
        &["a.c: -DA=1"],
    );
}

/// The table of the ticket.
#[test]
fn makefiles_that_a_script_starts() {
    let makefile = "BUILD ?= bin\n$(BUILD)/prog: a.c\n\tcc -o $@ $^\n";
    let files: Files = &[
        ("Makefile", makefile),
        ("a.c", ""),
        ("build.sh", "mkdir out && make BUILD=out"),
    ];
    let all = found(files);
    assert!(
        all.iter().any(|one| one.starts_with("out/prog <- a.c")),
        "{all:?}"
    );
    assert!(
        all.iter().any(|one| one.starts_with("bin/prog <- a.c")),
        "{all:?}"
    );
    let configured = "srcdir = @srcdir@\nVPATH = @srcdir@\nprog: a.o\n\t@CC@ -o $@ $^\n";
    let files: Files = &[
        ("Makefile.in", configured),
        ("configure", ""),
        ("a.c", ""),
        (
            "build.sh",
            "mkdir -p build\ncd build && ../configure --prefix=/usr && make\n",
        ),
    ];
    let all = found(files);
    assert!(all.contains(&"build/prog <- a.c".to_owned()), "{all:?}");
    let files: Files = &[
        ("build.mk", "prog: a.c\n\tcc -DMK -o $@ $^\n"),
        ("a.c", ""),
        ("build.sh", "make -f build.mk"),
    ];
    check(files, &["a.c: -DMK=1", "prog <- a.c"]);
}

/// Only those at the top of the project, and those that something starts.
#[test]
fn which_scripts_are_read() {
    let files: Files = &[
        ("tools/x.sh", "cc -DX -c a.c"),
        ("tools/y.sh", "cd \"$(dirname \"$0\")/..\"\ncc -D$1 -c a.c"),
        ("Makefile", "all:\n\tsh tools/y.sh Y\n"),
        ("a.c", ""),
    ];
    check(files, &["a.c: -DY=1"]);
}

/// They would start each other forever.
#[test]
fn scripts_in_a_circle() {
    let files: Files = &[
        ("build.sh", "sh lib/a.sh x$1\n./build.sh y$1\ncc -c a.c"),
        ("lib/a.sh", "sh build.sh z$1"),
        ("a.c", ""),
    ];
    assert!(
        commands(&build(files))
            .iter()
            .all(|one| one.starts_with("a.c"))
    );
}

/// Nothing that a script has makes the reading stop.
#[test]
fn broken_scripts() {
    for script in [
        "if [ a",
        "case x in",
        "f() {",
        "for a in",
        "echo \"a",
        "a=$(b",
        "cat <<X",
        ")",
        "fi",
        "${",
        "`",
        "f() { f; }; f",
        "while true; do",
        "((a))",
        "[[ a =~ ^(b|c)$ ]] && cc -c a.c",
        "\\",
    ] {
        build(&[("build.sh", script), ("a.c", "")]);
    }
}
