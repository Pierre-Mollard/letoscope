//! What a file declares, and the search of a name.

use c_linker::{FileContent, Project};
use c_parser::{Macros, Source};
use c_queries::{Code, Symbol, outline, search};

fn project(files: &[(&str, &str)]) -> Project {
    let mut macros = Macros::default();
    for (path, code) in files.iter().filter(|(path, _)| path.ends_with(".h")) {
        macros.add(path, &Source::of_file(path, code.as_bytes()));
    }
    let contents = files.iter().map(|(path, code)| {
        FileContent::read(path, &Source::of_file(path, code.as_bytes()), &macros)
    });
    let contents = contents.collect();
    Project::new(macros, contents)
}

/// `Struct node { Field next }`, one line for each symbol outside the others.
fn show(symbols: &[Symbol]) -> Vec<String> {
    let one = |one: &Symbol| {
        let mut shown = format!("{:?} {}", one.kind, one.name);
        if one.is_declaration {
            shown += " (declared)";
        }
        if let Some(when) = &one.when {
            shown += &format!(" when {when}");
        }
        if !one.inside.is_empty() {
            shown += &format!(" {{ {} }}", show(&one.inside).join(", "));
        }
        shown
    };
    symbols.iter().map(one).collect()
}

fn outline_of(text: &str) -> Vec<String> {
    let project = project(&[("a.h", text)]);
    let read = |_: &str| Some(text.as_bytes().into());
    let code = Code {
        project: &project,
        system: None,
        read: &read,
        build: None,
        cache: None,
    };
    let found = outline(&code, "a.h").unwrap();
    check_places(&found, text);
    show(&found)
}

/// The place of the name is right, and what contains a symbol contains its place.
fn check_places(symbols: &[Symbol], text: &str) {
    for one in symbols {
        assert!(one.range.start <= one.word.start && one.word.end <= one.range.end);
        let word = &text[one.word.clone()];
        // A macro can write the whole name.
        let is_made = text.contains(&format!("#define {word}("));
        assert!(
            one.name.contains(word) || is_made,
            "{word} for {}",
            one.name
        );
        check_places(&one.inside, text);
    }
}

#[test]
fn everything_in_a_file() {
    let text = "#define MAX 8
#define EACH(a) for (a = 0; a < MAX; a++)
typedef unsigned u32;
struct node { struct node *next; union { u32 id; char *name; }; struct { int x, y; } at; };
struct other;
enum color { RED, GREEN = 4 };
extern int count;
void push(int a);
static inline int first(void) {
#define LOCAL 1
    int hidden;
    return LOCAL;
}
";
    let expected = [
        "Macro MAX",
        "Macro EACH",
        "Typedef u32",
        "Struct node { Field next, Field id, Field name, Field at { Field x, Field y } }",
        "Struct other (declared)",
        "Enum color { EnumValue RED, EnumValue GREEN }",
        "Variable count (declared)",
        "Function push (declared)",
        "Function first { Macro LOCAL }",
    ];
    assert_eq!(outline_of(text), expected);
}

#[test]
fn types_without_a_name() {
    let text = "typedef struct { int a; } one_t;
typedef struct two { int b; } two_t;
typedef enum { RED, GREEN } color_t;
enum { ALONE };
struct { int c; } three;
";
    let expected = [
        "Typedef one_t { Field a }",
        "Struct two { Field b }",
        "Typedef two_t",
        "Typedef color_t { EnumValue RED, EnumValue GREEN }",
        "EnumValue ALONE",
        "Variable three { Field c }",
    ];
    assert_eq!(outline_of(text), expected);
}

/// The guard of the header is not a condition, and the one of a structure is not repeated for its fields.
#[test]
fn conditions() {
    let text = "#ifndef A_H
#define A_H
int always;
#ifdef SMP
struct node { int a;
#ifdef DEBUG
int b;
#endif
};
void run(int a);
#else
#define run(a) a
#endif
#endif
";
    let expected = [
        "Macro A_H",
        "Variable always",
        "Struct node when defined(SMP) { Field a, Field b when defined(SMP) && defined(DEBUG) }",
        "Function run (declared) when defined(SMP)",
        "Macro run when !defined(SMP)",
    ];
    assert_eq!(outline_of(text), expected);
}

/// A macro can make a name, or several things at the same place.
#[test]
fn names_that_a_macro_makes() {
    let text = "#define CALL(name) int sys_##name(void)
#define LIST(name) struct name##_list { int first; }; extern struct name##_list name
CALL(read);
LIST(all);
";
    let found = outline_of(text);
    assert_eq!(found[2], "Function sys_read (declared)");
    assert!(
        found[3..].iter().any(|one| one.contains("Struct all_list")),
        "{found:?}"
    );
    assert!(
        found.contains(&"Variable all (declared)".into()),
        "{found:?}"
    );
}

fn found(files: &[(&str, &str)], typed: &str) -> Vec<String> {
    let project = project(files);
    let code = Code {
        project: &project,
        system: None,
        read: &|path| {
            let mut files = files.iter();
            let (_, code) = files.find(|(own, _)| *own == path)?;
            Some(code.as_bytes().into())
        },
        build: None,
        cache: None,
    };
    let search = search(&code, typed);
    let parts = (0..search.parts()).map(|part| search.in_part(part, 5));
    let found = search.best(parts, 5).into_iter().map(|one| {
        let when = one
            .when
            .map_or_else(String::new, |when| format!(" when {when}"));
        let inside = one
            .inside
            .map_or_else(String::new, |inside| format!(" in {inside}"));
        format!("{} {}{inside}{when}", one.name, one.path)
    });
    found.collect()
}

#[test]
fn search_of_a_name() {
    let files = [
        (
            "a.h",
            "void mutex_lock(int a);\nint mutex_lock_io(int a);\n#define mutex 1\n",
        ),
        (
            "a.c",
            "void mutex_lock(int a) { int mutex_local; used(a); }\n",
        ),
        (
            "b.c",
            "#ifdef SMP\nint mutex_lock_io(int a) { }\n#else\nint mutex_lock_io(int a) { }\n#endif\n",
        ),
    ];
    // The definitions, and not the prototypes. The local names and those that are only used are not there.
    let io = [
        "mutex_lock_io b.c when defined(SMP)",
        "mutex_lock_io b.c when !defined(SMP)",
    ];
    assert_eq!(found(&files, "mli"), io);
    assert_eq!(found(&files, "mutex_l"), ["mutex_lock a.c", io[0], io[1]]);
    // The whole name comes first, even for a macro.
    assert_eq!(found(&files, "mutex")[0], "mutex a.h");
    assert!(found(&files, "used").is_empty());
    assert!(found(&files, " ").is_empty());
    assert_eq!(found(&files, "m").len(), 4);
    // Without a definition, where it is declared.
    assert_eq!(
        found(&files[..1], "mutex_lock"),
        ["mutex_lock a.h", "mutex_lock_io a.h"]
    );
}

/// Those that share a name with something else come after it.
#[test]
fn search_of_a_field() {
    let files = [
        (
            "a.h",
            "struct queue {\n\tint high_mark;\n#ifdef SMP\n\tint owner;\n#endif\n};\nvoid owner(void);\n",
        ),
        ("b.h", "typedef struct { int low_mark; } level;\n"),
    ];
    assert_eq!(found(&files, "high_m"), ["high_mark a.h in struct queue"]);
    assert_eq!(found(&files, "low_mark"), ["low_mark b.h in level"]);
    let owners = ["owner a.h", "owner a.h in struct queue when defined(SMP)"];
    assert_eq!(found(&files, "owner"), owners);
}

#[test]
fn types_in_the_outline() {
    let text = "static inline const char *name(struct a *one, int two) { return one->b; }\n\
                int first = 1, *second, third[4];\nstatic void (*run)(int);\n\
                typedef unsigned long word_t;\ntypedef struct { int b : 3; char c[2]; } a_t;\n\
                #define MAX(a, b) ((a) > (b))\n#define SIZE 4\nenum e { RED = 4, BLUE };\n\
                int packed __attribute__((aligned(8))) = 3;\n";
    let project = project(&[("a.h", text)]);
    let code = Code {
        project: &project,
        system: None,
        read: &|_| Some(text.as_bytes().into()),
        build: None,
        cache: None,
    };
    fn add(all: &[Symbol], found: &mut Vec<String>) {
        for one in all {
            let detail = one.detail.as_deref().unwrap_or("-");
            found.push(format!("{}: {detail}", one.name));
            add(&one.inside, found);
        }
    }
    let mut found = Vec::new();
    add(&outline(&code, "a.h").unwrap(), &mut found);
    let expected = [
        "name: const char *(struct a *one, int two)",
        "first: int",
        "second: int *",
        "third: int [4]",
        "run: void (*)(int)",
        "word_t: unsigned long",
        "a_t: struct {...}",
        "b: int",
        "c: char [2]",
        "MAX: (a, b)",
        "SIZE: -",
        "e: -",
        "RED: = 4",
        "BLUE: -",
        "packed: int",
    ];
    assert_eq!(found, expected);
}
