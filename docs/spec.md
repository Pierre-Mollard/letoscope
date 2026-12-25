# letoscope: specification

**Status: draft.** Nothing here is ready to implement. "Decided" comes from Pierre, "Proposed"
comes from Claude and waits for Pierre's review.

## Core idea

> When I clone and discover a project, I check the file tree by instinct to see the different
> components and their hierarchy, in the file dimension at least. Let's do something like that
> but way more powerful, where there are more dimensions to explore, interactive, and with
> linked elements.
>
> — Pierre

letoscope is a map to navigate a project: most useful when discovering it, but also at any
point in development.

The heart of the project is the C parser. The rest is a use of it: how to display its data,
interact with it and configure it. So the parser comes first.

## Who it is for

First, a developer who has to edit a big project they don't know, for example in a large
company, and wants to see quickly which part is connected to which.

## Dimensions

The same project can be looked at in several dimensions:

| Dimension | Shows |
| --- | --- |
| Files (default) | headers and source files, linked by their uses |
| Data flow | structs, types, function arguments and return values |
| Control flow | functions, conditions, loops |

- **First version: the files dimension only.** The others come later.
- In the files dimension, function calls can be displayed as an option.
- Filters restrict the graph, by files or by conditions, when it is too complex.

## Files dimension

One point is one file, source or header.

**Links.** Two files are linked when one really uses something from the other: a function, a
type, a macro. Includes are recorded separately, so that they can be displayed too, and so that
unused includes can be shown.

Proposed: tell apart an include that is useless from one that is only used for what it includes
itself. Removing the second one breaks the build.

**Layout.** Files of the same folder stay close together, and links pull related folders closer
to each other. To be tried first, and judged on real projects.

## All the compilation paths

A project can have several targets, and so several ways to compile the same code. letoscope
covers all of them at once: the user sees the impact of a function across every compilation
path, not only the one they happen to build.

- Every branch of an `#ifdef` is kept, with its condition.
- When several files define the same function (one per target, for example), all of them are
  linked. The link says whether it "depends on the build" or whether we "can't tell". The kinds of
  links are in [c-linker.md](c-linker.md).
- The first version doesn't separate the targets: it shows all the paths together, with their
  `#ifdef` conditions. Later, the user can describe the targets in the config file.

## C parser

Our own, with no dependency on clang. Clang sees one compilation path at a time, and needs a
project that builds. Ours covers all the paths, and makes broken builds and performance easier
to handle.

Known difficulties: macros that define functions (`SYSCALL_DEFINE3` in Linux), calls through
function pointers (shown as "can't tell" links), and the types that data flow will need.

It is isolated cleanly, so that it could become its own project. Its features are listed in
[c-parser.md](c-parser.md). It is the first thing to build.

Clang, and other tools if needed, are used in the tests only, to compare results. Nobody reviews the code, so a wrong map could otherwise go unnoticed.

## C linker

Decided: its own crate, isolated like the parser. It uses the parser, and finds which definition
each name refers to in the whole project. The map and the LSP server both use it. Its features are
listed in [c-linker.md](c-linker.md). It is being written.

## Build files

They say what the project produces (programs, libraries, images to flash), from which files and
under which conditions. This settles some of the links that the linker can't choose alone.

Decided, the order: plain Makefiles, then Kbuild, then CMake, and Yocto last.

- U-Boot uses Kbuild with Kconfig, as Linux does, so Kbuild stays second.

Proposed:

- One crate, `build-files`, with one part for each tool. It gives plain lists of programs, files
  and conditions, so that nothing else has to know a build tool.
- The files are read, never run. Makefiles and CMake are real programming languages: the common
  forms are read, and the rest is reported.
- Kconfig is read with Kbuild: it says which options exist and what they need.
- Later: use what a real build says, when there is one, such as `compile_commands.json`.
- For a BSP, linker scripts, device trees and assembly say more about the links than the shell
  scripts, so they come before them.

## LSP server

An editor can use the links directly, through the Language Server Protocol. Neovim can run it
beside clangd, so it is useful before it does everything.

Decided: it uses the linker, as the map does. For now, it is a part of letoscope. Whether it
becomes its own project is decided later.

Proposed: a complete server is the goal, in three steps that each give something usable.

| Step | Gives | Needs |
| --- | --- | --- |
| 1. Navigation | definition, declaration, uses, callers, search of a name, outline of a file, signature under the cursor | the linker |
| 2. Types | completion, fields (`a->b`), better links for the calls through pointers | the types of expressions, in the parser |
| 3. Diagnostics and changes | what we are sure of (useless include, broken guard, function defined nowhere), renaming | step 2 |

The errors of a compiler are not in this list: finding all of them means writing a compiler.

## Public and private APIs

- **public**: in a header, usable from outside the project
- **private**: shared only between the project's own source files, not usable by another
  program

First version: one general default for every project. Proposed: based on where the header is,
for example in an `include/` folder.

Later, the user describes their project:

- a library: where its public API is
- an executable: where its `main` is
- components: how they are separated, with their inputs and outputs
- a kernel: more complex, since its API is also what user space sees, such as device nodes and
  ioctls

Also later: reading the build, to find what the project produces without being told.

## Main use case: what does this function touch?

1. The user selects a file (source or header) in the graph.
2. A panel on the right lists all its functions.
3. The user clicks on a function.
4. The graph highlights, in different colors, the files where it is defined, where it is
   declared, and where it is called.
5. The callers' highlight can be turned on and off.
6. A depth selector widens the scope: callers of the callers get another color, and so on.

The user sees on the map where a change to this function would have an impact, and how.

## Broken builds

letoscope should work on a project that doesn't build. This may come after the first version,
but nothing in the first version may require a working build.

## Reference project

The Linux kernel, cloned in `~/cots/linux`.

## Open questions

- Which architecture rules are on by default?
