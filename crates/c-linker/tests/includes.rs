//! What each `#include` is good for.

mod common;

use c_linker::{Usefulness, View};
use common::{path, project};

/// What the `#include`s of the first file are good for, such as `Used push`.
#[track_caller]
fn check(files: &[(&str, &str)], expected: &[&str]) {
    let project = project(files);
    let file = project.find_file(files[0].0).unwrap();
    let found = View::new(&project, file).include_uses();
    let found = found.iter().map(|one| {
        let names = one.names.iter().map(|&name| project.name(name));
        let mut names: Vec<_> = names.collect();
        names.sort();
        let mut text = format!("{:?}", one.usefulness);
        if !names.is_empty() {
            text += &format!(" {}", names.join(" "));
        }
        let lines = one.if_stays.iter();
        let lines: Vec<_> = lines
            .map(|&start| (files[0].1[..start].matches('\n').count() + 1).to_string())
            .collect();
        if !lines.is_empty() {
            text += &format!(" if line {} stays", lines.join(" and "));
        }
        if one.usefulness != Usefulness::Used
            && let Some(&from) = one.from.first()
        {
            text += &format!(", {}", path(&project, from));
        }
        text
    });
    let found: Vec<_> = found.collect();
    assert_eq!(found, expected);
}

const QUEUE: (&str, &str) = ("queue.h", "struct queue { int size; };\nvoid push(int a);");
const LIST: (&str, &str) = ("list.h", "struct list { int first; };\nvoid add(int a);");

#[test]
fn used_or_useless() {
    let code = "#include \"queue.h\"\n#include \"list.h\"\n#include <stdio.h>\n\
                void f(void) { push(1); }";
    let expected = ["Used push", "Useless", "Outside"];
    check(&[("main.c", code), QUEUE, LIST], &expected);
}

#[test]
fn for_what_it_includes() {
    let all = (
        "all.h",
        "#include \"queue.h\"\n#include \"list.h\"\nint all;",
    );
    let code = "#include \"all.h\"\nvoid f(void) { push(1); }";
    let expected = ["ForItsIncludes push, queue.h"];
    check(&[("main.c", code), all, QUEUE, LIST], &expected);
    // The file already includes what it uses.
    let code = "#include \"all.h\"\n#include \"queue.h\"\nvoid f(void) { push(1); }";
    let expected = ["Useless", "Used push"];
    check(&[("main.c", code), all, QUEUE, LIST], &expected);
}

#[test]
fn for_the_files_that_include_it() {
    let main = ("main.c", "#include \"all.h\"\nvoid f(void) { push(1); }");
    let all = (
        "all.h",
        "#include \"queue.h\"\n#include \"list.h\"\nint all;",
    );
    let expected = ["ForOthers push, main.c", "Useless"];
    check(&[all, main, QUEUE, LIST], &expected);
    // Another header that includes this one doesn't give anything new.
    let all = (
        "all.h",
        "#ifndef ALL_H\n#define ALL_H\n#include \"queue.h\"\n#include \"back.h\"\n#endif",
    );
    let back = ("back.h", "#include \"all.h\"\nint back;");
    check(
        &[all, main, QUEUE, back],
        &["ForOthers push, main.c", "Useless"],
    );
}

#[test]
fn header_of_a_file() {
    let code = "#include \"queue.h\"\nvoid push(int a) { }";
    check(&[("queue.c", code), QUEUE], &["Used push"]);
}

#[test]
fn field_and_named_structure() {
    // The structure isn't named, but its field needs the header.
    let get = ("get.h", "struct queue;\nstruct queue *get(void);");
    let code = "#include \"get.h\"\n#include \"queue.h\"\nint f(void) { return get()->size; }";
    check(&[("main.c", code), get, QUEUE], &["Used get", "Used size"]);
    // With two structures that have it, nothing says which one it is.
    let file = ("file.h", "struct file { long size; };");
    let code = "#include \"get.h\"\n#include \"queue.h\"\n#include \"file.h\"\n\
                int f(void) { return get()->size; }";
    let expected = ["Used get", "CantTell size", "CantTell size"];
    check(&[("main.c", code), get, QUEUE, file], &expected);
    // `struct queue;` doesn't need a header.
    let code = "#include \"get.h\"\nvoid f(struct queue *q) { }";
    check(&[("main.c", code), get], &["Useless"]);
}

#[test]
fn part_of_the_code() {
    let table = ("table.inc", "1, 2, 3");
    let code = "int table[] = {\n#include \"table.inc\"\n};";
    check(&[("main.c", code), table], &["Used"]);
}

#[test]
fn macro_given_to_a_header() {
    let list = ("names.h", "ITEM(a)\nITEM(b)");
    let code = "#define ITEM(name) int name;\n#include \"names.h\"\n";
    check(&[("main.c", code), list], &["Used ITEM"]);
}

#[test]
fn needed_by_another_header() {
    // `list.h` uses `count_t` without including what defines it.
    let types = ("types.h", "typedef int count_t;");
    let list = ("list.h", "void add(count_t a);");
    let code = "#include \"types.h\"\n#include \"list.h\"\nvoid f(void) { add(1); }";
    let expected = ["Used count_t", "Used add"];
    check(&[("main.c", code), types, list], &expected);
}

#[test]
fn can_change_the_system() {
    let macros = ("macros.h", "#define _GNU_SOURCE");
    let code = "#include \"macros.h\"\n#include <stdio.h>\nint a;";
    check(&[("main.c", code), macros], &["CantTell", "Outside"]);
}

#[test]
fn headers_that_act_without_a_name() {
    let main = |code| ("main.c", code);
    let used = ("used.h", "struct a { int first; };\nvoid use(struct a *);");
    let start = ("start.h", "#pragma pack(push, 1)");
    let end = ("end.h", "#pragma pack(pop)");
    let code = "#include \"start.h\"\n#include \"used.h\"\n#include \"end.h\"\n\
                void f(void) { use(0); }";
    let expected = ["CantTell", "Used use", "CantTell"];
    check(&[main(code), start, used, end], &expected);
    // These ones change nothing outside.
    let code = "#include \"own.h\"\n#include \"used.h\"\nvoid f(void) { use(0); }";
    let own = "#pragma once\n#pragma pack(push, 1)\nstruct own { int b; };\n#pragma pack(pop)";
    check(
        &[main(code), ("own.h", own), used],
        &["Useless", "Used use"],
    );
    // It removes a macro that the file uses, or not.
    for (name, expected) in [("use", "CantTell"), ("other", "Useless")] {
        let own = format!("#undef {name}");
        check(
            &[main(code), ("own.h", &own), used],
            &[expected, "Used use"],
        );
    }
}

#[test]
fn value_given_before_a_default_one() {
    let conf = ("conf.h", "#define SIZE 128\n#define OTHER 1");
    let lib = (
        "lib.h",
        "#ifndef SIZE\n#define SIZE 64\n#endif\nstruct all { int list[SIZE]; };",
    );
    let code = "#include \"conf.h\"\n#include \"lib.h\"\nstruct all all;";
    let expected = ["Used SIZE", "Used all"];
    check(&[("main.c", code), conf, lib], &expected);
    // The same value.
    let conf = ("conf.h", "#define SIZE  64 // the default one");
    let expected = ["Useless", "Used all"];
    check(&[("main.c", code), conf, lib], &expected);
}

#[test]
fn macro_defined_before_or_after() {
    let list = ("list.h", "int list[NAME];");
    let code = "#define NAME a\n#include \"list.h\"";
    check(&[("main.c", code), list], &["Used NAME"]);
    let code = "#include \"list.h\"\n#define NAME a";
    check(&[("main.c", code), list], &["Useless"]);
}

#[test]
fn only_one_has_to_stay() {
    let guarded = "#pragma once\nvoid push(int a);";
    let code = "#include \"queue.h\"\n#include \"list.h\"\n#include \"queue.h\"\n\
                void f(void) { push(1); }";
    let expected = ["Used push", "Useless", "Useless if line 1 stays"];
    check(&[("main.c", code), ("queue.h", guarded), LIST], &expected);
    // Without a protection, the second one does something.
    let expected = ["Used push", "Useless", "Used push"];
    check(&[("main.c", code), QUEUE, LIST], &expected);
    // Both give `queue.h`, and the file uses nothing else.
    let one = ("one.h", "#include \"queue.h\"\nint one;");
    let two = ("two.h", "#include \"queue.h\"\nint two;");
    let code = "#include \"one.h\"\n#include \"two.h\"\nvoid f(void) { push(1); }";
    let expected = ["Useless if line 2 stays", "Useless if line 1 stays"];
    check(
        &[("main.c", code), one, two, ("queue.h", guarded)],
        &expected,
    );
}

/// `a.h` gives both macros, and each of the others only one.
#[test]
fn several_have_to_stay() {
    let code = "#include \"a.h\"\n#include \"b.h\"\n#include \"c.h\"\nint v = X + Y;";
    let files = [
        ("main.c", code),
        ("a.h", "#include \"x.h\"\n#include \"y.h\""),
        ("b.h", "#include \"x.h\""),
        ("c.h", "#include \"y.h\""),
        ("x.h", "#pragma once\n#define X 1"),
        ("y.h", "#pragma once\n#define Y 2"),
    ];
    let expected = [
        "Useless if line 2 and 3 stays",
        "Useless if line 1 stays",
        "Useless if line 1 stays",
    ];
    // The answer doesn't depend on the order of a hash table.
    for _ in 0..20 {
        check(&files, &expected);
    }
}

#[test]
fn content_needed_without_its_name() {
    let announced = (
        "a.h",
        "struct s;\nextern struct s *p;\nvoid use(struct s *);",
    );
    let content = ("b.h", "struct s { int first; };");
    let code = "#include \"a.h\"\n#include \"b.h\"\nint size = sizeof(*p);";
    let expected = ["Used p", "CantTell"];
    check(&[("main.c", code), announced, content], &expected);
    let code = "#include \"a.h\"\n#include \"b.h\"\nvoid f(void) { use(0); }";
    let expected = ["Used use", "Useless"];
    check(&[("main.c", code), announced, content], &expected);
}

#[test]
fn kept_by_a_comment() {
    let code = "#include \"queue.h\" // IWYU pragma: keep\n#include \"list.h\"\nint a;";
    check(&[("main.c", code), QUEUE, LIST], &["Kept", "Useless"]);
    let code = "#include \"queue.h\" // IWYU pragma: keep\nvoid f(void) { push(1); }";
    check(&[("main.c", code), QUEUE], &["Used push"]);
    let code = "#include \"queue.h\"\n#include \"queue.h\" /* IWYU pragma: export */\nint a;";
    let queue = ("queue.h", "#pragma once\nvoid push(int a);");
    check(&[("main.c", code), queue], &["Useless", "Kept"]);
}

#[test]
fn files_in_other_languages() {
    let files = [
        ("start.h", "#include \"queue.h\"\nint start;"),
        QUEUE,
        ("main.c", "#include \"start.h\"\nint a = start;"),
    ];
    let answer = |project: &c_linker::Project| {
        let file = project.find_file("start.h").unwrap();
        View::new(project, file).include_uses()[0].usefulness
    };
    let mut project = project(&files);
    assert_eq!(answer(&project), Usefulness::Useless);
    let code = b".globl start\n#include \"start.h\"\n";
    project.add_others([c_parser::Includes::find("start.S", code)]);
    assert_eq!(answer(&project), Usefulness::CantTell);
}

#[test]
fn header_that_can_be_another_one() {
    let code = "#include \"config.h\"\nint a = CONFIG_A;\nint b = CONFIG_B;";
    let stub = ("core/test_apps/config.h", "#define CONFIG_A 1");
    check(&[("net/main.c", code), stub], &["CantTell CONFIG_A"]);
    // Next to the file, it is this one.
    let own = ("net/config.h", "#define CONFIG_C 1");
    check(&[("net/main.c", code), stub, own], &["Useless"]);
}

/// In Linux, `<crypto/hash.h>` is `include/crypto/hash.h`, also for the files of `crypto`, that has its own `hash.h`.
#[test]
fn folder_where_a_path_starts() {
    let files = [
        (
            "crypto/shash.c",
            "#include \"hash.h\"\nvoid f(void) { hash_all(); }\n",
        ),
        ("crypto/hash.h", "#include <crypto/internal/hash.h>\n"),
        (
            "include/crypto/internal/hash.h",
            "#include <crypto/hash.h>\n",
        ),
        ("include/crypto/hash.h", "void hash_all(void);\n"),
    ];
    let project = project(&files);
    let file = |path: &str| project.find_file(path).unwrap();
    assert!(project.sees(file("crypto/shash.c"), file("include/crypto/hash.h")));
}
