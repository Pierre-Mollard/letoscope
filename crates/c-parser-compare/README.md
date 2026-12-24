# c-parser-compare

Compares `c-parser` with clang on a real project, to catch mistakes that nobody would see. It is
only a test tool: neither `c-parser` nor letoscope needs clang.

```
c-parser-compare <project> [<folder of compile_commands.json>]
```

It needs libclang (it comes with `clang-18`, in the package `libclang1-18`), and the project must have a `compile_commands.json`, which says how each file is
compiled. It never writes in the project.

## What it does

1. Clang reads each file as the build does, with the files it includes.
2. For each name of the project, it records what clang says: a function is declared here, a type is
   used there...
3. `c-parser` reads the same files, with the macros of all the headers of the project.
4. The two are compared at each place, in both directions: what clang sees and we don't, and what we
   see and clang doesn't.

Clang only sees one side of each `#if`, so the code that it didn't compile is not compared. The
content of the `#define`s isn't either.

## The report

- **Explained**: the differences with a known reason, for example a type written by a macro.
- **Not explained**: a mistake, or a new reason. This is the list to look at.
- **Not compiled by clang**: these files are not compared.
- The number of names of each kind that clang sees, and how many are the same for `c-parser`.

Each difference is on one line, `file:line:column: name: clang: ...; ours: ...`. The program
succeeds when everything is explained.

The functions and variables whose name is made by a macro, such as `sys_read`, are compared too,
when a part of their name is in the file.

The reasons are found by simple rules, in `compare.rs`. One of them is wide: inside the arguments
of a macro, any difference is explained. Clang only sees one definition of the macro, and
`c-parser` reads all of them. A mistake of the parser can hide there.

## How to get a `compile_commands.json`

With clang, any build can write one piece of it for each file:

```
make CC="clang -gen-cdb-fragment-path /tmp/pieces"
(echo '['; cat /tmp/pieces/*.json | sed '$ s/,$//'; echo ']') > compile_commands.json
```

CMake does it with `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON`. Linux has
`scripts/clang-tools/gen_compile_commands.py`, after a build with clang.

## The code

| File | Content |
|---|---|
| `clang.rs` | the few functions of libclang that are used, loaded when the program starts |
| `facts.rs` | what clang says about each name |
| `compare.rs` | the comparison, and the known reasons |
| `main.rs` | the command and the report |
