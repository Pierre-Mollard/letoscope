//! One build, among all of them.

mod common;

use std::sync::Arc;

use c_linker::{GivenBuild, LinkKind, Project, Selected, View};
use common::{path, project};

/// What Kconfig says, with these options and these files.
fn kconfig(options: &[(&str, &str)], files: &[(&str, bool)]) -> GivenBuild {
    let boxed = |&(name, value): &(&str, &str)| (name.into(), value.into());
    GivenBuild {
        macros: options.iter().map(boxed).collect(),
        options: options.iter().map(boxed).collect(),
        complete: vec!["CONFIG_".into()],
        enabled: vec![("IS_ENABLED".into(), vec!["".into(), "_MODULE".into()])],
        files: files
            .iter()
            .map(|&(path, is_there)| (path.into(), is_there))
            .collect(),
        ..GivenBuild::default()
    }
}

fn select<T>(
    files: &[(&str, &str)],
    given: GivenBuild,
    ask: impl FnOnce(&Project, &Selected) -> T,
) -> T {
    let project = project(files);
    let read = |path: &str| {
        let file = files.iter().find(|(known, _)| *known == path)?;
        Some(file.1.as_bytes().into())
    };
    let is_system = |name: &str| name == "SO_MARK";
    let selected = Selected::new(&project, Arc::new(given), &read, &is_system);
    ask(&project, &selected)
}

/// Each `// name` of the last file, with `+` when this build compiles it, `-` when it doesn't, and `?` when nobody can tell.
fn sides(files: &[(&str, &str)], given: GivenBuild) -> String {
    let (last, code) = files[files.len() - 1];
    select(files, given, |project, selected| {
        let file = project.find_file(last).unwrap();
        let marks = code.match_indices("// ").map(|(at, _)| {
            let name = code[at + 3..].split_whitespace().next().unwrap();
            let sign = match selected.is_true_at(file, at) {
                Some(true) => "+",
                Some(false) => "-",
                None => "?",
            };
            format!("{sign}{name}")
        });
        marks.collect::<Vec<_>>().join(" ")
    })
}

#[test]
fn options() {
    let code = "\
#ifdef CONFIG_SMP
// smp
#else
// alone
#endif
#if CONFIG_HZ >= 100 && !defined(CONFIG_USB)
// fast
#elif defined(CONFIG_HZ)
// slow
#endif
#if IS_ENABLED(CONFIG_NET) || IS_ENABLED(CONFIG_SMP)
// net
#endif
#ifdef DEBUG
// debug
#endif
#if defined(DEBUG) && defined(CONFIG_NET)
// both
#endif
";
    let given = kconfig(&[("CONFIG_HZ", "250"), ("CONFIG_NET_MODULE", "1")], &[]);
    assert_eq!(
        sides(&[("a.c", code)], given),
        "-smp +alone +fast -slow +net ?debug -both"
    );
}

/// The macros of the project that depend on the options.
#[test]
fn macros() {
    let header = "\
#ifndef A_H
#define A_H
#ifdef CONFIG_SMP
#define HAVE_LOCKS
#define COUNT (1 << 3)
#else
#define COUNT 1
#endif
#define VERSION(a, b) (((a) << 8) | (b))
#ifndef CONFIG_SIZE
#define CONFIG_SIZE 4
#endif
#ifndef GIVEN
#define GIVEN 1
#endif
#endif
";
    let code = "\
#include \"a.h\"
#ifdef HAVE_LOCKS
// locks
#endif
#if COUNT == 8
// eight
#endif
#if VERSION(5, 1) >= VERSION(5, 0) && CONFIG_SIZE == 4
// version
#endif
#ifdef GIVEN
// given
#endif
#if GIVEN
// one
#endif
#ifndef OWN
#define OWN 1
// own
#if CONFIG_SIZE > 2
// inside
#endif
#endif
#if OWN
// after
#endif
";
    let files = [("a.h", header), ("a.c", code)];
    let smp = kconfig(&[("CONFIG_SMP", "1")], &[]);
    assert_eq!(
        sides(&files, smp),
        "+locks +eight +version +given +one +own +inside +after"
    );
    let alone = kconfig(&[], &[]);
    assert!(sides(&files, alone).starts_with("-locks -eight +version"));
}

/// With `compile_commands.json`, what no command gives is not defined, except what the compiler or the system can give.
#[test]
fn commands() {
    let code = "\
#ifdef USE_TLS
// tls
#endif
#ifdef DEBUG
// debug
#endif
#ifdef SO_MARK
// system
#endif
#ifdef __SSE2__
// compiler
#endif
";
    let mut given = GivenBuild {
        has_commands: true,
        ..GivenBuild::default()
    };
    let own = [("USE_TLS".into(), "1".into())];
    given.own.insert("a.c".into(), own.into_iter().collect());
    assert_eq!(
        sides(&[("a.c", code)], given),
        "+tls -debug ?system ?compiler"
    );
}

#[test]
fn definitions() {
    let files = [
        (
            "lock.h",
            "#ifdef CONFIG_DEBUG\n#define lock(a) check(a)\n#else\nvoid lock(int a);\n#endif\nint check(int a);\n",
        ),
        (
            "smp.c",
            "#include \"lock.h\"\n#ifndef CONFIG_DEBUG\nvoid lock(int a) { }\n#endif\n",
        ),
        (
            "up.c",
            "#include \"lock.h\"\n#ifndef CONFIG_DEBUG\nvoid lock(int a) { }\n#endif\n",
        ),
        ("main.c", "#include \"lock.h\"\nvoid f(void) { lock(1); }\n"),
    ];
    let found = |given: GivenBuild| {
        select(&files, given, |project, selected| {
            let file = project.find_file("main.c").unwrap();
            let view = View::new(project, file);
            let mut uses = view.file().uses().iter();
            let used = uses
                .find(|used| project.name(used.name()) == "lock")
                .unwrap();
            let all = view.links(used).unwrap();
            assert_eq!(all.list.len(), 3);
            let links = selected.links(&all);
            let files = links
                .list
                .iter()
                .map(|link| path(project, link.place.file).to_owned());
            (links.kind, files.collect::<Vec<_>>().join(" "))
        })
    };
    let built = [("smp.c", true), ("up.c", false)];
    assert_eq!(
        found(kconfig(&[], &built)),
        (LinkKind::Certain, "smp.c".into())
    );
    let debug = kconfig(&[("CONFIG_DEBUG", "1")], &built);
    assert_eq!(found(debug), (LinkKind::Certain, "lock.h".into()));
    // Nothing says which file is compiled.
    let (kind, files) = found(kconfig(&[], &[]));
    assert_ne!(kind, LinkKind::Certain);
    assert_eq!(files, "smp.c up.c");
}

/// The compiler says whether it is there: nobody knows it before the build.
#[test]
fn an_option_that_is_not_known() {
    let code = "#ifdef CONFIG_A\nint a; // a\n#endif\n#ifdef CONFIG_B\nint b; // b\n#endif\n";
    let mut given = kconfig(&[], &[]);
    given.unclear.insert("CONFIG_A".into());
    assert_eq!(sides(&[("a.c", code)], given), "?a -b");
}
