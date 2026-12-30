//! Automake, and what `configure.ac` says.

mod common;

use common::{Files, build, commands, products};

const CONFIGURE: &str = "AC_INIT(tool, 1)\nAC_CONFIG_HEADERS([lib/config.h])\nAC_CONFIG_LIBOBJ_DIR(compat)\n\
    AC_REPLACE_FUNCS([strlcpy])\n";

/// A command without the options that nobody knows: `$(CFLAGS)`.
fn known(command: &str) -> &str {
    command.split(", $(").next().unwrap_or(command)
}

#[test]
fn programs_and_libraries() {
    let files: Files = &[
        ("configure.ac", CONFIGURE),
        (
            "Makefile.am",
            "AM_CPPFLAGS = -DALL=1\nbin_PROGRAMS = tool\nlib_LTLIBRARIES = libt.la\nnoinst_LIBRARIES = libin.a\n\
             check_PROGRAMS = alone\ntool_SOURCES = main.c tool.h\nif HAVE_ZLIB\ntool_SOURCES += zip.c\nelse\n\
             tool_SOURCES += plain.c\nendif # HAVE_ZLIB\ntool_LDADD = libt.la -lm\nlibt_la_SOURCES = src/t.c\n\
             libt_la_CPPFLAGS = -DLIB\nlibin_a_SOURCES = in.c\nif !WIN32\nlibin_a_SOURCES += unix.c\nendif\n",
        ),
        ("main.c", ""),
        ("tool.h", ""),
        ("zip.c", ""),
        ("plain.c", ""),
        ("src/t.c", ""),
        ("in.c", ""),
        ("unix.c", ""),
        ("alone.c", ""),
        ("lib/a.c", ""),
    ];
    let build = build(files);
    let expected = [
        "alone (program): alone.c",
        "libin.a (static): in.c, unix.c when not (@WIN32@ is on)",
        "libt.la (shared): src/t.c",
        "tool (program): main.c, plain.c when not (@HAVE_ZLIB@ is on), zip.c when @HAVE_ZLIB@ is on, \
            [libt.la], [-lm]",
    ];
    assert_eq!(products(&build), expected);
    let commands = commands(&build);
    let of = |file: &str| known(commands.iter().find(|one| one.starts_with(file)).unwrap());
    assert_eq!(
        of("main.c"),
        "main.c: -I, -Ilib, -DALL=1, -DHAVE_CONFIG_H=1"
    );
    assert_eq!(
        of("src/t.c"),
        "src/t.c: -I, -Ilib, -DHAVE_CONFIG_H=1, -DLIB=1"
    );
    // The line of its files.
    let tool = build.products.iter().find(|one| &*one.path == "tool");
    let place = &tool.unwrap().place;
    assert_eq!((&*place.file, place.line), ("Makefile.am", 6));
}

/// Each folder has its own file, which can include others.
#[test]
fn folders() {
    let files: Files = &[
        ("configure.ac", CONFIGURE),
        ("Makefile.am", "SUBDIRS = lib src\n"),
        (
            "lib/Makefile.am",
            "noinst_LTLIBRARIES = liba.la\ninclude Makefile.inc\nliba_la_SOURCES = $(FILES)\n",
        ),
        (
            "lib/Makefile.inc",
            "FILES = a.c\nif DEBUG\nFILES += debug.c\nendif\n",
        ),
        (
            "src/Makefile.am",
            "AM_CPPFLAGS = -I$(top_srcdir)/include\nbin_PROGRAMS = prog\nprog_SOURCES = prog.c ../common/log.c\n\
             prog_LDADD = $(top_builddir)/lib/liba.la\n",
        ),
        ("lib/a.c", ""),
        ("lib/debug.c", ""),
        ("src/prog.c", ""),
        ("common/log.c", ""),
        ("include/a.h", ""),
        ("compat/strlcpy.c", ""),
    ];
    let build = build(files);
    let expected = [
        "lib/liba.la (static): lib/a.c, lib/debug.c when @DEBUG@ is on",
        "src/prog (program): common/log.c, src/prog.c, [lib/liba.la]",
    ];
    assert_eq!(products(&build), expected);
    let commands = commands(&build);
    let prog = commands.iter().find(|one| one.starts_with("src/prog.c"));
    let expected = "src/prog.c: -Isrc, -Ilib, -Iinclude, -DHAVE_CONFIG_H=1";
    assert_eq!(known(prog.unwrap()), expected);
}

/// The files that depend on the system.
#[test]
fn replacements_and_platforms() {
    let files: Files = &[
        ("configure.ac", CONFIGURE),
        (
            "Makefile.am",
            "bin_PROGRAMS = prog\nprog_SOURCES = prog.c osdep-@PLATFORM@.c\nLDADD = $(LIBOBJS)\n",
        ),
        ("prog.c", ""),
        ("osdep-linux.c", ""),
        ("osdep-darwin.c", ""),
        ("compat/strlcpy.c", ""),
    ];
    let expected = "prog (program): compat/strlcpy.c when @LIBOBJS@ contains strlcpy.o, osdep-darwin.c when @PLATFORM@ = darwin, \
        osdep-linux.c when @PLATFORM@ = linux, prog.c";
    assert_eq!(products(&build(files)), [expected]);
}

/// `./configure` gives the list of the programs, and not their files.
#[test]
fn unlisted_programs() {
    let files: Files = &[
        ("configure.ac", CONFIGURE),
        (
            "Makefile.am",
            "bin_PROGRAMS = @programs@\nsrc_cp_SOURCES = src/cp.c src/copy.c\nsrc_make_list_LDADD = -lm\n",
        ),
        ("src/cp.c", ""),
        ("src/copy.c", ""),
        ("src/make-list.c", ""),
    ];
    let expected = [
        "src/cp (program) when @programs@ contains src/cp: src/copy.c, src/cp.c",
        "src/make-list (program) when @programs@ contains src/make-list: src/make-list.c, [-lm]",
    ];
    assert_eq!(products(&build(files)), expected);
}

/// Without Automake: the folder of `configure` is known in every folder, and so is `@LIBOBJS@`.
#[test]
fn autoconf_only() {
    let files: Files = &[
        ("configure.ac", "AC_LIBOBJ(getopt)\n"),
        (
            "common.mk.in",
            "top = @abs_top_srcdir@\nLIBOBJS = @LIBOBJS@\n",
        ),
        ("rules.mk", "prog: $(OBJS)\n\t$(CC) -o $@ $^\n"),
        (
            "src/port/Makefile",
            "include ../../common.mk\nOBJS = $(LIBOBJS) a.o\ninclude $(top)/rules.mk\n",
        ),
        ("src/port/a.c", ""),
        ("src/port/getopt.c", ""),
    ];
    let expected =
        "src/port/prog (program): src/port/a.c, src/port/getopt.c when @LIBOBJS@ contains getopt.o";
    assert_eq!(products(&build(files)), [expected]);
}

/// PostgreSQL refuses a Make that is too old: it wouldn't have this variable.
#[test]
fn features() {
    let files: Files = &[
        (
            "Makefile",
            "ifndef .FEATURES\n$(error too old)\nendif\nprog: a.c\n\t$(CC) -o $@ $^\n",
        ),
        ("a.c", ""),
    ];
    assert_eq!(products(&build(files)), ["prog (program): a.c"]);
}

/// `configure.ac` chooses between files.
#[test]
fn chosen_files() {
    let files: Files = &[
        (
            "configure.ac",
            "if test x; then\n  CRC=\"crc_a.o crc_b.o\"\n  SEMA=\"src/posix.c\"\nelse\n  CRC=\"crc_b.o\"\n  \
             SEMA=\"src/sysv.c\"\nfi\nAC_CONFIG_LINKS([\n  src/sema.c:${SEMA}\n])\n",
        ),
        ("common.mk.in", "CRC = @CRC@\n"),
        (
            "src/Makefile",
            "include ../common.mk\nprog: main.o sema.o $(CRC)\n\t$(CC) -o $@ $^\n",
        ),
        ("src/main.c", ""),
        ("src/posix.c", ""),
        ("src/sysv.c", ""),
        ("src/crc_a.c", ""),
        ("src/crc_b.c", ""),
    ];
    let expected = "src/prog (program): src/crc_a.c when @CRC@ contains crc_a.o, src/crc_b.c when @CRC@ contains crc_b.o, \
        src/main.c, src/posix.c when @SEMA@ = src/posix.c, src/sysv.c when @SEMA@ = src/sysv.c";
    assert_eq!(products(&build(files)), [expected]);
}

/// The modules of Python have their own lists, and `configure.ac` gives one object among others.
#[test]
fn modules_of_python() {
    let files: Files = &[
        (
            "configure.ac",
            "case $x in\n  hp) LOAD=\"load_hp.o\";;\n  *) LOAD=\"load_dl.o\"\nesac\n",
        ),
        ("Modules/makesetup", ""),
        (
            "Modules/Setup.bootstrap.in",
            "# Inside Python\n*static*\nposix posixmodule.c\n",
        ),
        (
            "Modules/Setup.stdlib.in",
            "*@MODULE_BUILDTYPE@*\n@MODULE_ZLIB_TRUE@zlib zlibmodule.c -DZ -lz\n",
        ),
        (
            "Makefile.pre.in",
            "MODOBJS = _MODOBJS_\nLOAD = @LOAD@\nEXT_SUFFIX = .so\npython: main.o src/$(LOAD) $(MODOBJS)\n\
             \t$(CC) -o $@ $^\n.c.o:\n\t$(CC) -c -o $@ $<\n",
        ),
        ("main.c", ""),
        ("src/load_hp.c", ""),
        ("src/load_dl.c", ""),
        ("Modules/posixmodule.c", ""),
        ("Modules/zlibmodule.c", ""),
    ];
    let expected = [
        "Modules/zlib.so (shared) when @MODULE_ZLIB@ is on: Modules/zlibmodule.c, [-lz]",
        "python (program): Modules/posixmodule.c, main.c, src/load_dl.c when @LOAD@ = load_dl.o, \
            src/load_hp.c when @LOAD@ = load_hp.o",
    ];
    assert_eq!(products(&build(files)), expected);
}
