//! How each file is compiled.

mod common;

use common::{Files, agrees, build, commands};

/// `a.c` in the folder of the Makefile.
#[track_caller]
fn check(makefile: &str, expected: &[&str]) {
    check_all(&[("Makefile", makefile), ("a.c", "")], expected);
}

#[track_caller]
fn check_all(files: Files, expected: &[&str]) {
    assert_eq!(commands(&build(files)), expected);
}

#[test]
fn folders_and_macros() {
    check(
        "a.o: a.c\n\tcc -Iinc -I ../out -isystem /usr/x -iquote q -DA -DB=2 -D C='3 4' -UD -c $<",
        &["a.c: -Iinc, -I(../out), -isystem (/usr/x), -iquote q, -DA=1, -DB=2, -DC=3 4, -UD"],
    );
    check(
        "a.o: a.c\n\tcc -include conf.h -c a.c",
        &["a.c: -include conf.h"],
    );
}

#[test]
fn variables() {
    let rule = "\na.o: a.c\n\tcc $(FLAGS) -c a.c\n";
    // `=` is replaced when it is used, and `:=` at once.
    check(
        &format!("FLAGS = -D$(N)\nN = LAST{rule}"),
        &["a.c: -DLAST=1"],
    );
    check(
        &format!("N = FIRST\nFLAGS := -D$(N)\nN = LAST{rule}"),
        &["a.c: -DFIRST=1"],
    );
    check(
        &format!("FLAGS = -DA\nFLAGS += -DB{rule}"),
        &["a.c: -DA=1, -DB=1"],
    );
    check(
        &format!("define FLAGS\n-DA -DB\nendef{rule}"),
        &["a.c: -DA=1, -DB=1"],
    );
    check(
        "a.o: FLAGS = -DA\na.o: a.c\n\tcc $(FLAGS) -c a.c",
        &["a.c: -DA=1"],
    );
}

/// The variables that no Makefile sets, and those that are set with `?=`.
#[test]
fn options() {
    let rule = "\na.o: a.c\n\tcc $(FLAGS) -c a.c\n";
    check(rule, &["a.c: $(FLAGS)"]);
    check(
        &format!("FLAGS ?= -DA{rule}"),
        &["a.c: -DA=1 when FLAGS is not given, $(FLAGS) when FLAGS is given"],
    );
    let ifndef = "ifndef FLAGS\nFLAGS = -DA\nendif";
    check(
        &format!("{ifndef}{rule}"),
        &["a.c: -DA=1 when FLAGS is empty, $(FLAGS) when FLAGS is not empty"],
    );
    let values: &[&[_]] = &[&[], &[("FLAGS", "")], &[("FLAGS", "-DB")]];
    agrees(&[("Makefile", rule), ("a.c", "")], &values[..2]);
}

#[test]
fn tests() {
    let makefile = "ifeq ($(TLS),yes)\nF = -DTLS\nelse ifeq ($(TLS),module)\nF = -DTLS=2\nelse\n\
                    F = -DNO\nendif\na.o: a.c\n\tcc $(F) -c a.c\n";
    check(
        makefile,
        &[
            "a.c: -DNO=1 when TLS != yes and TLS != module, -DTLS=1 when TLS = yes, \
           -DTLS=2 when TLS = module",
        ],
    );
    agrees(
        &[("Makefile", makefile), ("a.c", "")],
        &[
            &[],
            &[("TLS", "yes")],
            &[("TLS", "module")],
            &[("TLS", "x")],
        ],
    );
    // A variable that depends on another one: the condition is the one of the option.
    check(
        "ifdef USE_A\nA = yes\nendif\nifeq ($(A),yes)\nF = -DA\nendif\n\
         a.o: a.c\n\tcc $(F) -c a.c\n",
        &["a.c: -DA=1 when USE_A is not empty"],
    );
}

/// `$(shell ...)` is never run.
#[test]
fn commands_that_are_not_run() {
    let makefile = "OS := $(shell uname -s)\nifeq ($(OS),Linux)\nF = -DLINUX\nendif\n\
                    a.o: a.c\n\tcc $(F) -c a.c\n";
    check(makefile, &["a.c: -DLINUX=1 when `uname -s` = Linux"]);
    let linux: &[_] = &[("uname -s", "Linux")];
    agrees(&[("Makefile", makefile), ("a.c", "")], &[&[], linux]);
}

#[test]
fn configurations_that_are_refused() {
    let makefile = "ifeq ($(A)$(B),)\n$(error A or B is needed)\nendif\nifdef A\nF = -DA\nendif\n\
                    a.o: a.c\n\tcc $(F) -c a.c\n";
    let files: Files = &[("Makefile", makefile), ("a.c", "")];
    let build = build(files);
    assert_eq!(build.refused.len(), 1);
    agrees(files, &[&[], &[("A", "1")], &[("B", "1")]]);
}

#[test]
fn rules() {
    let files = |makefile| [("Makefile", makefile), ("src/a.c", ""), ("src/b.c", "")];
    let expected = ["src/a.c: -DX=1", "src/b.c: -DX=1"];
    let check = |makefile| check_all(&files(makefile), &expected);
    check("all: o/a.o o/b.o\no/%.o: src/%.c\n\tcc -DX -c $< -o $@");
    check("O = a.o b.o\n$(O): %.o: src/%.c\n\tcc -DX -c $<");
    check("vpath %.c src\nall: a.o b.o\n%.o: %.c\n\tcc -DX -c $<");
    check("CC = cc\nall: a.o b.o\nVPATH = src\nCOMPILE.c = cc -DX -c");
    check("S = $(wildcard src/*.c)\nall: $(S:.c=.o)\nsrc/%.o: src/%.c\n\tcc -DX -c $<");
    check("all:\n\tfor f in a b; do cc -DX -c src/$$f.c; done");
    check("all:\n\tcd src && cc -DX -c a.c b.c");
    check(
        "define one\n$(1).o: src/$(1).c\n\tcc -DX -c $$<\nendef\n$(foreach f,a b,$(eval $(call one,$(f))))",
    );
}

#[test]
fn other_makefiles() {
    check_all(
        &[
            (
                "Makefile",
                "include conf.mk\nall:\n\t$(MAKE) -C lib X=-DTOP\na.o: a.c\n\tcc $(F) -c a.c",
            ),
            ("conf.mk", "F = -DCONF"),
            ("a.c", ""),
            ("lib/Makefile", "X = -DOWN\nb.o: b.c\n\tcc -I.. $(X) -c b.c"),
            ("lib/b.c", ""),
        ],
        // The Makefile of `lib` alone says nothing more.
        &["a.c: -DCONF=1", "lib/b.c: -I, -DTOP=1"],
    );
}

/// `L := -DZ $(L)` in one configuration only: the others keep the spaces between the words.
#[test]
fn words_added_in_some_configurations() {
    let makefile = "L = -DM\nifeq ($(U),b)\nL += -DB\nendif\nifeq ($(U),z)\nL := -DZ $(L)\nendif\n\
                    ifeq ($(T),yes)\nL += -DT\nendif\na.o: a.c\n\tcc $(L) -c a.c\n";
    check(
        makefile,
        &["a.c: -DB=1 when U = b, -DM=1, -DT=1 when T = yes, -DZ=1 when U = z"],
    );
    let (b, z, t) = (("U", "b"), ("U", "z"), ("T", "yes"));
    agrees(
        &[("Makefile", makefile), ("a.c", "")],
        &[&[], &[b], &[b, t], &[z, t]],
    );
}

/// Linux and U-Boot have their own tool, written with Make.
#[test]
fn kbuild_is_not_read() {
    let build = build(&[
        ("Makefile", "a.o: a.c\n\tcc -c a.c"),
        ("scripts/Makefile.build", ""),
        ("a.c", ""),
    ]);
    assert!(build.compiled.is_empty());
    assert_eq!(build.not_read.len(), 1);
}
