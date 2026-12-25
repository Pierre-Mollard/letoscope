use c_parser::{Directives, Headers, IncludedFiles, Includes, Macros, Source};

fn includes(path: &str, code: &str) -> Includes {
    let source = Source::new(code.as_bytes());
    let directives = Directives::read(&source, &source.tokens());
    Includes::read(path, &source, &directives)
}

/// Each header is a path and its code.
fn macros(headers: &[(&str, &str)]) -> Macros {
    let mut macros = Macros::default();
    for (path, code) in headers {
        macros.add(path, &Source::new(code.as_bytes()));
    }
    macros
}

fn paths(headers: &Headers, ids: impl IntoIterator<Item = u32>) -> Vec<&str> {
    ids.into_iter().map(|id| headers.path(id)).collect()
}

#[test]
fn headers_of_each_include() {
    let macros = macros(&[
        ("src/a.h", "#include \"b.h\""),
        ("src/b.h", ""),
        ("arch/arm/asm/page.h", ""),
        ("arch/x86/asm/page.h", ""),
        ("src/c.c", ""),
    ]);
    let headers = macros.headers();
    let code = "
        #include <stdio.h>
        #include \"a.h\"
        #if A
        #include NAME
        #include <asm/page.h>
        #endif
        #include \"c.c\"";
    let includes = includes("src/main.c", code);
    let written: Vec<_> = includes.list.iter().map(|include| &*include.path).collect();
    assert_eq!(written, ["stdio.h", "a.h", "asm/page.h", "c.c"]);
    assert!(!includes.list[0].is_local);
    assert!(includes.list[1].is_local);
    assert_eq!(&code[includes.list[1].start..][..10], "#include \"");

    let possible = headers.possible(&includes);
    let possible: Vec<_> = possible
        .into_iter()
        .map(|found| paths(headers, found.headers))
        .collect();
    assert_eq!(
        possible,
        [
            &[][..],
            &["src/a.h"],
            &["arch/arm/asm/page.h", "arch/x86/asm/page.h"],
            &["src/c.c"]
        ]
    );
}

#[test]
fn copy_of_the_project() {
    let mut files = Vec::new();
    for name in 'a'..='l' {
        files.push(format!("include/linux/{name}.h"));
        files.push(format!("tools/include/linux/{name}.h"));
    }
    files.extend(["arch/x86/include/asm/a.h", "tools/fake/asm/a.h"].map(String::from));
    let files: Vec<_> = files.iter().map(|path| (path.as_str(), "")).collect();
    let macros = macros(&files);
    let headers = macros.headers();
    let seen = |path: &str, code: &str| {
        let seen = headers.seen_from(&includes(path, code));
        paths(headers, seen.iter())
    };
    // The headers of `tools` are only for its own files.
    let code = "#include <asm/a.h>\n#include <linux/a.h>";
    let expected = ["include/linux/a.h", "arch/x86/include/asm/a.h"];
    assert_eq!(seen("block/b.c", code), expected);
    let expected = ["tools/include/linux/a.h", "tools/fake/asm/a.h"];
    assert_eq!(seen("tools/lib/b.c", code), expected);
}

#[test]
fn headers_of_the_system() {
    let macros = macros(&[
        ("boot/power/stdint.h", ""),
        ("libc/include/assert.h", ""),
        ("include/errno.h", ""),
        ("boot/power/config.h", ""),
        ("net/time.h", ""),
    ]);
    let headers = macros.headers();
    let seen = |path: &str, code: &str| {
        let seen = headers.seen_from(&includes(path, code));
        paths(headers, seen.iter())
    };
    // The one of `boot/power` is only for the files around it.
    assert!(seen("net/a.c", "#include <stdint.h>").is_empty());
    assert!(seen("net/a.c", "#include <assert.h>").is_empty());
    let expected = ["boot/power/stdint.h"];
    assert_eq!(seen("boot/a.c", "#include <stdint.h>"), expected);
    // Between quotes too, when there is none next to the file.
    assert!(seen("net/a.c", "#include \"stdint.h\"").is_empty());
    assert_eq!(seen("boot/a.c", "#include \"stdint.h\""), expected);
    assert_eq!(seen("net/a.c", "#include <errno.h>"), ["include/errno.h"]);
    let expected = ["boot/power/config.h"];
    assert_eq!(seen("net/a.c", "#include <config.h>"), expected);
    // `<time.h>` is not looked for next to the file.
    let can_be_missing = |code: &str| {
        let possible = headers.possible(&includes("net/a.c", code));
        assert_eq!(paths(headers, possible[0].headers.clone()), ["net/time.h"]);
        possible[0].can_be_missing
    };
    assert!(!can_be_missing("#include \"time.h\""));
    assert!(can_be_missing("#include <time.h>"));
}

#[test]
fn header_made_for_a_test() {
    let macros = macros(&[
        ("core/test_apps/stub/config.h", ""),
        ("core/include/core.h", "#include \"config.h\""),
        ("core/test_apps/check.h", "#include \"config.h\""),
        ("core/include/all.h", ""),
    ]);
    let headers = macros.headers();
    let config = headers.find("core/test_apps/stub/config.h").unwrap();
    // It is the only one, but the build usually makes another one.
    for (path, expected) in [("net/a.c", true), ("core/test_apps/main/a.c", false)] {
        let file = includes(path, "#include \"config.h\"");
        let possible = &headers.possible(&file)[0];
        assert_eq!(possible.headers, [config]);
        assert_eq!(possible.can_be_missing, expected, "{path}");
        assert_eq!(headers.always(&file).includes(config), !expected, "{path}");
    }
    let always = |code: &str| headers.always(&includes("net/a.c", code)).includes(config);
    assert!(!always("#include \"core.h\""));
    // `check.h` is for the same tests, but is itself doubtful for this file.
    assert!(!always("#include \"check.h\""));
    let core = headers.possible(&includes("net/a.c", "#include \"all.h\""));
    assert!(!core[0].can_be_missing);
}

#[test]
fn includes_of_another_language() {
    let code = b"#include \"a.h\"\n.text\n  # include <b/c.h>\n// #include \"d.h\"\n";
    let found = Includes::find("start.S", code);
    let list: Vec<_> = found.list.iter().collect();
    let list = list.iter().map(|one| (one.start, &*one.path, one.is_local));
    let list: Vec<_> = list.collect();
    assert_eq!(list, [(0, "a.h", true), (21, "b/c.h", false)]);
}

#[test]
fn headers_seen_from_a_file() {
    let macros = macros(&[
        ("a.h", "#include \"b.h\""),
        ("b.h", "#include \"a.h\""),
        ("c.h", ""),
        ("d.h", "#include \"c.h\""),
    ]);
    let headers = macros.headers();
    let seen = headers.seen_from(&includes("main.c", "#include \"a.h\""));
    assert_eq!(paths(headers, seen.iter()), ["a.h", "b.h"]);
    assert!(seen.contains(headers.find("b.h").unwrap()));
    assert!(!seen.contains(headers.find("c.h").unwrap()));
    assert_eq!(headers.find("e.h"), None);
}

#[test]
fn files_that_are_included() {
    let mut included = IncludedFiles::default();
    let code = b"#include \"a.h\"\n  # include <x/commands.def> // table\n#include NAME\n";
    included.add("src/main.c", code);
    let mut others = IncludedFiles::default();
    let code = b"int a;\r\n#include \"../b.c\"\r\n#includes \"c.c\"\n#include \"far.inc\"";
    others.add("src/lib/lib.c", code);
    included.join(others);
    let headers = included.headers(
        [
            "src/a.h",
            "src/never_included.h",
            "x/commands.def",
            "y/commands.def",
            "src/b.c",
            "other/b.c",
            "src/c.c",
            "src/main.c",
            "include/far.inc",
        ]
        .map(str::to_owned),
    );
    assert_eq!(
        headers,
        [
            "include/far.inc",
            "src/a.h",
            "src/b.c",
            "src/never_included.h",
            "x/commands.def"
        ]
    );
}

#[test]
fn header_with_the_name_of_what_it_includes() {
    let files = [
        ("include/machine/endian.h", "#include <endian.h>"),
        ("include/endian.h", "int endian;"),
        ("glib/glib.h", "#include <glib.h>"),
    ];
    let mut macros = Macros::default();
    for (path, code) in files {
        macros.add(path, &Source::new(code.as_bytes()));
    }
    let headers = macros.headers();
    let seen = |path: &str| -> Vec<&str> {
        let seen = headers.seen_from_header(headers.find(path).unwrap());
        seen.iter().map(|id| headers.path(id)).collect()
    };
    assert_eq!(seen("include/machine/endian.h"), ["include/endian.h"]);
    assert!(seen("glib/glib.h").is_empty());
}
