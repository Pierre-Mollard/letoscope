mod common;

use c_linker::{Kind, LinkKind, Links, Project, View};
use common::project;

/// Such as `certain: queue.c function when defined(A)`.
fn describe(project: &Project, links: &Links) -> String {
    let kind = match links.kind {
        LinkKind::Certain => "certain",
        LinkKind::DependsOnBuild => "depends",
        LinkKind::Possible => "possible",
        LinkKind::CantTell => "can't tell",
        LinkKind::Outside => "outside",
    };
    let list = links.list.iter().map(|link| {
        let path = project.file(link.place.file).path();
        let kind = format!("{:?}", project.declared(link.place).kind).to_lowercase();
        let condition = link.condition.to_string();
        if condition == "always" {
            format!("{path} {kind}")
        } else {
            format!("{path} {kind} when {condition}")
        }
    });
    let list: Vec<_> = list.collect();
    if list.is_empty() {
        kind.into()
    } else {
        format!("{kind}: {}", list.join(", "))
    }
}

/// What the last use of a name in the first file refers to.
fn link(files: &[(&str, &str)], name: &str) -> String {
    let project = project(files);
    let file = project.find_file(files[0].0).unwrap();
    let start = files[0].1.rfind(name).unwrap();
    let mut uses = project.file(file).uses().iter();
    let used = uses
        .rfind(|used| used.start() == start)
        .unwrap_or_else(|| panic!("no use of {name} at {start}"));
    let links = View::new(&project, file).links(used).unwrap();
    describe(&project, &links)
}

#[track_caller]
fn check(files: &[(&str, &str)], name: &str, expected: &str) {
    assert_eq!(link(files, name), expected);
}

const PUSH: (&str, &str) = ("queue.c", "#include \"queue.h\"\nvoid push(int a) { }");
const QUEUE: (&str, &str) = ("queue.h", "void push(int a);");

#[test]
fn function_of_another_file() {
    let main = ("main.c", "#include \"queue.h\"\nvoid f(void) { push(1); }");
    check(&[main, QUEUE, PUSH], "push", "certain: queue.c function");
}

#[test]
fn same_file_first() {
    let main = (
        "main.c",
        "static void push(int a) { }\nvoid f(void) { push(1); }",
    );
    check(&[main, PUSH], "push", "certain: main.c function");
}

#[test]
fn static_functions_stay_in_their_file() {
    let other = ("other.c", "static void push(int a) { }");
    let main = ("main.c", "void push(int a); void f(void) { push(1); }");
    check(&[main, other], "push", "outside");
    check(
        &[main, other, PUSH, QUEUE],
        "push",
        "certain: queue.c function",
    );
}

#[test]
fn names_of_the_headers() {
    let header = (
        "a.h",
        "#define SIZE 3\ntypedef int count_t;\nstruct item { int a; };\nenum color { RED };
         static inline int get(void) { return 1; }\nextern int total;",
    );
    let other = ("a.c", "int total = 1;\n#define SIZE 4\n");
    let check = |code: &str, name: &str, expected: &str| {
        let code = format!("#include \"a.h\"\n{code}");
        check(&[("main.c", &code), header, other], name, expected);
    };
    check("int a = SIZE;", "SIZE", "certain: a.h macro");
    check("count_t a;", "count_t", "certain: a.h typedef");
    check("struct item a;", "item", "certain: a.h struct");
    check("enum color a;", "color", "certain: a.h enum");
    check("int a = RED;", "RED", "certain: a.h enumvalue");
    check(
        "int f(void) { return get(); }",
        "get",
        "certain: a.h function",
    );
    check(
        "int f(void) { return total; }",
        "total",
        "certain: a.c variable",
    );
}

#[test]
fn a_struct_is_not_a_function() {
    let main = (
        "main.c",
        "struct push { int a; };\nvoid push(int a);\nvoid f(void) { struct push a; push(1); }",
    );
    check(&[main, PUSH, QUEUE], "push(1)", "certain: queue.c function");
    let main = (main.0, "struct push { int a; };\nstruct push b;");
    check(&[main, PUSH, QUEUE], "push b", "certain: main.c struct");
}

#[test]
fn content_of_a_type_that_is_only_announced() {
    let header = ("a.h", "struct item;\nstruct item *new_item(void);");
    let other = ("a.c", "#include \"a.h\"\nstruct item { int a; };");
    let main = ("main.c", "#include \"a.h\"\nstruct item *a;");
    check(&[main, header, other], "item", "certain: a.c struct");
}

#[test]
fn outside_the_project() {
    let main = (
        "main.c",
        "#include <stdio.h>\nvoid f(void) { printf(\"a\"); }",
    );
    check(&[main, PUSH], "printf", "outside");
}

#[test]
fn each_build_has_its_definition() {
    let main = ("main.c", "void lock(void); void f(void) { lock(); }");
    let one = ("one.c", "#ifndef RT\nvoid lock(void) { }\n#endif");
    let other = ("two.c", "#ifdef RT\nvoid lock(void) { }\n#endif");
    check(
        &[main, one, other],
        "lock",
        "depends: one.c function when !defined(RT), two.c function when defined(RT)",
    );
    // The same names, but nothing says when each one is there.
    let third = ("three.c", "void lock(void) { }");
    check(
        &[main, one, third],
        "lock",
        "can't tell: one.c function when !defined(RT), three.c function",
    );
}

#[test]
fn function_or_nothing() {
    // The usual way to remove a feature.
    let header = (
        "a.h",
        "#ifdef TRACE\nvoid trace(void);\n#else\nstatic inline void trace(void) { }\n#endif",
    );
    let other = ("a.c", "#include \"a.h\"\nvoid trace(void) { }");
    let main = ("main.c", "#include \"a.h\"\nvoid f(void) { trace(); }");
    check(
        &[main, header, other],
        "trace",
        "depends: a.h function when !defined(TRACE), a.c function when defined(TRACE)",
    );
    let header = (
        "a.h",
        "#ifdef TRACE\nvoid trace(void);\n#else\n#define trace() do { } while (0)\n#endif",
    );
    check(
        &[main, header, other],
        "trace",
        "depends: a.h macro when !defined(TRACE), a.c function when defined(TRACE)",
    );
}

#[test]
fn condition_of_the_use() {
    let code = "
        #ifdef A
        static void push(void) { }
        #else
        static void push(void) { }
        #endif
        #ifdef A
        void f(void) { push(); }
        #endif";
    check(
        &[("main.c", code)],
        "push",
        "certain: main.c function when defined(A)",
    );
}

#[test]
fn condition_of_the_include() {
    let main = (
        "main.c",
        "#ifdef EPOLL\n#include \"epoll.inc\"\n#else\n#include \"select.inc\"\n#endif
         void f(void) { poll(); }",
    );
    let one = ("epoll.inc", "static void poll(void) { }");
    let other = ("select.inc", "static void poll(void) { }");
    check(
        &[main, one, other],
        "poll",
        "depends: epoll.inc function when defined(EPOLL), \
         select.inc function when !defined(EPOLL)",
    );
}

#[test]
fn macro_that_changes_from_one_file_to_another() {
    // Each file chooses its own value of `FAST`.
    let main = ("main.c", "void copy(void); void f(void) { copy(); }");
    let one = (
        "one.c",
        "#define FAST\n#ifdef FAST\nvoid copy(void) { }\n#endif",
    );
    let other = ("two.c", "#ifndef FAST\nvoid copy(void) { }\n#endif");
    check(
        &[main, one, other],
        "copy",
        "can't tell: one.c function when defined(FAST), two.c function when !defined(FAST)",
    );
}

#[test]
fn last_definition_of_a_macro() {
    let code = "
        #define SIZE 1
        #undef SIZE
        #define SIZE 2
        int a = SIZE;";
    let project = project(&[("main.c", code), ("a.h", "#define SIZE 3")]);
    let file = project.find_file("main.c").unwrap();
    let used = project.file(file).uses().last().unwrap();
    let links = View::new(&project, file).links(used).unwrap();
    assert_eq!(links.kind, LinkKind::Certain);
    let found = project.declared(links.list[0].place);
    assert_eq!(found.start(), code.rfind("SIZE 2").unwrap());
}

#[test]
fn macro_removed_before_the_use() {
    let header = ("a.h", "#define push(a) other(a)\nvoid push(int a);");
    let main = (
        "main.c",
        "#include \"a.h\"\n#undef push\nvoid f(void) { push(1); }",
    );
    check(
        &[main, header, PUSH, QUEUE],
        "push",
        "certain: queue.c function",
    );
}

#[test]
fn macro_with_its_own_name() {
    // It only says that the function exists.
    let header = (
        "a.h",
        "#define get get\nstatic inline int get(void) { return 1; }",
    );
    let main = ("main.c", "#include \"a.h\"\nint f(void) { return get(); }");
    check(&[main, header], "get", "certain: a.h function");
}

#[test]
fn same_variable_twice() {
    let main = (
        "main.c",
        "static int a;\nstatic int a = 1;\nint f(void) { return a; }",
    );
    check(&[main], "a; }", "certain: main.c variable");
}

#[test]
fn header_that_needs_another_one() {
    // `b.h` only works after `a.h`.
    let a = ("a.h", "typedef int count_t;");
    let main = ("main.c", "#include \"a.h\"\n#include \"b.h\"");
    let other = ("other/a.h", "typedef long count_t;");
    check(
        &[("b.h", "count_t total;"), a, main, other],
        "count_t",
        "certain: a.h typedef",
    );
}

#[test]
fn file_included_in_a_function_file() {
    let main = (
        "main.c",
        "#include \"a.h\"\nstatic void get(void) { }\n#include \"table.inc\"",
    );
    let header = ("a.h", "typedef void (*call_t)(void);");
    check(
        &[("table.inc", "call_t all[] = { get };"), main, header],
        "get",
        "certain: main.c function",
    );
}

#[test]
fn missing_header() {
    // The build makes `config.h`: it can also define `SIZE`.
    let main = ("main.c", "#include \"config.h\"\nint a = SIZE;");
    let other = ("other.h", "#define SIZE 3");
    check(&[main, other], "SIZE", "can't tell: other.h macro");
    let main = ("main.c", "#include \"config.h\"\nvoid f(void) { push(1); }");
    check(&[main, PUSH, QUEUE], "push", "can't tell: queue.c function");
    // Without any missing header, an old program can call a function that it doesn't declare.
    let main = ("main.c", "void f(void) { push(1); }");
    check(&[main, PUSH, QUEUE], "push", "certain: queue.c function");
}

#[test]
fn header_of_the_system() {
    // What `stdio.h` defines is outside the project.
    let main = ("main.c", "#include <stdio.h>\nint a = EOF;");
    let other = ("other.h", "#define EOF 3");
    check(&[main, other], "EOF", "outside");
    // But it can declare a function that the project also defines.
    let main = ("main.c", "#include <stdio.h>\nvoid f(void) { puts(1); }");
    let other = ("puts.c", "int puts(const char *a) { return 0; }");
    check(&[main, other], "puts", "can't tell: puts.c function");
}

#[test]
fn replacement_of_a_function_of_the_system() {
    let main = (
        "main.c",
        "#include <string.h>\n#include \"a.h\"\nvoid f(void) { strlcpy(1); }",
    );
    let header = (
        "a.h",
        "#ifndef HAVE_STRLCPY\nstatic inline void strlcpy(int a) {}\n#endif",
    );
    let expected = "a.h function when !defined(HAVE_STRLCPY)";
    check(&[main, header], "strlcpy", &format!("certain: {expected}"));
    // Another file relies on the system.
    let other = ("b.c", "#include <string.h>\nvoid g(void) { strlcpy(2); }");
    check(
        &[main, header, other],
        "strlcpy",
        &format!("depends: {expected}"),
    );
}

#[test]
fn own_header_with_the_name_of_a_system_one() {
    let files = [
        ("net/a.c", "#include <stdint.h>\nuint8_t a;"),
        ("windows/compat/stdint.h", "typedef unsigned char uint8_t;"),
    ];
    let expected = "can't tell: windows/compat/stdint.h typedef";
    check(&files, "uint8_t", expected);
}

#[test]
fn macro_that_hides_a_type() {
    let header = (
        "a.h",
        "typedef struct object string_t;\n#ifdef CORE\n#define string_t robj\n#endif",
    );
    let main = ("main.c", "#include \"a.h\"\nstring_t *a;");
    check(
        &[main, header],
        "string_t",
        "depends: a.h typedef when !defined(CORE), a.h macro when defined(CORE)",
    );
}

#[test]
fn what_is_always_included_comes_first() {
    let files = [
        ("block/main.c", "#include <asm/a.h>\nu32 a; int b = TEST;"),
        ("arch/x86/asm/a.h", "#include <linux/int.h>"),
        ("arch/arm/asm/a.h", "#include <linux/int.h>\n#define TEST 1"),
        (
            "test/fake/asm/a.h",
            "#include <linux/int.h>\n#include <other.h>\n#define TEST 2",
        ),
        ("test/other.h", "typedef int u32;"),
        ("include/linux/int.h", "typedef unsigned u32;"),
    ];
    check(&files, "u32", "certain: include/linux/int.h typedef");
    check(
        &files,
        "TEST",
        "can't tell: arch/arm/asm/a.h macro, test/fake/asm/a.h macro",
    );
}

#[test]
fn definition_that_sees_the_same_declaration() {
    let files = [
        ("main.c", "#include \"lock.h\"\nvoid f(void) { lock(); }"),
        ("lock.h", "void lock(void);"),
        ("lock.c", "#include \"lock.h\"\nvoid lock(void) {}"),
        ("tools/lock.c", "void lock(void) {}"),
    ];
    check(&files, "lock", "certain: lock.c function");
}

#[test]
fn macro_defined_if_it_is_not() {
    let header = "#ifdef FLAGS\n#define WARN(a) a\n#endif\n\
                  #ifndef WARN\n#define WARN(a) warn(a)\n#endif";
    let files = [
        ("main.c", "#include \"a.h\"\nint a = WARN(1);"),
        ("a.h", header),
    ];
    let expected = "depends: a.h macro when defined(FLAGS), a.h macro when !defined(FLAGS)";
    check(&files, "WARN", expected);
}

#[test]
fn header_that_relies_on_the_others() {
    let files = [
        ("drivers/a.h", "#define FLAG BIT(1)"),
        (
            "drivers/a.c",
            "#include <linux/bits.h>\n#include <asm/a.h>\n#include \"a.h\"",
        ),
        ("include/linux/bits.h", "#define BIT(a) (1 << a)"),
        ("arch/x86/asm/a.h", ""),
        ("test/fake/asm/a.h", "#define BIT(a) a"),
    ];
    check(&files, "BIT", "certain: include/linux/bits.h macro");
}

#[test]
fn types_that_are_always_there() {
    let files = [
        ("main.c", "#include \"int.h\"\n#include \"acpi.h\"\nu32 a;"),
        ("int.h", "typedef unsigned u32;"),
        (
            "acpi.h",
            "#ifndef SYSTEM_TYPES\ntypedef unsigned long u32;\n#endif",
        ),
    ];
    check(&files, "u32", "certain: int.h typedef");
}

#[test]
fn a_header_that_only_one_architecture_has() {
    let main = "#include <linux/io.h>\n#include <asm/mmu.h>\nint a = SIZE;";
    let some = "#ifdef A\n#include <asm-generic/io.h>\n#endif";
    let memory = "#include <asm/memory.h>\n#include <asm-generic/io.h>";
    // Only PowerPC has `asm/mmu.h`: the other `<asm/...>` are its own too, even without `B`.
    let files = [
        ("drivers/main.c", main),
        (
            "include/linux/io.h",
            "#include <asm/io.h>\n#include <asm/page.h>",
        ),
        ("include/asm-generic/io.h", "#include <asm/page.h>"),
        ("arch/arm/include/asm/io.h", some),
        ("arch/arm/include/asm/page.h", "#include <asm/memory.h>"),
        ("arch/arm/include/asm/memory.h", "#define SIZE 1"),
        ("arch/arm64/include/asm/io.h", memory),
        ("arch/arm64/include/asm/memory.h", "#define SIZE 2"),
        ("arch/mips/include/asm/page.h", "#define SIZE 3"),
        ("arch/x86/include/asm/page.h", "#define SIZE 4"),
        ("arch/powerpc/include/asm/page.h", "#define SIZE 5"),
        (
            "arch/powerpc/include/asm/mmu.h",
            "#ifdef B\n#include <asm/page.h>\n#endif",
        ),
    ];
    let expected = "certain: arch/powerpc/include/asm/page.h macro";
    check(&files, "SIZE", expected);
}

#[test]
fn macro_tested_by_an_if() {
    let header = (
        "a.h",
        "#ifndef A_H\n#define A_H\n#define HAS_POLL 1\nint poll(void);\n#endif",
    );
    let include = "#include \"a.h\"\n";
    let test = |code: &str, name: &str, expected: &str| {
        let code = format!("{include}{code}\nint x;\n#endif");
        check(&[("main.c", &code), header], name, expected);
    };
    let expected = "certain: a.h macro";
    test("#ifdef HAS_POLL", "HAS_POLL", expected);
    test("#if defined(X) && HAS_POLL > 2", "HAS_POLL", expected);
    test("#if X\n#elif defined(HAS_POLL)", "HAS_POLL", expected);
    // A function is not a macro.
    test("#ifdef poll", "poll", "outside");
}

#[test]
fn code_of_other_languages() {
    let header = "#ifdef __cplusplus\n#define BIT(a) a\n#else\n#define BIT(a) (1 << a)\n#endif";
    let files = [
        ("main.c", "#include \"a.h\"\nint a = BIT(1);"),
        ("a.h", header),
    ];
    check(&files, "BIT", "certain: a.h macro");
}

#[test]
fn call_through_a_field() {
    let main = ("main.c", "void f(struct ops *a) { a->read(1); }");
    let one = (
        "one.c",
        "static int my_read(int a) { return a; }\nstruct ops one = { .read = my_read };",
    );
    let other = (
        "two.c",
        "int two_read(int a) { return a; }\nvoid g(struct ops *a) { a->read = two_read; }",
    );
    check(
        &[main, one, other],
        "read",
        "can't tell: one.c function, two.c function",
    );
    check(&[main], "read", "can't tell");
}

#[test]
fn closest_files_first() {
    let main = ("a/b/main.c", "void push(int a); void f(void) { push(1); }");
    let code = "void push(int a) { }";
    check(
        &[main, ("a/c/x.c", code), ("a/b/z.c", code), ("d/y.c", code)],
        "push",
        "can't tell: a/b/z.c function, a/c/x.c function, d/y.c function",
    );
}

#[test]
fn another_name_for_a_function() {
    let main = ("main.c", "void push(int a); void f(void) { push(1); }");
    let other = (
        "other.c",
        "void real_push(int a) { }\nvoid push(int a) __attribute__((weak, alias(\"real_push\")));",
    );
    let project = project(&[main, other]);
    let file = project.find_file("main.c").unwrap();
    let used = project.file(file).uses().last().unwrap();
    let links = View::new(&project, file).links(used).unwrap();
    assert_eq!(describe(&project, &links), "certain: other.c function");
    let place = links.list[0].place;
    assert!(project.declared(place).is_weak());
    assert_eq!(project.alias_of(place), Some("real_push"));
}

#[test]
fn definition_of_a_declaration() {
    let project = project(&[QUEUE, PUSH]);
    let file = project.find_file("queue.h").unwrap();
    let declared = &project.file(file).declared()[0];
    assert_eq!(declared.kind, Kind::Function);
    let links = View::new(&project, file).links_of(declared);
    assert_eq!(describe(&project, &links), "certain: queue.c function");
}

#[test]
fn include_lines() {
    let code = "#include \"a.h\"\n#include <asm/b.h>\n#include <stdio.h>\n";
    let project = project(&[
        ("main.c", code),
        ("a.h", ""),
        ("x86/asm/b.h", ""),
        ("arm/asm/b.h", ""),
    ]);
    let view = View::new(&project, project.find_file("main.c").unwrap());
    let at = |text: &str| {
        let (kind, files) = view.include_at(code.find(text).unwrap()).unwrap();
        let paths = files.iter().map(|(file, _)| project.file(*file).path());
        (kind, paths.collect::<Vec<_>>())
    };
    assert_eq!(at("#include \"a.h"), (LinkKind::Certain, vec!["a.h"]));
    assert_eq!(
        at("#include <asm"),
        (LinkKind::CantTell, vec!["x86/asm/b.h", "arm/asm/b.h"])
    );
    assert_eq!(at("#include <std"), (LinkKind::Outside, vec![]));
    assert_eq!(view.include_at(3), None);
}

#[test]
fn header_made_for_a_test() {
    let main = "#include \"config.h\"\nint a = CONFIG_A;";
    let stub = ("core/test_apps/config.h", "#define CONFIG_A 1");
    // The build usually makes another `config.h`.
    let expected = "can't tell: core/test_apps/config.h macro";
    check(&[("net/main.c", main), stub], "CONFIG_A", expected);
    let project = project(&[("net/main.c", main), stub]);
    let file = project.find_file("net/main.c").unwrap();
    let (kind, files) = View::new(&project, file).include_at(0).unwrap();
    assert_eq!((kind, files.len()), (LinkKind::CantTell, 1));
    // The tests around it use this one.
    let expected = "certain: core/test_apps/config.h macro";
    check(&[("core/test_apps/a.c", main), stub], "CONFIG_A", expected);
    // What another header gives stays sure.
    let main = "#include \"config.h\"\n#include \"queue.h\"\nvoid f(void) { push(1); }";
    let expected = "certain: queue.c function";
    check(&[("main.c", main), stub, QUEUE, PUSH], "push", expected);
}

#[test]
fn include_from_a_macro() {
    let main = "#include CONFIG_FILE\nint a = SIZE;\nvoid f(void) { push(1); }";
    let config = ("config.h", "#define SIZE 3");
    let expected = "can't tell: config.h macro";
    check(&[("main.c", main), config], "SIZE", expected);
    let expected = "can't tell: queue.c function";
    check(&[("main.c", main), config, QUEUE, PUSH], "push", expected);
}

#[test]
fn conditions_with_numbers() {
    let one = ("one.c", "#if LEVEL >= 4\nvoid push(int a) { }\n#endif");
    let two = ("two.c", "#if LEVEL < 3\nvoid push(int a) { }\n#endif");
    let main = ("main.c", "#include \"queue.h\"\nvoid f(void) { push(1); }");
    let expected = "depends: one.c function when LEVEL >= 4, two.c function when LEVEL < 3";
    check(&[main, QUEUE, one, two], "push", expected);
}

#[test]
fn macro_defined_again() {
    let header = ("a.h", "#ifdef SIZE\n#define SIZE 3\n#endif");
    let main = ("main.c", "#include \"a.h\"\nint a = SIZE;");
    check(
        &[main, header],
        "SIZE",
        "certain: a.h macro when defined(SIZE)",
    );
}

#[test]
fn a_macro_gives_the_name_of_a_struct() {
    let list = ("list.def", "struct ENTRY entries[2];");
    let one = (
        "one.c",
        "#define ENTRY command\nstruct command { int a; };\n#include \"list.def\"\n",
    );
    let two = (
        "two.c",
        "#define ENTRY help\nstruct help { int a; };\n#include \"list.def\"\n",
    );
    check(
        &[list, one, two],
        "ENTRY",
        "can't tell: one.c macro, two.c macro",
    );
}

#[test]
fn a_macro_renames_a_struct() {
    let main = ("main.c", "#include \"a.h\"\nstruct storage a;");
    let header = (
        "a.h",
        "#define storage real_storage\nstruct real_storage { int a; };",
    );
    let other = ("other.c", "struct storage { int b; };");
    check(&[main, header, other], "storage", "certain: a.h macro");
}

#[test]
fn a_header_that_is_included_in_some_builds() {
    // `flat.h` is not always there, even if nothing in it says so.
    let main = (
        "main.c",
        "#include \"types.h\"\n#include \"more.h\"\nlevel_t a;",
    );
    let types = (
        "types.h",
        "#if LEVELS > 3\ntypedef struct { int a; } level_t;\n#else\n#include \"middle.h\"\n#endif",
    );
    let middle = ("middle.h", "#include \"flat.h\"");
    let flat = ("flat.h", "typedef int level_t;");
    check(
        &[main, types, middle, flat, ("more.h", "")],
        "level_t",
        "depends: types.h typedef when LEVELS > 3, flat.h typedef when !(LEVELS > 3)",
    );
}

#[test]
fn a_header_hides_nothing_from_those_that_can_replace_it() {
    let main = (
        "main.c",
        "#include <asm/bits.h>\nvoid f(void) { set_bit(1); }",
    );
    let arm = ("arm/asm/bits.h", "#define set_bit(a) arm_set(a)");
    let x86 = ("x86/asm/bits.h", "static inline void set_bit(int a) { }");
    check(
        &[main, arm, x86],
        "set_bit",
        "can't tell: arm/asm/bits.h macro, x86/asm/bits.h function",
    );
}

#[test]
fn a_choice_between_headers_is_not_sure() {
    // One of the two `asm/level.h` always includes `flat.h`, the other one doesn't.
    let main = (
        "main.c",
        "#include \"x86/types.h\"\n#include <asm/level.h>\nlevel_t a;",
    );
    let types = (
        "x86/types.h",
        "#ifdef DEEP\ntypedef struct { int a; } level_t;\n#else\n#include \"flat.h\"\n#endif",
    );
    let arm = ("arm/asm/level.h", "#include \"flat.h\"");
    let x86 = ("x86/asm/level.h", "#include \"x86/types.h\"");
    let flat = ("flat.h", "typedef int level_t;");
    let found = link(&[main, types, arm, x86, flat], "level_t");
    assert!(
        found.contains("x86/types.h typedef when defined(DEEP)"),
        "{found}"
    );
    assert!(found.contains("flat.h typedef"), "{found}");
}

#[test]
fn every_choice_leads_to_the_same_header() {
    let main = (
        "main.c",
        "#include <asm/types.h>\n#include \"acpi.h\"\nu32 a;",
    );
    let arm = ("arm/asm/types.h", "#include \"int.h\"");
    let x86 = ("x86/asm/types.h", "#include \"int.h\"");
    let int = ("int.h", "typedef unsigned int u32;");
    let acpi = (
        "acpi.h",
        "#ifdef OWN_TYPES\ntypedef unsigned long u32;\n#endif",
    );
    check(
        &[main, arm, x86, int, acpi],
        "u32",
        "certain: int.h typedef",
    );
}

#[test]
fn what_a_header_finds_only_in_some_builds() {
    // The rest comes from the files that include it.
    let code = "#ifdef TEST\n#define release free\n#endif\nvoid f(void) { release(1); }";
    let api = ("api.h", "static void release(int a) { }");
    let main = ("main.c", "#include \"api.h\"\n#include \"expr.h\"\n");
    check(
        &[("expr.h", code), api, main],
        "release",
        "depends: expr.h macro when defined(TEST), api.h function when !defined(TEST)",
    );
}

#[test]
fn a_test_in_a_header_depends_on_who_includes_it() {
    let header = ("types.h", "#ifdef WIDE\nint a;\n#endif");
    let tool = ("tool.c", "#define WIDE 1\n#include \"types.h\"\n");
    let main = ("main.c", "#include \"types.h\"\n");
    check(&[header, tool, main], "WIDE", "can't tell: tool.c macro");
    check(&[header, tool], "WIDE", "certain: tool.c macro");
}

#[test]
fn what_is_always_there_has_a_condition() {
    let table = ("table.h", "u8 a;");
    let own = (
        "own.h",
        "#ifndef SYSTEM_TYPES\ntypedef unsigned char u8;\n#endif",
    );
    let system = ("system.h", "typedef unsigned char u8;");
    let main = (
        "main.c",
        "#include \"own.h\"\n#ifdef KERNEL\n#include \"system.h\"\n#endif\n#include \"table.h\"\n",
    );
    check(
        &[table, own, system, main],
        "u8",
        "depends: own.h typedef when !defined(SYSTEM_TYPES), system.h typedef when defined(SYSTEM_TYPES)",
    );
}

#[test]
fn a_macro_of_a_header_hides_a_function_of_the_file() {
    let main = (
        "main.c",
        "#include \"a.h\"\nvoid old_name(void) { }\nvoid f(void) { old_name(); }",
    );
    let header = ("a.h", "#ifdef RENAME\n#define old_name new_name\n#endif");
    check(
        &[main, header],
        "old_name",
        "depends: main.c function when !defined(RENAME), a.h macro when defined(RENAME)",
    );
}

#[test]
fn a_struct_defined_in_another_header() {
    let use_it = ("use.h", "struct item;\nvoid f(struct item *a);");
    let item = ("item.h", "struct item { int a; };");
    let main = ("main.c", "#include \"use.h\"\n#include \"item.h\"\n");
    let test = ("test.c", "#include \"use.h\"\nstruct item { int b; };");
    check(
        &[use_it, item, main, test],
        "item",
        "can't tell: item.h struct, test.c struct",
    );
}

#[test]
fn a_header_included_inside_a_struct() {
    let main = (
        "main.c",
        "#include \"able.h\"\n#include \"hooks.h\"\nint f(void) { return able(1); }",
    );
    let able = ("able.h", "int able(int a);");
    let hooks = (
        "hooks.h",
        "union hooks {\n#define HOOK(name) int (*name)(int a);\n#include \"list.h\"\n};",
    );
    let list = ("list.h", "HOOK(able)");
    let other = (
        "able.c",
        "#include \"able.h\"\nint able(int a) { return a; }",
    );
    check(
        &[main, able, hooks, list, other],
        "able",
        "certain: able.c function",
    );
}

#[test]
fn the_condition_of_an_include_goes_further() {
    let main = (
        "main.c",
        "#include \"decl.h\"\n#ifdef A\n#include \"y.h\"\n#endif\nvoid f(void) { copy(); }",
    );
    let declared = ("decl.h", "void copy(void);");
    let y = ("y.h", "#include \"x.h\"");
    let x = ("x.h", "static inline void copy(void) { }");
    let other = ("c.c", "#include \"decl.h\"\nvoid copy(void) { }");
    check(
        &[main, declared, y, x, other],
        "copy",
        "depends: x.h function when defined(A), c.c function when !defined(A)",
    );
}

#[test]
fn a_header_that_c_never_reads() {
    let declared = ("decl.h", "void copy(void);");
    let x = ("x.h", "static inline void copy(void) { }");
    let other = ("c.c", "#include \"decl.h\"\nvoid copy(void) { }");
    for test in ["#if 0", "#ifdef __cplusplus"] {
        let code = format!(
            "#include \"decl.h\"\n{test}\n#include \"x.h\"\n#endif\nvoid f(void) {{ copy(); }}"
        );
        let files = [("main.c", code.as_str()), declared, x, other];
        check(&files, "copy", "certain: c.c function");
    }
}

#[test]
fn a_macro_that_each_file_sets() {
    let main = ("main.c", "void copy(void);\nvoid f(void) { copy(); }");
    let code = "#define MODE 1\n#if MODE == 1\nvoid copy(void) { }\n#endif";
    check(
        &[main, ("one.c", code), ("two.c", code)],
        "copy",
        "can't tell: one.c function when MODE == 1, two.c function when MODE == 1",
    );
}

#[test]
fn a_header_removes_a_macro() {
    let a = ("a.h", "#define copy(a) other(a)");
    let b = ("b.h", "#undef copy\nvoid copy(int a);");
    let c = ("c.c", "#include \"b.h\"\nvoid copy(int a) { }");
    let main = |code: &str| format!("{code}\nvoid f(void) {{ copy(1); }}");
    let ab = main("#include \"a.h\"\n#include \"b.h\"");
    let files = [("main.c", ab.as_str()), a, b, c];
    check(&files, "copy", "certain: c.c function");
    let ba = main("#include \"b.h\"\n#include \"a.h\"");
    let files = [("main.c", ba.as_str()), a, b, c];
    check(&files, "copy", "certain: a.h macro");
    // Only in some builds.
    let some = main("#include \"a.h\"\n#ifdef B\n#include \"b.h\"\n#endif");
    let files = [("main.c", some.as_str()), a, b, c];
    check(
        &files,
        "copy",
        "depends: a.h macro when !defined(B), c.c function when defined(B)",
    );
}

#[test]
fn a_macro_removed_before_a_header() {
    let main = "#undef SIZE\n#include \"a.h\"\nint a = SIZE;";
    let header = ("a.h", "#define SIZE 3");
    check(&[("main.c", main), header], "SIZE", "certain: a.h macro");
    let main = "#include \"a.h\"\n#undef SIZE\nint a = SIZE;";
    check(&[("main.c", main), header], "SIZE", "outside");
}

#[test]
fn a_header_defines_a_macro_again() {
    let main = "#define SIZE 1\n#include \"a.h\"\nint a = SIZE;";
    let again = ("a.h", "#undef SIZE\n#define SIZE 3");
    check(&[("main.c", main), again], "SIZE", "certain: a.h macro");
    let other = ("a.h", "#ifndef SIZE\n#define SIZE 3\n#endif");
    check(&[("main.c", main), other], "SIZE", "certain: main.c macro");
    let some = ("a.h", "#ifdef A\n#undef SIZE\n#define SIZE 3\n#endif");
    check(
        &[("main.c", main), some],
        "SIZE",
        "depends: main.c macro when !defined(A), a.h macro when defined(A)",
    );
}

#[test]
fn a_header_included_after_the_use() {
    let main = "void copy(int a) { }\nvoid f(void) { copy(1); }\n#include \"a.h\"";
    let header = ("a.h", "#define copy(a) other(a)");
    check(
        &[("main.c", main), header],
        "copy",
        "certain: main.c function",
    );
    let main =
        "#include \"b.h\"\nvoid copy(int a) { }\nvoid f(void) { copy(1); }\n#include \"a.h\"";
    let files = [("main.c", main), header, ("b.h", "#include \"a.h\"")];
    check(&files, "copy", "certain: a.h macro");
}

#[test]
fn a_header_with_a_guard_is_read_once() {
    let a = ("a.h", "#ifndef A_H\n#define A_H\n#define SIZE 1\n#endif");
    let b = ("b.h", "#undef SIZE\n#define SIZE 2");
    let main = "#include \"a.h\"\n#include \"b.h\"\n#include \"a.h\"\nint a = SIZE;";
    check(&[("main.c", main), a, b], "SIZE", "certain: b.h macro");
    let main =
        "#ifdef A\n#include \"a.h\"\n#endif\n#include \"b.h\"\n#include \"a.h\"\nint a = SIZE;";
    let expected = "depends: a.h macro when !defined(A), b.h macro when defined(A)";
    check(&[("main.c", main), a, b], "SIZE", expected);
}

#[test]
fn the_order_is_not_known() {
    // One of the two `level.h` removes it.
    let main = "#include \"a.h\"\n#include <asm/level.h>\nint a = SIZE;";
    let a = ("a.h", "#define SIZE 1");
    let arm = ("arm/asm/level.h", "#undef SIZE\n#define SIZE 2");
    let x86 = ("x86/asm/level.h", "int level;");
    let expected = "can't tell: a.h macro, arm/asm/level.h macro";
    check(&[("main.c", main), a, arm, x86], "SIZE", expected);
    // It is replaced where `ALL` is used.
    let main = "#include \"a.h\"\n#define ALL SIZE + 1\n#include \"b.h\"";
    let b = ("b.h", "#undef SIZE\n#define SIZE 2");
    let expected = "can't tell: a.h macro, b.h macro";
    check(&[("main.c", main), a, b], "SIZE", expected);
}

#[test]
fn a_default_value_in_the_same_file() {
    let main = "#define SIZE 1\n#ifndef SIZE\n#define SIZE 2\n#endif\nint a = SIZE;";
    check(&[("main.c", main)], "SIZE", "certain: main.c macro");
}

#[test]
fn two_headers_give_the_same_default() {
    // The first one that is read decides, not the build.
    let main = "#include \"a.h\"\nint a = SIZE;";
    let use_it = ("use.h", "#include \"a.h\"\nint a[SIZE];");
    let a = ("a.h", "#ifndef SIZE\n#define SIZE 1\n#endif");
    let b = ("b.h", "#ifndef SIZE\n#define SIZE 2\n#endif");
    let both = ("both.c", "#include \"b.h\"\n#include \"use.h\"");
    let files = [("main.c", main), use_it, a, b, both];
    check(&files, "SIZE", "certain: a.h macro");
    let files = [use_it, a, b, both];
    check(&files, "SIZE", "can't tell: a.h macro, b.h macro");
}

#[test]
fn the_same_default_in_a_header_that_is_not_seen() {
    let use_it = ("use.h", "#include \"a.h\"\nint a[SIZE(1)];");
    let a = (
        "a.h",
        "#ifdef SIZE\nint b;\n#else\n#define SIZE(a) (a + 1)\n#endif",
    );
    let both = ("both.c", "#include \"b.h\"\n#include \"use.h\"");
    let same = ("b.h", "#ifndef SIZE\n#define SIZE(b)  (b + 1)\n#endif");
    check(&[use_it, a, same, both], "SIZE", "certain: a.h macro");
    let expected = "can't tell: a.h macro, b.h macro";
    let other = ("b.h", "#ifndef SIZE\n#define SIZE(b) (b + 2)\n#endif");
    check(&[use_it, a, other, both], "SIZE", expected);
    // This one is not a default value.
    let always = ("b.h", "#define SIZE(b) (b + 1)");
    check(&[use_it, a, always, both], "SIZE", expected);
    // The first one is not there in all the builds.
    let some = (
        "a.h",
        "#if defined(A) && !defined(SIZE)\n#define SIZE(a) (a + 1)\n#endif",
    );
    let found = link(&[use_it, some, same, both], "SIZE");
    assert!(found.contains("b.h macro"), "{found}");
}

#[test]
fn a_macro_that_configure_decides() {
    let template = (
        "config.h.in",
        "#undef HAVE_A\n#undef SIZE\n#define VERSION @VERSION@",
    );
    let main = "#include \"config.h\"\nint a = HAVE_A;";
    let expected = "depends: config.h.in macro when defined(HAVE_A)";
    check(&[("main.c", main), template], "HAVE_A", expected);
    let main = "#include \"config.h\"\n#ifdef HAVE_A\nint a;\n#endif";
    check(&[("main.c", main), template], "HAVE_A", expected);
    // Each one is for the builds without the other.
    let default = ("default.h", "#ifndef SIZE\n#define SIZE 3\n#endif");
    let main = "#include \"config.h\"\n#include \"default.h\"\nint a = SIZE;";
    let files = [("main.c", main), template, default];
    let expected =
        "depends: config.h.in macro when defined(SIZE), default.h macro when !defined(SIZE)";
    check(&files, "SIZE", expected);
    // Only its value is not known.
    let main = "#include \"config.h\"\nint a = VERSION;";
    check(
        &[("main.c", main), template],
        "VERSION",
        "certain: config.h.in macro",
    );
    let project = project(&[("main.c", main), template]);
    let name = project.find_name("HAVE_A").unwrap();
    let condition = project.condition(project.declared_as(name)[0]);
    assert_eq!(condition.to_string(), "defined(HAVE_A)");
    // The real header, when it is there.
    let real = ("config.h", "#define VERSION 2");
    let files = [("main.c", main), real];
    check(&files, "VERSION", "certain: config.h macro");
}

#[test]
fn two_projects_with_their_own_configure() {
    let main = "#include \"config.h\"\n#include \"b/b.h\"\nint a = SIZE;";
    let files = [
        ("a/main.c", main),
        ("a/config.h.in", "#undef SIZE"),
        ("b/b.h", "#include \"config.h\""),
        ("b/config.h.in", "#undef SIZE"),
    ];
    // The last one that is read stays.
    let expected = "depends: a/config.h.in macro when defined(SIZE in a/config.h.in) && \
                    !defined(SIZE in b/config.h.in), \
                    b/config.h.in macro when defined(SIZE in b/config.h.in)";
    check(&files, "SIZE", expected);
}

#[test]
fn a_text_that_only_configure_knows() {
    let code = "void @prefix@alloc(int size);\n#if @THREADS@\n#define LOCK 1\n#endif\n\
                #define NAME(name) @prefix@##name";
    let template = ("config.h.in", code);
    let other = ("other.c", "void alloc(int size) { }\nvoid prefix(void) { }");
    let main = "#include \"config.h\"\nint a = LOCK;";
    let expected = "depends: config.h.in macro when @THREADS@";
    check(&[("main.c", main), template, other], "LOCK", expected);
    // Nothing is linked to the names that it is a part of.
    let main = "#include \"config.h\"\nvoid f(void) { NAME(alloc)(1); }";
    let project = project(&[("main.c", main), template, other]);
    let mut names = project.files().flat_map(|file| {
        let file = project.file(file);
        let declared = file.declared().iter().map(|one| one.name());
        declared.chain(file.uses().iter().map(|used| used.name()))
    });
    assert!(names.all(|name| !project.name(name).contains('@')));
}

#[test]
fn a_macro_replaced_by_an_enum() {
    let a = ("a.h", "#define SIZE 1");
    let b = ("b.h", "#include \"a.h\"\n#undef SIZE\nenum { SIZE = 1 };");
    let main = "#include \"b.h\"\nint a = SIZE;";
    check(&[("main.c", main), a, b], "SIZE", "certain: b.h enumvalue");
    // It is replaced where `ALL` is used: nothing says which one it is.
    let main = "#include \"b.h\"\n#define ALL SIZE + 1";
    let expected = "can't tell: a.h macro, b.h enumvalue";
    check(&[("main.c", main), a, b], "SIZE", expected);
}

#[test]
fn a_macro_or_a_declaration() {
    let header = "#ifdef DEBUG\n#define is_held(a) check(a)\n#else\nint is_held(int a);\n#endif";
    let main = "#include \"a.h\"\nvoid f(void) { is_held(1); }";
    let expected = "depends: a.h macro when defined(DEBUG)";
    check(&[("main.c", main), ("a.h", header)], "is_held", expected);
    // There is only one possible answer in this build.
    let main = "#include \"a.h\"\n#ifdef DEBUG\nvoid f(void) { is_held(1); }\n#endif";
    let found = link(&[("main.c", main), ("a.h", header)], "is_held");
    assert!(found.starts_with("certain: a.h macro"), "{found}");
    // The function is always declared: the macro replaces it.
    let header = "int is_held(int a);\n#ifdef DEBUG\n#define is_held(a) check(a)\n#endif";
    let found = link(&[("main.c", main), ("a.h", header)], "is_held");
    assert!(found.starts_with("certain: a.h macro"), "{found}");
    let main = "#include \"a.h\"\nvoid f(void) { is_held(1); }";
    check(&[("main.c", main), ("a.h", header)], "is_held", expected);
    let header = "#ifdef DEBUG\nstatic int is_held(int a) { }\n#else\nint is_held(int a);\n#endif";
    let expected = "depends: a.h function when defined(DEBUG)";
    check(&[("main.c", main), ("a.h", header)], "is_held", expected);
    let header = "static int is_held(int a);\n#ifdef DEBUG\nstatic int is_held(int a) { }\n#endif";
    let expected = "certain: a.h function when defined(DEBUG)";
    check(&[("main.c", main), ("a.h", header)], "is_held", expected);
    // Here it is the same function, that the program needs.
    let code = ("b.c", "#ifdef DEBUG\nint is_held(int a) { }\n#endif");
    let header = ("a.h", "int is_held(int a);");
    let expected = "certain: b.c function when defined(DEBUG)";
    check(&[("main.c", main), header, code], "is_held", expected);
}

#[test]
fn a_macro_that_some_of_the_files_around_dont_have() {
    let header = ("use.h", "static int f(void) { return ENABLED(CONFIG_A); }");
    let test = ("test.c", "#define CONFIG_A 1\n#include \"use.h\"");
    let main = ("main.c", "#include \"use.h\"");
    check(&[header, test], "CONFIG_A", "certain: test.c macro");
    // The macro `ENABLED` of `main.c` can do nothing of its argument.
    check(&[header, test, main], "CONFIG_A", "certain: test.c macro");
    // The build gives it.
    let other = ("other.c", "#ifdef CONFIG_A\nint a;\n#endif");
    let expected = "can't tell: test.c macro";
    check(&[header, test, main, other], "CONFIG_A", expected);
}

#[test]
fn a_header_uses_a_macro_before_its_include() {
    let config = ("config.h", "#define SIZE 1");
    let use_it = ("use.h", "int a[SIZE];\n#include \"config.h\"");
    let main = ("main.c", "#include \"config.h\"\n#include \"use.h\"");
    check(
        &[use_it, config, main],
        "SIZE",
        "can't tell: config.h macro",
    );
}

#[test]
fn the_first_default_is_kept() {
    let a = ("a.h", "#ifndef SIZE\n#define SIZE 1\n#endif");
    let b = ("b.h", "#ifndef SIZE\n#define SIZE 2\n#endif");
    let main = "#include \"b.h\"\n#include \"a.h\"\nint a = SIZE;";
    check(&[("main.c", main), a, b], "SIZE", "certain: b.h macro");
    let main = "#include \"a.h\"\n#include \"b.h\"\nint a = SIZE;";
    check(&[("main.c", main), a, b], "SIZE", "certain: a.h macro");
}

#[test]
fn a_macro_changes_between_two_uses() {
    let a = ("a.h", "#undef SIZE\n#define SIZE 1");
    let b = ("b.h", "#undef SIZE\n#define SIZE 2");
    let main = "#include \"a.h\"\nint a = SIZE;\n#include \"b.h\"\nint b = SIZE;";
    let project = project(&[("main.c", main), a, b]);
    let id = project.find_file("main.c").unwrap();
    let view = View::new(&project, id);
    let uses = view.file().uses().iter();
    let uses = uses.filter(|used| project.name(used.name()) == "SIZE");
    let files = uses.map(|used| {
        let links = view.links(used).unwrap();
        assert_eq!(links.list.len(), 1);
        project.file(links.list[0].place.file).path()
    });
    assert_eq!(files.collect::<Vec<_>>(), ["a.h", "b.h"]);
}

#[test]
fn a_default_used_under_a_test_of_itself() {
    let main = "#include \"a.h\"\n#if FAST\nint a = FAST;\n#endif";
    let header = ("a.h", "#ifndef FAST\n#define FAST 1\n#endif");
    check(&[("main.c", main), header], "FAST", "certain: a.h macro");
    let main = "#include \"a.h\"\n#if ULTRA || FAST\nint a = FAST;\n#endif";
    let header = (
        "a.h",
        "#ifndef FAST\n#define FAST 1\n#endif\n#if ULTRA\n#undef FAST\n#endif",
    );
    let expected = "certain: a.h macro when !ULTRA";
    check(&[("main.c", main), header], "FAST", expected);
}

#[test]
fn a_default_changes_nothing_after_a_sure_definition() {
    let null = ("stddef.h", "#undef NIL\n#define NIL 1");
    let acpi = ("acpi.h", "#ifndef NIL\n#define NIL 2\n#endif");
    for main in [
        "#include \"stddef.h\"\n#include \"acpi.h\"\nint a = NIL;",
        "#include \"acpi.h\"\n#include \"stddef.h\"\nint a = NIL;",
    ] {
        let files = [("main.c", main), null, acpi];
        check(&files, "NIL", "certain: stddef.h macro");
    }
}

#[test]
fn a_header_read_in_both_cases() {
    let main = "#ifdef FAST\n#include \"a.h\"\n#else\n#include \"a.h\"\n#endif\nint a = SIZE;";
    let header = ("a.h", "#undef SIZE\n#define SIZE 1");
    check(&[("main.c", main), header], "SIZE", "certain: a.h macro");
}

#[test]
fn each_choice_of_a_header_is_read_by_itself() {
    // What the first `asm/errno.h` reads is not already read for the other one.
    let main = ("main.c", "#include <asm/errno.h>\nint a = EAGAIN;");
    let alpha = (
        "arch/alpha/asm/errno.h",
        "#include <base.h>\n#undef EAGAIN\n#define EAGAIN 35",
    );
    let arm = ("arch/arm/asm/errno.h", "#include <base.h>");
    let base = (
        "include/base.h",
        "#ifndef BASE_H\n#define BASE_H\n#define EAGAIN 11\n#endif",
    );
    check(
        &[main, alpha, arm, base],
        "EAGAIN",
        "can't tell: arch/alpha/asm/errno.h macro, include/base.h macro",
    );
}

#[test]
fn a_file_reads_before_what_its_header_leaves_out() {
    // `main.c` can already have `stddef.h` when `pages.h` doesn't include it.
    let pages = (
        "pages.h",
        "#ifdef HIGH\nint a = NIL;\n#else\n#include \"stddef.h\"\n#endif",
    );
    let null = ("stddef.h", "#define NIL 1");
    let main = ("main.c", "#include \"stddef.h\"\n#include \"pages.h\"");
    check(&[pages, null, main], "NIL", "can't tell: stddef.h macro");
    let copy = ("tools/nil.h", "#define NIL 2");
    let tool = ("tools/tool.c", "#include \"nil.h\"\n#include \"pages.h\"");
    check(
        &[pages, null, main, copy, tool],
        "NIL",
        "can't tell: stddef.h macro, tools/nil.h macro",
    );
}

#[test]
fn a_struct_only_announced_in_some_builds() {
    // Without `WRITEBACK`, another file reads `cgroup.h`: not the copy in `tools/`.
    let dev = (
        "dev.h",
        "#include \"names.h\"\n#ifdef WRITEBACK\n#include \"cgroup.h\"\n#else\nstatic inline void offline(struct state *a) { }\n#endif",
    );
    let names = ("names.h", "struct state;");
    let cgroup = ("cgroup.h", "struct state { int a; };");
    let main = ("main.c", "#include \"cgroup.h\"\n#include \"dev.h\"");
    let copy = ("tools/copy.h", "struct state { int b; };");
    let tool = ("tools/tool.c", "#include \"copy.h\"");
    check(
        &[dev, names, cgroup, main, copy, tool],
        "state",
        "certain: cgroup.h struct",
    );
}

#[test]
fn a_guard_that_lets_a_header_be_read_again() {
    let events = (
        "events.h",
        "#if !defined(EVENTS_H) || defined(READ_AGAIN)\n#define EVENTS_H\n#include \"trace.h\"\nEVENT(one)\n#endif\n#include \"define.h\"",
    );
    let trace = (
        "trace.h",
        "#ifndef TRACE_H\n#define TRACE_H\n#define EVENT(a) int a;\n#endif",
    );
    let define = (
        "define.h",
        "#ifndef READ_AGAIN\n#define READ_AGAIN\n#undef EVENT\n#define EVENT(a) int get_##a(void);\n#include \"events.h\"\n#endif",
    );
    let main = ("main.c", "#include \"events.h\"");
    check(
        &[events, trace, define, main],
        "EVENT",
        "can't tell: trace.h macro, define.h macro",
    );
}

#[test]
fn another_way_to_a_header_changes_nothing() {
    // Every `asm/types.h` leads to `int.h`: that `io.h` only does it in some builds says nothing.
    let main = (
        "main.c",
        "#include <asm/types.h>\n#include \"io.h\"\n#include \"acpi.h\"\nu32 a;",
    );
    let arm = ("arm/asm/types.h", "#include \"int.h\"");
    let x86 = ("x86/asm/types.h", "#include \"int.h\"");
    let int = ("int.h", "typedef unsigned int u32;");
    let io = ("io.h", "#ifndef WIDE\n#include \"int.h\"\n#endif");
    let acpi = (
        "acpi.h",
        "#ifndef SYSTEM_TYPES\ntypedef unsigned long u32;\n#endif",
    );
    check(
        &[main, arm, x86, int, io, acpi],
        "u32",
        "certain: int.h typedef",
    );
}

#[test]
fn a_choice_changes_nothing_for_opposite_conditions() {
    let main = (
        "main.c",
        "#include <asm/msr.h>\nvoid f(void) { read_it(1); }",
    );
    let arm = ("arm/asm/msr.h", "#ifdef VIRT\n#include \"virt.h\"\n#endif");
    let x86 = (
        "x86/asm/msr.h",
        "#ifdef VIRT\n#include \"virt.h\"\n#else\nstatic inline void read_it(int a) { }\n#endif",
    );
    let virt = ("virt.h", "static inline void read_it(int a) { }");
    check(
        &[main, arm, x86, virt],
        "read_it",
        "depends: virt.h function when defined(VIRT), x86/asm/msr.h function when !defined(VIRT)",
    );
}

#[test]
fn a_default_for_the_headers_that_give_nothing() {
    // `arm` always defines it, and `x86` never does.
    let main = "#include <asm/cfi.h>\n#ifndef CALL\n#define CALL 1\n#endif\nint a = CALL;";
    let arm = ("arm/asm/cfi.h", "#define CALL 2");
    let x86 = ("x86/asm/cfi.h", "int cfi;");
    check(
        &[("main.c", main), arm, x86],
        "CALL",
        "can't tell: main.c macro, arm/asm/cfi.h macro",
    );
    let x86 = ("x86/asm/cfi.h", "#define CALL 3");
    check(
        &[("main.c", main), arm, x86],
        "CALL",
        "can't tell: arm/asm/cfi.h macro, x86/asm/cfi.h macro",
    );
}

#[test]
fn a_function_hides_no_macro_that_is_read_first() {
    // The file that includes `fallback.h` read one of the `asm/atomic.h` before it.
    let fallback = (
        "fallback.h",
        "#include \"compiler.h\"\nstatic int sub(int a) { return arch_sub(a); }",
    );
    let compiler = (
        "compiler.h",
        "#ifdef SMALL\n#include <asm/atomic.h>\n#endif",
    );
    let arm = ("arm/asm/atomic.h", "static int arch_sub(int a) { }");
    let x86 = ("x86/asm/atomic.h", "#define arch_sub(a) arch_add(-(a))");
    let main = (
        "main.c",
        "#include <asm/atomic.h>\n#include \"fallback.h\"\n",
    );
    let found = link(&[fallback, compiler, arm, x86, main], "arch_sub");
    assert!(found.starts_with("can't tell: "), "{found}");
    assert!(found.contains("arm/asm/atomic.h function"), "{found}");
    assert!(found.contains("x86/asm/atomic.h macro"), "{found}");
}

#[test]
fn a_type_that_only_one_choice_can_leave_out() {
    // `power` reads `long.h` in some builds: it can replace `int.h`, but `acpi.h` can't.
    let main = (
        "main.c",
        "#include <asm/types.h>\n#include \"acpi.h\"\nu32 a; big b;",
    );
    let arm = ("arm/asm/types.h", "#include \"int.h\"");
    let power = (
        "power/asm/types.h",
        "#ifdef USER\n#include \"long.h\"\n#else\n#include \"int.h\"\n#endif",
    );
    let int = ("int.h", "typedef unsigned int u32; typedef long long big;");
    let long = ("long.h", "typedef long big;");
    let acpi = (
        "acpi.h",
        "#ifndef SYSTEM_TYPES\ntypedef unsigned long u32;\n#endif",
    );
    let files = [main, arm, power, int, long, acpi];
    check(&files, "u32", "certain: int.h typedef");
    let found = link(&files, "big");
    assert!(found.starts_with("can't tell: "), "{found}");
    assert!(found.contains("int.h typedef"), "{found}");
    assert!(found.contains("long.h typedef"), "{found}");
}

#[test]
fn included_on_both_sides() {
    let main = (
        "m.c",
        "#ifdef A\n#include \"a.h\"\n#else\n#include \"a.h\"\n#endif\nvoid g(void) { f(); }",
    );
    let header = ("a.h", "static inline void f(void) {}");
    // Not `when defined(A) || !defined(A)`.
    check(&[main, header], "f", "certain: a.h function");
}
