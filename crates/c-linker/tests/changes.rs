//! After a change in one file, everything is the same as after a complete reading.

mod common;

use std::collections::BTreeMap;

use c_linker::{FileContent, FileId, Kept, Project, SavedProject, TextHash, View};
use c_parser::{BuildWhen, Includes, Macros, SearchFolder, SearchPath, Source};
use common::{path, project};

type Files = BTreeMap<String, String>;

/// Everything that the linker says about a project.
fn describe(project: &Project) -> Vec<String> {
    let mut found = Vec::new();
    for id in project.files() {
        let view = View::new(project, id);
        let file = path(project, id);
        let condition = |offset| project.condition_at(id, offset);
        for one in project.file(id).declared() {
            let (name, links) = (project.name(one.name()), view.links_of(one));
            let list = links.list.iter().map(|link| {
                let to = project.declared(link.place).start();
                format!("{}:{to}", path(project, link.place.file))
            });
            let list = list.collect::<Vec<_>>().join(" ");
            let start = one.start();
            found.push(format!(
                "{file}:{start} {:?} {name} when {} -> {:?} {list}",
                one.kind,
                condition(start),
                links.kind
            ));
        }
        for used in project.file(id).uses() {
            let Some(links) = view.links(used) else {
                continue;
            };
            let list = links.list.iter().map(|link| {
                let to = project.declared(link.place).start();
                let file = path(project, link.place.file);
                format!("{file}:{to} when {}", link.condition)
            });
            let list = list.collect::<Vec<_>>().join(" ");
            let (start, name) = (used.start(), project.name(used.name()));
            found.push(format!(
                "{file}:{start} uses {name} {:?} -> {:?} {list}",
                used.kind, links.kind
            ));
        }
        for one in view.include_uses() {
            let mut names: Vec<_> = one.names.iter().map(|&name| project.name(name)).collect();
            names.sort();
            found.push(format!(
                "{file}:{} include {:?} {names:?}",
                one.start, one.usefulness
            ));
        }
    }
    found
}

fn read(files: &Files) -> Project {
    let files = files.iter();
    let files: Vec<_> = files
        .map(|(path, code)| (path.as_str(), code.as_str()))
        .collect();
    project(&files)
}

/// Changes a file, without the files that contain a macro that has changed. `None` when all of them have to be read.
fn change_one(project: &mut Project, files: &mut Files, path: &str, code: &str) -> Option<()> {
    files.insert(path.into(), code.into());
    let changed = project.change(path, &Source::of_file(path, code.as_bytes()))?;
    read_again(project, files, &changed);
    Some(())
}

fn read_again(project: &mut Project, files: &Files, changed: &[FileId]) {
    let contents = changed.iter().map(|&id| {
        let path = project.file(id).path();
        let source = Source::of_file(path, files[path].as_bytes());
        FileContent::read(path, &source, project.macros())
    });
    let contents = contents.collect();
    project.replace(contents);
}

/// Changes a file. Gives the files that were read again, or `None` when all of them have to be.
fn change(project: &mut Project, files: &mut Files, path: &str, code: &str) -> Option<Vec<String>> {
    files.insert(path.into(), code.into());
    let mut changed = project.change(path, &Source::of_file(path, code.as_bytes()))?;
    read_again(project, files, &changed);
    let old: Vec<_> = project.old_files().collect();
    read_again(project, files, &old);
    assert_eq!(project.old_files().len(), 0);
    changed.extend(old);
    changed.sort();
    changed.dedup();
    let paths = changed.iter().map(|&id| project.file(id).path().to_owned());
    Some(paths.collect())
}

fn files() -> Files {
    let files = [
        (
            "queue.h",
            "#ifndef QUEUE_H\n#define QUEUE_H\n#include \"types.h\"\n\
             #define DECLARE(name) int name##_push(int a)\n#define MAX 8\n\
             struct queue { u32 size; };\nDECLARE(queue);\n#endif",
        ),
        ("types.h", "typedef unsigned u32;\n#define PAIR(a, b) a##b"),
        (
            "other.h",
            "#define LOOP(a) for (a = 0; a < 3; a++)\nvoid other(void);",
        ),
        (
            "queue.c",
            "#include \"queue.h\"\nDECLARE(queue) { return a < MAX; }",
        ),
        (
            "main.c",
            "#include \"queue.h\"\nint PAIR(ma, in)(void) { u32 i; queue_push(1); return i; }",
        ),
        (
            "loop.c",
            "#include \"other.h\"\nvoid other(void) { int i; LOOP(i) { helper(i); } }",
        ),
        ("helper.c", "void helper(int count) { count++; }"),
    ];
    let files = files.iter();
    files
        .map(|&(path, code)| (path.into(), code.into()))
        .collect()
}

#[track_caller]
fn check(path: &str, code: &str, expected: &[&str]) {
    let mut files = files();
    let mut project = read(&files);
    describe(&project);
    let changed = change(&mut project, &mut files, path, code).unwrap();
    assert_eq!(changed, expected);
    assert_eq!(describe(&project), describe(&read(&files)));
}

#[test]
fn change_in_a_c_file() {
    let code = "#include \"queue.h\"\nint added(void) { return 1; }\nDECLARE(queue) { added(); }";
    check("queue.c", code, &["queue.c"]);
    check("queue.c", "", &["queue.c"]);
    check(
        "helper.c",
        "static void helper(int a) { new_name(); }",
        &["helper.c"],
    );
}

#[test]
fn change_in_a_header() {
    let code = &files()["queue.h"];
    // Nothing that changes how the other files are read.
    let same = code
        .replace("MAX 8", "MAX 9")
        .replace("u32 size", "u32 count, size");
    check("queue.h", &same, &["queue.h"]);
    // The files that use the macro.
    let macros = code.replace("int name##_push", "void name##_pop");
    check("queue.h", &macros, &["queue.c", "queue.h"]);
}

#[test]
fn new_macro() {
    // It has the name of a parameter.
    let code = "#define count number_of\nvoid other(void);";
    check("other.h", code, &["helper.c", "loop.c", "other.h"]);
}

#[test]
fn change_of_the_includes() {
    let code = files()["queue.h"].replace("#include \"types.h\"\n", "");
    check("queue.h", &code, &["main.c", "queue.h", "types.h"]);
    let code = files()["queue.h"].replace("types.h", "other.h");
    check(
        "queue.h",
        &code,
        &["loop.c", "main.c", "other.h", "queue.h", "types.h"],
    );
    let code = "#include \"other.h\"\nvoid helper(int i) { LOOP(i) { } }";
    check("helper.c", code, &["helper.c"]);
}

#[test]
fn everything_has_to_be_read() {
    let mut files = files();
    let mut project = read(&files);
    assert!(change(&mut project, &mut files, "new.c", "int a;").is_none());
    let code = "#include \"helper.c\"";
    assert!(change(&mut project, &mut files, "main.c", code).is_none());
}

#[test]
fn many_changes() {
    let mut files = files();
    let mut project = read(&files);
    let first = files.clone();
    for path in ["other.h", "queue.h", "types.h", "main.c", "queue.c"] {
        for part in ["", "\n#define helper(a) other()", "\n#undef MAX\nint push;"] {
            let code = format!("{}{part}", first[path]);
            change(&mut project, &mut files, path, &code).unwrap();
            assert_eq!(describe(&project), describe(&read(&files)), "{path} {part}");
        }
    }
}

#[test]
fn change_in_a_template() {
    let template = "#undef HAVE_A\n#define DECLARE(name) int name##_get(void)";
    let files = [
        ("config.h.in", template),
        (
            "a.c",
            "#include \"config.h\"\nDECLARE(one);\nint a = HAVE_A;",
        ),
        ("b.c", "int b = HAVE_A;"),
    ];
    let files = files.iter();
    let mut files: Files = files
        .map(|&(path, code)| (path.into(), code.into()))
        .collect();
    let mut project = read(&files);
    project.add_unused_templates(["sub/version.h.in".to_owned()]);
    for code in [
        &template.replace("_get", "_take"),
        &template.replace("HAVE_A", "HAVE_B"),
        &format!("{template}\n#define HAVE_A @A@"),
        template,
    ] {
        change(&mut project, &mut files, "config.h.in", code).unwrap();
        assert_eq!(describe(&project), describe(&read(&files)), "{code}");
    }
    let code = "#include \"config.h\"\nint b = HAVE_A;";
    change(&mut project, &mut files, "b.c", code).unwrap();
    assert_eq!(describe(&project), describe(&read(&files)));
    // Another file still includes it.
    change(&mut project, &mut files, "b.c", "int b;").unwrap();
    // Now nothing does: it is not read any more.
    assert!(change(&mut project, &mut files, "a.c", "int a;").is_none());
    // This one was not read before.
    let mut project = read(&files);
    project.add_unused_templates(["sub/version.h.in".to_owned()]);
    let code = "#include \"version.h\"";
    assert!(change(&mut project, &mut files, "b.c", code).is_none());
}

#[test]
fn macro_that_glues_and_uses_another_one() {
    let files = [
        ("a.h", "#define BODY { return 1; }"),
        (
            "b.h",
            "#include \"a.h\"\n#define ALL BODY\n#define MAKE(name) int name##_get(void) ALL",
        ),
        ("main.c", "#include \"b.h\"\nMAKE(one)\nint after;"),
    ];
    let files = files.iter();
    let mut files: Files = files
        .map(|&(path, code)| (path.into(), code.into()))
        .collect();
    let mut project = read(&files);
    let changed = change(&mut project, &mut files, "a.h", "#define BODY ;").unwrap();
    assert!(changed.contains(&"main.c".into()));
    assert_eq!(describe(&project), describe(&read(&files)));
}

#[test]
fn macro_with_the_name_of_a_word_of_c() {
    let files = [
        ("a.h", "#define copy const"),
        ("b.h", "#include \"a.h\"\n#define again copy"),
        ("c.h", ""),
        (
            "main.c",
            "#include \"a.h\"\n#include \"c.h\"\nvoid f(void) { copy(1); }",
        ),
        (
            "again.c",
            "#include \"b.h\"\n#include \"c.h\"\nvoid g(void) { again(1); }",
        ),
    ];
    let files = files.iter();
    let mut files: Files = files
        .map(|&(path, code)| (path.into(), code.into()))
        .collect();
    let mut project = read(&files);
    let code = "#define const(a) a = 1; if (a)";
    let changed = change(&mut project, &mut files, "c.h", code).unwrap();
    assert!(changed.contains(&"main.c".into()) && changed.contains(&"again.c".into()));
    assert_eq!(describe(&project), describe(&read(&files)));
}

#[test]
fn macro_in_a_macro_that_glues() {
    // What is in `MAKE` is only read with its arguments.
    let files = [
        ("a.h", "#define BODY { }"),
        (
            "b.h",
            "#include \"a.h\"\n#define MAKE(name) int name##_get(void) BODY",
        ),
        ("c.h", "#include \"b.h\"\n#define ALL MAKE(all) MAKE(one)"),
        ("main.c", "#include \"c.h\"\nALL"),
        ("make.c", "#include \"b.h\"\nMAKE(b)"),
        ("other.c", "#include \"b.h\"\nint other;"),
    ];
    let mut files: Files = files
        .iter()
        .map(|&(path, code)| (path.into(), code.into()))
        .collect();
    let mut project = read(&files);
    let changed = change(&mut project, &mut files, "a.h", "#define BODY ;").unwrap();
    assert_eq!(changed, ["a.h", "b.h", "c.h", "main.c", "make.c"]);
    assert_eq!(describe(&project), describe(&read(&files)));
}

/// Two parts of a project, with their own folders: each one has its `config.h`.
fn parts() -> Files {
    let files = [
        ("one/config.h", "#define NAME(a) one_##a"),
        ("two/config.h", "#define NAME(a) two_##a"),
        (
            "all/shared.h",
            "#include \"config.h\"\n#define DECLARE(a) int NAME(a)(void)\nDECLARE(shared);",
        ),
        (
            "all/plain.h",
            "#define PLAIN(a) int a##_plain(void)\nint plain;",
        ),
        (
            "one/a.c",
            "#include \"shared.h\"\n#include \"plain.h\"\nDECLARE(a) { return 0; }",
        ),
        ("one/b.c", "#include \"shared.h\"\nint NAME(b);"),
        ("two/c.c", "#include \"config.h\"\nint NAME(c);"),
        ("two/d.c", "int d;"),
    ];
    let files = files.iter();
    files
        .map(|&(path, code)| (path.into(), code.into()))
        .collect()
}

/// The build files say in which folders the headers of each file are.
fn read_parts(files: &Files) -> Project {
    let mut macros = Macros::default();
    let mut compiled = Vec::new();
    for (path, code) in files {
        if path.ends_with(".h") {
            macros.add(path, &Source::of_file(path, code.as_bytes()));
            continue;
        }
        let own = path.split('/').next().unwrap();
        let folders = [own, "all"].map(|folder| SearchFolder {
            path: folder.into(),
            when: BuildWhen::Always,
            is_quoted: false,
        });
        let way = SearchPath {
            folders: folders.into(),
            ..SearchPath::default()
        };
        compiled.push((Includes::find(path, code.as_bytes()), vec![way]));
    }
    macros.set_search_paths(compiled);
    let contents = files.iter().map(|(path, code)| {
        FileContent::read(path, &Source::of_file(path, code.as_bytes()), &macros)
    });
    let contents = contents.collect();
    Project::new(macros, contents)
}

#[test]
fn header_that_another_part_includes() {
    let mut files = parts();
    let mut project = read_parts(&files);
    let mut check = |path: &str, code: &str, expected: &[&str]| {
        describe(&project);
        let changed = change(&mut project, &mut files, path, code).unwrap();
        assert_eq!(changed, expected);
        assert_eq!(describe(&project), describe(&read_parts(&files)));
    };
    // It is the same header there: only the file is read again.
    check("two/d.c", "#include \"plain.h\"\nPLAIN(d);", &["two/d.c"]);
    // `config.h` is another one for this file. The header is read again, and those that use its macros.
    let with_shared = "#include \"shared.h\"\nDECLARE(d) { return 1; }";
    let all = ["all/shared.h", "one/a.c", "two/d.c"];
    check("two/d.c", with_shared, &all);
    check("two/d.c", "int d;", &all);
    // From a header, with the ones that have `NAME`.
    let plain = "#include \"shared.h\"\n#define PLAIN(a) int a##_plain(void)\nint plain;";
    check(
        "two/c.c",
        "#include \"plain.h\"\nint NAME(c);",
        &["two/c.c"],
    );
    let all = [
        "all/plain.h",
        "all/shared.h",
        "one/a.c",
        "one/b.c",
        "one/config.h",
        "two/c.c",
        "two/config.h",
    ];
    check("all/plain.h", plain, &all);
}

/// Reads another version of a project, and keeps what can be. Gives the files that were read again.
fn renew(project: Project, files: &Files) -> (Project, Vec<String>) {
    // What is written on the disk gives the same thing.
    let parts = project.save();
    let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    let saved = SavedProject::read(&parts).unwrap();
    let (other, others) = renew_with(files, |macros, texts| saved.keep(macros, texts));
    let (project, again) = renew_with(files, |macros, texts| project.keep(macros, texts));
    assert_eq!(again, others);
    assert_eq!(describe(&project), describe(&other));
    (project, again)
}

fn renew_with(
    files: &Files,
    keep: impl FnOnce(&Macros, Vec<(&str, TextHash)>) -> Kept,
) -> (Project, Vec<String>) {
    let mut macros = Macros::default();
    for (path, code) in files.iter().filter(|(path, _)| !path.ends_with(".c")) {
        macros.add(path, &Source::of_file(path, code.as_bytes()));
    }
    let texts = files.iter();
    let texts = texts.map(|(path, code)| (path.as_str(), TextHash::new(code.as_bytes())));
    let kept = keep(&macros, texts.collect());
    let others = files.iter().filter(|(path, _)| !kept.has(path));
    let contents = others.map(|(path, code)| {
        FileContent::read(path, &Source::of_file(path, code.as_bytes()), &macros)
    });
    let contents: Vec<_> = contents.collect();
    let paths = contents.iter().map(|one| one.path().to_owned()).collect();
    let all = files.keys().map(String::as_str);
    (Project::with_kept(macros, kept, all, contents), paths)
}

#[test]
fn files_that_come_and_go() {
    let first = files();
    let check = |change: &dyn Fn(&mut Files), expected: &[&str]| {
        let mut files = first.clone();
        change(&mut files);
        let (project, again) = renew(read(&first), &files);
        assert_eq!(again, expected);
        assert_eq!(describe(&project), describe(&read(&files)));
        // And back.
        let (project, _) = renew(project, &first);
        assert_eq!(describe(&project), describe(&read(&first)));
    };
    check(&|_| {}, &[]);
    let add = |path: &'static str, code: &'static str| {
        move |files: &mut Files| drop(files.insert(path.into(), code.into()))
    };
    let remove = |path: &'static str| move |files: &mut Files| drop(files.remove(path));
    // In the middle of the others: they all have another number then.
    check(
        &add("i.c", "#include \"queue.h\"\nDECLARE(i) { return 1; }"),
        &["i.c"],
    );
    check(&remove("helper.c"), &[]);
    check(&add("main.c", "int main(void) { return 1; }"), &["main.c"]);
    // A name that a new header changes, for a file that doesn't include it.
    check(
        &add("a.h", "#define helper(a) other()"),
        &["a.h", "helper.c", "loop.c"],
    );
    // An `#include` that leads to another file.
    check(&add("sub/types.h", "typedef long u32;"), &["sub/types.h"]);
    // `DECLARE` is in a header that sees something else now.
    check(&remove("types.h"), &["main.c", "queue.c", "queue.h"]);
    // The same file elsewhere.
    let rename = |files: &mut Files| {
        let code = files.remove("queue.h").unwrap();
        files.insert("lib/queue.h".into(), code);
    };
    check(&rename, &["lib/queue.h", "main.c", "queue.c"]);
}

/// The files that contain a changed macro can wait: once those with a name are read, everything is right about it.
#[test]
fn files_that_wait() {
    let header = "#define DECLARE(name) int name##_push(int a)\n#define EACH(a, b) for (a = b; a; a--)\n\
                  int queue_push(int a);\nint stack_push(int a);\nint size, other;\n";
    let files: [(&str, &str); 5] = [
        ("a.h", header),
        (
            "queue.c",
            "#include \"a.h\"\nDECLARE(queue) { return size; }\n",
        ),
        (
            "stack.c",
            "#include \"a.h\"\nDECLARE(stack) { return other; }\n",
        ),
        (
            "main.c",
            "#include \"a.h\"\nvoid run(void) { int i; EACH(i, size) queue_push(other); }\n",
        ),
        (
            "last.c",
            "#include \"a.h\"\nvoid end(void) { stack_push(1); }\n",
        ),
    ];
    let files = files.map(|(path, code)| (path.to_owned(), code.to_owned()));
    let files = Files::from(files);
    let changes = [
        ("name##_push(int a)", "name##_pop(int a)"),
        ("name##_push(int a)", "name##_push(int a), name##_size"),
        ("for (a = b; a; a--)", "for (a = other; a; a--)"),
        ("#define EACH(a, b)", "#define EACH2(a, b)"),
    ];
    let words = [
        "queue",
        "stack",
        "queue_push",
        "size",
        "other",
        "EACH",
        "DECLARE",
        "run",
    ];
    for (from, to) in changes {
        let code = header.replace(from, to);
        let mut new = files.clone();
        new.insert("a.h".into(), code.clone());
        let expected = describe(&read(&new));
        for word in words {
            let (mut project, mut files) = (read(&files), files.clone());
            change_one(&mut project, &mut files, "a.h", &code).unwrap();
            assert!(project.old_files().len() > 0, "{to}");
            let needed = project.old_files_with(word);
            read_again(&mut project, &files, &needed);
            let about = |all: &[String]| -> Vec<String> {
                let uses = format!(" uses {word} ");
                let all = all.iter().filter(|one| one.contains(&uses));
                all.cloned().collect()
            };
            assert_eq!(about(&describe(&project)), about(&expected), "{word}: {to}");
            // Another change in the meantime, and back.
            let other = code.replace("int size, other;", "int size, other, more;");
            change_one(&mut project, &mut files, "a.h", &other).unwrap();
            let some: Vec<_> = project.old_files().take(1).collect();
            read_again(&mut project, &files, &some);
            change_one(&mut project, &mut files, "a.h", &code).unwrap();
            let rest: Vec<_> = project.old_files().collect();
            read_again(&mut project, &files, &rest);
            assert_eq!(describe(&project), expected, "{word}: {to}");
        }
    }
}

/// A file on the disk can be damaged: nothing crashes, and nothing is outside of its list.
#[test]
fn damaged_bytes() {
    let project = read(&files());
    let parts = project.save();
    let read = |parts: &[Vec<u8>]| {
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        SavedProject::read(&parts)
    };
    assert!(read(&parts).is_some());
    assert!(read(&parts[..2]).is_none());
    for (number, part) in parts.iter().enumerate() {
        for at in 0..part.len() {
            let mut damaged = parts.clone();
            damaged[number].truncate(at);
            assert!(read(&damaged).is_none());
            // Another number can look right, so there is also a hash of each part. It only has to not crash.
            for change in [1, 0x40, 0x80] {
                let mut damaged = parts.clone();
                damaged[number][at] ^= change;
                let Some(saved) = read(&damaged) else {
                    continue;
                };
                renew_with(&files(), |macros, texts| saved.keep(macros, texts));
            }
        }
    }
}
