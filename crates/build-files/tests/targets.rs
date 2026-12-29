//! What can be asked to the build, and the kind of each target.

mod common;

use build_files::Targets;
use common::Files;

fn read(files: Files) -> Targets {
    let read = |path: &str| {
        let file = files.iter().find(|(name, _)| *name == path);
        file.map(|(_, text)| (*text).to_owned())
    };
    Targets::read(files.iter().map(|(name, _)| *name), &read)
}

#[test]
fn kinds_and_needs() {
    let makefile = "\
all: prog doc.txt libx.a
.PHONY: all install.sh
prog: a.o b.o libx.a
\tcc -o $@ $^
libx.a: c.o
\tar rcs $@ $^
%.o: %.c gen.h
\tcc -c $< -o $@
gen.h: list.txt
\t./gen < $< > $@
doc.txt:
\tcp list.txt doc.txt
ifeq ($(TLS),yes)
prog.bin: prog
\tobjcopy -O binary $< $@
endif
clean:
\trm -f *.o
check: prog
\t@echo \"check $@\"
\t./prog
stamp:
\ttouch stamp
install.sh: all
b.o: b.h
";
    let files: Files = &[
        ("sub/Makefile", makefile),
        ("sub/a.c", ""),
        ("sub/b.c", ""),
        ("sub/c.c", ""),
        ("sub/b.h", ""),
        ("sub/list.txt", ""),
    ];
    let expected = "\
## Only names (4)

all   sub/Makefile:1
    needs sub/prog, sub/doc.txt, sub/libx.a
check   sub/Makefile:19
    needs sub/prog
clean   sub/Makefile:17
install.sh   sub/Makefile:24
    needs all

## Programs (1)

sub/prog   sub/Makefile:3
    needs sub/libx.a, 2 object files
    made of 2 files

## Static libraries (1)

sub/libx.a   sub/Makefile:5
    needs 1 object file
    made of 1 file

## Images (1)

sub/prog.bin   sub/Makefile:14
    when TLS = yes
    needs sub/prog
    made of 2 files

## Generated headers (1)

sub/gen.h   sub/Makefile:9
    needs sub/list.txt

## Other files (2)

sub/doc.txt   sub/Makefile:11
sub/stamp   sub/Makefile:22

The object files are not shown: 3 C files are compiled.";
    assert_eq!(read(files).text(), expected);
}

/// What no rule names: a script, CMake, a rule with a pattern.
#[test]
fn without_a_rule() {
    let files: Files = &[
        ("build.sh", "cc -o tool a.c"),
        (
            "CMakeLists.txt",
            "project(x C)\nadd_library(y STATIC b.c)\nadd_executable(z a.c)\ntarget_link_libraries(z y)",
        ),
        ("a.c", ""),
        ("b.c", ""),
    ];
    let all = read(files).all;
    let shown = all
        .iter()
        .map(|one| format!("{} {}", one.kind.title(), one.name));
    let shown: Vec<_> = shown.collect();
    assert_eq!(
        shown,
        [
            "Programs build/z",
            "Programs tool",
            "Static libraries build/liby.a"
        ]
    );
    assert_eq!(all[0].needs.len(), 1);
    assert_eq!(read(&[("a.c", "")]).all, []);
}
