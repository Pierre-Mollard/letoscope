//! Formatting: only the spaces and the line ends.

use c_queries::{Style, apply, format};

const LINUX: &str = "IndentWidth: 8\nContinuationIndentWidth: 8\nUseTab: Always\nBreakBeforeBraces: Linux\nCpp11BracedListStyle: false\nIndentGotoLabels: false\nAlignTrailingComments: false\nKeepEmptyLinesAtTheStartOfBlocks: false\nForEachMacros: [list_for_each]\nSpaceBeforeParens: ControlStatementsExceptForEachMacros\n";

fn formatted(style: &str, code: &str) -> String {
    let (style, _) = Style::read(style);
    let is_type = |name: &str| name == "foo";
    let changes = format("a.c", code.as_bytes(), 0..code.len(), &style, &is_type).unwrap();
    String::from_utf8(apply(code.as_bytes(), &changes)).unwrap()
}

/// `→` is a tab.
fn check(style: &str, code: &str, expected: &str) {
    let (code, expected) = (code.replace('→', "\t"), expected.replace('→', "\t"));
    let found = formatted(style, &code);
    assert_eq!(found, expected, "{}", found.replace('\t', "→"));
    assert_eq!(
        formatted(style, &found),
        found,
        "the second time changes nothing"
    );
}

#[test]
fn next_version_of_c() {
    let code = "void f(int n)\n{\nouter:\n  for (;;)\n    break   outer;\n  if (int a=f( n );a>1)\n    n=a;\n}\n";
    let expected = "void f(int n)\n{\nouter:\n  for (;;)\n    break outer;\n  if (int a = f(n); a > 1)\n    n = a;\n}\n";
    check("BreakBeforeBraces: Linux\n", code, expected);
}

#[test]
fn indentation() {
    check(
        LINUX,
        "\
int f(int a)
{


  if (a)
  g();
    else if (b) {
  h();

    } else
      while (c)
        i();
  switch (a) {
      case 1:
     a = 2;
      break;
  default: {
  b();
  }
  }
  do {
  c();
  } while (a);
  for (;;)
  list_for_each(a, b)
  d();
 out:
  return 0;
}
",
        "\
int f(int a)
{
→if (a)
→→g();
→else if (b) {
→→h();

→} else
→→while (c)
→→→i();
→switch (a) {
→case 1:
→→a = 2;
→→break;
→default: {
→→b();
→}
→}
→do {
→→c();
→} while (a);
→for (;;)
→→list_for_each(a, b)
→→→d();
out:
→return 0;
}
",
    );
}

#[test]
fn next_lines() {
    check(
        &format!("{LINUX}ColumnLimit: 0\n"),
        "\
static int f(int a,
  int b)
{
→g(a,
→  b, (c +
→ d));
→x = a &&
→   b;
→return a ||
→b;
→h(
→a);
→printf(\"a\"
→\"b\", c);
}
static struct foo x = {
.a = 1,
      .b = { 1,
  2 },
};
",
        "\
static int f(int a,
→     int b)
{
→g(a,
→  b, (c +
→      d));
→x = a &&
→    b;
→return a ||
→       b;
→h(
→→a);
→printf(\"a\"
→       \"b\", c);
}
static struct foo x = {
→.a = 1,
→.b = { 1,
→       2 },
};
",
    );
}

#[test]
fn spaces() {
    check(
        LINUX,
        "\
int  *f( int a,foo * b ,char*const*c)
{
→a=b*c+ -d- - e;
→if(a&&! b||*c&d)
→→x = (foo * )y;
→a -> b . c [ 1 ] ++;
→x = sizeof (a) * 2, y = a?b:c;
→for (i=0;i<3;i ++)
→→g ( &a,(unsigned char) b , -1 );
→foo *d = {1,2};
→int (*e)( int a ) = 0;  /* a */
→return( a );
}
struct a { unsigned b:1; };
",
        "\
int *f(int a, foo *b, char *const *c)
{
→a = b * c + -d - -e;
→if (a && !b || *c & d)
→→x = (foo *)y;
→a->b.c[1]++;
→x = sizeof(a) * 2, y = a ? b : c;
→for (i = 0; i < 3; i++)
→→g(&a, (unsigned char)b, -1);
→foo *d = { 1, 2 };
→int (*e)(int a) = 0; /* a */
→return (a);
}
struct a {
→unsigned b : 1;
};
",
    );
}

#[test]
fn braces() {
    let code = "int f(void) {\n  if (a) {\n    b();\n  }\n  else {\n    c();\n  }\n}\nstruct a\n{\n  int b;\n};\n";
    check(
        "BasedOnStyle: LLVM\n",
        code,
        "int f(void) {\n  if (a) {\n    b();\n  } else {\n    c();\n  }\n}\nstruct a {\n  int b;\n};\n",
    );
    check(
        "BreakBeforeBraces: Allman\n",
        code,
        "int f(void)\n{\n  if (a)\n  {\n    b();\n  }\n  else\n  {\n    c();\n  }\n}\nstruct a\n{\n  int b;\n};\n",
    );
}

/// All the sides, the macros and the comments.
#[test]
fn what_is_around() {
    check(
        LINUX,
        "\
#define A(a) do {   \\
  a; } while (0)
int f(void)
{
#ifdef A
  if (a) {
#else
  if (b) {
#endif
      /* some
       * words */
  c();
  }
  // clang-format off
  x  =  1;
  // clang-format on
  y  =  1;
  asm volatile(\"a\"  : \"b\"   : );
}
",
        "\
#define A(a) do {   \\
  a; } while (0)
int f(void)
{
#ifdef A
→if (a) {
#else
→if (b) {
#endif
→→/* some
→→ * words */
→→c();
→}
→// clang-format off
  x  =  1;
→// clang-format on
→y = 1;
→asm volatile(\"a\"  : \"b\"   : );
}
",
    );
}

#[test]
fn some_lines() {
    let (style, _) = Style::read(LINUX);
    let code = "int f(void)\n{\n  a();\n  b();\n  c();\n}\n";
    let start = code.find("  b").unwrap();
    let changes = format("a.c", code.as_bytes(), start..start + 6, &style, &|_| false).unwrap();
    let new = apply(code.as_bytes(), &changes);
    assert_eq!(
        String::from_utf8(new).unwrap(),
        "int f(void)\n{\n  a();\n\tb();\n  c();\n}\n"
    );
}

const LONG_LINES: &str = "\
static int __maybe_unused a_rather_long_function(struct device *dev, const struct of_device_id *match, int flags)
{
→if (first_condition(dev) && second_condition(match, flags) && (flags & (FIRST_FLAG | SECOND_FLAG))) return -EINVAL;
→dev_err(dev, \"a message that is quite long: %d\\n\", match->data->something->value, flags);
→value = readl(dev->base + REGISTER_OFFSET) & ~(FIRST_MASK | SECOND_MASK) | FIRST_VALUE;
→result = some_function_name(first_argument, other_function(second_argument, third), fourth);
→x = is_set ? the_first_value_of_the_choice(dev) : the_second_value_of_the_choice(match, 2);
→for (i = 0; i < ARRAY_SIZE(a_rather_long_table_name) && a_rather_long_table_name[i].name; i++) count++;
→switch (flags) {
→case 1: return 2;
→default: a = 1; break;
→}
→call(a,
→     b);
}
";

/// The expected texts are the ones of `clang-format` 18.
#[test]
fn long_lines() {
    let costs = "PenaltyBreakAssignment: 10\nPenaltyBreakBeforeFirstCallParameter: 30\nPenaltyExcessCharacter: 100\n";
    let style = format!(
        "{LINUX}{costs}BreakBeforeTernaryOperators: false\nAllowShortFunctionsOnASingleLine: None\n"
    );
    check(
        &style,
        LONG_LINES,
        "\
static int __maybe_unused a_rather_long_function(
→struct device *dev, const struct of_device_id *match, int flags)
{
→if (first_condition(dev) && second_condition(match, flags) &&
→    (flags & (FIRST_FLAG | SECOND_FLAG)))
→→return -EINVAL;
→dev_err(dev, \"a message that is quite long: %d\\n\",
→→match->data->something->value, flags);
→value = readl(dev->base + REGISTER_OFFSET) &
→→→~(FIRST_MASK | SECOND_MASK) |
→→FIRST_VALUE;
→result = some_function_name(
→→first_argument, other_function(second_argument, third), fourth);
→x = is_set ? the_first_value_of_the_choice(dev) :
→→     the_second_value_of_the_choice(match, 2);
→for (i = 0; i < ARRAY_SIZE(a_rather_long_table_name) &&
→→    a_rather_long_table_name[i].name;
→     i++)
→→count++;
→switch (flags) {
→case 1:
→→return 2;
→default:
→→a = 1;
→→break;
→}
→call(a, b);
}
",
    );
    check(
        "BasedOnStyle: LLVM\n",
        LONG_LINES,
        "\
static int __maybe_unused a_rather_long_function(
    struct device *dev, const struct of_device_id *match, int flags) {
  if (first_condition(dev) && second_condition(match, flags) &&
      (flags & (FIRST_FLAG | SECOND_FLAG)))
    return -EINVAL;
  dev_err(dev, \"a message that is quite long: %d\\n\",
          match->data->something->value, flags);
  value = readl(dev->base + REGISTER_OFFSET) & ~(FIRST_MASK | SECOND_MASK) |
          FIRST_VALUE;
  result = some_function_name(first_argument,
                              other_function(second_argument, third), fourth);
  x = is_set ? the_first_value_of_the_choice(dev)
             : the_second_value_of_the_choice(match, 2);
  for (i = 0; i < ARRAY_SIZE(a_rather_long_table_name) &&
              a_rather_long_table_name[i].name;
       i++)
    count++;
  switch (flags) {
  case 1:
    return 2;
  default:
    a = 1;
    break;
  }
  call(a, b);
}
",
    );
}

/// The lines of a list, the comments and the empty lines stay where the user put them.
#[test]
fn what_is_not_joined() {
    let code = "\
struct foo x = {
→.a = 1,
→.b = 2,
};
int f(int a, /* first */
      int b);
MODULE_A(\"a\")
MODULE_B(\"b\")
#define LONG(a) do { a; } while (0)
int g(void)
{
→asm(\"a\"
→    \"b\");
→return a ? b :

→       c;
}
";
    check(
        &format!("{LINUX}ColumnLimit: 20\nAllowShortFunctionsOnASingleLine: None\n"),
        code,
        code,
    );
}

#[test]
fn short_functions() {
    let code = "int f(void)\n{\n  return 1;\n}\nvoid g(void) {\n}\nint h(void) {\n  a();\n  return 1;\n}\n";
    check(
        "BasedOnStyle: LLVM\n",
        code,
        "int f(void) { return 1; }\nvoid g(void) {}\nint h(void) {\n  a();\n  return 1;\n}\n",
    );
    let none = "BasedOnStyle: LLVM\nAllowShortFunctionsOnASingleLine: None\n";
    let expected =
        "int f(void) {\n  return 1;\n}\nvoid g(void) {\n}\nint h(void) {\n  a();\n  return 1;\n}\n";
    check(none, code, expected);
}

#[test]
fn values_of_the_macros() {
    const ALIGNED: &str = "AlignConsecutiveMacros: Consecutive\nAlignEscapedNewlines: Left\n";
    let code = "\
#define A 1
#define LONGER    2
#define SUM(a, b) ((a) + (b))

#define B   3
#define LAST 4
int a;
";
    check(
        ALIGNED,
        code,
        "\
#define A         1
#define LONGER    2
#define SUM(a, b) ((a) + (b))

#define B    3
#define LAST 4
int a;
",
    );
    // Nothing asks it.
    check("IndentWidth: 4\n", code, code);
    check(
        ALIGNED,
        "#define RUN(a) \\\n    do {  \\\n        a();     \\\n    } while (0)\n",
        "#define RUN(a) \\\n    do {       \\\n        a();   \\\n    } while (0)\n",
    );
    check(
        "AlignEscapedNewlines: Right\nColumnLimit: 20\n",
        "#define RUN(a) \\\n    a()\n",
        "#define RUN(a)     \\\n    a()\n",
    );
}

#[test]
fn long_comments() {
    const SHORT: &str = "ColumnLimit: 30\nIndentWidth: 4\n";
    check(
        SHORT,
        "// One two three four five six seven\n// eight nine.\nint a;\n",
        "// One two three four five six\n// seven eight nine.\nint a;\n",
    );
    check(
        SHORT,
        "/* One two three four five six seven eight. */\nint a;\n",
        "/* One two three four five six\n * seven eight. */\nint a;\n",
    );
    check(
        SHORT,
        "/*\n * One two three four five six seven\n * - a list\n */\nint a;\n",
        "/*\n * One two three four five six\n * seven\n * - a list\n */\nint a;\n",
    );
    check(SHORT, "//one\nint a;\n", "// one\nint a;\n");
    for (style, code) in [
        (
            SHORT,
            "// https://example.com/a/very/long/address\nint a;\n",
        ),
        (SHORT, "// clang-format off: one two three four\nint a;\n"),
        (
            "ColumnLimit: 30\nReflowComments: false\n",
            "// One two three four five six seven\nint a;\n",
        ),
        (
            "ColumnLimit: 30\nCommentPragmas: '^ SPDX'\n",
            "// SPDX one two three four five six\nint a;\n",
        ),
        (
            "ColumnLimit: 0\n",
            "// One two three four five six seven\nint a;\n",
        ),
    ] {
        check(style, code, code);
    }
}

#[test]
fn long_texts() {
    let code = "const char *a =\n    \"one two three four five six\";\n";
    let expected = "const char *a =\n    \"one two three \"\n    \"four five six\";\n";
    check("ColumnLimit: 24\n", code, expected);
    check("ColumnLimit: 24\nBreakStringLiterals: false\n", code, code);
}

#[test]
fn order_of_the_includes() {
    let code = "#include <zlib.h>\n#include \"b.h\"\n#include <stdio.h>\n#include \"a.h\"\n#include \"B.h\"\n\n#include \"d.h\"\n#include \"c.h\"\n";
    // The header of the file itself is the first one.
    check(
        "SortIncludes: CaseSensitive\n",
        code,
        "#include \"a.h\"\n#include \"B.h\"\n#include \"b.h\"\n#include <stdio.h>\n#include <zlib.h>\n\n#include \"c.h\"\n#include \"d.h\"\n",
    );
    check("SortIncludes: Never\n", code, code);
    // In C, the order can matter: it has to be asked.
    check("IndentWidth: 4\n", code, code);
}

#[test]
fn settings_that_are_not_followed() {
    let unknown = |text: &str| Style::read(text).1;
    let text = "IndentWidth: 4\nInsertBraces: true\nBreakBeforeBinaryOperators: None\nAlwaysBreakAfterReturnType: All\nSpacesInAngles: Never\nNewerThanUs: 1\n";
    assert_eq!(
        unknown(text),
        ["InsertBraces", "AlwaysBreakAfterReturnType", "NewerThanUs"]
    );
    let order = "SortIncludes: true\nIncludeCategories:\n  - Regex: '^<sys/'\n    Priority: 1\n";
    assert_eq!(unknown(order), ["IncludeCategories"]);
}
