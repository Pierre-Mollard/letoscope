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

/// An option that is given can be empty: it is not the same as when nobody gives it.
#[test]
fn option_that_is_given_but_empty() {
    let makefile = "V := $(A:c=d) $(flavor A)\na.o: a.c\n\tcc '-DX=$(V)' -c a.c";
    let files: Files = &[("Makefile", makefile), ("a.c", "")];
    let found = commands(&build(files));
    assert!(found[0].contains("undefined when A is not given"));
    assert!(found[0].contains("recursive when A is given and A is empty"));
    agrees(files, &[&[], &[("A", "")]]);
}

/// `$(foreach folder,$(FOLDERS),-I$(folder))` gives nothing when nobody gives the folders.
#[test]
fn functions_on_an_option() {
    for text in [
        "$(foreach i,$(A),-D$(i))",
        "$(addprefix -D,$(A))",
        "$(patsubst %,-D%,$(A))",
        "$(addsuffix =1,-DB $(A:%=-D%))",
    ] {
        let makefile = format!("a.o: a.c\n\tcc {text} -c a.c");
        let files: Files = &[("Makefile", &makefile), ("a.c", "")];
        agrees(files, &[&[], &[("A", "")]]);
    }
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

/// `$(origin CC)` is how many Makefiles know whether the user chose a compiler.
#[test]
fn origin_and_flavor() {
    let of = |before: &str, function: &str| {
        let makefile = format!("{before}\na.o: a.c\n\tcc '-DX=$({function})' -c a.c");
        let found = commands(&build(&[("Makefile", &makefile), ("a.c", "")]));
        found[0].trim_start_matches("a.c: -DX=").to_owned()
    };
    let user = "command line when CC is given";
    assert_eq!(
        of("", "origin CC"),
        format!("default when CC is not given, -DX={user}")
    );
    assert_eq!(of("CC = gcc", "origin CC"), "file");
    // Once something is added, it is the one of the Makefile.
    assert_eq!(of("CC += -m32", "origin CC"), "file");
    assert_eq!(of("A := 1", "flavor A"), "simple");
    assert_eq!(of("A = 1", "flavor A"), "recursive");
    let files: Files = &[
        ("Makefile", "all:\n\t$(MAKE) -C lib OPT=-DX"),
        ("lib/Makefile", "a.o: a.c\n\tcc -DF=$(flavor OPT) -c a.c"),
        ("lib/a.c", ""),
    ];
    check_all(files, &["lib/a.c: -DF=recursive"]);
}

#[test]
fn automatic_variables() {
    // The stem of a usual rule is the target without its suffix.
    check(
        "a.o: a.c | dir\na.o: a.c | dir\n\tcc '-DA=$*' '-DB=$|' '-DC=$+' '-DD=$^' -c $*.c",
        &["a.c: -DA=a, -DB=dir, -DC=a.c a.c, -DD=a.c"],
    );
}

/// `$(wordlist 2,999,...)` is all the words except the first one.
#[test]
fn long_lists() {
    let words: Vec<_> = (0..200).map(|number| format!("w{number}")).collect();
    let makefile = format!(
        "L = $(FIRST) {}\na.o: a.c\n\tcc -DN=$(words $(wordlist 2,999,$(L))) -DL=$(lastword \
         $(wordlist 1,150,x $(L))) -c a.c",
        words.join(" ")
    );
    let given: &[&[_]] = &[&[("FIRST", "")], &[("FIRST", "a")]];
    let files: Files = &[("Makefile", &makefile), ("a.c", "")];
    agrees(files, given);
    let alone = common::build_one(files, &common::Values(vec![("FIRST", "")]));
    assert_eq!(commands(&alone), ["a.c: -DL=w148, -DN=199"]);
}

/// Make stops there.
#[test]
fn variable_that_needs_itself() {
    let build = build(&[
        (
            "Makefile",
            "A = $(B) $(B)\nB = $(A) $(A)\na.o: a.c\n\tcc $(A) -c a.c",
        ),
        ("a.c", ""),
    ]);
    assert_eq!(build.compiled.len(), 1);
    assert_eq!(build.not_read.len(), 1);
}

#[test]
fn several_files_included_at_once() {
    let files: Files = &[
        (
            "Makefile",
            "F =\ninclude rules/*.mk\na.o: a.c\n\tcc $(F) -c a.c",
        ),
        ("rules/one.mk", "F += -DONE"),
        ("rules/two.mk", "F += -DTWO"),
        ("a.c", ""),
    ];
    check_all(files, &["a.c: -DONE=1, -DTWO=1"]);
    let nothing = build(&[("Makefile", "include rules/*.mk")]);
    assert_eq!(nothing.not_read.len(), 1);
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

/// What would never end: a file that includes itself, and targets that need each other.
#[test]
fn circles() {
    let files: Files = &[
        (
            "Makefile",
            "include *.mk\na.o: a.c b.o\n\tcc $(F) -c a.c\nb.o: F = -DB\nb.o: b.c a.o\n\tcc $(F) -c b.c",
        ),
        ("one.mk", "include *.mk\nF = -DA"),
        ("two.mk", "include *.mk"),
        ("a.c", ""),
        ("b.c", ""),
    ];
    let found = commands(&build(files));
    assert!(found.contains(&"a.c: -DA=1".into()) && found.contains(&"b.c: -DB=1".into()));
}

/// A target gives its variables to all that it needs.
#[test]
fn inherited_variables() {
    let rules =
        "all: one two\none: lib.a\ntwo: lib.a\nlib.a: a.o\na.o: a.c\n\tcc $(FLAGS) -c a.c\n";
    check(
        &format!("FLAGS = -DN\none: FLAGS = -DONE\n{rules}"),
        &["a.c: -DONE=1", "a.c: -DN=1"],
    );
    // Through another variable, and through `+=`.
    check(
        &format!("FLAGS = $(MORE)\nMORE = -DN\none: MORE = -DONE\n{rules}"),
        &["a.c: -DONE=1", "a.c: -DN=1"],
    );
    check(
        &format!("FLAGS = -DN\none: FLAGS = -DONE\nlib.a: FLAGS += -DL\n{rules}"),
        &["a.c: -DL=1, -DONE=1", "a.c: -DL=1, -DN=1", "a.c: -DN=1"],
    );
    // What the commands don't use changes nothing.
    check(
        &format!("FLAGS = -DN\none: LIBS = -lm\ntwo: LIBS = -lz\n{rules}"),
        &["a.c: -DN=1"],
    );
    check(
        &format!("FLAGS = -DN\none: LIBS = -lm\nifdef A\none: FLAGS = -DA\nendif\n{rules}"),
        &[
            "a.c: -DA=1 when A is not empty, -DN=1 when A is empty",
            "a.c: -DN=1",
        ],
    );
}

/// A file that thousands of targets need, through others, is only read once.
#[test]
fn many_targets_around() {
    let mut makefile = String::from("V39 = none\nall: a0 b0\n");
    for number in 0..40 {
        let next = number + 1;
        makefile += &format!("a{number} b{number}: a{next} b{next}\n");
        makefile += &format!("a{number}: V{number} = a\nb{number}: V{number} = b\n");
    }
    makefile += "a40 b40: a.o\na.o: a.c\n\tcc -DV=$(V39) -c a.c";
    check(&makefile, &["a.c: -DV=a", "a.c: -DV=b", "a.c: -DV=none"]);
}

/// `a.o` needs `prog`, which needs it. Make ignores the second time, but `make prog` gives its variable.
#[test]
fn circle_with_a_variable() {
    let makefile = "W =\nall: one lib.a\none: a.o\n\tcc -o $@ $^\nlib.a: a.o\n\tar rcs $@ $^\n\
        prog: a.o\n\tcc -o $@ $^\na.o: prog\na.o: a.c\n\tcc $(W) -c a.c\n\
        prog: W = -DW\none: LIBS = -lm\n";
    check(makefile, &["a.c", "a.c: -DW=1"]);
}

/// `./configure` writes the folder of the project in a file that is not there.
#[test]
fn folder_of_the_project() {
    let rules = "a.o:\n\tcc -I$(SRC)/inc -I$(LIB)/inc -I$(SRC)/other -c $(SRC)/a.c\n";
    let files = |makefile| {
        [
            ("Makefile", makefile),
            ("a.c", ""),
            ("build/rules.mak", rules),
            ("inc/a.h", ""),
        ]
    };
    let expected = ["a.c: -Iinc, -I($(LIB)/inc), -I($(SRC)/other)"];
    check_all(
        &files("include config.mak\ninclude $(SRC)/build/rules.mak\n"),
        &expected,
    );
    // The file has to be there, with its folder: the option can be anything else.
    check_all(&files("include $(SRC)/build/other.mak\n"), &[]);
    check_all(
        &files("-include $(ARCH)/Makefile\nb.o:\n\tcc -I$(ARCH)/inc -c a.c\n"),
        &["a.c: -I($(ARCH)/inc)"],
    );
    // From another folder, and for a project inside another one.
    let top = "include $(TOP)/build/rules.mak\n";
    let rules = "a.o:\n\tcc -c $(TOP)/lib/a.c\n";
    check_all(
        &[
            ("lib/Makefile", top),
            ("lib/a.c", ""),
            ("build/rules.mak", rules),
        ],
        &["lib/a.c"],
    );
    check_all(
        &[
            ("in/Makefile", top),
            ("in/lib/a.c", ""),
            ("in/build/rules.mak", rules),
        ],
        &["in/lib/a.c"],
    );
}

#[test]
fn exports() {
    let of = |top: &str| {
        let top = format!("{top}\nall:\n\t$(MAKE) -C sub");
        let sub = "A ?= -DUSUAL\na.o: a.c\n\tcc $(A) -c a.c";
        let found = build(&[("Makefile", &top), ("sub/Makefile", sub), ("sub/a.c", "")]);
        commands(&found)[0].replace("sub/a.c: ", "")
    };
    let usual = "-DUSUAL=1 when A is not given, $(A) when A is given";
    assert_eq!(of("A = -DTOP"), usual);
    assert_eq!(of("export A = -DTOP"), "-DTOP=1");
    assert_eq!(of("A = -DTOP\nexport"), "-DTOP=1");
    assert_eq!(of(".EXPORT_ALL_VARIABLES:\nA = -DTOP"), "-DTOP=1");
    assert_eq!(of("export A = -DTOP\nunexport A"), usual);
    assert_eq!(of("export\nunexport A\nA = -DTOP"), usual);
}

/// The variables of a target win over those of a pattern, and the last of two same rules is used.
#[test]
fn which_rule_wins() {
    check(
        "a.o: F = -DTARGET\n%.o: F = -DPATTERN\nall: a.o\n%.o: %.c\n\tcc -DOLD -c $<\n\
         %.o: %.c\n\tcc -DNEW $(F) -c $<",
        &["a.c: -DNEW=1, -DTARGET=1"],
    );
    // Without a command, it cancels the one of Make.
    check("all: a.o\n%.o: %.c", &[]);
}

/// With `::`, all the recipes are used, each one with what its own rule needs.
#[test]
fn double_colons() {
    let files = [
        (
            "Makefile",
            "all:: x.c\n\tcc -c $<\nall:: y.c\n\tcc -DY -c $^\n\
             ifdef OPT\nall::\n\tcc -DOPT -c z.c\nendif",
        ),
        ("x.c", ""),
        ("y.c", ""),
        ("z.c", ""),
    ];
    let expected = ["x.c", "y.c: -DY=1", "z.c when OPT is not empty: -DOPT=1"];
    check_all(&files, &expected);
}

#[test]
fn subst_across_variables() {
    let files = [
        (
            "Makefile",
            "D = src\nP = $(D)/x.c\nifdef OPT\nE = src\nelse\nE = lib\nendif\n\
             all:\n\tcc -DA -c $(subst src/,build/,$(P))\n\tcc -DB -c $(subst src/,build/,$(E)/x.c)",
        ),
        ("src/x.c", ""),
        ("lib/x.c", ""),
        ("build/x.c", ""),
    ];
    let expected = [
        "build/x.c: -DA=1",
        "build/x.c when OPT is not empty: -DB=1",
        "lib/x.c when OPT is empty: -DB=1",
    ];
    check_all(&files, &expected);
}

/// A variable that the user can give is compared with many words, and each one depends on another option:
/// it is only one question.
#[test]
fn filter_with_many_options() {
    let blocks = (0..40).map(|at| {
        format!("ifdef A{at}\nCOMPAT += c$(V{at}).o d{at}.o\nelse\nOBJS += o{at}.o\nendif\n")
    });
    let blocks: String = blocks.collect();
    let makefile = format!(
        "{blocks}USERS := $(filter-out $(COMPAT),$(OBJS))\nall: a.o\n\t@echo $(USERS)\n\
         a.o: a.c\n\tcc -DN=$(words $(filter d1.o d2.o,$(LAST))) -c $<"
    );
    let build = build(&[("Makefile", &makefile), ("a.c", "")]);
    assert!(build.compiled.iter().all(|one| &*one.file == "a.c"));
    assert!(!build.compiled.is_empty());
}

/// Without a target, Make takes the first one, also when it is in the folder above.
#[test]
fn first_target() {
    let files = [
        (
            "sub/Makefile",
            ".hidden:\n\tcc -DH -c a.c\n../out/prog:\n\tcc -DP -c a.c\nother:\n\tcc -DO -c a.c",
        ),
        ("sub/a.c", ""),
        ("Makefile", "all:\n\t$(MAKE) -C sub"),
    ];
    check_all(&files, &["sub/a.c: -DP=1"]);
}

/// The compiler ignores a folder that it already has. Its other place only matters when a folder between them has a
/// header with the same path.
#[test]
fn a_folder_that_is_given_twice() {
    let makefile =
        "FLAGS =\nifdef A\nFLAGS += -Ione\nendif\nall: a.c\n\tcc $(FLAGS) -Itwo -Ione -c a.c";
    let files = |headers: [&'static str; 2]| {
        let [one, two] = headers.map(|path| (path, ""));
        [("Makefile", makefile), ("a.c", ""), one, two]
    };
    let expected = "a.c: -Ione when A is not empty, -Itwo, -Ione when A is empty";
    let rivals = files(["one/sub/x.h", "two/sub/x.h"]);
    check_all(&rivals, &[expected]);
    agrees(&rivals, &[&[], &[("A", "1")]]);
    check_all(&files(["one/sub/x.h", "two/x.h"]), &["a.c: -Ione, -Itwo"]);
}

/// `OBJS-$(CONFIG_A) += a.o`, then `$(OBJS-yes)`: the Makefile says which value counts.
#[test]
fn lists_that_depend_on_an_option() {
    let makefile = "OBJS-yes = z.o\nOBJS-$(CONFIG_A) += a.o\nOBJS-$(CONFIG_B) += b.o\nOBJS-prog = c.o\nLIBS += $(LIBS-yes)\n\
                    prog: $(OBJS-yes) $(OBJS-prog)\n\tcc -o $@ $^\n%.o: %.c\n\tcc -c $< -o $@\n";
    let files: Files = &[
        ("Makefile", makefile),
        ("a.c", ""),
        ("b.c", ""),
        ("c.c", ""),
        ("z.c", ""),
    ];
    let expected = [
        "a.c when CONFIG_A = yes",
        "b.c when CONFIG_B = yes",
        "c.c",
        "z.c",
    ];
    check_all(files, &expected);
    agrees(
        files,
        &[
            &[],
            &[("CONFIG_A", "yes")],
            &[("CONFIG_A", "yes"), ("CONFIG_B", "no")],
        ],
    );
    // The other way: the option chooses one of the lists that are there.
    let makefile = "SRCS_nano = a.c\nSRCS_mega = b.c\nall: $(SRCS_$(BOARD):.c=.o)\n%.o: %.c\n\tcc -c $< -o $@\n";
    let files: Files = &[("Makefile", makefile), ("a.c", ""), ("b.c", "")];
    check_all(files, &["a.c when BOARD = nano", "b.c when BOARD = mega"]);
    agrees(files, &[&[], &[("BOARD", "nano")], &[("BOARD", "other")]]);
}

/// The folders of the project say what an option can be.
#[test]
fn include_that_depends_on_an_option() {
    let makefile =
        "SRCS = z.c\n-include $(ARCH)/files.mk\nall: $(SRCS:.c=.o)\n%.o: %.c\n\tcc -c $< -o $@\n";
    let files: Files = &[
        ("Makefile", makefile),
        ("arm/files.mk", "SRCS += arm/a.c\n"),
        ("x86/files.mk", "SRCS += x86/a.c\n"),
        ("arm/a.c", ""),
        ("x86/a.c", ""),
        ("z.c", ""),
    ];
    check_all(
        files,
        &["arm/a.c when ARCH = arm", "x86/a.c when ARCH = x86", "z.c"],
    );
    agrees(files, &[&[], &[("ARCH", "arm")], &[("ARCH", "mips")]]);
}

/// 300 files, each with its option: the conditions stay small.
#[test]
fn hundreds_of_options() {
    let mut makefile = String::new();
    let mut names = Vec::new();
    for number in 0..300 {
        makefile += &format!("OBJS-$(CONFIG_{number}) += f{number}.o\n");
        names.push(format!("f{number}.c"));
    }
    makefile += "all: lib.a\nlib.a: $(OBJS-yes)\n\tar rcs $@ $^\n$(OBJS-yes): | $(sort $(dir $(OBJS-yes))) tool\n\
                 tool:\n\tcc -o tool tool.c\n%.o: %.c\n\tcc -c $< -o $@\n";
    let mut files = vec![("Makefile", &*makefile), ("tool.c", "")];
    files.extend(names.iter().map(|name| (&**name, "")));
    let found = commands(&build(&files));
    assert_eq!(found.len(), 301);
    assert!(found.contains(&"f7.c when CONFIG_7 = yes".to_owned()));
}

/// Each line asks the compiler with all the flags before it: written in full, the text of the command doubles each time.
#[test]
fn chain_of_questions_to_the_compiler() {
    let mut make = String::from(
        "cc-option = $(shell if $(CC) $(CFLAGS) $(1) -S -o /dev/null; then echo \"$(1)\"; else echo \"$(2)\"; fi)\n",
    );
    for number in 0..40 {
        make += &format!("CFLAGS := $(CFLAGS) $(call cc-option,-W{number},)\n");
    }
    make += "a.o: a.c\n\t$(CC) -Iinc $(CFLAGS) -DLAST -c a.c\n";
    let build = build(&[("Makefile", &make), ("a.c", ""), ("inc/a.h", "")]);
    let a = &build.compiled[0];
    assert_eq!(a.folders[0].path.as_deref(), Some("inc"));
    assert!(a.macros.iter().any(|one| &*one.name == "LAST"));
    // Each question is still another one, and what is written stays short.
    let shown: Vec<String> = a.unknown.iter().map(|(_, one)| one.to_string()).collect();
    let mut different = shown.clone();
    different.sort();
    different.dedup();
    assert!(different.len() >= 40, "{}", different.len());
    assert!(shown.iter().all(|one| one.len() < 10_000));
}

/// The name of a variable says whether it is a compiler. Any program that writes an object is one too.
#[test]
fn compilers_with_a_name_that_is_not_known() {
    let make = |command: &str| format!("all:\n\t{command}\n");
    let is_compiled = |command: &str| {
        let make = make(command);
        !build(&[("Makefile", &make), ("a.c", ""), ("b.S", "")])
            .compiled
            .is_empty()
    };
    for command in [
        "$(CC) a.c",
        "$(Q)$(HOSTCC) a.c -o a",
        "$(CC_FOR_BUILD) a.c -o a",
        "$(CROSS)$(CC) a.c",
        "$(CCACHE) $(CROSS_COMPILE)gcc a.c",
        "$(TOOL) -c a.c",
        "$(TOOL) a.c -o a.o",
        "$(AS) $(ASFLAGS) b.S",
        "as b.S",
        "$(HOST_AS) b.S",
    ] {
        assert!(is_compiled(command), "{command}");
    }
    for command in [
        "$(PERL) check.pl -D. a.c",
        "$(PYTHON) make.py a.c > b.c",
        "$(CTAGS) a.c",
        "$(ALIAS) b.S",
        "$(Q)$(INDENT) a.c -o a.txt",
    ] {
        assert!(!is_compiled(command), "{command}");
    }
}
