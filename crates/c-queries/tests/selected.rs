//! What belongs to the build that is selected.

mod common;

use std::sync::Arc;

use c_linker::GivenBuild;
use c_queries::{Sure, definition, hover, left_out, needs, uses};

use common::{World, cursor, read};

/// The options of Kconfig that are on, and the files that are compiled or not.
fn kconfig(options: &[&str], files: &[(&str, bool)]) -> Arc<GivenBuild> {
    Arc::new(GivenBuild {
        macros: options
            .iter()
            .map(|&name| (name.into(), "1".into()))
            .collect(),
        complete: vec!["CONFIG_".into()],
        files: files
            .iter()
            .map(|&(path, is_there)| (path.into(), is_there))
            .collect(),
        ..GivenBuild::default()
    })
}

const FILES: &str = "
// file: lock.h
#ifdef CONFIG_DEBUG
#define lock(a) check(a)
#else
void lock(int a);
#endif
// file: smp.c
#include \"lock.h\"
#ifndef CONFIG_DEBUG
void lock(int a) { }
#endif
// file: up.c
#include \"lock.h\"
#ifndef CONFIG_DEBUG
void lock(int a) { }
#endif
// file: main.c
#include \"lock.h\"
void f(void) { l^ock(1); }
#ifdef CONFIG_DEBUG
void g(void) { lock(2); }
#endif
";

#[test]
fn only_what_is_there() {
    let files = read(FILES);
    let (file, offset) = cursor(&files);
    let mut world = World::new(&files);
    let mut ask = |build: Option<Arc<GivenBuild>>| {
        world.build = build;
        world.ask(|code| {
            let text = file.code.as_bytes();
            let found = definition(code, "main.c", text, offset).unwrap();
            let paths: Vec<_> = found.places.iter().map(|one| one.path.clone()).collect();
            let shown = hover(code, "main.c", text, offset).unwrap();
            let search = uses(code, "main.c", text, offset).unwrap();
            let left = (0..search.count())
                .map(|number| search.left_out(number, &search.in_file(number).1.list));
            let counts = (shown.count, shown.others, left.sum::<usize>());
            (paths.join(" "), found.sure, found.is_left_out, counts)
        })
    };
    let all = "lock.h smp.c up.c".to_owned();
    let (paths, sure, is_left_out, counts) = ask(None);
    assert_eq!(
        common::in_order(paths.split(' ').map(|one| (one.to_owned(), 0..0))).len(),
        3
    );
    assert_ne!(sure, Sure::Certain);
    assert_eq!((is_left_out, counts), (false, (3, 0, 0)));
    let build = kconfig(&[], &[("smp.c", true), ("up.c", false), ("main.c", true)]);
    // The macro, the other function, and `g`.
    assert_eq!(
        ask(Some(build)),
        ("smp.c".into(), Sure::Certain, false, (1, 2, 3))
    );
    let build = kconfig(
        &["CONFIG_DEBUG"],
        &[("smp.c", true), ("up.c", false), ("main.c", true)],
    );
    let (paths, sure, ..) = ask(Some(build));
    assert_eq!((&*paths, sure), ("lock.h", Sure::Certain));
    // Nothing is hidden when the build has none of them.
    let none = kconfig(&[], &[("smp.c", false), ("up.c", false)]);
    let (paths, _, is_left_out, _) = ask(Some(none));
    assert!(is_left_out);
    assert_eq!(paths.split(' ').count(), all.split(' ').count());
}

#[test]
fn lines_that_are_left_out() {
    let code = "\
int a;
#ifdef CONFIG_A
int b;
#if OTHER
int c;
#endif
int d;
#elif defined(CONFIG_B)
int e;
#else
int f;
#endif
#if OTHER
int g;
#endif
int h;
";
    let world = |options: &[&str], files: &[(&str, bool)]| {
        let mut world = World::new(&read(&format!("// file: a.c\n{code}")));
        world.build = Some(kconfig(options, files));
        world.ask(|asked| {
            let found = left_out(asked, "a.c", code.as_bytes()).into_iter();
            let found = found.map(|range| {
                code[range]
                    .lines()
                    .filter(|line| line.starts_with("int"))
                    .collect::<String>()
            });
            let line = code.find("int c").unwrap();
            let needs = needs(asked, "a.c", code.as_bytes(), line).unwrap();
            (found.collect::<Vec<_>>().join(" | "), needs)
        })
    };
    let (found, needs) = world(&["CONFIG_B"], &[]);
    assert_eq!(found, "int b;int c;int d; | int f;");
    assert_eq!(needs.conditions, ["CONFIG_A", "OTHER"]);
    assert_eq!(needs.are_true, Some(vec![Some(false), None]));
    let (found, needs) = world(&["CONFIG_A"], &[("a.c", true)]);
    assert_eq!(found, "int e; | int f;");
    assert_eq!(needs.has_file, Some(true));
    let (found, _) = world(&["CONFIG_A"], &[("a.c", false)]);
    assert_eq!(found, "int a;int b;int c;int d;int e;int f;int g;int h;");
}
