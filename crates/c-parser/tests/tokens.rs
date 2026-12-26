use c_parser::{Position, Source, TokenKind, TokenKind::*};

/// The tokens without the spaces and the ends of lines, after checking that nothing is lost.
fn tokens(code: &[u8]) -> Vec<(TokenKind, std::string::String, bool)> {
    let source = Source::new(code);
    let tokens = source.tokens();
    let mut end = 0;
    for token in &tokens {
        assert_eq!(token.start(), end, "gap or overlap");
        assert!(token.end() > token.start(), "empty token");
        end = token.end();
    }
    assert_eq!(end, code.len(), "the end of the file is missing");
    tokens
        .iter()
        .filter(|token| !matches!(token.kind, Space | Newline))
        .map(|token| {
            let text = std::string::String::from_utf8_lossy(&source.text(token)).into_owned();
            (token.kind, text, token.closed)
        })
        .collect()
}

#[track_caller]
fn check(code: &str, expected: &[(TokenKind, &str)]) {
    let found = tokens(code.as_bytes());
    let found: Vec<_> = found
        .iter()
        .map(|(kind, text, _)| (*kind, text.as_str()))
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn simple_code() {
    check(
        "int a=b->c+++1;",
        &[
            (Word, "int"),
            (Word, "a"),
            (Symbol, "="),
            (Word, "b"),
            (Symbol, "->"),
            (Word, "c"),
            (Symbol, "++"),
            (Symbol, "+"),
            (Number, "1"),
            (Symbol, ";"),
        ],
    );
}

#[test]
fn numbers() {
    check(
        "0x1F .5 1e+10 0x1p-3 1.f 10UL a.b ...",
        &[
            (Number, "0x1F"),
            (Number, ".5"),
            (Number, "1e+10"),
            (Number, "0x1p-3"),
            (Number, "1.f"),
            (Number, "10UL"),
            (Word, "a"),
            (Symbol, "."),
            (Word, "b"),
            (Symbol, "..."),
        ],
    );
}

#[test]
fn separators_in_numbers() {
    check(
        "1'000 0xFF'ff 0b1010'1010 1'0.0'1e1'0f 7'000UL",
        &[
            (Number, "1'000"),
            (Number, "0xFF'ff"),
            (Number, "0b1010'1010"),
            (Number, "1'0.0'1e1'0f"),
            (Number, "7'000UL"),
        ],
    );
    // In older versions of C, the `'` starts a character.
    check("1'a'", &[(Number, "1"), (Character, "'a'")]);
    check("1u'0'", &[(Number, "1u"), (Character, "'0'")]);
    check("a'0'", &[(Word, "a"), (Character, "'0'")]);
}

#[test]
fn characters_in_utf_8() {
    check(
        "u8'a' u8'\"' u8\"b\" u8 'c' u8x",
        &[
            (Character, "u8'a'"),
            (Character, "u8'\"'"),
            (String, "u8\"b\""),
            (Word, "u8"),
            (Character, "'c'"),
            (Word, "u8x"),
        ],
    );
}

#[test]
fn strings_and_characters() {
    check(
        r#""a\"b" L"w" u8"x" '\'' L'c' "/* no */" u8"#,
        &[
            (String, r#""a\"b""#),
            (String, r#"L"w""#),
            (String, r#"u8"x""#),
            (Character, r"'\''"),
            (Character, "L'c'"),
            (String, r#""/* no */""#),
            (Word, "u8"),
        ],
    );
}

#[test]
fn comments() {
    check(
        "a/* \"b\n * */c // d 'e\nf",
        &[
            (Word, "a"),
            (BlockComment, "/* \"b\n * */"),
            (Word, "c"),
            (LineComment, "// d 'e"),
            (Word, "f"),
        ],
    );
    check("/*/ a */b", &[(BlockComment, "/*/ a */"), (Word, "b")]);
}

#[test]
fn continued_lines() {
    check("in\\\nt a", &[(Word, "int"), (Word, "a")]);
    check("in\\  \r\nt a", &[(Word, "int"), (Word, "a")]);
    check("a\\\n+\\\n+", &[(Word, "a"), (Symbol, "++")]);
    check("// a\\\nb\nc", &[(LineComment, "// ab"), (Word, "c")]);
    check(
        "/\\\n* a *\\\n/b",
        &[(BlockComment, "/* a */"), (Word, "b")],
    );
    check("\"a\\\nb\"", &[(String, "\"ab\"")]);
}

#[test]
fn header_names() {
    check(
        "#include <sys//a.h> // b\n# include \"c\\d.h\"\n#include NAME\na < b > c",
        &[
            (Symbol, "#"),
            (Word, "include"),
            (HeaderName, "<sys//a.h>"),
            (LineComment, "// b"),
            (Symbol, "#"),
            (Word, "include"),
            (HeaderName, "\"c\\d.h\""),
            (Symbol, "#"),
            (Word, "include"),
            (Word, "NAME"),
            (Word, "a"),
            (Symbol, "<"),
            (Word, "b"),
            (Symbol, ">"),
            (Word, "c"),
        ],
    );
}

#[test]
fn never_closed() {
    for code in ["\"abc", "'a", "/* abc", "\"a\\", "/*\\\n"] {
        let found = tokens(code.as_bytes());
        assert_eq!(found.len(), 1, "{code:?}");
        assert!(!found[0].2, "{code:?}");
    }
    // Only the line is lost, not the rest of the file.
    assert_eq!(tokens(b"#error don't\nint").last().unwrap().1, "int");
}

#[test]
fn strange_bytes() {
    check(
        "a @ ` \\ b",
        &[
            (Word, "a"),
            (Unknown, "@"),
            (Unknown, "`"),
            (Unknown, "\\"),
            (Word, "b"),
        ],
    );
    // A UTF-8 mark at the start, then a name in Latin-1.
    let found = tokens(b"\xef\xbb\xbfint caf\xe9;\0");
    let kinds: Vec<_> = found.iter().map(|token| token.0).collect();
    assert_eq!(kinds, [Word, Word, Symbol, Unknown]);
}

#[test]
fn positions() {
    let at = |code: &str, name: &str| {
        let source = Source::new(code.as_bytes());
        let tokens = source.tokens();
        let token = tokens
            .iter()
            .find(|token| *source.text(token) == *name.as_bytes())
            .unwrap();
        let Position { line, column } = source.position(token.start());
        (line, column)
    };
    assert_eq!(at("x", "x"), (1, 1));
    assert_eq!(at("a\n  x", "x"), (2, 3));
    assert_eq!(at("a\r\n/*\r\n*/ x", "x"), (3, 4));
    assert_eq!(at("a \\\n x", "x"), (2, 2));
    // Lines of old Macs, then a stray `\r` that is not the end of a line.
    assert_eq!(at("// a\rb\rx", "x"), (3, 1));
    assert_eq!(at("a\r x\n", "x"), (1, 4));
}

#[test]
fn random_bytes_never_break_it() {
    let alphabet = b"a1.\"'\\\n\r/*<>#%: \tL8u\0\xe9e+-";
    let mut state = 1u64;
    for length in 0..5000 {
        let code: Vec<u8> = (0..length % 60)
            .map(|_| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                alphabet[(state >> 33) as usize % alphabet.len()]
            })
            .collect();
        tokens(&code);
    }
}
