//! The `#include` that comes with a name: which one, and where.

mod common;

use c_queries::{Proposal, complete};
use common::{World, cursor, read};

/// Some files that already include the headers of a project.
const PROJECT: &str = "\
// file: src/queue.h
struct queue;
void queue_push(struct queue *all);
// file: src/inside.h
struct inside { int a; };
int inside_size(void);
// file: src/all.h
#include \"inside.h\"
void all_of_them(void);
// file: src/main.c
#include \"all.h\"
#include \"queue.h\"
#include \"net/socket.h\"
#include <stdio.h>
#include <sys/stat.h>
int main(void) { return 0; }
// file: src/net/socket.h
struct socket { int id; };
void socket_open(struct socket *one);
// file: src/net/socket.c
#include \"socket.h\"
// file: src/other.c
#include \"queue.h\"
#include <stdint.h>
// file: /usr/include/stdio.h
extern int puts(const char *text);
// file: /usr/include/stdint.h
typedef unsigned char uint8_t;
// file: /usr/include/sys/stat.h
#include <bits/stat.h>
extern int chmod(const char *path, int mode);
// file: /usr/include/bits/stat.h
struct stat { int st_size; };
";

/// What a name is in a file, with the cursor just after it.
fn proposal(path: &str, code: &str) -> Proposal {
    let files = read(&format!("{PROJECT}// file: {path}\n{code}"));
    let (file, offset) = cursor(&files);
    let world = World::new(&files);
    let text = file.code.as_bytes();
    let found = world.ask(|code| complete(code, &file.path, text, offset));
    let found = found.unwrap();
    let word = &file.code[found.word];
    let mut list = found.list.into_iter();
    list.find(|one| one.name.starts_with(word)).unwrap()
}

/// The text of the file once the name is accepted.
#[track_caller]
fn check(path: &str, code: &str, expected: &str) {
    let found = proposal(path, code);
    let mut text = code.replace('^', "");
    if let Some(added) = found.include {
        assert!(found.is_missing);
        assert!(added.at == 0 || text.as_bytes()[added.at - 1] == b'\n');
        text.insert_str(added.at, &added.text);
    }
    assert_eq!(text, expected);
}

const USE: &str = "int f(void) { queue_push^";

#[test]
fn after_the_ones_that_look_like_it() {
    let before = "#include \"all.h\"\n#include <stdio.h>\n\n";
    check(
        "src/a.c",
        &format!("{before}{USE}"),
        "#include \"all.h\"\n#include \"queue.h\"\n#include <stdio.h>\n\nint f(void) { queue_push",
    );
    check(
        "src/a.c",
        "#include \"all.h\"\n#include <stdio.h>\n\nint f(void) { chmod^",
        "#include \"all.h\"\n#include <stdio.h>\n#include <sys/stat.h>\n\nint f(void) { chmod",
    );
    // The same folder first.
    check(
        "src/a.c",
        "#include \"net/other.h\"\n#include \"all.h\"\n\nint f(void) { socket_open^",
        "#include \"net/other.h\"\n#include \"net/socket.h\"\n#include \"all.h\"\n\nint f(void) { socket_open",
    );
    // A comment that goes on, and the ends of line of Windows.
    check(
        "src/a.c",
        "#include \"all.h\" /* For\r\n all. */\r\nint f(void) { queue_push^",
        "#include \"all.h\" /* For\r\n all. */\r\n#include \"queue.h\"\r\nint f(void) { queue_push",
    );
}

#[test]
fn between_the_sides() {
    // Only one that is always there with the cursor.
    let code = "#define CORE /* Of it. */\n\n#include \"all.h\"\n\n#if A\n#include \"some.h\"\n#endif\n\n#define B 1\n\n";
    let expected = code.replace("\"all.h\"\n", "\"all.h\"\n#include \"queue.h\"\n");
    check(
        "src/a.c",
        &format!("{code}{USE}"),
        &format!("{expected}int f(void) {{ queue_push"),
    );
    let code = "#include \"all.h\"\n\n#if A\n#include \"some.h\"\n#define B 1\n\n";
    let expected = code.replace("\"some.h\"\n", "\"some.h\"\n#include \"queue.h\"\n");
    check(
        "src/a.c",
        &format!("{code}{USE}; }}\n#endif\n"),
        &format!("{expected}int f(void) {{ queue_push; }}\n#endif\n"),
    );
    // The guard of a header.
    check(
        "src/b.h",
        "#ifndef B_H\n#define B_H\n#include \"all.h\"\nstruct socket^ *a;\n#endif\n",
        "#ifndef B_H\n#define B_H\n#include \"all.h\"\n#include \"net/socket.h\"\nstruct socket *a;\n#endif\n",
    );
}

#[test]
fn first_one_of_a_file() {
    let end = "int f(void) { queue_push";
    let check = |code: &str, expected: &str| {
        check(
            "src/a.c",
            &format!("{code}{end}^"),
            &format!("{expected}{end}"),
        );
    };
    check("", "#include \"queue.h\"\n\n");
    // The licence, and the comment of a function.
    check(
        "// A.\n// B.\n\n",
        "// A.\n// B.\n\n#include \"queue.h\"\n\n",
    );
    check("/* A. */\n", "#include \"queue.h\"\n\n/* A. */\n");
    // It can change what the headers do.
    check(
        "/* A. */\n\n#define _GNU_SOURCE\n\n",
        "/* A. */\n\n#define _GNU_SOURCE\n\n#include \"queue.h\"\n\n",
    );
    let found = proposal(
        "src/a.c",
        "// A.\n\n#if A\nint f(void) { queue_push^; }\n#endif\n",
    );
    assert_eq!(found.include.unwrap().at, "// A.\n".len());
    check(
        "#if A\n#include \"some.h\"\n#endif\n",
        "#if A\n#include \"some.h\"\n#endif\n\n#include \"queue.h\"\n\n",
    );
}

#[test]
fn word_at_the_start_of_the_file() {
    // The two changes would be at the same place.
    let found = proposal("src/a.c", "uint8_t^");
    assert!(found.is_missing && found.include.is_none());
}

#[test]
fn which_header() {
    let added = |path: &str, code: &str| proposal(path, code).include.map(|one| one.path);
    let in_code = |name: &str| {
        let code = format!("#include \"other.h\"\nint f(void) {{ {name}^");
        added("src/a.c", &code)
    };
    assert_eq!(in_code("puts").as_deref(), Some("stdio.h"));
    assert_eq!(in_code("uint8_t").as_deref(), Some("stdint.h"));
    // Only the other headers include these ones.
    assert_eq!(in_code("struct stat").as_deref(), Some("sys/stat.h"));
    assert_eq!(in_code("inside_size").as_deref(), Some("all.h"));
    // The one of the file itself.
    let own = added("src/inside.c", "\nint f(void) { inside_size^");
    assert_eq!(own.as_deref(), Some("inside.h"));
    // It is already there: the project doesn't know it yet.
    let files = read(&format!("{PROJECT}// file: src/a.c\nint a;\n"));
    let world = World::new(&files);
    let text = b"#include \"queue.h\"\nint f(void) { queue_pus";
    let found = world.ask(|code| complete(code, "src/a.c", text, text.len()));
    let first = found.unwrap().list.remove(0);
    assert_eq!((&*first.name, first.is_missing), ("queue_push", false));
    assert!(first.include.is_none());
}

/// In doubt, only the name is inserted.
#[test]
fn no_clear_header() {
    let ask = |more: &str, code: &str| {
        let files = read(&format!("{more}// file: src/a.c\n{code}"));
        let (file, offset) = cursor(&files);
        let world = World::new(&files);
        let text = file.code.as_bytes();
        let found = world.ask(|code| complete(code, "src/a.c", text, offset));
        let first = found.unwrap().list.remove(0);
        assert!(first.is_missing, "{first:?}");
        first.include.map(|one| one.path)
    };
    let two = "// file: src/one.h\nint size_of_it(void);\n// file: src/two.h\nint size_of_it(void);\n\
               // file: src/b.c\n#include \"one.h\"\n// file: src/c.c\n#include \"two.h\"\n";
    assert_eq!(ask(two, "\nint f(void) { size_of^"), None);
    // One of them includes the other: they are for the same thing.
    let both = two.replace(
        "// file: src/two.h\n",
        "// file: src/two.h\n#include \"one.h\"\n",
    );
    assert!(ask(&both, "\nint f(void) { size_of^").is_some());
    // From another folder, `"far.h"` leads nowhere.
    let far =
        "// file: src/far/far.h\nint far_size(void);\n// file: src/far/b.c\n#include \"far.h\"\n";
    assert_eq!(ask(far, "\nint f(void) { far_si^"), None);
    // Only the files around it have its folder.
    let family =
        "// file: far/all/far.h\nint far_size(void);\n// file: far/one/b.c\n#include \"far.h\"\n";
    assert_eq!(ask(family, "\nint f(void) { far_si^"), None);
    let everyone = format!("{family}// file: tools/c.c\n#include \"far.h\"\n");
    let added = ask(&everyone, "\nint f(void) { far_si^");
    assert_eq!(added.as_deref(), Some("far.h"));
    // The header needs this file.
    let around = "// file: src/one.h\n#include \"a.c\"\nint one_size(void);\n// file: src/b.c\n#include \"one.h\"\n";
    assert_eq!(ask(around, "\nint f(void) { one_si^"), None);
    // `#if`: the macro is tested because it can be missing.
    let macros = "// file: src/one.h\n#define ONE_SIZE 1\n// file: src/b.c\n#include \"one.h\"\nint b = ONE_SIZE;\n";
    assert!(ask(macros, "\nint a = ONE_SI^").is_some());
}
