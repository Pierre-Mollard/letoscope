# c-parser

Reads C code as the developer wrote it, not as a compiler sees it: both sides of every `#ifdef`
are kept, and macros are not replaced. What isn't understood is reported, never guessed silently.

It needs only the text of one file: no build, no include paths, no compiler. It never reads the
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

## How it works

Each step uses the result of the previous ones:

1. **Tokens** (`token.rs`): cuts the text into words, symbols, spaces and comments. Nothing is
   lost: put back together, the tokens give the original file.
2. **Directives** (`directive.rs`, `guard.rs`): reads the lines that start with `#`, and gives
   each part of the file the `Condition` that must be true for it to be compiled.
3. **Declarations** (`declaration/`): finds the functions, types and global variables.
   - `flow.rs` puts the `#if` aside: the code becomes blocks, with the paths between them.
   - `reader.rs` follows the paths and cuts the code into declarations. When an `#if` is in the
     middle of one, it reads each version, then merges those that declare the same thing.
   - `classify.rs` and `declarator.rs` decide what each one declares, from the place and the
     spelling of its words, because types and macros are not known.
4. **File information** (`file_info.rs`, `comment.rs`): guard, lines, license, `main`...

Everything is an offset in bytes in the file, or the index of a token. `Source::position` gives
the line and the column.

## Commands

`cargo run --release -p c-parser -- <command> <path>`

| For one file | For a folder | Shows |
|---|---|---|
| `tokens` | `check-tokens` | the tokens |
| `directives` | `check-directives` | includes, macros and conditions |
| `declarations` | `check-declarations` | functions, types and global variables |
| `info` | `check-info` | what is known about the file as a whole |

For a folder, they print the problems and the totals. `check-coverage <folder>` prints the share
of the code that was understood, and each part that was skipped.

## When something isn't understood

The part is skipped, reported as a `Problem`, and the reading continues at the next declaration.
The coverage is the share of the lines of code without any skipped part. The content of the
functions counts as understood, because it is not read yet.

## Known limits

- What a macro declares is not known: `DEFINE_LOCK(a)` is a macro use, not a variable `a`.
- `NAME(int, int);` alone looks exactly like a function, so it is read as one.
- The content of the functions is not read yet.
- C++ is not read, even in a `.h` file.
