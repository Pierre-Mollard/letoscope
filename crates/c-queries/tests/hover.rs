//! What is shown about a name.

mod common;

use c_queries::{Hover, Sure};

use common::{World, cursor, read};

fn ask(marked: &str) -> Option<Hover> {
    let files = read(marked);
    let (file, offset) = cursor(&files);
    World::new(&files).hover(&file.path, offset)
}

/// The code of the only thing that is shown.
fn code(marked: &str) -> String {
    let found = ask(marked).unwrap_or_else(|| panic!("nothing for {marked}"));
    assert_eq!((found.shown.len(), found.count), (1, 1), "{found:?}");
    found.shown[0].code.clone()
}

const QUEUE: &str = "
// file: queue.h
/* Adds a number.
 * It is never full. */
void push(int a);
// file: queue.c
#include \"queue.h\"

static int size;

void
push(int a) /* here */
{
    size++;
}
";

#[test]
fn function() {
    let call = "// file: main.c\n#include \"queue.h\"\nint main(void) { p^ush(1); }";
    let found = ask(&format!("{QUEUE}{call}")).unwrap();
    assert_eq!((found.name.as_str(), found.sure), ("push", Sure::Certain));
    let shown = &found.shown[0];
    assert_eq!((shown.path.as_str(), shown.start), ("queue.c", 43));
    assert_eq!(shown.code, "void\npush(int a) /* here */");
    // It is written in the header.
    let comment = "Adds a number.\nIt is never full.";
    assert_eq!(shown.comment.as_deref(), Some(comment));
    assert_eq!(shown.when, None);
    // The same from its definition, and from its declaration.
    for at in ["push(int a);", "push(int a) /*"] {
        let files = QUEUE.replace(at, &format!("p^{}", &at[1..]));
        let mut same = ask(&files).unwrap();
        same.word = found.word.clone();
        // Nothing gives it to its own file.
        assert_eq!(same.include.take(), None);
        same.include = found.include.clone();
        assert_eq!(same, found);
    }
}

#[test]
fn code_of_each_kind() {
    let with = |header: &str, use_: &str| {
        code(&format!(
            "// file: a.h\n{header}\n// file: a.c\n#include \"a.h\"\n{use_}\n"
        ))
    };
    let types =
        "enum color { RED = 1 + 2, BLUE };\n\tstruct a {\n\t\tint b;\n\t};\ntypedef struct a *a_t;";
    assert_eq!(with(types, "int b = R^ED;"), "enum color { RED = 1 + 2 }");
    assert_eq!(with(types, "int b = BLU^E;"), "enum color { BLUE }");
    assert_eq!(
        with(types, "enum co^lor b;"),
        "enum color { RED = 1 + 2, BLUE };"
    );
    assert_eq!(with(types, "struct ^a b;"), "struct a {\n\tint b;\n};");
    assert_eq!(with(types, "a_^t b;"), "typedef struct a *a_t;");
    let macros = "#define MAX(a, b) \\\n    ((a) > (b) ? (a) : (b))";
    assert_eq!(with(macros, "int b = M^AX(1, 2);"), macros[..].to_owned());
    let variables = "extern int one;\nstatic const int two[] = {\n    1,\n};\nint three = 3;";
    assert_eq!(with(variables, "int b = t^wo;"), "static const int two[]");
    assert_eq!(with(variables, "int b = thr^ee;"), "int three = 3;");
    // The parameters of an old function have their types.
    assert_eq!(
        code("// file: a.c\nint ^f(a) int a; { return a; }"),
        "int f(a) int a;"
    );
    let long = format!("struct a {{\n{}}};", "    int b;\n".repeat(100));
    let shown = with(&long, "struct ^a b;");
    assert_eq!(shown.lines().count(), 24);
    assert!(shown.ends_with("... 79 more lines\n};"), "{shown}");
}

#[test]
fn local_names() {
    let with = |inside: &str| {
        code(&format!(
            "// file: a.c\nvoid f(char *b, int (*a)(int)) {{ {inside} }}"
        ))
    };
    assert_eq!(with("^b;"), "char *b");
    assert_eq!(with("^a(1);"), "int (*a)(int)");
    assert_eq!(with("int *c = 0, d[3]; ^d;"), "int *c = 0, d[3]");
    assert_eq!(with("const char *(*c)[2]; ^c;"), "const char *(*c)[2]");
    assert_eq!(with("for (int i = 0; ^i < 3; i++) ;"), "int i = 0");
    assert_eq!(with("int c[] = {\n1, 2 }; ^c;"), "int c[]");
    assert_eq!(with("goto o^ut; out: ;"), "out:");
    assert_eq!(
        code("// file: a.c\n#define TWICE(a) ((^a) + (a))\n"),
        "#define TWICE(a) ((a) + (a))"
    );
}

#[test]
fn each_build() {
    let files = "
// file: a.c
#ifdef FAST
/* Quick. */
static void run(void) { }
#else
static void run(int slow) { }
#endif
void f(void) { r^un(); }
";
    let found = ask(files).unwrap();
    assert_eq!((found.sure, found.count), (Sure::DependsOnBuild, 2));
    let shown = found.shown.iter();
    let shown: Vec<_> = shown
        .map(|one| {
            (
                one.code.as_str(),
                one.comment.as_deref(),
                one.when.as_deref(),
            )
        })
        .collect();
    let first = (
        "static void run(void)",
        Some("Quick."),
        Some("defined(FAST)"),
    );
    let second = ("static void run(int slow)", None, Some("!defined(FAST)"));
    assert_eq!(shown, [first, second]);
}

#[test]
fn includes_and_outside() {
    let found = ask("// file: inc/a.h\nint a;\n// file: a.c\n#include \"inc/^a.h\"\n").unwrap();
    assert_eq!(found.shown[0].path, "inc/a.h");
    let found = ask("// file: a.c\nvoid f(void) { print^f(\"a\"); }").unwrap();
    assert_eq!((found.sure, found.count), (Sure::Outside, 0));
    let files = "// file: a.h\n/* Far. */\nvoid far(int);\n// file: a.c\n#include \"a.h\"\nvoid f(void) { f^ar(1); }";
    let found = ask(files).unwrap();
    assert_eq!((found.sure, found.count), (Sure::Outside, 1));
    assert_eq!(found.shown[0].code, "void far(int)");
    assert_eq!(found.shown[0].comment.as_deref(), Some("Far."));
}

/// The lines of an `#if` are not a part of the declaration that follows them.
#[test]
fn field_after_a_condition() {
    let with = |field: &str| {
        code(&format!(
            "// file: a.c\nstruct one {{\n    int first;\n#ifdef A\n# if B \\\n  > 1\n    int second;\n# endif\n#endif\n    int \
             third;\n}};\nint f(struct one *a) {{ return a->{field}; }}\n"
        ))
    };
    assert_eq!(with("fir^st"), "int first");
    assert_eq!(with("sec^ond"), "int second");
    assert_eq!(with("thi^rd"), "int third");
}

/// The comment of a structure or of a function says what its parts are.
#[test]
fn documentation_of_a_part() {
    let files = "
// file: a.h
/**
 * struct job - some work
 * @size: How much.
 * @run: What does it.
 */
struct job {
	int size;
	int (*run)(int size);
	int other; /**< Something else. */
	int last; ///< At the end,
	          ///< always.
};
/** @param[in] job The work.
 *  @param size How much. */
void start(struct job *job, int size);
enum mode { SLOW, /**< One at a time. */ FAST };
// file: a.c
#include \"a.h\"
void start(struct job *job, int size)
{
	int count = job->size + size;
	job->last = SLOW;
}
";
    let comment = |from: &str, to: &str| {
        let found = ask(&files.replacen(from, to, 1)).unwrap();
        found.shown[0].comment.clone()
    };
    let is = |found: Option<String>, text: &str| assert_eq!(found.as_deref(), Some(text));
    is(comment("job->size", "job->s^ize"), "@brief How much.");
    is(comment("(*run)", "(*r^un)"), "@brief What does it.");
    is(comment("int other", "int o^ther"), "Something else.");
    is(comment("job->last", "job->l^ast"), "At the end,\nalways.");
    // Only its declaration says it.
    is(comment("+ size", "+ s^ize"), "@brief How much.");
    is(comment("= SLOW", "= S^LOW"), "One at a time.");
    assert_eq!(comment("int count", "int c^ount"), None);
}
