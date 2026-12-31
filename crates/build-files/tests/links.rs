//! The links that the build creates: they are not in the project, but a path can go through them.

mod common;

use common::{Files, agrees, build, commands};

#[track_caller]
fn check(files: Files, expected: &[&str]) {
    assert_eq!(commands(&build(files)), expected);
}

/// A folder for each chip, that a link with one name leads to.
const CHIPS: Files = &[
    (
        "Makefile",
        "SRC = arch/$(ARCH)/src\nall: $(SRC)/chip\n\t$(MAKE) -C $(SRC)\n\
         $(SRC)/chip:\n\t@$(CURDIR)/tools/link.sh $(CURDIR)/$(SRC)/$(CHIP) $@\n",
    ),
    (
        "tools/link.sh",
        "src=$1\ndest=$2\nif [ -h \"${dest}\" ]; then\n  rm -f \"${dest}\"\nfi\nln -s \"${src}\" \"${dest}\" || exit 1\n",
    ),
    (
        "arch/arm/src/Makefile",
        "include chip/Make.defs\nVPATH = chip:common\nOBJS = $(CHIP_SRCS:.c=.o) main.o\n\
         all: $(OBJS)\n%.o: %.c\n\tcc -Ichip -c $< -o $@\n",
    ),
    ("arch/arm/src/common/main.c", ""),
    ("arch/arm/src/one/Make.defs", "CHIP_SRCS = one.c start.c\n"),
    ("arch/arm/src/one/one.c", ""),
    ("arch/arm/src/one/start.c", ""),
    ("arch/arm/src/two/Make.defs", "CHIP_SRCS = start.c\n"),
    ("arch/arm/src/two/start.c", ""),
];

#[test]
fn folder_that_a_script_links() {
    check(
        CHIPS,
        &[
            "arch/arm/src/common/main.c: -Iarch/arm/src/one when ARCH = arm and CHIP = one, \
             -Iarch/arm/src/two when ARCH = arm and CHIP = two",
            "arch/arm/src/one/one.c when ARCH = arm and CHIP = one: -Iarch/arm/src/one",
            "arch/arm/src/one/start.c when ARCH = arm and CHIP = one: -Iarch/arm/src/one",
            "arch/arm/src/two/start.c when ARCH = arm and CHIP = two: -Iarch/arm/src/two",
        ],
    );
}

#[test]
fn link_in_one_configuration() {
    agrees(
        CHIPS,
        &[
            &[("ARCH", "arm"), ("CHIP", "one")],
            &[("ARCH", "arm"), ("CHIP", "two")],
        ],
    );
}

/// The Makefiles need a file that only a script makes, with a link: `./configure.sh board`.
#[test]
fn file_that_a_script_links() {
    let files: Files = &[
        (
            "tools/configure.sh",
            "TOP=${0%/*}/..\nln -sf ${TOP}/boards/$1/config.mk ${TOP}/config.mk\n",
        ),
        ("boards/a/config.mk", "FLAGS = -DBOARD_A\n"),
        ("boards/b/config.mk", "FLAGS = -DBOARD_B\n"),
        (
            "Makefile",
            "include config.mk\nmain.o: main.c\n\tcc $(FLAGS) -c main.c\n",
        ),
        ("main.c", ""),
    ];
    check(
        files,
        &["main.c: -DBOARD_A=1 when $1 = a, -DBOARD_B=1 when $1 = b"],
    );
}

/// Nobody knows what the first part is, but a compiler only gets the folder of a project for its headers.
#[test]
fn folder_after_an_unknown_option() {
    let make = "INC := $(shell ./incdir)\n%.o: %.c\n\tcc $(INC)$(CURDIR)/include $(INC)$(CURDIR)\\include -c $<\nall: a.o\n";
    check(
        &[("Makefile", make), ("a.c", ""), ("include/a.h", "")],
        &["a.c: -Iinclude"],
    );
}

/// `%$(EXT): %.c` is a rule for each extension.
#[test]
fn pattern_with_several_values() {
    let make = "ifeq ($(TEST),y)\nEXT = .to\nelse\nEXT = .o\nendif\nOBJS = a$(EXT)\nall: $(OBJS)\n\
                $(OBJS): %$(EXT): %.c\n\tcc -c $< -o $@\n";
    let files: Files = &[("Makefile", make), ("a.c", "")];
    check(files, &["a.c"]);
    agrees(files, &[&[("TEST", "y")], &[("TEST", "n")]]);
}

/// A name that is proven once is the same everywhere: `sub` is not what `TOP` can be.
#[test]
fn folder_of_the_project_in_another_makefile() {
    let files: Files = &[
        ("tools/rules.mk", ""),
        ("common.mk", "FLAGS = -DGOOD\n"),
        ("one/Makefile", "include $(TOP)/tools/rules.mk\n"),
        (
            "two/Makefile",
            "include $(TOP)/common.mk\na.o: a.c\n\tcc $(FLAGS) -c a.c\n",
        ),
        ("two/sub/common.mk", "FLAGS = -DBAD\n"),
        ("two/a.c", ""),
    ];
    check(files, &["two/a.c: -DGOOD=1"]);
}

/// A variable before the command is one of the environment, and those that `make` starts pass it on.
#[test]
fn environment_of_make() {
    let files: Files = &[
        ("Makefile", "all:\n\tFLAGS=-DA make -C one\n"),
        ("one/Makefile", "all:\n\t$(MAKE) -C ../two\n"),
        (
            "two/Makefile",
            "FLAGS += -DB\na.o: a.c\n\tcc $(FLAGS) -c a.c\n",
        ),
        ("two/a.c", ""),
    ];
    let build = build(files);
    let all = commands(&build);
    assert!(all.contains(&"two/a.c: -DA=1, -DB=1".to_owned()), "{all:?}");
}
