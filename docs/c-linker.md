# C linker: features

**Status: approved by Pierre on 2026-12-25 and written, to be tested. The precisions added while
writing it are to be reviewed: they are marked with (+).**

The parser reads one file at a time: it says that `main.c` calls `push` at line 12. The linker
reads what it found in all the files, and says that this `push` is the one of `queue.c`.

## Decided

- It is its own crate, `c-linker`, isolated from letoscope like the parser.
- It uses the parser. The map and the LSP server both use the linker, not the parser.
- When several definitions are possible and what the build says is not enough to choose, the
  link is "can't tell".
- It works without a build, and covers all the compilation paths, as the parser does.
- When a header is missing, usually because the build makes it, the names that could come from it
  are "can't tell", and the missing header is reported.
- Two programs of the same project often have functions with the same name, `main` for a start.
  The build files say which files are linked together. Without them, "can't tell" is enough: there is no
  list of programs to write by hand.

## Boundary

- It knows C, but no graph, no page, no editor and no build tool.
- Input: the files with their paths. The caller reads them, the linker never reads the disk.
- Input from the build files, when they can be read (see [spec.md](spec.md)): for each compiled
  file, its include folders and its macros, as plain lists, when each folder is there, and a function that says
  whether two files are never built together. The linker never sees a Makefile. Also the programs of the project, with
  their files and their libraries, to choose between two functions with the same name.
- No thread inside. The caller can read the files with several threads, then join the results.
- It keeps the names, places and conditions, not the text: Linux has about 16 million uses and
  2.5 million declarations, which must fit in memory.
- No dependency outside the Rust standard library and `c-parser`.

## What is linked

| Used | Linked to |
| --- | --- |
| Function | its definitions, and its declarations |
| Global variable | the same |
| Macro | its `#define`s |
| Type, struct, union, enum | its definitions |
| Value of an enum | the enum that contains it |
| `#include` | the headers it can be |
| Call through a field, `ops->read(a)` | the functions stored in this field of this structure, as "possible", or in any field with this name, as "can't tell" |

Not in the first version: the fields themselves (`a->size`). The type of `a` is needed first.

## How a name is found

In this order, stopping at the first step that finds something:

1. **The same file**: a definition in it, `static` or not.
2. **The headers that the file includes**, directly or not: macros, types, `static inline`
   functions.
3. **The other files**: a definition that is not `static`.
4. **Nowhere**: the name is outside the project, such as `printf`. The header that declares it is
   kept when it is known.

- Some files only answer when no other one does: what a build made, and what a `.gitignore` names (LETO-134). The caller says which ones. They are
  looked at once these steps have found nothing, or only a guess while the file includes one of them. For an `#include`, the other headers come
  first too. See [the spec](spec.md#which-files-are-read).
- A `static` definition is never linked from another file, except when a `.c` file includes it.
- `struct a` and a function `a` are two different names.
- A `__weak` function gives way to a normal one, when both are in the same program.
- An `#include` whose file is missing is reported. A name that could come from it is linked to the
  headers of the project that define it, as "can't tell".
- When `X.h` is missing and the project has its template `X.h.in` at the same place, the template is
  read instead. `./configure` makes the real file from it, before the build.
  - A real one that a build left behind only shows one compilation path, so the template is read. The build tool says that it made it, or a
    `.gitignore` names it, or `./configure` says it in the file: "Generated from X.h.in by configure". Any other real one is a file of the
    project, and comes first.
  - `#undef HAVE_EPOLL` in a template doesn't remove the macro: it means that `./configure` decides
    whether it exists, and its value. The macro is an option of the project, as `CONFIG_SMP` in Linux:
    a link to it "depends on the build", and is never certain. Every `#undef` of a template is read
    this way.
  - `@NAME@` is replaced by a text that is not known here. A name or an `#include` that contains it
    is linked to nothing, but keeps its name: `"names@SUFFIX@.h"`. What is under `#if @NAME@` depends
    on the build.
  - Only the templates whose header is included by something are read.
  - (+) Two projects can have their own `./configure`, which decides the same name. They are two
    options, and the condition says which one it is: `defined(SIZE in a/config.h.in)`.
  - The templates of CMake are read too: `#cmakedefine NAME` is its `#undef NAME`, and they can also be named
    `X.h.cmake` or `X.h.cmake.in`. (+) `X-cmake.h.in`, as in curl, is not found.
  - Later: the readers of build files will be able to say what
    `./configure` decided, since each unknown has a name.
- (+) When the missing header comes with the system, such as `<stdio.h>`, a name that nothing in the
  project declares for this file is "outside the project". A project often has its own `<stdint.h>`
  for some files: it is only used for the files near it.
- (+) A name that the project only defines under a condition, and that the system can also give,
  "depends on the build": `strlcpy` under `!defined(HAVE_STRLCPY)`.
- (+) The code is read as C: `__cplusplus` and `__ASSEMBLER__` are never defined.
- (+) What is found first hides the rest, when its condition covers the use: a macro of a header hides
  a function with the same name in another file.
- (+) What a file includes for sure comes before what it only may include. `<asm/page.h>` can be the
  one of 20 architectures: what all of them include is there for sure.
- A type or a function can't be defined twice: when a header that defines it is always there, the
  definitions of the others are never compiled with it. Only what another `<asm/types.h>` includes
  can replace it.
- (+) When several files define the same function, the one that includes the same declaration comes
  first: the others are for other programs.
- (+) Some headers don't include what they need. The names are then looked for in what the files that
  include them see.
- (+) A folder that repeats the layout of the project, such as `tools/include/linux` in Linux, is a
  copy: its headers are only for its own files.
- (+) Files with another extension are read too, when something includes them: `.def`, `.inc`... The
  macros of an included `.c` file are only used when no header defines them.
- A macro tested by an `#if` is a use of this macro. In a header, when only some of the files that
  include it define this macro, it is "can't tell".
- (+) The same for `IS_ENABLED(CONFIG_MMU)` in a header: when `.c` files test `CONFIG_MMU` without any
  definition, the build can give it, and the files that include the header don't all define it.
- (+) The order of the `#define`, `#undef` and `#include` lines decides which macro is there, also
  inside the headers. When the order can't be known, or takes too long to find, it is "can't tell".
  When a header also removes the macro, to make an `enum` with the same name, both are then given.
- (+) `lockdep_is_held` in Linux is a macro in some builds, and only a declared function in the others:
  it depends on the build. The same for a `static` function.
- (+) Two headers that each give a default value, with `#ifndef SIZE`: the first one that is read
  gives the value. In a header alone, nothing says which one it is: "can't tell".
- When a file sees a default value, the same default value in a header that it doesn't include is
  ignored: `lua_assert` in Lua, that two headers define as `((void)0)`.
- A default value changes nothing when another definition is there for sure. When only some of the
  headers that `<asm/page.h>` can be define the macro, the default is for the others: both are given.
- The folders where the compiler looks don't change during a compilation: once `<asm/page.h>` is
  the one of ARM, the next `<asm/...>` are those of ARM too.
- When a header only includes another one in some builds, the files that include it can read this
  other one before, in the other builds: its definitions are given too.
- `#include NAME`, where a macro gives the name of the header, is this header when only one is possible. (+) Otherwise, it is a missing header.
- **The build files** (LETO-34). Without them, nothing changes.
  - When the include folders of a file are known, an `#include` is the first header with this name in
    them, as for the compiler.
  - (+) A header gets the folders of all the files that include it, since each one can give it other
    headers. For the files that only another tool compiles, such as Bazel, the closest header is still
    taken, as well.
  - When no folder has a header, but only one header of the project has this path, it is this one, as "can't tell":
    `./configure` can give the folder, as for `"common/common.h"` in x264. (+) Not when several have this path, nor
    when the system has one with this name. Not in Linux and U-Boot, where all the folders are known.
  - The names that the files use check these headers (LETO-123), decided by Pierre on 2026-12-30:
    - A header stays "can't tell", even when the file uses what it declares: no build file gives its folder.
    - When none of the files that include it in this way uses what it declares, it is left out, and is "outside the project". (+) With
      fewer than 30 files, nothing is decided: in NuttX and SDL, up to 13 files include the right header and use nothing of it. In
      ESP-IDF, the `sdkconfig.h` of one test was the one of 1,500 other files.
    - When several headers have this path, it is the only one that declares something that the file uses. When two of them do, or none, it
      stays outside.
    - What a header includes counts too. (+) For several headers, only when none of them declares a name itself. (+) A name that the file
      declares, or that another of its headers gives, doesn't count.
    - (+) This is decided when the project is read. While the code is being typed, the headers stay the same.
  - (+) A folder that depends on an option: `"a.h"` is the header that is there, because nobody
    compiles a file without its headers. `<a.h>` can also be the one of the system: jemalloc in Redis.
  - (+) When the condition of each folder is known, it says which header an `#include` is: it "depends on the
    build". The first folder that has the header wins, as for the compiler: `FreeRTOS.h` is the one of `SMP` when
    `CONFIG_FREERTOS_SMP is on`, and the other one when it isn't. Without a header in the project, it is the one of
    the system.
  - (+) The names of these headers have the same condition: `when IDF_TARGET = esp32`. An option has only one value in
    a build, so two chips are never there together. When the build files only accept some values, one of them is
    always there.
  - (+) An option of the build files and a macro of the code with the same name are two different things: nothing says
    that `CONFIG_A is on` in CMake is `defined(CONFIG_A)`.
  - (+) A header is compiled with several files. When two of them can take another `a.h` in the same build, it is still
    "can't tell".
  - (+) A part of a condition with more than 30 tests is only "a long condition", which is not compared.
  - (+) When each `.c` file is compiled is also known. Two functions with the same name, in files that are never
    compiled in the same build, "depend on the build", each with the condition of its file: `uv_mutex_init` in libuv is
    the one of `src/win/thread.c` when `WIN32 is on`. What is already true for the file that uses it is not shown.
  - (+) The same for the headers: one that is only in a folder of the ESP32-S3 is never read with one of the ESP32-C6,
    even if a third file is read with both.
  - (+) A header next to the file that includes it doesn't need its folder. When this file is a header of the same
    folder, both are read in the same builds. Otherwise, nothing is said.
  - (+) A folder that the build makes doesn't contain a file of the project. A header that is not in the other folders
    can still be shown as "can't tell", but this doesn't say that it is read there.
  - (+) When the build says exactly when the header of a macro is read, a function with the same name is for the other
    builds: `vTaskDelay` in FreeRTOS is a macro with `portUSING_MPU_WRAPPERS`, and a function without it.
  - (+) When the programs are known, a function or a global variable is the one of the programs with this file. As for a
    real linker, the files of the program come first, then its libraries, in their order. With one function in `app` and
    another one in `tool`, a file of both "depends on the build": `when in app`, `when in tool`.
    Three programs are named at most, and none when the conditions already say everything.
    - A normal function replaces a weak one, even for the calls in the file of the weak one. Without the programs, both
      are then given.
    - A function that is not there in all the builds of the program, such as in an `#if`, doesn't hide the others.
    - When one of the programs has none of the definitions, or when nobody links a library that has none of them,
      something is not known: the programs then remove nothing.
    - The guess with the headers, "the one that includes the same declaration", is only kept when the programs agree:
      each time that a program has one of the others, it also has this one.
    - A header is in the programs of the files that include it.
    - A shared library uses its own function first, as on Windows and macOS. On Linux, the one of the program can
      replace it.
    - The programs of Kbuild are not given yet.
  - (+) When a file gets `<stdint.h>` from the system, the names of the project's own `stdint.h` are
    "outside the project" for this file.
  - (+) A macro that the build gives, `-DUSE_JEMALLOC`, "depends on the build", and is never certain,
    as those of `./configure`. The answer says "given by the build files". A `#define` that is always
    there still wins.
  - (+) A macro that a file gets in all the builds decides its `#ifdef`s. Not when another file
    includes this one, or when something in the project changes the macro.
  - (+) The options that the user can give, `CFLAGS=-Iextra`, are supposed to add no folder of the
    project.
- **The options of Linux and U-Boot** (LETO-35). The caller says which `.c` files are never compiled for the
  same build, from Kbuild and Kconfig. When it isn't sure, they can be.
  - Two functions with the same name, in files that are never built together, "depend on the build".
  - (+) A function of a file that is never built with the one that uses it is not given, when there is
    another one: a file of `arch/arm` never calls the `setup_arch` of x86.
  - (+) The condition shown with such a link is still the one of its `#if`s. What the file needs is given
    by `build-files kbuild`.
  - (+) It says nothing of a `.c` file that another one includes, or that a plain Makefile also compiles.
  - (+) The include folders that Kbuild gives are used, for each architecture that the options of
    the file allow. A header that is in none of them is made by the build. It is outside the project when the build isn't there.
  - (+) In Linux, these folders are not used: most files can be compiled for every architecture, so they settle
    nothing, and reading the project takes twice the time.
  - (+) The macros that Kbuild gives, such as `__KERNEL__`, are used in both, as those of the Makefiles.
  - The headers of `-include` are not read yet for Kbuild. For the other tools, they count as the first `#include` of the file.
- (+) A condition that is always true, `defined(A) || !defined(A)`, is not shown.
- (+) `#pragma weak` is not read: two files in Redis, ESP-IDF and Linux together have one.
- (+) In `(push)(1)`, the parentheses prevent a macro `push` from being used. The linker doesn't know
  it, and answers with the macro.

### Decisions to confirm

They come from the audit of 2026-12-25 (LETO-39). What is written now:

- (+) **A header found only in a folder of tests or examples** that doesn't contain the file, such as
  the `sdkconfig.h` of a unit test in ESP-IDF: "can't tell", and it can also be missing. A header
  found only in another normal folder is taken as the right one: with a stricter rule, real headers
  such as `esp_http_server.h` were "can't tell" too.
- (+) **`"string.h"` between quotes** is the one of the system when there is none next to the file.
  `<time.h>` can be the one next to the file, or the one of the system.
- (+) **A weak function and a normal one** with the same name stay "can't tell" when the programs are not
  known, and the weak one is shown as `weak`.

## Other languages

The C code also shares names with assembly, linker scripts and device trees. The caller reads these files, and gives the names here as plain
data: the linker knows nothing of these languages.

- A function or a variable that only an assembly file or a linker script defines is not outside the project: the link leads there.
- Two files of a program never define the same name. When it is defined in C and elsewhere, or in several of these files, the link depends
  on the build. Those of another processor, or that Kbuild never compiles with this file, are left out.
- A `static` function, a macro or a type never has a definition there.
- A text can be shared too: `compatible = "vendor,chip"` in a device tree, and `.compatible = "vendor,chip"` or
  `IRQCHIP_DECLARE(name, "vendor,chip", f)` in a driver.
- The map and the editor get these links in both directions.

## Calls through a pointer

`file->f_op->read(a)` calls one of the functions that are stored in the field `read` of `struct file_operations`. These links have their
own kind, "possible", with the name of the field: `file_operations.read`. So the map can draw them apart from the others, or not at all.

- The key is the field of one structure, not its name alone: this needs the type of `file->f_op`, that is followed from file to file.
- A function is stored there with `.read = f`, `a->read = f`, or in a list of values, `{ 1, f }`. It can also be given to a function
  that stores its parameter, `register(a, f)`, or copied from another field.
- A macro can also store it: `DEVICE_ATTR(name, 0444, show, store)` in Linux, or `{MAKE_CMD("get", ..., getCommand, 2, ...)}` in Redis.
  The macro says which field gets its argument, also through other macros, and when it makes the name: `DEVICE_ATTR_RO(name)` stores
  `name_show`. (+) A table such as `commands.def` has no macros by itself: those of the files that include it are used, up to 10 times.
- The calls through a variable or a parameter are followed too: `handler = a->read; handler(1);`, `each(list, f)`, and the variables
  outside of the functions, such as `static handler_t all[] = { f, g };`. (+) In the map, their link has the name of the variable.
- (+) What is taken from a `void *data` isn't followed: it can be anything.
- They are never certain: nothing says which of these functions is there when the call is made.
- They are optional: the types of the whole project have to be followed. Without them, such a call leads to the functions stored
  in any field with this name, as "can't tell".

Measured on 2026-12-28, with 4 threads. "By the name" is what there is without the types: any field with the same name.

| | Calls through a field | With a known field | Functions for each one | By the name | Calls through a variable | With functions | Reading the project | More time |
|---|---|---|---|---|---|---|---|---|
| Linux | 52,222 | 95.6 % | 13.6 | 213 | 5,334 | 69 % | 38 s | 48 s |
| U-Boot | 4,789 | 96.2 % | 17.4 | 31.5 | 3,118 | 21 % | 7 s | 4 s |
| ESP-IDF | 3,799 | 83.7 % | 4.1 | 12.1 | 675 | 70 % | 8 s | 5 s |
| Redis | 563 | 93.3 % | 7.7 | 2.8 | 5,044 | 4 % | 1 s | 0.4 s |
| Git | 361 | 98.9 % | 7.0 | 5.7 | 218 | 90 % | 5 s | 0.5 s |

Nearly all the variables of Redis are the functions of its API for modules, that each module finds by their names when it starts: no link can say it.

## Kinds of links

| Kind | Meaning |
| --- | --- |
| Certain | only one definition is possible |
| Depends on the build | each definition is right in some build, and its condition is known |
| Possible | a call through a pointer: these functions are stored in the field or in the variable that it calls |
| Can't tell | several are possible, and nothing says which one |
| Outside the project | no definition in the project |

For example, Linux has two `mutex_unlock`. The one of `mutex.c` is under
`!defined(CONFIG_PREEMPT_RT)`, the one of `rtmutex_api.c` under `defined(CONFIG_PREEMPT_RT)`.
Both links are kept, each with its condition: they depend on the build.

"Depends on the build" is only given when the conditions exclude each other. Otherwise
it stays "can't tell". Then the closest files come first in the list, but the linker never
presents this order as an answer.

Measured on 2026-12-25: certain / depends on the build / can't tell / outside the project, in %.

| | Redis | ESP-IDF | Linux |
| --- | --- | --- | --- |
| Files | 854 | 12,330 | 65,558 |
| Calls | 80 / 4 / 5 / 11 | 49 / 16 / 30 / 5 | 83 / 9 / 7 / 1 |
| Types | 61 / 3 / 4 / 32 | 38 / 4 / 21 / 36 | 91 / 4 / 4 / 1 |
| Macros | 49 / 38 / 9 / 5 | 78 / 14 / 5 / 3 | 56 / 34 / 5 / 4 |
| Values | 65 / 2 / 3 / 31 | 78 / 4 / 13 / 5 | 92 / 1 / 3 / 4 |
| Tests in `#if` | 10 / 13 / 34 / 44 | 12 / 20 / 26 / 42 | 13 / 3 / 14 / 70 |
| `#include` | 59 / 0 / 0 / 41 | 59 / 0 / 18 / 24 | 94 / 0 / 2 / 5 |

Redis is built with Makefiles, so the linker knows its folders and its macros. ESP-IDF uses CMake with its own
functions, which were not read yet. With them, on the same day, without its submodules (11,233 files):

| | Before | With its components | With the condition of each folder | And of each file |
| --- | --- | --- | --- | --- |
| Calls | 37.5 / 22.4 / 31.2 / 8.9 | 38.5 / 22.5 / 30.2 / 8.9 | 38.5 / 27.3 / 25.2 / 8.9 | 41.9 / 35.1 / 14.1 / 8.9 |
| Types | 37.6 / 2.0 / 22.4 / 38.1 | 37.4 / 2.0 / 24.0 / 36.6 | 37.5 / 5.7 / 20.2 / 36.6 | 39.7 / 4.3 / 19.4 / 36.6 |
| Values | 75.4 / 3.1 / 12.6 / 8.9 | 73.7 / 2.9 / 14.6 / 8.9 | 73.6 / 8.3 / 9.2 / 8.9 | 75.2 / 7.5 / 8.4 / 8.9 |
| `#include` | 53.8 / 0.0 / 20.4 / 25.8 | 54.4 / 0.0 / 25.6 / 20.0 | 54.4 / 18.6 / 7.0 / 20.0 | the same |

For six chips, each `#include` that depends on the build was compared with the folders of this chip alone: none is
wrong. Most of the `#include`s that are still "can't tell" are `sdkconfig.h`, which the build makes.

With the programs, for the calls, on 2026-12-26. In the other projects tried, this changes almost nothing:

| | Before | With the programs |
| --- | --- | --- |
| Mosquitto | 48.4 / 3.7 / 9.2 / 38.8 | 52.4 / 5.1 / 3.8 / 38.8 |
| libuv | 62.0 / 18.5 / 1.7 / 17.9 | 62.9 / 18.6 / 0.7 / 17.9 |
| ESP-IDF | 41.9 / 35.1 / 14.1 / 8.9 | 41.9 / 35.2 / 14.0 / 8.9 |

The choice was compared with the real `gcc` and `make`, on 350 small projects made at random, with libraries, headers,
weak functions and options: each program says which function it really calls. None of the 2,400 answers is wrong.

With the programs of ESP-IDF, the shares are almost the same (types: 40.4 / 3.6 / 19.4 / 36.6). But 566 calls were
"certain" with only one of several versions, and 32 with the one of another program. They are now right:
`touch_pad_config` has a version for each of three chips.

Measured on 2026-12-26, with what Kbuild gives for each file:

| | Before | With the options | With the folders (U-Boot) and the macros |
| --- | --- | --- | --- |
| U-Boot, calls | 62.1 / 12.4 / 23.9 / 1.6 | 62.6 / 15.0 / 20.8 / 1.6 | 63.7 / 16.1 / 18.6 / 1.6 |
| U-Boot, types | | 57.0 / 14.8 / 23.7 / 4.4 | 64.6 / 14.5 / 16.5 / 4.5 |
| Linux, calls | 82.8 / 9.4 / 7.2 / 0.6 | 82.8 / 9.5 / 7.1 / 0.6 | 82.9 / 9.4 / 7.1 / 0.6 |
| Linux, types | | 91.4 / 3.7 / 4.2 / 0.7 | 91.9 / 3.5 / 4.0 / 0.7 |

In a real build of Linux, of the functions that a file takes from another one, 22% of the "can't tell" are
settled, and none is wrong.

## Questions it answers

- What is this name, at this place of this file?
- Where is it declared, defined and used?
- Who calls this function, and what does it call? With a depth, for the callers of the callers.
- Which files does this file really use, and which ones use it?
- Which of its includes are used, useless, or only used for what they include themselves?

Each answer comes with its kind of link and its `#ifdef` condition.

- After `#define s_malloc zmalloc`, what uses `s_malloc` also uses `zmalloc`. These uses are given in a group apart, with the
  name that is written. (+) Only for functions, variables and types, and when the macro is nothing else than this name: a
  constant such as `#define QUEUE_SIZE MAX_CLIENTS` is often something else.
- (+) The callers of the callers don't go further from a "can't tell" link: the answers would be
  mostly wrong. The places where the address of the function is taken are given apart.
- The uses of a field need the types, so the files that write its name are read again. (+) Most of them are left out from their text
  alone, when nothing there can have this structure: a file has to write its name, or the name of a variable, a function, a macro or
  another field that has this type. In Linux, 20,000 files have a field `name`, and a question about the one of `struct net_device`
  takes 5 s instead of 20 s. The files that can't have it are not in the count of the places that nobody knows.

### In one build

Everything above is for all the builds at once. The caller can also give one build: its macros, the options of its build files,
and the files that it compiles. Each definition, each link and each line is then in this build, not in this build, or "can't
tell". Nothing is read again.

- (+) A macro of the project has its value when all the `#define`s that the file can see are known. With `CONFIG_`, an option that
  isn't there is not defined.
- (+) What the compiler or the system can also define is "can't tell", unless the commands of the build are known and are for
  this computer.
- (+) A line is only said to be left out when it is sure. In a header, what the file that includes it defines before is unknown.
- (+) What a header has is in the build as soon as the header can be read.

### What an `#include` is good for

| | Meaning |
| --- | --- |
| Used | the file uses something that the header declares, or defines it |
| Only for what it includes | the file only uses headers that this one includes, and no other `#include` gives them: without it, the build breaks |
| (+) Only for the files that include this one | the file is a header that doesn't need it, but other files rely on it |
| Useless | everything works without it |
| (+) Kept | the same, but a comment says to keep it: `// IWYU pragma: keep`, or `export` |
| (+) Can't tell | it could be needed: for a field that several structures have, to change the headers of the system, for a `#pragma` or an `#undef`, or because a file in C++ or assembly includes this header |
| Outside the project | nothing is known about it |

Each `#include` is looked at alone. (+) When two of them give the same thing, the answer says which one
has to stay: "useless, if line 16 stays", or "if lines 16 and 18 stay" when neither gives everything.

## When a file changes

Only this file is read again, and the links of the others are corrected. An editor needs it. A
change in the macros of a header can change how other files are read: these are read again too.

- (+) They can be read later, in small groups. A question needs only those that contain its name.

- (+) When files are added, removed or renamed, or when something else than a `.h` file starts to be included or stops,
  the list of the headers changes. The files that would be read in the same way are then kept from the reading of
  before, and only the others are read.

## What the parser must give in addition

- Whether a function is `weak`, or another name for a function (`alias`).
- The headers that each `#include` can be. The parser already finds them for the macros, so the
  linker must not do it a second time in its own way.

## Checking it

- **Against clang**, as for the parser: for each use, the same declaration as clang.
- **Against the real linker**: for a project that is built, its symbol tables say which file
  defines each function of each program. Nothing that the build uses can be missing from our links.
- **Measured**: the share of each kind of link, for each project.
- **By hand**: a small command, `c-linker`, answers the questions above for a folder.

Projects: Redis first, then ESP-IDF, which has the most doubtful names, then Linux.

## Later

- The programs of Kbuild
- Fields
- The headers and libraries of the system, or of a cross compiler
