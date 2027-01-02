# C parser: features

**Status: approved by Pierre, being built** in `crates/c-parser/`.

## Decided

- The parser is our own, and isolated cleanly so that it could become its own project. It has no
  name yet.
- **Precision comes first.** Processing time is not a limit for now.
- It reads the code as it is written (see below), and covers all the compilation paths.
- It is made for letoscope only, for now. It doesn't aim to serve formatters or refactoring
  tools.
- Old projects must work, not only C11 ones.
- Clang, and other tools if needed, are used in tests to compare results.

## Boundary

- It is a separate crate. It knows nothing about letoscope: no graph, no page, no database.
- Input: the text of C files. The caller provides the files, the parser never reads the disk.
- Output: what each file contains, with the exact position and the `#ifdef` condition of
  everything.
- No dependency outside the Rust standard library.
- `c-linker` uses it, and finds which definition a name refers to across files (see
  [c-linker.md](c-linker.md)). `c-graph` then turns the result into letoscope's graph.

## Read the code as it is written

A compiler replaces every macro, picks one side of each `#ifdef`, then parses the result. Doing
that for every combination of options is far too slow on a project like Linux.

This parser reads the code as the developer sees it. It keeps both sides of each `#ifdef`, and
only looks inside a macro when it's needed to understand the code around it.

The price: some code can't be fully understood. The parser then says so, and never guesses
silently.

## Features for the first version

1. **Tokens**: cut the text into words and symbols, with exact positions.
2. **Directives**: `#include`, `#define`, `#undef`, and `#if` with its conditions.
   - In a template such as `config.h.in`, which `./configure` fills in, `#undef NAME` means that the
     build decides, and `@NAME@` is a text that is not known: a word, with what touches it.
3. **Declarations**: functions (declared or defined, `static` or not), structs, unions, enums
   with their values, typedefs and global variables.
4. **Function bodies**: calls, and uses of types, macros, global variables and functions passed
   as values. When a value goes into a field, the name of the field is recorded, and so is the one
   of a field used for a call: `.read = my_read` and `ops->read(a)`. The parser doesn't guess more.
5. **Macros that define code**: such as `SYSCALL_DEFINE3` in Linux, found from their
   definition, with no list of Linux names in the parser. The caller gives the headers of the
   project, with their paths, and the parser follows the `#include`s to choose the definition.
   The arguments that such a macro declares, `TP_PROTO(int a)` in `TRACE_EVENT`, are local names in
   all the call.
6. **Old C**: functions written the K&R way (`int f(a) int a; { ... }`), missing return types,
   calls to functions that were never declared, and names that became keywords later, such as
   `inline` or `bool`. The user doesn't have to say which version of C a project uses.
7. **GNU extensions**: attributes, inline assembly, `typeof`, statement expressions, as used by
   Linux.
8. **Error recovery**: skip what isn't understood, continue after it, and report where it was.

9. **File information**: what is known about each file as a whole.
   - Its protection against double inclusion: a guard, with the name of its macro, or
     `#pragma once`.
   - A broken guard, and why: the macro is never defined, or some code is outside the guard.
   - Its size: lines of code, comments and blank lines.
   - Whether a tool generated it, according to its comments.
   - Its license, from the `SPDX-License-Identifier` line.
   - Its description: the comment at the top, without the names of people and the license.
   - Whether it has parts reserved for assembly code.
   - Whether it has a `main`, so whether it starts a program (with feature 3).
   - The share of the file that was understood (with feature 8).

   The generated mark and the description come from free text, so they can be wrong. What comes
   from git, such as authors and dates, is not the parser's job.

10. **What the linker needs**:
   - Whether a function is `weak`, or another name for a function (`alias`).
   - The headers that each `#include` can be, and all those that a file sees. A folder that repeats
     the layout of the project, such as `tools` in Linux, is a copy: its headers are only for its
     own files. The headers of the system, such as `<stdint.h>`, are known by their names.
     When the build files say the folders where the compiler looks, they decide instead (see
     [c-linker.md](c-linker.md)).
   - After a change in a header, which names can mean something else in the other files.
11. **Local names**, only for an editor: the variables, the parameters and the labels of the functions,
    and where each one is used. (+) They are read apart, for one file and only when they are asked: reading a
    project takes the same time as without them.
12. **Types**, only for an editor and in the same way: the fields of the structures, and which structure each
    `a->b` is about. (+) The types of the calculations are left out. The names that a macro puts in a field are
    there too: `DEVICE_ATTR(name, 0444, show, store)` becomes `.show = show`.
13. **What can be written at a place**, only for an editor: a field, a tag, a label or any name, with the local names
    that can be used there. (+) Only the text before the place is read, because the code after it is often broken
    while it is being typed.

## Checking it

- **Against clang**: same functions, calls and types as clang, on projects that build, for the
  compilation path that clang sees. Every difference is either fixed or explained.
  The tool is `tools/c-parser-compare`.
- **Coverage**: the share of the code that was understood, for each project.
- **Robustness**: no crash on any file, valid or not.
- **Speed**: measured, with no target for now.

## Later

- Types of expressions, for data flow and for calls through function pointers
- Conditions and loops, for control flow
- C23 is read, except the file that an `#embed` gives. So are two things of the next version of C: `if (int a = f(); a > 1)`, and
  `break outer;`.
- When only the head of a function depends on an `#if`, or only its end, the function is read once, on the side that has it. What the other
  sides would see in its code is not reported.
- (+) A file that starts with `{`, `.c` or `.h`, is made to be included: it is read as the code of a function, or as the values of a table. In
  the editor, its names that nothing declares are not shown as unknown, as they are in the file that includes it.

## Open questions

- Do we need the extensions of other compilers, such as IAR, Keil or MSVC?
- Which old project do we test on?
