//! The programs and the libraries, and what they contain.

mod common;

use common::{Files, agrees, build, commands, products};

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

/// The tools of another system: `$(CROSS)ar` is still an `ar`.
#[test]
fn images_and_cross_tools() {
    let makefile = |cross: &str| {
        format!(
            "{cross}all: fw.bin fw.hex\nlibx.a: lib/c.o\n\t$(CROSS)ar rcs $@ $^\n\
             fw.elf: a.o data.o libx.a\n\t$(CROSS)ld -T a.ld -o $@ $^\n\
             fw.bin: fw.elf\n\t$(CROSS)objcopy --gap-fill 0xff -O binary $< $@\n\
             fw.hex: fw.elf\n\t$(CROSS)objcopy -Oihex $< $@\n\
             data.o: b.c\n\t$(CROSS)objcopy -I binary -O elf32-little b.c data.o{OBJECTS}"
        )
    };
    let expected = [
        "fw.bin (image): a.c, b.c, [libx.a]",
        "fw.elf (program): a.c, b.c, [libx.a]",
        "fw.hex (image): a.c, b.c, [libx.a]",
        "libx.a (static): lib/c.c",
    ];
    check(&makefile(""), &expected);
    check(&makefile("CROSS = arm-none-eabi-\n"), &expected);
    check(
        &makefile("CROSS ?= /opt/arm/bin/arm-none-eabi-\n"),
        &expected,
    );
}

/// A script does `mkdir build && cd build && make -f ../Makefile`.
#[test]
fn started_from_a_build_folder() {
    let makefile = "VPATH = ../src\nprog: a.o\n\tcc -o $@ $^\n%.o: %.c\n\tcc -I../inc -c $<";
    let files: Files = &[("Makefile", makefile), ("src/a.c", ""), ("inc/a.h", "")];
    let found = build(files);
    assert_eq!(products(&found), ["build/prog (program): src/a.c"]);
    assert_eq!(commands(&found), ["src/a.c: -Iinc"]);
    // Another Makefile says where.
    let top = "all:\n\tmkdir -p fw/out\n\tcd fw/out && $(MAKE) -f ../Makefile";
    let files: Files = &[
        ("Makefile", top),
        ("fw/Makefile", "VPATH = ../src\nprog: a.o\n\tcc -o $@ $^"),
        ("fw/src/a.c", ""),
    ];
    assert_eq!(
        products(&build(files)),
        ["fw/out/prog (program): fw/src/a.c"]
    );
}

/// Here, `-o` is not followed by what is made.
#[test]
fn other_programs() {
    check(
        "clean:\n\tfind . -name a.o -o -name b.o -delete\n\tsort -o a.o b.o",
        &[],
    );
}

/// A Makefile that starts others, and that is also made for a build folder.
#[test]
fn build_folder_and_other_makefiles() {
    // It starts itself in the real folder.
    let itself = "all:\n\t$(MAKE) -C out/arm -f ../../Makefile prog S=../.. D=arm\nVPATH = $(S)/src\n\
                  prog: a.o\n\tcc -o $@ $^\n%.o: %.c\n\tcc -DARCH_$(D) -c $<";
    let files: Files = &[("Makefile", itself), ("src/a.c", "")];
    let found = build(files);
    assert_eq!(products(&found)[0], "out/arm/prog (program): src/a.c");
    assert_eq!(commands(&found), ["src/a.c: -DARCH_arm=1"]);
    // What it gives to the others stays.
    let top = "VPATH = ../src\nall: prog\n\t$(MAKE) -C lib OPT=-DX\nprog: a.o\n\tcc -o $@ $^";
    let files: Files = &[
        ("Makefile", top),
        ("src/a.c", ""),
        ("lib/Makefile", "x.o: x.c\n\tcc $(OPT) -c $<"),
        ("lib/x.c", ""),
    ];
    let found = build(files);
    assert!(commands(&found).contains(&"lib/x.c: -DX=1".into()));
    assert_eq!(products(&found), ["build/prog (program): src/a.c"]);
    // Another one only starts one of its programs.
    let files: Files = &[
        (
            "Makefile",
            "all:\n\tcd fw/out && $(MAKE) -f ../Makefile test",
        ),
        (
            "fw/Makefile",
            "VPATH = ../src\nall: prog test\nprog: a.o\n\tcc -o $@ $^\ntest: b.o\n\tcc -o $@ $^",
        ),
        ("fw/src/a.c", ""),
        ("fw/src/b.c", ""),
    ];
    let expected = [
        "fw/out/prog (program): fw/src/a.c",
        "fw/out/test (program): fw/src/b.c",
    ];
    assert_eq!(products(&build(files)), expected);
}

/// The build folder is only tried where nothing is compiled.
#[test]
fn build_folder_in_some_configurations() {
    let makefile = "VPATH = ../src\nall: prog\nprog: a.o\n\tcc -o $@ $^\n\
                    ifeq ($(TOOLS),y)\ntool: tool.c\n\tcc -o $@ $^\nendif";
    let files: Files = &[("Makefile", makefile), ("src/a.c", ""), ("tool.c", "")];
    agrees(files, &[&[], &[("TOOLS", "y")]]);
    let found = products(&build(files));
    assert!(found.contains(&"build/prog (program) when TOOLS != y: src/a.c".into()));
}

/// Its files are nowhere, from no folder.
#[test]
fn build_folder_that_is_not_the_right_one() {
    let makefile = "VPATH = ../src\nprog: a.o\n\tcc -o $@ $^";
    let files: Files = &[("Makefile", makefile), ("other/a.c", "")];
    assert_eq!(products(&build(files)), ["prog (program): (a.o)"]);
}

#[test]
fn images() {
    // As the boot sector of xv6: an image of an object file.
    check(
        &format!(
            "boot: a.o b.o\n\tld -N -e start -Ttext 0x7C00 -o boot.o a.o b.o\n\
             \tobjcopy -S -O binary -j .text boot.o boot{OBJECTS}"
        ),
        &["boot (image): a.c, b.c"],
    );
    // An image written over its program, then a copy.
    check(
        &format!("fw.bin: a.o\n\tld -o fw.bin a.o\n\tobjcopy -O binary fw.bin fw.bin{OBJECTS}"),
        &["fw.bin (image): a.c"],
    );
    // Each option has its value.
    let options = [
        "-F elf32-little -O binary",
        "-O binary --change-section-lma .data=0 --strip-symbol x",
        "--output-target=ihex --set-section-flags .bss=alloc",
    ];
    for options in options {
        let makefile = format!(
            "fw.bin: fw.elf\n\tobjcopy {options} fw.elf fw.bin\nfw.elf: a.o\n\tld -o $@ $^{OBJECTS}"
        );
        check(&makefile, &["fw.bin (image): a.c", "fw.elf (program): a.c"]);
    }
}

#[test]
fn image_in_some_configurations() {
    let end = "fw: fw.elf\nfw.elf: a.o\n\tld -o $@ $^";
    let copy = format!(
        "fw: fw.elf\nifeq ($(RAW),y)\n\tobjcopy -O binary $< $@\nelse\n\tcp $< $@\nendif\n{end}"
    );
    let files: Files = &[("Makefile", &copy), ("a.c", "")];
    let expected = [
        "fw (image) when RAW = y: a.c",
        "fw (program) when RAW != y: a.c",
        "fw.elf (program): a.c",
    ];
    let mut found = products(&build(files));
    found.sort();
    assert_eq!(found, expected);
    agrees(files, &[&[], &[("RAW", "y")]]);
    let format = format!(
        "ifeq ($(HEX),y)\nF = ihex\nelse\nF = binary\nendif\nfw: fw.elf\n\tobjcopy -O $(F) $< $@\n{end}"
    );
    let files: Files = &[("Makefile", &format), ("a.c", "")];
    assert_eq!(
        products(&build(files)),
        ["fw (image): a.c", "fw.elf (program): a.c"]
    );
}

/// The end of the name of a tool says the most, unless it is a version or an unknown.
#[test]
fn names_of_the_tools() {
    for ar in [
        "$(AR)-12",
        "$(AR)$(SUFFIX)",
        "/usr/bin/x86-gcc-ar-13",
        "$(CROSS)ar",
    ] {
        check(
            &format!("libx.a: a.o\n\t{ar} rcs $@ $^{OBJECTS}"),
            &["libx.a (static): a.c"],
        );
    }
    check(
        "prog: a.c\n\t$(CC)$(SUFFIX) -o $@ $^",
        &["prog (program): a.c"],
    );
    check(
        "prog: a.c\n\t$(CROSS)gcc-12.2 a.c",
        &["a.out (program): a.c"],
    );
    // These ones make nothing.
    check(
        "x:\n\ttar cf libs.tar lib/liba.a a.o\n\t./build a.o\n\tldd libz.so\n\tcmake --build a.o",
        &[],
    );
}

#[test]
fn output_that_is_empty_in_some_configurations() {
    check(
        "P =\nifeq ($(A),y)\nP = prog\nendif\nx: a.c\n\tcc -o $(P) -g a.c",
        &["prog (program) when A = y: a.c"],
    );
}
