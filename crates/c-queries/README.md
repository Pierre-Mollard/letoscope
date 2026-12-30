# c-queries

Answers questions about C code, such as those of an editor: "where is the name at this place defined?".
A path and an offset in, plain data out.

It knows C, with `c-linker`. It knows nothing about LSP, the disk or the threads: `lsp` does this
part. So the map, a command or a test can ask the same questions without an editor.

The specification is the part "LSP server" of `docs/spec.md`.

```rust
use c_queries::{Code, Sure, definition};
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
    build: None,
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
| `declaration` | where it is announced: the prototypes, or the `extern`. Without any, the definition |
| `callables`, `callers`, `calls` | the function at a place, who calls it, and what it calls. The callers are a `CallerSearch`, cut into files as `Search`. It then gives a `PointerSearch`, for the calls through a pointer |
| `stored` | the functions that a field can have. It is a `StoredSearch`, cut into files, with the fields that are copied into this one to search next. `with_same_name` is for when nothing says which structure it is |
| `hover` | what a name is: its signature or its content, its comment, where it is and when. For a macro, also what it becomes there. It needs the text of the other files: the caller gives a function that reads them |
| `complete` | what can be written at the cursor, the best name first: the fields after `a->`, the tags after `struct`, the paths of an `#include`, or any name. A name whose header isn't included comes with the line to add |
| `signatures` | the parameters of the function whose arguments are being written, and which one is at the cursor. It also follows a pointer, a field, a macro, or the type of a function |
| `definition_from`, `uses_from` | the same from a file in another language, such as assembly |
| `uses_of_name` | where a name of an option is used, `CONFIG_X` |
| `uses` | a `Search` of the places where this name is used. It is cut into files: `Search::in_file` can be called by several threads, and be stopped before the end |
| `diagnostics` | what is wrong in a file, with the message, when it is wrong, and sometimes how to repair it |
| `left_out`, `needs` | with a selected build: the parts of a file that it doesn't compile, and what a line needs to be compiled |
| `parameter_names`, `types_of_auto`, `kinds`, `includes` | what is shown around the code: the names of the parameters before the arguments, the types that `auto` hides, the names to color, and the files of the `#include`s |
| `folds`, `around` | what can be folded, and what can be selected step by step. They only need the text |
| `format_file` | the spaces and the line ends to change so that the code follows a `Style`: from the text of a `.clang-format`, or `Style::of_file` with the indentation of the file itself. Never anything else: the result is checked. `format` does it without a project |
| `far_branches` | the `#else` and the `#endif` that are far from their `#if`, with their condition. It only needs the text |
| `highlights` | the places of the same name in the same file, for the one under the cursor, and whether a variable is written or read there. For a keyword such as `break`, those that go with it |
| `outline` | what a file declares outside its functions, with the fields and the values of the types inside them |
| `partners` | the header that goes with a `.c` file, or the `.c` file that goes with a header. Several when nothing chooses between them |
| `Version`, `forgotten` | what changed between two texts of a file, and the functions whose other version still has the old code |
| `touched`, `names_left`, `reach`, `left_of` | what a change does to several files, and what uses it |
| `missing_half` | the declaration of a function, or its empty definition, and where to write it |
| `macro_steps` | what a macro becomes, step by step, for each of its definitions |
| `extract_variable`, `extract_function` | some code in a variable or in a function of its own |
| `move_function`, `movable` | what changes when a function goes to another file, and where it could go |
| `meanings`, `differences` | what the names of a file are, to compare them after a change |
| `settle`, `tested_macro` | an option that is always on, or always off: what changes in a file |
| `unused_without`, `delete` | what only some code used, and how to delete it |
| `changed_parameters` | what follows when the parameters of a function changed since the last commit: the calls and the declarations, file by file |
| `paths` | the calls from the start of the program down to a function. The caller gives the threads, as `Threads` |
| `versions` | all the versions of a function, a macro or a type, to put them side by side |
| `about_place` | what is at a place, for a list: its condition, and the function around it |
| `named`, `needed_by`, `file_links` | questions by name, for somebody who has no cursor |
| `options` | the options of Kconfig as the C code writes them, `CONFIG_X`: the one at a place, and what a renaming changes |
| `files` | what a file is, from its name: C code, another language that is followed... |
| `functions` | the functions that a file defines, to show something above each one |
| `renamable`, `rename` | whether a name can be changed, and the places to change, file by file. It says why when it can't, and gives apart the places that it isn't sure about. The comments and the other languages are there too |
| `search` | the names of the project that match some letters: `mli` finds `mutex_lock_io`. It is a `NameSearch`, cut into parts for several threads |

After the change of a macro, `needed` gives the files that have to be read again before a question.

`Code::build` is the build that the user has selected. The definitions of the other builds are then left out of the answers, and
counted. Without it, all of them are there.

An answer always says how sure it is: `Certain`, `DependsOnBuild`, `CantTell` or `Outside`, the kinds
of links of `docs/c-linker.md`.

When the project doesn't define a name, or only in some builds, it is searched in the headers of the system. They are
full of `#if`, for every compiler: the sides that are not for GCC on this computer are left out, so that `printf` has
one answer and not five. The ones that the file sees come first.

The project doesn't have the names inside the functions, nor the types: they are read when a question needs
them. For `a->b`, `c_linker::types` follows the type of `a` from file to file, until its structure. The caller gives the
text of the files.

What they read can be kept in a `Cache` for the next questions, as long as the project is the same: a big header is then
read once, and not at each letter.

A project can also use a `Framework`, such as ESP-IDF: headers that any file can include, and examples that show how.

## Code that is half-written

After `/*` or `{`, all that follows would be in the comment or in the function until it is closed. `written` compares a
text with the last one that was finished, and says which lines to leave out so that the rest keeps its names. The other
places don't move: these lines become spaces.

It is measured by writing again pieces of real files, a few letters at a time. The names of the rest of the file that
are lost, on average:

| Piece | Redis | ESP-IDF |
|---|---|---|
| a comment | 5.6% → 0.08% | 6.6% → 0.03% |
| a function | 0.5% → 0.01% | 0.6% → 0.02% |
| a type | 3.3% → 0.03% | 1.5% → 0.09% |
| some lines of a function | 0.16% → 0.02% | 0.5% → 0.02% |

## Speed

Linux has 4.7 million names, and a letter must be answered before the next one:

- The names that a file sees, its own ones and those of its headers, are put side by side once. Only they are compared at
  each letter. The other names are found by their first three letters, in an index.
- Before the cursor, the code of the other functions is skipped: only what they declare can be used. `gr` on a field does
  the same with the functions that don't contain its name.
- Some macros of Linux have a definition for each processor, made of macros that have several ones too. `c-queries` first
  asks, once for each macro, if it can lead to a field. And no question follows more than 20,000 expressions.

## The type that is expected

A type is expected after `=` and the comparisons, in the arguments of a call, in `.field = ` and after `return`. It is
compared with the type of each name, as both are written: `struct page *`, `size_t`. A `typedef` is not followed, so
`uint32_t` and `u32` are two types. Nothing is taken away from the list: only the order changes.

After `case`, the values of the enum of the `switch` come before everything else, and those that it already has come last.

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
| has the type that is expected | 4, and 1.5 when only a `&`, a `*` or a field is missing |
| a number where a pointer is expected, or the opposite | 0.4 |
| a value of the enum that is expected | 20, less and less for the next ones |

These numbers come from a measure: thousands of real names of a project are hidden one by one, and asked again after 0,
1, 2 and 3 letters. With 3 letters, the right one is in the first five lines in 90% of the cases for Redis. Counting
apart the files of the same folder was tried, and doesn't help.
