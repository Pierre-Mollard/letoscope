//! Giving another name to a thing.

mod common;

use c_queries::{rename, renamed_text};

use common::{World, cursor, read};

/// The files after the change, one after the other, or why it is refused. `?` marks the places that are not sure.
fn renamed(text: &str, new: &str) -> Result<String, String> {
    let files = read(text);
    let (file, offset) = cursor(&files);
    let world = World::new(&files);
    world.ask(|code| {
        let renaming = rename(code, &file.path, file.code.as_bytes(), offset, new)?;
        let found: Result<Vec<_>, String> = (0..renaming.count())
            .map(|number| renaming.in_file(number, false))
            .collect();
        let found = found?;
        let texts = files.iter().map(|file| {
            let mut own = found.iter().filter(|one| one.path == file.path);
            let own = own.next().cloned().unwrap_or_default();
            let text = renamed_text(&file.code.as_bytes().into(), &own, new);
            let marks: Vec<String> = own
                .unsure
                .iter()
                .map(|word| format!("?{}", word.start))
                .collect();
            format!("{}{}", String::from_utf8(text).unwrap(), marks.concat())
        });
        Ok(texts.collect())
    })
}

fn check(text: &str, new: &str, old: &str) {
    let expected: String = read(text)
        .iter()
        .map(|file| file.code.replace(old, new))
        .collect();
    assert_eq!(renamed(text, new).as_deref(), Ok(&*expected), "{text}");
}

#[test]
fn everywhere() {
    // All the sides of the `#if`s, the macros, and the other files.
    check(
        "// file: a.h
void push(int a);
#define PUSH_TWICE(a) (push(a), push(a))
// file: a.c
#include \"a.h\"
#ifdef FAST
void push(int a) { }
#else
void push(int a) { p^ush(a - 1); }
#endif
// file: b.c
#include \"a.h\"
void b(void) { PUSH_TWICE(1); void (*f)(int) = push; }
",
        "add",
        "push",
    );
    check(
        "// file: a.c\nint f(int count) { return co^unt + 1; }\n",
        "total",
        "count",
    );
    check(
        "// file: a.c\nstruct s { int size; };\nint f(struct s *a) { struct s b = { .size = 1 }; return a->si^ze + b.size; }\n",
        "length",
        "size",
    );
    check(
        "// file: a.c\n#define LIMIT 10\n#ifdef LIM^IT\nint a = LIMIT;\n#endif\n",
        "MOST",
        "LIMIT",
    );
    check(
        "// file: a.c\ntypedef int num^ber;\nnumber a; number f(number b);\n",
        "count",
        "number",
    );
}

/// Another thing with the same name stays as it is.
#[test]
fn nothing_else() {
    let text = "// file: a.c\nint count;\nint f(int count) { return co^unt; }\nint g(void) { return count; }\n";
    assert_eq!(
        renamed(text, "total").unwrap(),
        "int count;\nint f(int total) { return total; }\nint g(void) { return count; }"
    );
    // Another name for the same function.
    let text = "// file: a.c\nvoid run(void) { }\n#define go run\nvoid f(void) { go(); ru^n(); }\n";
    assert_eq!(
        renamed(text, "start").unwrap(),
        "void start(void) { }\n#define go start\nvoid f(void) { go(); start(); }"
    );
    // Nobody knows what `a` is in a macro, when another structure has the same field.
    let code = "#define SIZE(a) ((a)->size)\nint f(struct s *a) { return a->si^ze; }\n";
    let text =
        format!("// file: a.c\nstruct s {{ int size; }};\nstruct t {{ int size; }};\n{code}");
    assert_eq!(
        renamed(&text, "length").unwrap(),
        "struct s { int length; };\nstruct t { int size; };\n#define SIZE(a) ((a)->size)\nint f(struct s *a) { return a->length; }?70"
    );
    let text = format!("// file: a.c\nstruct s {{ int size; }};\n{code}");
    assert_eq!(
        renamed(&text, "length").unwrap(),
        "struct s { int length; };\n#define SIZE(a) ((a)->length)\nint f(struct s *a) { return a->length; }"
    );
    // A macro that makes the name of a structure.
    let text = "// file: a.c\nstruct con^fig { int a; };\n#define KIND config\nstruct KIND b;\n";
    assert_eq!(
        renamed(text, "options").unwrap(),
        "struct options { int a; };\n#define KIND config\nstruct KIND b;?39"
    );
}

#[test]
fn refused() {
    let refuse = |text: &str, new: &str| renamed(text, new).unwrap_err();
    let text = "// file: a.c\nvoid ru^n(void) { }\nvoid f(int go) { run(); }\n";
    assert_eq!(refuse(text, "go"), "`go` is already used: a.c:2");
    assert_eq!(refuse(text, "f"), "`f` already exists: a.c:2");
    assert_eq!(refuse(text, "2a"), "`2a` can't be a name in C");
    assert_eq!(refuse(text, "while"), "`while` can't be a name in C");
    assert_eq!(refuse(text, "run"), "it is already its name");
    // Two functions of a program.
    let text = "// file: a.c\nvoid ru^n(void) { }\n// file: b.c\nvoid go(void) { }\n";
    assert_eq!(refuse(text, "go"), "`go` already exists: b.c:1");
    // A name that a header gives.
    let text =
        "// file: a.h\n#define go 1\n// file: a.c\n#include \"a.h\"\nstatic void ru^n(void) { }\n";
    assert_eq!(refuse(text, "go"), "`go` already exists: a.h:1");
    // A name in two pieces.
    let text = "// file: a.c\nvoid run_all(void) { }\n#define RUN(a) run_##a()\nvoid f(void) { run_a^ll(); RUN(all); }\n";
    assert_eq!(
        refuse(text, "go"),
        "a macro makes `run_all` from another word: a.c:3"
    );
    let text = "// file: /usr/include/stdio.h\nint puts(const char *a);\n// file: a.c\n#include <stdio.h>\nvoid f(void) { pu^ts(\"\"); }\n";
    assert_eq!(refuse(text, "go"), "`puts` is not declared in this project");
    let text = "// file: a.c\n#ifdef CONFIG_^SMP\n#endif\n";
    assert_eq!(refuse(text, "go"), "`CONFIG_SMP` comes from Kconfig");
}

/// The comments change where they are clearly for this thing.
#[test]
fn comments() {
    let text = "\
// file: a.c
/* old_size(): the old_size. */
static int old^_size(void) { return 1; } // `old_size`
int f(void) { return old_size(); /* my_old_size */ }
// file: b.c
/* old_size of another file */
int g;
";
    let expected = text
        .replace("old^_size", "size_of")
        .replace("old_size():", "size_of():")
        .replace("the old_size.", "the size_of.");
    let expected = expected
        .replace("`old_size`", "`size_of`")
        .replace("return old_size()", "return size_of()");
    let expected: String = read(&expected)
        .iter()
        .map(|file| file.code.clone())
        .collect();
    assert_eq!(renamed(text, "size_of"), Ok(expected));
    // A word that can be English. A local name is only in the comments of its function.
    let text = "\
// file: a.c
/* The count. */
int other;
/* Gives a count of things. @count: how many, or count(). */
int f(int cou^nt) { return count; }
";
    let found = renamed(text, "size").unwrap();
    assert!(
        found.contains("/* The count. */")
            && found.contains("Gives a count of things. @size: how many, or size()."),
        "{found}"
    );
    assert!(
        found.contains("int f(int size) { return size; }"),
        "{found}"
    );
    assert!(found.ends_with("?39"), "{found}");
}
