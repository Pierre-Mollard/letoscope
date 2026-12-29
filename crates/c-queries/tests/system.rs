//! The names that come from the system. In these tests, its headers are the files of `/usr/include/`.

mod common;

use c_queries::{Definitions, Sure};

use common::{File, World, cursor, expected, in_order, read};

fn ask(files: &[File]) -> Option<Definitions> {
    let (file, offset) = cursor(files);
    World::new(files).definition(&file.path, offset)
}

fn check(sure: Sure, text: &str) {
    let files = read(text);
    let found = ask(&files).unwrap_or_else(|| panic!("nothing in {text}"));
    let places = found.places.iter();
    let places = in_order(places.map(|one| (one.path.clone(), one.word.clone())));
    assert_eq!(places, expected(&files), "{found:?}\n{text}");
    assert_eq!(found.sure, sure, "{found:?}\n{text}");
}

const STDIO: &str = "
// file: /usr/include/stdio.h
#ifndef _STDIO_H
#define _STDIO_H
typedef struct _IO_FILE FILE;
/* Writes some text. */
extern int [[printf]](const char *format, ...);
#if __USE_FORTIFY_LEVEL > 1
extern inline int printf(const char *format, ...) { return 0; }
#endif
#endif
";

#[test]
fn function_of_the_system() {
    check(
        Sure::Certain,
        &format!("{STDIO}// file: a.c\n#include <stdio.h>\nint main(void) {{ p^rintf(\"\"); }}"),
    );
    // Through a header of the project.
    let header = "// file: a.h\n#include <stdio.h>\n";
    let code = "// file: a.c\n#include \"a.h\"\nint main(void) { p^rintf(\"\"); }";
    check(Sure::Certain, &format!("{STDIO}{header}{code}"));
}

#[test]
fn header_that_is_not_included() {
    let code = "// file: b.c\n#include <stdio.h>\n// file: a.c\nint main(void) { p^rintf(\"\"); }";
    check(Sure::CantTell, &format!("{STDIO}{code}"));
    // In a header, it can be in the files that include it.
    let code =
        "// file: b.c\n#include <stdio.h>\n// file: a.h\nstatic void f(void) { p^rintf(\"\"); }";
    check(Sure::Certain, &format!("{STDIO}{code}"));
}

/// The name of the project is the right one, even when the system has the same.
#[test]
fn name_of_the_project() {
    let system = STDIO.replace("[[", "").replace("]]", "");
    let code =
        "// file: a.c\n#include <stdio.h>\nvoid [[printf]](void) { }\nvoid f(void) { p^rintf(); }";
    check(Sure::Certain, &format!("{system}{code}"));
}

/// The project only has its own one in some builds.
#[test]
fn name_of_some_builds() {
    let files = "
// file: /usr/include/strings.h
extern int [[strcasecmp]](const char *a, const char *b);
// file: a.h
#ifdef _WIN32
#define [[strcasecmp]] _stricmp
#else
#include <strings.h>
#endif
// file: a.c
#include \"a.h\"
int f(void) { return str^casecmp(\"\", \"\"); }
";
    check(Sure::DependsOnBuild, files);
    // In all of them.
    let files = files.replace("strings.h>", "strings.h>\n#define [[strcasecmp]] own");
    let files = files.replacen("[[strcasecmp]]", "strcasecmp", 1);
    check(Sure::DependsOnBuild, &files);
}

/// The project has the same name in a header that this file doesn't include.
#[test]
fn name_of_another_header() {
    let files = "
// file: /usr/include/stdint.h
typedef unsigned int [[uint32_t]];
// file: windows.h
typedef unsigned uint32_t;
// file: a.c
#include <stdint.h>
uint^32_t a;
";
    check(Sure::Certain, files);
    // It includes both.
    let files = files.replace("[[uint32_t]]", "uint32_t");
    let files = files.replace("typedef unsigned uint32_t", "typedef unsigned [[uint32_t]]");
    let both = "#include <stdint.h>\n#include \"windows.h\"\n";
    check(Sure::Certain, &files.replace("#include <stdint.h>\n", both));
    // This function is linked, wherever it is.
    let files = "
// file: /usr/include/unistd.h
extern int close(int a);
// file: calls.c
int [[close]](int a) { return 0; }
// file: a.c
#include <unistd.h>
void f(void) { cl^ose(1); }
";
    check(Sure::CantTell, files);
}

#[test]
fn sides_that_are_for_something_else() {
    let define = |lines: &str, kind: &str| {
        let code = format!("// file: a.c\n#include <a.h>\n{kind} b = N^AME;\n");
        let guard = "#ifndef _A_H\n#define _A_H";
        check(
            Sure::Certain,
            &format!("// file: /usr/include/a.h\n{guard}\n{lines}\n#endif\n{code}"),
        );
    };
    define(
        "#ifdef __cplusplus\n#define NAME 0\n#else\n#define [[NAME]] ((void *)0)\n#endif",
        "void *",
    );
    define(
        "#if __WORDSIZE == 64\n#define [[NAME]] 1\n#else\n#define NAME 2\n#endif",
        "int",
    );
    define(
        "#ifndef __GNUC__\n#define NAME 1\n#else\n#define [[NAME]] 2\n#endif",
        "int",
    );
}

#[test]
fn sides_that_can_all_be_there() {
    let files = "
// file: /usr/include/a.h
#ifdef OTHER
#define [[NAME]] 1
#else
#define [[NAME]] 2
#endif
// file: a.c
#include <a.h>
int b = N^AME;
";
    check(Sure::DependsOnBuild, files);
}

/// Several headers have it, behind an `#ifndef`: the one that the others include the most is the usual one.
#[test]
fn type_that_is_in_several_headers() {
    let define = "#ifndef __pid_t_defined\ntypedef int pid_t;\n#define __pid_t_defined\n#endif";
    let usual = define.replace("pid_t;", "[[pid_t]];");
    let files = format!(
        "// file: /usr/include/fcntl.h\n#include <types.h>\n{define}\n\
         // file: /usr/include/signal.h\n#include <types.h>\n{define}\n\
         // file: /usr/include/types.h\n{usual}\n\
         // file: a.c\n#include <fcntl.h>\n#include <signal.h>\np^id_t a;\n"
    );
    check(Sure::Certain, &files);
}

/// `#ifdef _WIN32`: what defines it on another system says nothing.
#[test]
fn macro_that_is_only_tested() {
    let files = |line: &str| {
        let system =
            format!("// file: /usr/include/a.h\n#ifdef __CYGWIN__\n#define {line}\n#endif\n");
        read(&format!(
            "{system}// file: a.c\n#include <a.h>\n#ifdef _W^IN32\n#endif\n"
        ))
    };
    let found = ask(&files("_WIN32 1")).unwrap();
    assert_eq!((found.sure, found.places.len()), (Sure::Outside, 0));
}

#[test]
fn include() {
    let files = read(&format!(
        "{STDIO}// file: a.c\n#inc^lude <stdio.h>\n#include <other.h>\n"
    ));
    let found = ask(&files).unwrap();
    assert_eq!((&*found.name, found.sure), ("stdio.h", Sure::Certain));
    assert_eq!(found.places[0].path, "/usr/include/stdio.h");
    let files = read(&format!(
        "{STDIO}// file: a.c\n#include <stdio.h>\n#inc^lude <other.h>\n"
    ));
    let found = ask(&files).unwrap();
    assert_eq!((found.sure, found.places.len()), (Sure::Outside, 0));
}

const STAT: &str = "
// file: /usr/include/stat.h
struct timespec { long tv_sec; };
struct stat {
    long st_size; /* In bytes. */
    struct timespec st_mtim;
#define st_mtime st_mtim.tv_sec
};
extern int stat(const char *path, struct stat *found);
";

#[test]
fn fields() {
    let with = |marked: &str, header: &str, code: &str| {
        let system = STAT.replace(&marked.replace(['[', ']'], ""), marked);
        let header = format!("// file: a.h\n#include <stat.h>\n{header}\n");
        let code = format!("// file: a.c\n#include \"a.h\"\nlong f(void) {{ {code} }}\n");
        check(Sure::Certain, &format!("{system}{header}{code}"));
    };
    let size = "long [[st_size]]";
    with(size, "", "struct stat a; return a.st^_size;");
    with(
        size,
        "typedef struct stat stat_t;",
        "stat_t *a; return a->st^_size;",
    );
    with(
        size,
        "struct own { struct stat a; };",
        "struct own *b; return b->a.st^_size;",
    );
    with(
        size,
        "#define own_stat stat",
        "struct own_stat a; return a.st^_size;",
    );
    with("[[st_mtime]]", "", "struct stat a; return a.st^_mtime;");
    with(
        "long [[tv_sec]]",
        "",
        "struct stat a; return a.st_mtim.tv^_sec;",
    );
}

/// A structure that is only announced in the project.
#[test]
fn structure_that_is_announced() {
    let system = "// file: /usr/include/time.h\nstruct [[timeval]] { long tv_sec; };\n";
    let code = "// file: a.c\n#include <time.h>\nstruct timeval;\nvoid f(struct time^val *a);\n";
    check(Sure::Certain, &format!("{system}{code}"));
}

/// The places of the project, from the header.
#[test]
fn uses_from_the_system() {
    let files = "
// file: /usr/include/stdio.h
extern int prin^tf(const char *format, ...);
// file: a.c
#include <stdio.h>
void f(void) { [[printf]](\"\"); }
// file: b.c
#include <stdio.h>
void g(void) { [[printf]](\"\"); }
// file: c.c
static void printf(void) { }
void h(void) { printf(); }
";
    let uses = |marked: &str| {
        let files = read(marked);
        let (file, offset) = cursor(&files);
        let found = World::new(&files).uses(&file.path, offset).unwrap();
        let found = found.into_iter().flat_map(|(path, found)| {
            let list = found.list.into_iter();
            list.map(move |one| (path.clone(), one.word))
        });
        assert_eq!(in_order(found), expected(&files), "{marked}");
    };
    uses(files);
    uses(
        &files
            .replace("prin^tf", "printf")
            .replacen("[[printf", "[[pr^intf", 1),
    );
    let code = "// file: a.c\n#include <stat.h>\nlong f(struct stat *a) { return a->[[st_size]]; }\n\
                struct own { long st_size; }; long g(struct own *a) { return a->st_size; }\n";
    uses(&format!("{}{code}", STAT.replace("st_size", "st_^size")));
}

#[test]
fn from_a_header_of_the_system() {
    let files = STDIO.replace(
        "extern int [[printf]](",
        "extern int [[printf]](F^ILE *file, ",
    );
    let files = files
        .replace("[[printf]]", "printf")
        .replace(" FILE;", " [[FILE]];");
    check(
        Sure::Certain,
        &format!("{files}// file: a.c\n#include <stdio.h>\n"),
    );
}

#[test]
fn what_is_shown() {
    let shown = |marked: &str| {
        let files = read(&marked.replace("[[", "").replace("]]", ""));
        let (file, offset) = cursor(&files);
        let found = World::new(&files).hover(&file.path, offset).unwrap();
        assert_eq!((found.sure, found.count), (Sure::Certain, 1), "{found:?}");
        found.shown[0].clone()
    };
    let one = shown(&format!(
        "{STDIO}// file: a.c\n#include <stdio.h>\nvoid f(void) {{ print^f(\"\"); }}\n"
    ));
    assert_eq!(one.code, "extern int printf(const char *format, ...)");
    assert_eq!(one.comment.as_deref(), Some("Writes some text."));
    assert_eq!((&*one.path, one.when), ("/usr/include/stdio.h", None));
    let one = shown(&format!(
        "{STAT}// file: a.c\n#include <stat.h>\nlong f(struct stat *a) {{ return a->st_^size; }}\n"
    ));
    assert_eq!(
        (&*one.code, one.comment.as_deref()),
        ("long st_size", Some("In bytes."))
    );
    assert_eq!(one.inside.as_deref(), Some("struct stat"));
}
