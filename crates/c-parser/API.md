# c-parser: API and extracted data

Everything the parser gives for one file. `README.md` explains how it works inside.

## Overview

```text
bytes of a file
   │  Source::new
   ▼
Source ── CFile::read ──► CFile
                          ├─ tokens: Vec<Token>           every piece of the text
                          ├─ directives: Directives       the lines that start with #
                          │   ├─ list: Vec<Directive>        includes, macros, #if...
                          │   ├─ branches (by BranchId)      each side of each #if
                          │   ├─ broken_guard
                          │   └─ problems: Vec<Problem>
                          ├─ declarations: Declarations   what is outside the functions
                          │   ├─ list: Vec<Declaration>      functions, types, variables...
                          │   └─ problems: Vec<Problem>
                          └─ info: FileInfo               the file as a whole
```

```rust
use c_parser::{CFile, DeclarationKind, Source};

let source = Source::new(b"#ifdef SMP\nint push(int a);\n#endif\n");
let file = CFile::read(&source);

let push = &file.declarations.list[0];
assert_eq!(push.kind, DeclarationKind::Function);
assert_eq!(&*source.text(&push.name.unwrap()), b"push");
assert!(!push.defined); // Only announced: it has no body.
assert_eq!(push.condition.to_string(), "defined(SMP)");
assert_eq!(source.position(push.offset()).line, 2);

let words: Vec<_> = push.text.iter().map(|&at| source.text(&file.tokens[at])).collect();
assert_eq!(words.concat(), b"intpush(inta)");
```

The parser never copies the code: it gives places in it, so `Source` must be kept to read a text.
There are two sorts of places:

| Place | Used by |
|---|---|
| **Offset**: bytes from the start of the file | all the `start`, `end`, `offset`, and the ranges `range`, `content`, `skipped`, `Declaration::body` |
| **Index**: position in `CFile::tokens` | `Declaration::text`, `Macro::body`, `Include::Computed` |

The end of a range is always excluded.

## `Source`: the text

| Function | Gives |
|---|---|
| `Source::new(&[u8])` | the source. Bytes, because old files are not always in UTF-8 |
| `bytes()` | the whole file |
| `tokens()` | the tokens alone, without the other steps |
| `position(offset)` | `Position { line, column }`, both from 1, the column in bytes |
| `raw_text(&token)` | the token exactly as written |
| `text(&token)` | the token as a compiler sees it: a word cut by a `\` at the end of a line is joined |

## `CFile`: everything about one file

`CFile::read(&source)` does all the steps. Each one can also be called alone, with the results of
the previous ones: `Directives::read`, `Declarations::read`, `FileInfo::read`.

## `Token`: a piece of the text

| Field | Type | Meaning |
|---|---|---|
| `kind` | `TokenKind` | see below |
| `start`, `end` | `usize` | its offsets |
| `closed` | `bool` | false for a string, a character or a comment that is never closed |

Tokens follow each other without any gap: put back together, they give the original file.

| `TokenKind` | Example |
|---|---|
| `Word` | `int`, `queue_push`: names and keywords are not separated |
| `Number` | `42`, `0x1F`, `1.5e3` |
| `String` | `"text"`, `L"text"` |
| `Character` | `'a'` |
| `HeaderName` | `<stddef.h>` or `"item.h"`, only after `#include` |
| `Symbol` | `{`, `->`, `<<=`, `#` |
| `LineComment`, `BlockComment` | `// ...`, `/* ... */` |
| `Space` | spaces and tabs |
| `Newline` | an end of line, except inside a comment or after a `\` |
| `Unknown` | something that has no meaning in C |

`kind.is_significant()` is false for spaces, ends of line and comments.

For example, `int a;` gives:

```text
Token { kind: Word,   start: 0, end: 3, closed: true }    int
Token { kind: Space,  start: 3, end: 4, closed: true }
Token { kind: Word,   start: 4, end: 5, closed: true }    a
Token { kind: Symbol, start: 5, end: 6, closed: true }    ;
```

## `Directives`: the lines that start with `#`

| Field or function | Gives |
|---|---|
| `list` | the `Directive`s, in the order of the file |
| `problems` | what could not be read |
| `broken_guard` | the same as in `FileInfo` |
| `branch(id)` | a `Branch` |
| `branch_at(offset)` | the branch that contains this place, `None` outside every `#if` |
| `condition_at(offset)` | the full `Condition` of this place |
| `full_condition(branch)` | the full `Condition` of a branch, its parents included |

### `Directive`

| Field | Type | Meaning |
|---|---|---|
| `kind` | `DirectiveKind` | see below |
| `start`, `end` | `usize` | from the `#` to the end of the line, without a final comment |
| `branch` | `Option<BranchId>` | the branch around it. For an `#else`, the one around the whole `#if` |

| `DirectiveKind` | For | Data |
|---|---|---|
| `Include(Include)` | `#include` | `System(Token)` for `<a.h>`, `Local(Token)` for `"a.h"`, `Computed(indexes)` when the name comes from a macro |
| `Define(Macro)` | `#define` | see below |
| `Undef(Token)` | `#undef` | the name |
| `Branch(BranchId)` | `#if`, `#ifdef`, `#ifndef`, `#elif`, `#else` | the branch it starts |
| `Endif` | `#endif` | |
| `Error` | `#error` | |
| `Other` | `#pragma`, `#warning`... | |
| `Invalid` | what could not be read | also in `problems` |

An `#include` gives the name as written: finding the file is not the work of the parser.

### `Macro`

| Field | Type | Meaning |
|---|---|---|
| `name` | `Token` | |
| `parameters` | `Option<Vec<Token>>` | `None` for `#define A 1`, an empty list for `#define A() 1` |
| `variadic` | `bool` | the last parameter takes all the remaining arguments (`...`) |
| `body` | `Range<usize>` | the indexes of the tokens that replace the macro |

### `Branch`: one side of an `#if`

| Field | Type | Meaning |
|---|---|---|
| `parent` | `Option<BranchId>` | the branch around the whole `#if` |
| `condition` | `Condition` | what this side needs, without its parents. An `#else` contains the refusal of the previous sides |
| `otherwise` | `Condition` | for the last side: what must be true for no side to be taken |
| `guard` | `Option<String>` | the macro, when the `#if` only prevents double inclusion. The condition is then `Always` |
| `content` | `Range<usize>` | the lines inside |

### `Condition`: when some code is compiled

| Value | Shown as |
|---|---|
| `Always`, `Never` | `always`, `never` (`#if 0`) |
| `Defined(name)` | `defined(A)` |
| `Test(text)` | `VERSION >= 3`, kept as a text |
| `Not(condition)` | `!defined(A)` |
| `All(conditions)`, `Any(conditions)` | `defined(A) && defined(B)`, `defined(A) \|\| defined(B)` |

`Condition::all`, `Condition::any` and `negated` combine them. A condition holds where the `#if`
is written: a macro can be defined or removed later in the file.

## `Declarations`: what is outside the functions

`list` gives the `Declaration`s, in the order of the file, and `problems` what could not be read.

### `Declaration`

| Field | Type | Meaning |
|---|---|---|
| `kind` | `DeclarationKind` | see below |
| `name` | `Option<Token>` | `None` for a struct, a union or an enum without a name |
| `defined` | `bool` | false when it only announces something: `int f(void);`, `extern int a;`, `struct a;`. Always false for a `MacroUse` |
| `is_static` | `bool` | private to the file |
| `condition` | `Condition` | when it is compiled |
| `range` | `Range<usize>` | the whole declaration, from its first word |
| `body` | `Option<Range<usize>>` | the braces of a function or of a type, included |
| `text` | `Vec<usize>` | the tokens that describe it, such as the signature of a function, without the attributes, the first value and what is in the braces |

`offset()` gives the place to show: the name, or the start when there is none.

| `DeclarationKind` | Example |
|---|---|
| `Function` | `int f(void) { }`, `int f(void);` |
| `Variable` | `int a;`, `extern int a;` |
| `Typedef` | `typedef int number;` |
| `Struct`, `Union`, `Enum` | `struct a { int b; };`, `struct a;` |
| `MacroUse` | `EXPORT_SYMBOL(f);`: what it declares is not known |

One statement can give several declarations: `typedef struct a { } a_t;` gives a `Struct` and a
`Typedef`, and `int a, b;` gives two `Variable`s.

The same name can be there several times, once for each version that the `#if` make:

```text
#ifdef B
int f(int a) { }      Function f, defined, when defined(B)
#else
int f(void) { }       Function f, defined, when !defined(B)
#endif
```

## `FileInfo`: the file as a whole

| Field | Type | Meaning |
|---|---|---|
| `guard` | `Option<String>` | the macro that protects the file against double inclusion |
| `broken_guard` | `Option<BrokenGuard>` | a guard that doesn't work: its `name`, and the `reason`, `NeverDefined` or `CodeOutside` |
| `pragma_once` | `bool` | `#pragma once` |
| `lines` | `LineCounts` | `code`, `comment`, `blank`, and `skipped`, the lines of code not understood |
| `skipped` | `Vec<Skipped>` | the parts not understood: their `range`, and the `kind` of problem |
| `generated` | `bool` | a comment at the top says that a tool wrote the file |
| `license` | `Option<String>` | from `SPDX-License-Identifier` |
| `description` | `Option<String>` | the comment at the top |
| `has_assembly_part` | `bool` | some parts are only for assembly code |
| `has_main` | `bool` | it defines `main` |

`is_protected()` is true with a guard or a `#pragma once`. `lines.total()` counts all the lines,
and `lines.coverage()` gives the share of the code that was understood, from 0 to 1.

## `Problem`: what could not be read

| Field | Type | Meaning |
|---|---|---|
| `offset` | `usize` | where it is |
| `kind` | `ProblemKind` | see below |
| `skipped` | `Option<Range<usize>>` | the code left out. `None` when everything was still used |

| In the directives | |
|---|---|
| `UnknownDirective` | `#foo` |
| `MissingName` | `#define` or `#ifdef` alone |
| `InvalidParameters` | `#define A(1)` |
| `InvalidCondition` | `#if (A` |
| `WithoutIf` | an `#else` or an `#endif` without `#if` |
| `AfterElse` | an `#elif` or an `#else` after the `#else` |
| `IfNeverClosed` | an `#if` without `#endif` |

| In the declarations | |
|---|---|
| `NotUnderstood` | C++, assembly, or C that the parser doesn't know |
| `StatementOutsideFunction` | such as a `return`, usually because of a brace not matched before it |
| `BraceNeverClosed` | a `{` without `}` |
| `UnexpectedClosing` | a `)`, `]` or `}` that closes nothing |
| `TooManyVariants` | too many `#if` inside one declaration: not all the versions were read |

## What is not extracted

- The content of the functions: calls, uses of variables, local variables (LETO-16).
- The parameters of a function, the fields of a struct and the values of an enum, as data of their
  own. The parameters are only in `Declaration::text`, and the rest is inside `body`.
- A struct, a union or an enum without a name inside another one. With a name, it is in the list.
- `static_assert` and `asm(...)` outside the functions: ignored, without a `Problem`.
- The message of `#error`, and which directive an `Other` is: read the text from `start` to `end`.
