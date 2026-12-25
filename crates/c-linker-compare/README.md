# c-linker-compare

Checks the links of `c-linker` on a real project, against two programs that know the truth for one
build: clang, and a real linker. It is only a test tool: neither `c-linker` nor letoscope needs
them.

```
c-linker-compare uses <project> [<folder of compile_commands.json> [<n>]]
c-linker-compare symbols <project> <folder of compile_commands.json> [<program>...]
```

It needs libclang (it comes with `clang-18`, in the package `libclang1-18`), and a
`compile_commands.json`, which says how each file is compiled. The README of `c-parser-compare`
says how to get one. It never writes in the project.

## `uses`: against clang

1. Clang reads each file as the build does, with the files it includes. For each name written in
   the project, it says what the name refers to: a function declared at this line, a macro...
2. `c-linker` reads the project, without knowing the build.
3. The two answers are compared for each name. With `<n>`, only 1 compiled file out of `n` is read,
   for a big project.

Clang only sees one build, and we see all of them. So our answer is right when the one of clang is
in the list. It is wrong when it isn't there, and it is serious when we are also certain.

Clang reads one file at a time: for a function of another file, it only knows the declaration. The
definition is what `symbols` checks. The code that clang didn't compile is not compared.

## `symbols`: against a real linker

The project must be built, and the `-o` of each command must still be there. `nm` says which names
each object defines, and which ones it needs. For each name that an object needs, one of our links
must be in the source of an object that defines it.

When a build makes several programs, two of them can have a function with the same name. Give all
the programs: only the objects of the same one are then compared together. A program doesn't say
the folder of its sources, so two files with the same name are not told apart. Without a program,
all the objects are together.

The objects must be real ones: with link-time optimization (`-flto`), they are not.

## The report

- **Explained**: the differences with a known reason.
- **Not explained**: a mistake, or a new reason. This is the list to look at.
- The number of names for each result.
- The number of differences for each reason.

Each difference is on one line, such as
`file:line: name: result: clang: ...; ours: ...`. The program succeeds when everything is explained.

The reasons are found by simple rules, in `uses.rs` and `symbols.rs`. Each one can hide a mistake,
so it is worth looking at a few of its lines when its number changes.

## The projects of `target/checks`

This folder is ignored by git, and `cargo clean` deletes it. It has the builds that both comparisons
need, for Redis and for Linux:

```
C=$PWD/target/release/c-linker-compare; K=$PWD/target/checks; L=$K/link29
R=$L/redis-build/redis; S=$K/order/safe.sh
$C uses $K/redis
$C symbols $R $L/redis-db $R/src/redis-server $R/src/redis-cli $R/src/redis-benchmark
$S $C uses ~/cots/linux $K/lk 10          # 1 file in 10, 3 minutes with 4 cores
$S $C symbols ~/cots/linux $L/lkdb        # 1 minute and a half
```

`safe.sh` runs one heavy job at a time, with 4 cores and 7 GB at most: Linux needs about 4 GB.

On 2026-12-25, nothing was left to explain on Redis. On Linux, 5 differences were left in `uses`, and 8
in `symbols`. The other numbers of `uses` change by about 10 from one run to the next, with the same
version: when several files include a header, the first one that clang reads is not always the same.

## The code

| File | Content |
|---|---|
| `facts.rs` | what each name refers to, for clang |
| `uses.rs` | the comparison with clang, and the known reasons |
| `symbols.rs` | the comparison with the symbols of the objects |
| `texts.rs` | the content of the files |
| `main.rs` | the commands and the report |

The functions of libclang are those of `c-parser-compare` (`clang.rs`), and the project is read
like the program `c-linker` does (`load.rs`): these two files are shared, not copied.
