use c_parser::{
    BuildWhen, Candidates, Directives, Headers, IncludedFiles, Includes, Macros, SearchFolder,
    SearchPath, SearchPaths, Source,
};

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

fn way(folders: &[&str]) -> SearchPath {
    let folders = folders.iter().map(|path| SearchFolder {
        path: path.trim_end_matches('?').into(),
        when: match path.ends_with('?') {
            true => BuildWhen::Sometimes,
            false => BuildWhen::Always,
        },
        is_quoted: false,
    });
    SearchPath {
        folders: folders.collect(),
        ..SearchPath::default()
    }
}

/// What each `#include` of a file can be, when these files are compiled in these ways. `?` when it
/// can be missing.
fn known(
    headers: &[(&str, &str)],
    files: &[(&str, &str, &[SearchPath])],
    file: usize,
) -> Vec<String> {
    let mut macros = macros(headers);
    let compiled = files
        .iter()
        .map(|(path, code, ways)| (includes(path, code), ways.to_vec()));
    macros.set_search_paths(compiled);
    let headers = macros.headers();
    let (path, code, _) = files[file];
    let possible = headers.possible(&includes(path, code)).into_iter();
    let show = |found: Candidates| {
        let doubt = if found.can_be_missing { "?" } else { "" };
        paths(headers, found.headers).join(" ") + doubt
    };
    possible.map(show).collect()
}

#[test]
fn folders_of_the_compiler() {
    let headers = [
        ("a/config.h", ""),
        ("b/config.h", ""),
        ("b/sub/config.h", ""),
        ("compat/stdint.h", ""),
        ("src/near.h", ""),
    ];
    let code =
        "#include \"config.h\"\n#include <stdint.h>\n#include \"near.h\"\n#include <sub/config.h>";
    let find = |ways: &[SearchPath]| known(&headers, &[("src/main.c", code, ways)], 0);
    // The first folder that has it.
    assert_eq!(
        find(&[way(&["b", "a"])]),
        ["b/config.h", "?", "src/near.h", "b/sub/config.h"]
    );
    assert_eq!(
        find(&[way(&["a", "compat"])])[..2],
        ["a/config.h", "compat/stdint.h"]
    );
    // A folder that depends on the configuration.
    assert_eq!(find(&[way(&["a?", "b"])])[0], "a/config.h b/config.h");
    assert_eq!(find(&[way(&["a?"])])[0], "a/config.h");
    // Without this folder, `<a.h>` can be the one of the system.
    assert_eq!(find(&[way(&["b?"])])[3], "b/sub/config.h?");
    // The file is compiled in two ways.
    assert_eq!(
        find(&[way(&["a"]), way(&["b"])])[0],
        "a/config.h b/config.h"
    );
    // Nobody compiles a file without its header: the first way is only not known well.
    assert_eq!(find(&[way(&[]), way(&["b"])])[0], "b/config.h");
    assert_eq!(find(&[way(&[])])[0], "?");
}

/// The build makes `asm/arch`, a link to the folder of the chip.
#[test]
fn links_made_by_the_build() {
    let headers = [
        ("arch/arm/include/asm/arch-one/clock.h", ""),
        ("arch/arm/include/asm/arch-two/clock.h", ""),
        ("arch/arm/mach-three/include/mach/clock.h", ""),
        ("arch/arm/include/asm/arch-two/only.h", ""),
    ];
    let code = "#include <asm/arch/clock.h>\n#include <asm/arch/only.h>\n#include <asm/arch-one/clock.h>\n\
                #include <asm/arch/none.h>";
    let mut macros = macros(&headers);
    let file = includes("a.c", code);
    let folder = SearchPath {
        is_complete: true,
        ..way(&["arch/arm/include"])
    };
    let link = |real: &str| ("arch/arm/include/asm/arch".into(), real.into());
    let links = vec![
        link("arch/arm/include/asm/arch-one"),
        link("arch/arm/include/asm/arch-two"),
        link("arch/arm/mach-three/include/mach"),
    ];
    macros.set_paths(SearchPaths::new([(file.clone(), vec![folder])]).with_links(links));
    let found = macros.headers();
    let possible = found.possible(&file).into_iter();
    let possible: Vec<_> = possible.map(|one| paths(found, one.headers)).collect();
    assert_eq!(possible[0].len(), 3);
    assert_eq!(possible[1], ["arch/arm/include/asm/arch-two/only.h"]);
    assert_eq!(possible[2], ["arch/arm/include/asm/arch-one/clock.h"]);
    assert!(possible[3].is_empty());
}

#[test]
fn headers_have_the_folders_of_their_files() {
    let headers = [
        ("inc/common.h", "#include \"config.h\""),
        ("a/config.h", "#include <only_a.h>"),
        ("b/config.h", ""),
        ("a/only_a.h", ""),
    ];
    let code = "#include <common.h>";
    let mut macros = macros(&headers);
    let a = (includes("a.c", code), vec![way(&["inc", "a"])]);
    let b = (includes("b.c", code), vec![way(&["inc", "b"])]);
    macros.set_search_paths([a, b]);
    let found = macros.headers();
    let seen = |path| paths(found, found.seen_from(&includes(path, code)).iter());
    assert_eq!(seen("a.c"), ["inc/common.h", "a/config.h", "a/only_a.h"]);
    assert_eq!(seen("b.c"), ["inc/common.h", "b/config.h"]);
    // Alone, the header can be read by both files.
    let common = found.possible(&includes("inc/common.h", headers[0].1));
    assert_eq!(
        paths(found, common[0].headers.iter().copied()),
        ["a/config.h", "b/config.h"]
    );
    assert!(!common[0].can_be_missing);
}

/// A header that many files include is all that it is for each of them.
#[test]
fn header_of_many_files() {
    let common = "#include \"config.h\"\n#include <only.h>\n#include <common.h>";
    let mut headers = vec![
        ("inc/common.h".to_owned(), common),
        ("sys/common.h".to_owned(), ""),
    ];
    for number in 0..6 {
        headers.push((format!("c{number}/config.h"), ""));
    }
    headers.extend([1, 4].map(|number| (format!("c{number}/only.h"), "")));
    let headers: Vec<_> = headers
        .iter()
        .map(|(path, code)| (&**path, *code))
        .collect();
    let code = "#include <common.h>";
    let mut macros = macros(&headers);
    let names: Vec<_> = (0..6).map(|number| format!("{number}.c")).collect();
    let folders: Vec<_> = (0..6).map(|number| format!("c{number}")).collect();
    let files = names.iter().zip(&folders);
    // The last one is only there in some builds.
    let files = files.map(|(name, folder)| match &**name {
        "5.c" => (
            includes(name, code),
            vec![way(&["inc", "c0?", folder, "sys"])],
        ),
        _ => (includes(name, code), vec![way(&["inc", folder, "sys"])]),
    });
    macros.set_search_paths(files.collect::<Vec<_>>());
    let found = macros.headers();
    let seen = |path: &str| paths(found, found.seen_from(&includes(path, code)).iter());
    assert_eq!(seen("3.c"), ["inc/common.h", "sys/common.h", "c3/config.h"]);
    assert_eq!(
        seen("4.c"),
        ["inc/common.h", "sys/common.h", "c4/config.h", "c4/only.h"]
    );
    assert_eq!(
        seen("5.c"),
        ["inc/common.h", "sys/common.h", "c0/config.h", "c5/config.h"]
    );
    let includes = includes("inc/common.h", common);
    let possible = found.possible(&includes).into_iter();
    let possible: Vec<_> = possible.map(|one| paths(found, one.headers)).collect();
    let all: Vec<_> = (0..6).map(|number| format!("c{number}/config.h")).collect();
    assert_eq!(possible[0], all);
    assert_eq!(possible[1], ["c1/only.h", "c4/only.h"]);
    // A header that includes its own name wants the next one.
    assert_eq!(possible[2], ["sys/common.h"]);
    // The same one is in two folders for one of the files.
    let ways = found.in_folders(&includes, &includes, &includes.list[0], false);
    let ways = ways.unwrap().into_iter();
    let ways: Vec<_> = ways.map(|way| way.headers.len()).collect();
    assert_eq!(ways, [1, 2, 1, 1, 1, 1]);
}

#[test]
fn compiled_file_that_another_one_includes() {
    let headers = [("a/config.h", ""), ("b/config.h", ""), ("src/expr.c", "")];
    let own = "#include \"config.h\"";
    let files: [(&str, &str, &[SearchPath]); 2] = [
        ("src/expr.c", own, &[way(&["a"])]),
        ("src/vset.c", "#include \"expr.c\"", &[way(&["b"])]),
    ];
    assert_eq!(known(&headers, &files, 0), ["a/config.h b/config.h"]);
    assert_eq!(known(&headers, &files[..1], 0), ["a/config.h"]);
}

/// Another tool also compiles `main.c`: the two copies of the library stay possible, each with its own
/// headers.
#[test]
fn another_tool_that_is_not_read() {
    let headers = [
        ("one/lib/m/a.h", "#include \"m/b.h\""),
        ("one/lib/m/b.h", ""),
        ("two/lib/m/a.h", "#include \"m/b.h\""),
        ("two/lib/m/b.h", ""),
    ];
    let code = "#include \"m/a.h\"";
    let mut macros = macros(&headers);
    let unknown = SearchPath {
        is_unknown: true,
        ..SearchPath::default()
    };
    macros.set_search_paths([(includes("app/main.c", code), vec![unknown, way(&[])])]);
    let found = macros.headers();
    let main = includes("app/main.c", code);
    let seen: Vec<_> = found.seen_from(&main).iter().collect();
    assert_eq!(seen.len(), 4);
    let always = found.always(&main);
    assert!(!seen.iter().any(|&id| always.includes(id)));
}
