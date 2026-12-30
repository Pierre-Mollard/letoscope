# c-parser

Reads C code as the developer wrote it, not as a compiler sees it: both sides of every `#ifdef`
are kept, and what a macro hides is given at the place where the macro is used. What isn't
understood is reported, never guessed silently.

It needs only the text of the files: no build, no include paths, no compiler. It never reads the
disk itself, and has no dependency. The specification is in `docs/c-parser.md`, and `API.md` lists
everything it extracts.

```rust
use c_parser::{CFile, Source};

let source = Source::new(b"#ifdef A\nint f(void);\n#endif\n");
let file = CFile::read(&source);
let f = &file.declarations.list[0];
assert_eq!(f.condition.to_string(), "defined(A)");
assert_eq!(source.position(f.offset()).line, 2);
```

Alone, a file only knows its own macros. With those of its project, the functions that they define
are found too:

```rust
use c_parser::{CFile, Macros, Source};

let mut macros = Macros::default();
let header = Source::new(b"#define DEFINE_CALL(name, arg) long sys_##name(arg)\n");
macros.add("include/calls.h", &header);

let source = Source::new(b"#include <calls.h>\nDEFINE_CALL(close, int fd)\n{\n}\n");
let file = CFile::read_with(&source, "fs/open.c", &macros);
let close = &file.declarations.list[0];
assert_eq!(close.full_name.as_deref(), Some("sys_close"));
assert_eq!(&*source.text(&close.name.unwrap()), b"close");
```

## How it works

Each step uses the result of the previous ones:

1. **Tokens** (`token.rs`): cuts the text into words, symbols, spaces and comments. Nothing is
   lost: put back together, the tokens give the original file. Each token also keeps its `Mark`
   (`mark.rs`): what a keyword or a bracket is. The next steps don't compare its text again.
   Words that are keywords now but ordinary names in old code, such as `int inline;`, lose it
   (`names.rs`).
2. **Directives** (`directive.rs`, `guard.rs`): reads the lines that start with `#`, and gives
   each part of the file the `Condition` that must be true for it to be compiled.
3. **Declarations** (`declaration/`): finds the functions, types and global variables.
   - `flow.rs` puts the `#if` aside: the code becomes blocks, with the paths between them.
   - `reader.rs` follows the paths and cuts the code into declarations. When an `#if` is in the
     middle of one, it reads each version, then merges those that declare the same thing.
   - `classify.rs` and `declarator.rs` decide what each one declares, from the place and the
     spelling of its words, because types and macros are not known.
4. **Uses** (`uses/`): finds the calls, and the types, macros and variables that the code uses,
   inside and outside the functions. It reads each token once, with what is known at that place:
   the open brackets, the local names... Every side of an `#if` starts from the same point.
5. **Macros** (`macros/`): see below.
6. **Headers** (`headers.rs`): follows the `#include`s, to know which headers a file can see. Most
   files of a big project see the same thousands of headers: this common part is found once, not
   again for each file. When the caller knows the folders where the compiler looks
   (`search_path.rs`), the first one that has the header is the good one.
7. **File information** (`file_info.rs`, `comment.rs`): guard, lines, license, `main`...

### Macros

The file is first read as it is written. Then its macros are looked at, and when some of them hide
something, it is read a second time without them.

- **What a macro does** (`summary.rs`, `shape.rs`): each definition is read once, with a new name
  as each argument. It says whether the macro is a value, a type, an attribute, nothing, or a part
  of the syntax such as a loop or a whole function, and how it uses each argument: as a type, as
  the name of a field...
- **What is replaced** (`expand.rs`, `replace.rs`): only the macros that are a part of the syntax,
  or that make names with `##`. The others stay, with their arguments marked with their role.
- **Which definition** (`lookup.rs`): the one of the file at this place, then those of
  the headers it includes, and when there are none, all those of the project. These last ones are
  only a guess, forgotten first when the code can't be read with them. When there are
  several, all of them are read, as the sides of an `#if`.
- **Back to the file** (`restore.rs`): everything found gets back its place in the original file.
- When the code can't be read with a definition, the macro is left as it is written, and reported.

No name of macro is known in advance, from Linux or any other project.

Everything is an offset in bytes in the file, or the index of a token. `Source::position` gives
the line and the column.

## Commands

`cargo run --release -p c-parser -- <command> <path>`

| For one file | For a folder | Shows |
|---|---|---|
| `tokens` | `check-tokens` | the tokens |
| `directives` | `check-directives` | includes, macros and conditions |
| `declarations` | `check-declarations` | functions, types and global variables |
| `uses` | `check-uses` | what each function, type and variable uses |
| `locals` | | the variables, the parameters and the labels of its functions, with the lines that use them |
| `info` | `check-info` | what is known about the file as a whole |

The folder of the project can be added at the end, to know the macros of its headers:
`declarations fs/open.c .`. `directives` then shows the headers that each `#include` can be. For a folder, those of its own headers are always known.

For a folder, they print the problems and the totals. `check-coverage <folder>` prints the share
of the code that was understood, each part that was skipped, and each macro that hides something
unknown.

## Local names

A project has millions of variables and parameters, and only an editor needs them. So `CFile` leaves them
out, and `Locals::read` finds them for one file at a time: usually in less than 1 ms, and in 10 to 40 ms
for the biggest files of Redis. Reading a project takes the same time as without them.

It is the same reading, that also records what it already knows: at each place of the code, which names
are local, on all the sides of the `#if`s.

The types are read in the same way with `Types::read`: the fields of the structures, the type of each
variable, and which structure each `a->b` is about. It is made of simple rules, not of a complete C compiler: the
type of a calculation, such as `int` or `long`, is not known.

While some code is being typed, a bracket is open and what follows makes no sense. So `Cursor::read` only reads
the text before a place, closes what is open, and says what can be written there: a field, a tag, a label, any
name... with the local names that can be used.

## When something isn't understood

The part is skipped, reported as a `Problem`, and the reading continues at the next declaration.
The coverage is the share of the lines of code without any skipped part.

## Speed

The parser uses one core and starts no thread. A program that reads a project can use all the
cores: read the headers in several `Macros` and put them together with `join`, then share the
result between threads that each read their own files.

What is found about the headers is kept in `Macros`, so the first files take longer than the next
ones.

## Known limits

- A file of more than 2 GB is refused, with a panic.
- `NAME(int, int);` looks exactly like a function: without the definition of `NAME`, it is read as
  one.
- All the definitions of a macro are read, whatever the `#if` around them: in Linux, a system call
  gives the functions of all the architectures. The condition of the definition is not kept.
- The folders where the compiler looks for headers are only known when the caller gives them, with
  `Macros::set_search_paths`. Without them, `<asm/page.h>` is the closest header with this name, or
  all of them.
- A macro defined in a `.c` file is not known in the files that this file includes, unless it
  includes itself: `LZO_SAFE(name)` stays as it is written in a `.c` file made to be included.
- A macro that only the build gives, such as `KBUILD_MODNAME` in Linux, stays as it is written in
  the names that it is a part of.
- An `#if` inside the arguments of a macro gives only its first side to the macro. What the other
  sides use is still read, but not what they would declare.
- A definition that needs C++ or assembly is ignored.
- One file is not enough to know what a name is: `f(a)` can be a function, a macro, or a pointer
  defined in another file. The kind of a use only says how the name is written.
- Without the definition of a macro, what it does with its arguments is not known: in
  `list_entry(a, struct b, c)`, `c` is given as a value, not as the name of a field.
- A name that a macro only writes in the text of some assembly is not given as a use: `f` in
  `BTF_ID(func, f)`, in Linux.
- The uses follow the first side of each `#if`. When the `{` is in the `#else` and its `}` is under
  the opposite `#if`, the end of the function is not read well, and "unexpected closing" is
  reported.
- When the head of a function is under an `#if`, but not all its code, the rest of its code is only read as a part of
  this function: a variable that would then be outside of it, in the other builds, is not given.
- A file that starts with `{` is read as the code of a function or as the values of a table, and nothing says what is around it
  (`Declarations::fragments`). When it starts with something else, such as `[2] = 1,` or `case 1:`, it is skipped.
- C++ is not read, even in a `.h` file.
- A template of a header is only known by its name: `config.h.in`, `config.h.cmake` or `config.h.cmake.in`.
- Old C, C23 and the extensions of GNU are read without any option. So are `if (int a = f(); a > 1)` and `break outer;`, of the
  next version of C. The extensions of other compilers, such as IAR, Keil or MSVC, are not.
- The file that an `#embed` gives is not known.
- `int a[] { #include "values.c"`: when the closing brace is in another file, the rest of the file
  can't be read.
- A name with letters written `\u00E9` is kept as it is written: it isn't the same name as `é`.
