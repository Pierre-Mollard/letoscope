# c-ide

Answers the questions that an editor asks about C code: "where is the name at this place defined?".
A path and an offset in, plain data out.

It knows C, with `c-linker`. It knows nothing about LSP, the disk or the threads: `c-lsp` does this
part. So the map, a command or a test can ask the same questions without an editor.

The specification is the part "LSP server" of `docs/spec.md`.

```rust
use c_ide::{Code, Sure, definition};
use c_linker::{FileContent, Project};
use c_parser::{Macros, Source};

let code = "void push(int a) { }\nint main(void) { push(1); }";
let macros = Macros::default();
let content = FileContent::read("main.c", &Source::new(code.as_bytes()), &macros);
let project = Project::new(macros, vec![content]);

// On the call.
let offset = code.rfind("push").unwrap();
let asked = Code {
    project: &project,
    // The headers of the computer, for `printf`: they are in a project of their own.
    system: None,
    // The text of the other files, when a type has to be followed.
    read: &|_| None,
    cache: None,
};
let found = definition(&asked, "main.c", code.as_bytes(), offset).unwrap();
assert_eq!((found.name.as_str(), found.sure), ("push", Sure::Certain));
assert_eq!(found.places[0].word, 5..9);
```

## Questions

| Function | Answers |
|---|---|
| `definition` | where the name at a place is defined, or the file that an `#include` gives |
| `hover` | what a name is: its signature or its content, its comment, where it is and when. It needs the text of the other files: the caller gives a function that reads them |
| `complete` | what can be written at the cursor, the best name first: the fields after `a->`, the tags after `struct`, the paths of an `#include`, or any name. A name whose header isn't included comes with the line to add |
| `uses` | a `Search` of the places where this name is used. It is cut into files: `Search::in_file` can be called by several threads, and be stopped before the end |

An answer always says how sure it is: `Certain`, `DependsOnBuild`, `CantTell` or `Outside`, the kinds
of links of `docs/c-linker.md`.

When the project doesn't define a name, or only in some builds, it is searched in the headers of the system. They are
full of `#if`, for every compiler: the sides that are not for GCC on this computer are left out, so that `printf` has
one answer and not five. The ones that the file sees come first.

The project doesn't have the names inside the functions, nor the types: they are read when a question needs
them. For `a->b`, this follows the type of `a` from file to file, until its structure. The caller gives the
text of the files.

What they read can be kept in a `Cache` for the next questions, as long as the project is the same: a big header is then
read once, and not at each letter.

A project can also use a `Framework`, such as ESP-IDF: headers that any file can include, and examples that show how.

## Speed

Linux has 4.7 million names, and a letter must be answered before the next one:

- The names that a file sees, its own ones and those of its headers, are put side by side once. Only they are compared at
  each letter. The other names are found by their first three letters, in an index.
- Before the cursor, the code of the other functions is skipped: only what they declare can be used. `gr` on a field does
  the same with the functions that don't contain its name.
- Some macros of Linux have a definition for each processor, made of macros that have several ones too. `c-ide` first
  asks, once for each macro, if it can lead to a field. And no question follows more than 20,000 expressions.

## The order of what is proposed

The score of each name is a product:

| | |
|---|---|
| how well the letters match | 1 for its start, 0.7 when only the case is different, or 0.2 after a capital letter, less for the starts of its parts: `mli` for `mutex_lock_io` |
| the number of files that use it | grows slowly |
| already written in this file | 2 or more, and again 1.5 in the last thirty lines |
| a local name | 4 |
| declared in this file | 1.5, and 0.1 in a header that is not included |
| a type where a value is expected, or the opposite | 0.2 |
| a macro | 0.7 |
| starts with `_` | 0.1 |

These numbers come from a measure: thousands of real names of a project are hidden one by one, and asked again after 0,
1, 2 and 3 letters. With 3 letters, the right one is in the first five lines in 88% of the cases for Redis. Counting
apart the files of the same folder was tried, and doesn't help.
