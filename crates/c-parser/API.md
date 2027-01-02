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
                          ├─ includes: Includes           what the file includes
                          ├─ declarations: Declarations   what is outside the functions
                          │   ├─ list: Vec<Declaration>      functions, types, variables...
                          │   └─ problems: Vec<Problem>
                          ├─ uses: Uses                   what the code uses
                          │   ├─ list: Vec<Use>              calls, types, macros, variables...
                          │   ├─ in_macros: Vec<Use>         the same, inside the #defines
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
| `Source::of_file(path, &[u8])` | the same for a file of a project: `config.h.in` is read as a template, from its path |
| `is_template()` | whether it is one: `./configure` makes the real file from it |
| `bytes()` | the whole file |
| `tokens()` | the tokens alone, without the other steps |
| `position(offset)` | `Position { line, column }`, both from 1, the column in bytes |
| `raw_text(&token)` | the token exactly as written |
| `text(&token)` | the token as a compiler sees it: a word cut by a `\` at the end of a line is joined |

## `CFile`: everything about one file

| Function | Reads |
|---|---|
| `CFile::read(&source)` | a file alone: only the macros that it defines are known |
| `CFile::read_with(&source, path, &macros)` | a file with the macros of its project |

Each step can also be called alone, with the results of the previous ones: `Directives::read`,
`Declarations::read`, `Uses::read`, `FileInfo::read`. The macros are then left as they are written.

## `Macros`: the macros of a project

| Function | |
|---|---|
| `Macros::default()` | none |
| `add(path, &source)` | adds those of a header |
| `join(other)` | adds those of another `Macros`, to read the headers with several threads |
| `headers()` | the `Headers` that were added. `prepare()` on them does at once what the first file would wait for |
| `set_search_paths(files)` | says where the compiler looks for the headers of some files: for each one, its `Includes` and a `SearchPath` for each way to compile it. Before reading the files |
| `replace_file(&includes)` | takes the new `#include`s of one of these files, and gives the `Changes` |
| `replace(path, &source, users)` | reads a header again after a change, and gives the `Changes`. `users` are the paths of the files that include the header, directly or not. `None` when the header was never added |

`Changes` says which other files have to be read again:

| Field | |
|---|---|
| `headers` | the headers that lead to other ones now, with the same text: a new file includes them, and has other folders |
| `names` | the names that can now mean something else: every file that contains one of them |

When headers are added or removed, a new `Macros` is made with all of them, and `new.compare(&old, is_same)` gives a
`Comparison`. `is_same` says, from the path of a header, whether its text is the same:

| Function | |
|---|---|
| `names()` | as above |
| `leads_to_the_same(&old, &new)` | whether the `#include`s of a file lead to the same headers in both. `old` and `new` are its `Includes` |

A file with the same text, that leads to the same headers and contains none of these names, would be read in the same way.

A `SearchPath` has:

| Field | |
|---|---|
| `folders` | in order. Each `SearchFolder` has a `path`, `is_always` when it is there in all the builds, and `is_quoted` when it is only for `#include "a.h"` |
| `is_open` | some folders are not known: a header that isn't in the others can be any one with its name |
| `is_unknown` | nothing is known: the headers are the closest ones, as for a file that isn't given |

Give it all the headers, once. Some projects also include `.c`, `.def` or `.inc` files:
`IncludedFiles` finds them. Give it every `.c`, `.h` and `.h.in` file with `add(path, bytes)`, then
`headers(paths)` keeps the headers among the paths of all the files. `config.h.in` is a header when
something includes `config.h`, and this one is not at the same place. The paths are only used to follow the `#include`s: they must all
start from the same folder, as the one given to `read_with`. Nothing is read from the disk.

A macro can make several declarations and uses, all placed where it is written in the file. For
example, with `#define DEFINE_CALL(name, arg) long sys_##name(arg)`:

```text
DEFINE_CALL(close, int fd) { drop(fd); }

Function   name: `close`, full_name: "sys_close", range: from DEFINE_CALL to the last brace
Call       DEFINE_CALL
Call       drop
```

What comes only from the definition, with no name from the file, is not given: it is the same each
time, and the uses inside the definition are in `Uses::in_macros` of the header.

## `Headers`: which headers a file can see

They come from `Macros::headers`. Each header has a number, a `HeaderId`.

| Function | Gives |
|---|---|
| `possible(&includes)` | for each `#include` of a file, its `Candidates` (below) |
| `seen_from(&includes)` | the headers that a file includes, directly or not: a `Seen`, with `contains(id)` and `iter()` |
| `seen_from_header(id)` | the same for a header, kept for the next time |
| `seen_without(&includes, id)` | the same, if this header was empty |
| `always(&includes)` | what the file includes for sure, whatever each `#include` really is: an `Always`, with `includes(id)` |
| `has_search_path(&includes)` | whether all the folders of a file are known |
| `is_outside(&compiled, &file, &include)` | whether they don't have a header that one of the files that it sees includes |
| `with_same_name(&include)` | all the headers whose path ends like the one of an `#include` |
| `path(id)`, `find(path)` | the path of a header, or its number |
| `len()`, `is_empty()` | the number of headers |

`Candidates` says what an `#include` can be:

| Field | |
|---|---|
| `headers` | several when nothing says which one, such as `<asm/page.h>` in Linux. None when it is not in the project |
| `is_exact` | the path leads to this header from the folder of the file, or it is the first one in the known folders |
| `can_be_missing` | it can also be another header, which is not in the project: the only one that was found is in a folder of tests or examples, or has the name of a header of the system |
| `is_in_folders` | the path leads to one of them from the folder of the file, or from those that the build files give |

`Includes::find(path, bytes)` only looks for the `#include` lines, in a file that the parser can't
read, such as C++ or assembly.

`CFile::includes` is what they need: the path of the file, and the `list` of its `#include`s, with
their `start`, their `path` without the quotes, `is_local` for `"name"`, and `is_kept` when a comment says to keep
it: `// IWYU pragma: keep`. An `#include` whose name comes from a macro is not in it. `is_from_system()` says whether an `#include` usually comes
with the compiler or the system, such as `<stdio.h>` or `"stdio.h"`.

The closest header is chosen:

- When a folder repeats the layout of the project, such as `tools/include/linux/list.h` for
  `include/linux/list.h`, it is a copy: its headers are only for the files that are in it.
- A `<stdint.h>` of the project is only for the files near it. For the others, it is the one of
  the system.

## `Token`: a piece of the text

| Field | Type | Meaning |
|---|---|---|
| `kind` | `TokenKind` | see below |
| `start()`, `end()` | `usize` | its offsets |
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
| `BuildDefine(Token)` | `#undef` in a template: the build defines the macro, or doesn't | the name |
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
| `is_first` | `bool` | it is the side of the `#if` itself, and not of an `#elif` or an `#else` |

### `Condition`: when some code is compiled

| Value | Shown as |
|---|---|
| `Always`, `Never` | `always`, `never` (`#if 0`) |
| `Defined(name)` | `defined(A)` |
| `Test(text)` | `VERSION >= 3`, kept as a text |
| `Not(condition)` | `!defined(A)` |
| `All(conditions)`, `Any(conditions)` | `defined(A) && defined(B)`, `defined(A) \|\| defined(B)` |

`Condition::all`, `Condition::any` and `negated` combine them. `for_c` gives what is left for a C
compiler: `__cplusplus` and `__ASSEMBLER__` are never defined. A condition holds where the `#if`
is written: a macro can be defined or removed later in the file.

## `Declarations`: what is outside the functions

`list` gives the `Declaration`s, in the order of the file, and `problems` what could not be read.

### `Declaration`

| Field | Type | Meaning |
|---|---|---|
| `kind` | `DeclarationKind` | see below |
| `name` | `Option<Token>` | `None` for a struct, a union or an enum without a name |
| `full_name` | `Option<Box<str>>` | when a macro makes the name: `sys_close`, where `name` is `close`. Several declarations can then have the same `name` |
| `defined` | `bool` | false when it only announces something: `int f(void);`, `extern int a;`, `struct a;`. Always false for a `MacroUse` |
| `is_static` | `bool` | private to the file |
| `is_weak` | `bool` | `__attribute__((weak))` or `[[gnu::weak]]`: another definition with the same name takes its place |
| `alias` | `Option<Box<str>>` | `b` in `int a(void) __attribute__((alias("b")));`: `a` is only another name for it. `defined` is then false |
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
| `EnumValue` | `RED` in `enum color { RED };` |
| `MacroUse` | `MODULE_LICENSE("GPL");`: a macro that declares nothing, or whose definition is not known |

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

## `Uses`: what the code uses

`list` gives the `Use`s, in the order of the file: one for each place where a name is used, inside
and outside the functions. `within(&range)` gives those of a part of the file, such as the `range`
or the `body` of a declaration.

`in_macros` gives the uses inside the definitions of macros, and `within_macro(&range)` those of
one `#define`, from the `start` and the `end` of its directive. The parameters are left out.

The local variables and the parameters are left out, except to call a function through them. So are
the calls to a function defined inside another one (an extension of GNU). The
definition of a name is not searched: it can be in another file.

### `Use`

| Field | Type | Meaning |
|---|---|---|
| `name` | `Token` | |
| `full_name` | `Option<Box<str>>` | when a macro makes the name, as in a `Declaration` |
| `kind` | `UseKind` | see below |
| `field` | `Option<Token>` | the field that receives the value: `read` for `my_read` in `.read = my_read` or `a->read = my_read` |
| `is_local` | `bool` | a local variable or a parameter, only for a `PointerCall` |

Its condition is given by `directives.condition_at(name.start())`.

| `UseKind` | Example |
|---|---|
| `Call` | `f(a)`: a function, a macro, or a pointer defined in another file |
| `PointerCall` | `(*f)(a)`, `f[i](a)`, or `f(a)` when `f` is a variable of this file |
| `FieldCall` | `a->read(b)`: the name is `read` |
| `Value` | `a = b;`: a variable, a function that is not called, a value of an enum, or a macro |
| `Type` | `foo_t *a;` |
| `Struct`, `Union`, `Enum` | `struct a *b;` |
| `Macro` | `__init` in `static int __init f(void)`: a word that has no place in C |
| `ValueOrType` | `sizeof(a)`, when nothing in the file says which one it is |

## `Locals`: the names inside the functions

`CFile` doesn't have them. `Locals::read(&source, path, &macros)` reads them for one file, with the same
parameters as `CFile::read_with`: the variables and the parameters of the functions, their labels, the types
and the functions defined inside, and the parameters of the macros.

| Function | Gives |
|---|---|
| `names` | each place where one is written, in order: a `LocalName` with its `name`, and the offsets where it is `declared` |
| `at(offset)` | the one at an offset |
| `same_as(&one)` | all the places of the same thing, its declarations included |
| `global` | where a function declares something that isn't local: `extern int a;`, or `int f(void);` |

`declared` has several offsets when each side of an `#if` declares the name. In a declaration, it is the
declaration itself. When a macro declares the name without having it in its arguments, it is where the macro is
used.

```rust
use c_parser::{Locals, Macros, Source};

let source = Source::new(b"int f(int size) { return size; }");
let locals = Locals::read(&source, "a.c", &Macros::default());
let used = locals.at(25).unwrap();
assert_eq!(used.declared, [10]);
assert_eq!(locals.same_as(used).len(), 2);
```

## `Types`: the fields and the types

`CFile` doesn't have them either. `Types::read(&source, path, &macros)` reads them for one file, with the same
parameters as `CFile::read_with`.

| Field | Gives |
|---|---|
| `structures` | each `struct` and `union` with its `Field`s: a name, an offset and a `Type`. A field without a name is a structure whose fields belong to both |
| `declared` | the `Type` of each variable, parameter, function and `typedef` |
| `fields` | each place where a field is used, and the `Expression` that gives its structure: `*a` for `a->b` |
| `macros` | what each macro becomes, as an expression, with its parameters |
| `placed` | the names that go in a structure without the name of the field next to them: `f` in `{ 1, f }`, with its number in the list, and `f` in `ENTRY(f)`, when this macro becomes `.run = f` |
| `calls` | the calls that can have the name of a field in their arguments, such as `container_of(a, struct foo, list)` |

A `Type` is a base, such as `struct foo` or `foo_t`, and what is around it: pointers, arrays, functions. The names
of the other files are only given, with their offset: `c-linker` knows what they are, and `c-queries` follows them.
What is not understood is `Unknown` or `Other`, never an error.

`Types::read_some(&source, path, &macros, is_needed)` leaves out the code of the functions and the lists of values that
are not needed, which is most of the time.

`Types::placed_after(&source, &before, path, &macros)` gives `placed` for a file that has no meaning alone: a table
of `ENTRY(a, f)` that another file includes, once it defined `ENTRY`. `before` is this other file until its
`#include`, and `path` its path.

## `Cursor`: what can be written at a place

`Cursor::read(bytes, offset, path, &macros)` is for a text that is being typed: only what is before the offset is
read. `None` where nothing can be proposed: in a comment, a text, a number, or for the name of something new.

| Field | Gives |
|---|---|
| `word` | the part of the word that is already there |
| `kind` | `Name`, `Field` after `a->`, `Tag` after `struct`, `Label` after `goto` with the ones of the function, `Condition` in an `#if`, or `Include` |
| `locals` | the local names that can be used there, the last one that is declared first |
| `expected` | whether a `Type` or a `Value` is more likely there |
| `types` | the `Types` of the text before the place, to find the structure of a `Field` |

```rust
use c_parser::{Cursor, CursorKind, Macros};

let code = b"int f(int size) { return si";
let cursor = Cursor::read(code, code.len(), "a.c", &Macros::default()).unwrap();
assert!(matches!(cursor.kind, CursorKind::Name));
assert_eq!((cursor.word, &*cursor.locals[0].name), (25..27, "size"));
```

`OpenSwitch::read(bytes, offset)` gives the `switch` around a `case` that is being written: the offsets of its `value`, and the
names that already have one of its `cases`.

`Purpose::read(bytes, offset)` says what the value that is being written is for, which gives its type: `Like` another value
(`a->b = `, `a == `, `int a = `), an `Argument` of a call, or what a function has `Returned`.

`OpenCall::read(bytes, offset)` gives the call whose arguments are being written: `name`, the offsets of what is called, and
`argument`, the number of commas before the offset. `None` when no call is open, or when a function is being declared.

## `comment_of`: the comment of a declaration

`comment_of(&source, &file.tokens, &declaration.range)` gives the comment written just before some code, or else
after it on the same line, without its frame. `None` when an empty line is between the two: it is then about
something else.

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

## `Mistakes`: what no compiler accepts

`Mistakes::read(&source, path, &macros)` reads one file, for an editor. `CFile` doesn't give it: it only leaves out what it
can't read. `list` gives the `Mistake`s, and `problems` all that the parser could not read.

| Field | Type | Meaning |
|---|---|---|
| `range` | `Range<usize>` | the last word before what is missing |
| `kind` | `MistakeKind` | what is missing: a `;`, a `:`, a `,`, an operator, a value, a name, a parameter, a bracket, a `while`... What is there and should not be: a `)`, an `else`. Or a `,` for a `;`, and the other way |
| `at` | `usize` | what comes after it |
| `open` | `Option<usize>` | the bracket that is not closed, or the start of what isn't finished |
| `names` | `Vec<usize>` | names that make it right if one of them is a macro that the parser doesn't know. The caller has to check them |
| `when` | `Condition` | when this code is there |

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

| In the macros | |
|---|---|
| `UnknownMacro` | used outside the functions, and nothing in the project defines it. Only with `read_with` |
| `MacroNotUnderstood` | the code can't be read with its definition: it was read as it is written |

## What is not extracted


- Which definition of a macro gave a declaration, and its condition.
- The macros tested by `#if`: they are only in the `Condition`s.
- A struct, a union or an enum without a name inside another one. With a name, it is in the list.
- `asm(...)` outside the functions: ignored, without a `Problem`.
- The message of `#error`, and which directive an `Other` is: read the text from `start` to `end`.
