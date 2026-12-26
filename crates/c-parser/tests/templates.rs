//! Templates such as `config.h.in`, that `./configure` reads to make `config.h`.

use c_parser::{
    CFile, DeclarationKind, DirectiveKind, IncludedFiles, Macros, Source, TokenKind, is_configured,
    is_header, is_template,
};

fn template(code: &str) -> Source<'_> {
    Source::of_file("config.h.in", code.as_bytes())
}

/// The significant tokens.
fn tokens<'a>(source: &Source<'a>) -> Vec<(TokenKind, &'a str)> {
    let tokens = source.tokens();
    let tokens = tokens.iter().filter(|token| token.kind.is_significant());
    let text = |bytes| std::str::from_utf8(bytes).unwrap();
    let found = tokens.map(|token| (token.kind, text(source.raw_text(token))));
    found.collect()
}

#[test]
fn paths() {
    assert!(is_template("a/config.h.in") && is_header("a/config.h.in"));
    assert!(!is_template("a/config.h") && is_header("a/config.h"));
    assert!(!is_template("Makefile.in") && !is_header("Makefile.in"));
    assert!(!is_header("a.c"));
}

#[test]
fn headers_that_configure_made() {
    let is_made = |header: &str| is_configured("src/config.h.in", header.as_bytes());
    for comment in [
        "/* src/config.h.  Generated from config.h.in by configure.  */",
        "/* A license.\n * config.h.  Generated from a.h.in, config.h.in by configure. */\nint a;",
        "// Generated from src/config.h.in by configure.",
        "/* config.h.  Generated automatically by configure.  */",
    ] {
        assert!(is_made(comment), "{comment}");
    }
    for comment in [
        "/* config.h.in.  Generated from configure.ac by autoheader.  */",
        "/* other.h.  Generated from other.h.in by configure.  */",
        "/* Generated from config.h.in by hand */",
        "char *a = \"Generated from config.h.in by configure.\";",
        "#define SIZE 8",
    ] {
        assert!(!is_made(comment), "{comment}");
    }
}

#[test]
fn an_unknown_text_is_one_word() {
    use TokenKind::{Symbol, Word};
    let source = template("void *@prefix@alloc_@BITS@2(a@);");
    let expected = [
        (Word, "void"),
        (Symbol, "*"),
        (Word, "@prefix@alloc_@BITS@2"),
        (Symbol, "("),
        (Word, "a"),
        (TokenKind::Unknown, "@"),
        (Symbol, ")"),
        (Symbol, ";"),
    ];
    assert_eq!(tokens(&source), expected);
    // Together, the tokens are still the whole file.
    let mut end = 0;
    for token in source.tokens() {
        assert_eq!(token.start(), end);
        end = token.end();
    }
    assert_eq!(end, source.bytes().len());
    // Elsewhere, it means nothing.
    let source = Source::of_file("config.h", b"@A@");
    assert_eq!(tokens(&source).len(), 3);
}

#[test]
fn the_build_decides() {
    let code = "#undef A\n#ifdef B\n# undef C\n#endif\n#if @D@\nint d;\n#endif\n#@NEXT@ <a.h>\n";
    let source = template(code);
    let file = CFile::read(&source);
    assert_eq!(file.directives.problems, []);
    let names = file
        .directives
        .list
        .iter()
        .filter_map(|one| match &one.kind {
            DirectiveKind::BuildDefine(name) => {
                let condition = file.directives.full_condition(one.branch).to_string();
                Some((source.text(name).into_owned(), condition))
            }
            DirectiveKind::Undef(_) => panic!("a real #undef"),
            _ => None,
        });
    let names: Vec<_> = names.collect();
    let expected = [
        (b"A".to_vec(), "always".to_owned()),
        (b"C".to_vec(), "defined(B)".to_owned()),
    ];
    assert_eq!(names, expected);
    let inside = code.find("int d;").unwrap();
    let condition = file.directives.condition_at(inside).to_string();
    assert_eq!(condition, "@D@");
    // In a real header, it is a real one.
    let source = Source::of_file("config.h", b"#undef A\n");
    let file = CFile::read(&source);
    assert!(matches!(
        file.directives.list[0].kind,
        DirectiveKind::Undef(_)
    ));
}

#[test]
fn a_template_in_place_of_a_header() {
    let mut macros = Macros::default();
    let code = "#undef HAVE_A\n#define DECLARE(name) int name##_get(void)\n\
                #define PRIVATE(name) int @prefix@##name(void)\n";
    macros.add("src/config.h.in", &template(code));
    macros.add("other/config.h", &Source::new(b""));
    let source = Source::new(b"#include \"config.h\"\nDECLARE(one);\nPRIVATE(two);\n");
    let file = CFile::read_with(&source, "src/main.c", &macros);
    let headers = macros.headers();
    let possible = &headers.possible(&file.includes)[0];
    assert_eq!(headers.path(possible.headers[0]), "src/config.h.in");
    assert!(possible.is_exact && possible.headers.len() == 1);
    assert_eq!(headers.find("src/config.h"), None);
    assert!(headers.find("src/config.h.in").is_some());
    let functions = file.declarations.list.iter();
    let functions = functions.filter(|one| one.kind == DeclarationKind::Function);
    let names: Vec<_> = functions.map(|one| one.full_name.as_deref()).collect();
    assert_eq!(names, [Some("one_get"), Some("@prefix@two")]);
}

#[test]
fn templates_that_something_includes() {
    let mut included = IncludedFiles::default();
    included.add("main.c", b"#include \"config.h\"\n#include <real.h>\n");
    included.add("config.h.in", b"#include \"sub/inner.h\"\n");
    included.add("sub/inner.h.in", b"");
    included.add("real.h.in", b"");
    included.add("unused.h.in", b"#include \"only.h\"\n");
    included.add("only.h.in", b"");
    let paths = [
        "config.h.in",
        "main.c",
        "only.h.in",
        "real.h",
        "real.h.in",
        "sub/inner.h.in",
        "unused.h.in",
    ];
    let headers = included.headers(paths.map(str::to_owned));
    // `real.h` is there: its template says nothing more.
    assert_eq!(headers, ["config.h.in", "real.h", "sub/inner.h.in"]);
    let mut unused = included.unused_templates(&headers);
    unused.sort();
    assert_eq!(unused, ["only.h.in", "real.h.in", "unused.h.in"]);
}
