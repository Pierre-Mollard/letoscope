//! The programs and the libraries, and what they contain.

mod common;

use common::{Files, agrees, build, products};

#[track_caller]
fn check(makefile: &str, expected: &[&str]) {
    let files = [("a.c", ""), ("b.c", ""), ("lib/c.c", "")];
    let files: Vec<_> = [("Makefile", makefile)].into_iter().chain(files).collect();
    assert_eq!(products(&build(&files)), expected);
}

const OBJECTS: &str = "\n%.o: %.c\n\tcc -c $< -o $@\n";

#[test]
fn program() {
    check(
        &format!("prog: a.o b.o\n\t$(CC) -o $@ $^ -lm{OBJECTS}"),
        &["prog (program): a.c, b.c, [-lm]"],
    );
    check(
        "prog: a.c b.c\n\tcc a.c b.c -o prog",
        &["prog (program): a.c, b.c"],
    );
    check("prog:\n\tcc a.c", &["a.out (program): a.c"]);
    // A rule that Make knows by itself.
    check("all: a\n", &["a (program): a.c"]);
}

#[test]
fn libraries() {
    let archive = "libx.a: lib/c.o\n\tar rcs $@ $^\n";
    let shared = "libx.so: lib/c.o\n\tcc -shared -o $@ $^\n";
    check(
        &format!("prog: a.o libx.a\n\tcc -o $@ $^\n{archive}{OBJECTS}"),
        &["libx.a (static): lib/c.c", "prog (program): a.c, [libx.a]"],
    );
    check(
        &format!("prog: a.o\n\tcc -o $@ $^ -L. -lx -lz\n{shared}{OBJECTS}"),
        &[
            "libx.so (shared): lib/c.c",
            "prog (program): a.c, [libx.so], [-lz]",
        ],
    );
}

/// A script makes this one.
#[test]
fn library_that_no_command_makes() {
    check(
        &format!("prog: a.o\n\tcc -o $@ $^ lib/libs.a\nlib/libs.a:\n\t./build.sh{OBJECTS}"),
        &["prog (program): a.c, [lib/libs.a]"],
    );
}

/// The library is made by the Makefile of its folder.
#[test]
fn library_of_another_makefile() {
    let files: Files = &[
        (
            "src/Makefile",
            "prog: a.o ../lib/libc.a\n\tcc -o $@ a.o ../lib/libc.a",
        ),
        ("src/a.c", ""),
        ("lib/Makefile", "libc.a: c.o\n\t$(AR) $(ARFLAGS) $@ $^"),
        ("lib/c.c", ""),
    ];
    let expected = [
        "lib/libc.a (static): lib/c.c",
        "src/prog (program): src/a.c, [lib/libc.a]",
    ];
    assert_eq!(products(&build(files)), expected);
}

#[test]
fn conditions() {
    let makefile = "O = a.o\nifeq ($(TLS),yes)\nO += b.o\nL = -lssl\nendif\nifdef TOOLS\n\
                    all: tool\nendif\nprog: $(O)\n\tcc -o $@ $^ $(L)\n\
                    ifdef TOOLS\ntool: b.o\n\tcc -o $@ $^\nendif\n";
    let expected = [
        "prog (program): a.c, b.c when TLS = yes, [-lssl] when TLS = yes",
        "tool (program) when TOOLS is not empty: b.c",
    ];
    check(makefile, &expected);
    let (tls, tools) = (("TLS", "yes"), ("TOOLS", "1"));
    let files: Files = &[("Makefile", makefile), ("a.c", ""), ("b.c", "")];
    agrees(files, &[&[], &[tls], &[tools], &[tls, tools]]);
}

/// `redis-sentinel` is a copy of `redis-server`.
#[test]
fn copies() {
    check(
        &format!(
            "I = install\nifeq ($(S),sun)\nI = cp -pf\nendif\nall: two three\n\
             two: one\n\t$(I) one two\nthree: one\n\tln -sf one three\n\
             one: a.o\n\tcc -o $@.tmp $^\n\tmv $@.tmp $@{OBJECTS}"
        ),
        &[
            "one (program): a.c",
            "three (program): a.c",
            "two (program): a.c",
        ],
    );
}

/// The name has a part that nobody knows, or that `./configure` decides.
#[test]
fn names_that_are_not_known() {
    check(
        &format!("P = prog$(SUFFIX)\nall: $(P)\n$(P): a.o\n\tcc -o $@ $^{OBJECTS}"),
        &["prog$(SUFFIX) (program): a.c"],
    );
    let files: Files = &[
        (
            "Makefile.in",
            "O = @o@\nlibx.@a@: a.$(O)\n\t@AR@ crs@AROUT@ $+\na.$(O): a.c\n\t$(CC) -c @CTARGET@ $<",
        ),
        ("a.c", ""),
        ("src/Makefile", "prog: b.o\n\tcc -o $@ $^ ../libx.a"),
        ("src/b.c", ""),
    ];
    let expected = [
        "libx.@a@ (static): a.c",
        "src/prog (program): src/b.c, [libx.@a@]",
    ];
    assert_eq!(products(&build(files)), expected);
}

/// The first Makefile only exports `LD` in one configuration: the usual one stays in the others.
#[test]
fn program_exported_in_some_configurations() {
    let files: Files = &[
        (
            "Makefile",
            "ifeq ($(M),1)\nexport LD := clang\nendif\nall:\n\t$(MAKE) -C sub",
        ),
        ("sub/Makefile", "a.so: a.o\n\t$(LD) -o $@ $^ -shared"),
        ("sub/a.c", ""),
    ];
    assert_eq!(products(&build(files)), ["sub/a.so (shared): sub/a.c"]);
    agrees(files, &[&[], &[("M", "1")]]);
}

/// A file that the build writes.
#[test]
fn generated_file() {
    check(
        &format!("prog: a.o gen.o\n\tcc -o $@ $^\ngen.c:\n\t./gen.sh > gen.c{OBJECTS}"),
        &["prog (program): a.c, (gen.c)"],
    );
}
