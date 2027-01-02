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

Decided by Pierre on 2027-01-02 (LETO-38):

- The links that are not sure are in the graph too: "depends on the build", "can't tell" and "possible". Each one keeps its kind, so that
  the map can filter them later.
- Several uses between two files are one link, with their count and the list of the uses.

Written (LETO-38): `letoscope graph <folder>` prints the files, the links and the includes. The precisions added while writing it, to be reviewed:

- (+) The kind of a link is the one of its surest use. Each use keeps its own kind and its own condition.
- (+) A call is linked with the file that defines the function, and with the header that only declares it. This second link is certain when it is
  the only declaration that the file includes, even if nobody can tell which definition is called.
- (+) A file in assembly, a linker script or a device tree is a point when it shares a name with the C code. A device tree uses its drivers.
- (+) What a file uses in itself, or outside the project, is not in the graph.
- (+) The types are always followed, to know what the calls through a pointer can reach. When they don't say it, the call goes to all that is stored in
  a field with the same name, as "can't tell".

Measured on 2027-01-02:

| | Files | Links | Uses | Certain | Depends on the build | Possible | Can't tell | Time | Memory |
|---|---|---|---|---|---|---|---|---|---|
| Redis | 698 | 6,193 | 129,445 | 76 % | 8 % | 3 % | 13 % | 0.8 s | 0.2 GB |
| U-Boot | 18,755 | 364,629 | 2.4 M | 30 % | 8 % | 4 % | 58 % | 8.5 s | 0.6 GB |
| Linux | 62,778 | 3,518,954 | 25 M | 44 % | 5 % | 6 % | 44 % | 47 s | 5.7 GB |

In Linux, many of the "can't tell" are a name that each processor has: a driver that calls `memcpy` is linked with the one of each processor.

Proposed: tell apart an include that is useless from one that is only used for what it includes
itself. Removing the second one breaks the build.

**Layout.** Files of the same folder stay close together, and links pull related folders closer
to each other. To be tried first, and judged on real projects.

## Map

The files dimension, in a web page. The first version is LETO-5. Its look and its layout will probably change once they are seen on real
projects.

Decided by Pierre on 2027-01-02:

- `letoscope map <folder>` serves the page, only on this computer. It asks the server that the editors of the project share, and starts it
  when there is none: the map also works without an editor.
- The map is in 3D first.
- The first time can be long on a project as big as Linux. The map is then saved in the cache folder of the user, and stays there. It can be
  cleared for each project, from the settings of the page.
- No database for now. SQLite will be tried later, when the page shows more data (LETO-146).
- A panel on the left, like a margin, has the settings. First: the kinds of links to show (certain, depends on the build, possible, can't
  tell), the includes, fewer links while the camera moves, and the cache.
- The look is simple, modern and dark, as on [Dashboard Icons](https://dashboardicons.com/icons/espressif): a black background, dark grey
  cards with thin borders, a grid of fine lines that fades, and soft gradients.
- Each project has its accent color, for the panel and what is selected. It is chosen from the name of the project, always the same, and
  `letoscope.toml` can change it.
- The points of each top folder have their own color, for now.

Proposed by Claude, to be reviewed by Pierre:

- (+) The command prints the address of the page and doesn't open the browser, since letoscope never runs another program. `Ctrl-C` stops it.
- (+) The address has a secret key, new at each launch. Without it, nothing is answered: another web page can't read the project.
- (+) While the project is read, the page shows how far it is.
- (+) Depth has no meaning of its own: the points are free in the three directions. The grid is a floor under them, to see the depth.
- (+) The same project always gives the same positions.
- (+) Dragging turns the map, the right button or `Shift` moves it, and the wheel zooms.
- (+) The name of a file is shown when the mouse is on its point. The names of the biggest folders are always shown.
- (+) A click on a point selects it: its links are lit in the accent color, and the others are dimmed. `Esc` or a click beside it ends this.
- (+) When one folder has more than a third of the files, as `deps` in Redis or `drivers` in Linux, its own folders get a color each. There are 12
  colors at most, and the smallest folders are grey.
- (+) The color is `color = "#e7352c"` in `[map]`, in `letoscope.toml`.
- (+) When the code has changed since the map was made, the page says it, with a button to make it again. It doesn't do it by itself.
- (+) The uses behind a link stay in letoscope: the page only gets the points, the links, their kind and their count.

Not in the first version: 2D, the functions of a file (LETO-6), opening the code (LETO-9), following the cursor of the editor (LETO-116),
a selected build (LETO-65), and filters other than those of the panel.

Done when Redis, then Linux, can be explored, and Pierre has judged whether the layout is readable.

## All the compilation paths

A project can have several targets, and so several ways to compile the same code. letoscope
covers all of them at once: the user sees the impact of a function across every compilation
path, not only the one they happen to build.

- Every branch of an `#ifdef` is kept, with its condition.
- When several files define the same function (one per target, for example), all of them are
  linked. The link says whether it "depends on the build" or whether we "can't tell". The kinds of
  links are in [c-linker.md](c-linker.md).
- By default, all the paths are shown together, with their `#ifdef` conditions. The user can also select one build. Later, they
  can describe the targets in the config file.

## Selected build

By default, letoscope shows all the compilation paths at once. The user can also select one build, to see what belongs to it:
"what could my change break anywhere?" becomes "what is really used in my build?".

Decided:

- All the paths stay the default, and the user can always come back to them.
- What a build left behind never changes the view of all the paths. It is only used to describe the build that the user selects.
  First exception (LETO-115): the folders of the headers in `compile_commands.json`, for the C files that no Makefile, Kbuild or CMake file
  explains. See [Any other build tool](#any-other-build-tool).
  Second exception, decided by Pierre on 2026-12-30: the build files that the project generates, for the C files that nothing
  else explains. See [Generated build files](#generated-build-files).
- On the map, the files and the links outside of the selected build are greyed out, not hidden.
- The linker gives the answers. The map and the editor only display them.

Proposed, and already done in the editor, to be reviewed by Pierre:

- A build is only used when the user selects it, never by itself. letoscope can list those that it finds.
- A selected build is a way to look at the project: the points of the map don't move. Nothing is read again, except when the files of another
  build explained something (LETO-132), or when the Makefiles are read for one board at a time (LETO-128).
- There are three answers: in this build, not in this build, and can't tell. When a condition depends on something unknown, such
  as a macro of the compiler, the answer is "can't tell", and it is shown differently from the two others.
- The build that is shown is always named, with the file that describes it and the date of this file, since it can be older than
  the code.
- What describes a build:

| Project | Described by |
|---|---|
| Linux, U-Boot | `.config` |
| Others | `compile_commands.json`, or values given by the user, such as `BUILD_TLS=yes` |

- Files that only one project has, such as the `.make-settings` of Redis, are not read for this: the user gives the values.
- One build at a time. Comparing two builds, and hiding what is outside of the build, come later.
- The configurations that the project lists itself can be selected too, even on a fresh clone (LETO-131, approved by Pierre on 2026-12-30, and
  written). They are the `defconfig` files of Kconfig and the presets of `CMakePresets.json`, in the same list, after the builds that are on
  the disk. The precisions, to be reviewed:
  - (+) A `defconfig` is one when it is in a folder `configs`, under the folder of a `Kconfig`. The others, as those of Zephyr, are only a part
    of a configuration, and nothing general says how to join them: they are not listed.
  - (+) The values that it doesn't give are found as the program of Kconfig does it. What the compiler or the computer says is not known, nor
    what depends on it: "can't tell".
  - (+) When a Kconfig file reads one that isn't in the project, as in NuttX, an option that nothing describes is "can't tell".
  - (+) A preset only says the values that it gives, with those of the presets that it inherits. The others are "can't tell".
  - (+) With Kconfig and without Kbuild, a file that a plain Makefile leaves out with these options is not in the build.
- What a build left behind only applies to this build (Pierre, 2026-12-30, LETO-132). See [Generated build files](#generated-build-files).
- (+) These files are searched in the folder of the project and in 4 levels of folders under it.

## C parser

Our own, with no dependency on clang. Clang sees one compilation path at a time, and needs a
project that builds. Ours covers all the paths, and makes broken builds and performance easier
to handle.

Known difficulties: macros that define functions (`SYSCALL_DEFINE3` in Linux), calls through
function pointers (shown as "possible" links, from the types), and the types that data flow will need.

It is isolated cleanly, so that it could become its own project. Its features are listed in
[c-parser.md](c-parser.md). It is the first thing to build.

Clang, and other tools if needed, are used in the tests only, to compare results. Nobody reviews the code, so a wrong map could otherwise go unnoticed.

## C linker

Decided: its own crate, isolated like the parser. It uses the parser, and finds which definition
each name refers to in the whole project. The map and the LSP server both use it. Its features are
listed in [c-linker.md](c-linker.md). It is being written.

## Build files

**A hard rule, decided by Pierre on 2026-12-30 (LETO-130): nothing in letoscope knows how one project is built.** It must work on any C project.

- A build tool that any project can use can be in the code: Make, Autoconf and Automake, CMake, Meson, Kbuild with Kconfig. Not a project, a
  framework or a board: no file name, script, variable or function that only one of them has.
- What a project needs is only added as a general rule of its build tool. Otherwise it is reported, and `compile_commands.json` explains it.
- So BusyBox, CPython and ESP-IDF are only explained once they are configured or built. See [Generated build files](#generated-build-files).

They say what the project produces (programs, libraries, images to flash), from which files and
under which conditions. This settles some of the links that the linker can't choose alone, and says
which headers and which `#ifdef`s each file really gets.

Decided:

- The order: plain Makefiles, then Kbuild, then CMake, and Yocto last. U-Boot uses Kbuild with
  Kconfig, as Linux does, so Kbuild stays second.
- The files are read, never run. Even `make -n` runs commands and writes files.
- All the paths are covered at once, as in the C parser: each file and each program is given with
  its condition.
- Makefiles and Kbuild share one evaluator, since Kbuild is written in Makefiles. CMake is another
  language, and has its own.
- Each Makefile is read from its own folder, not only from the top of the project: the top Makefile
  of Redis only calls a shell script. The results are then joined by the paths of the libraries.
- `$(shell ...)` is never run. It becomes an unknown with a name, and what depends on it gets a
  condition, such as "the system is Linux".
- The build files that a build left behind are ignored, with the two exceptions of [Selected build](#selected-build): a leftover `.make-settings`
  silently sets the options of Redis. See [Which files are read](#which-files-are-read) for what says it.
- The include folders (`-I`) and the macros (`-D`) of each file are given too.
- The conditions are simplified before they are shown.
- One crate, `build-files`, with one part for each tool and no dependency. Nothing else has to know
  a build tool.
- An option is a variable that no Makefile sets, or that is set with `?=`: the user can choose it.
- For plain Makefiles, the include folders and the macros come first, connected to the linker, then
  the programs.
- Kconfig is read with Kbuild: it says which options exist and what they need.
- The linker uses the options that a file needs to choose between two definitions: two functions with
  the same name, in files that are never built together, "depend on the build".

Plain Makefiles are written (LETO-34). The precisions added while writing it, to be reviewed:

- (+) A Makefile started by another one gets its variables. What it compiles is then only given with
  them, not also as if it was started alone.
- (+) `$(MAKE)` in its own folder is not followed: it is another way to start the same thing.
- (+) The configurations that a Makefile refuses, with `$(error)`, are given apart, and the other
  conditions say nothing about them.
- (+) A copy or a link of a program is also a program, with the same files: `redis-sentinel`.
- (+) A Makefile that compiles nothing from its own folder is read as if it was started from a folder
  `build` inside it: `cd build && make -f ../Makefile`.
- (+) An image to write in a device, made with `objcopy`, is a product, with the files of its program.
- (+) What a program contains and that isn't in the project, such as a file that the build writes,
  is given apart.
- (+) An option is the folder of the project when an `include` of the Makefile proves it:
  `include $(SRC_PATH)/ffbuild/common.mak`, when `ffbuild/common.mak` is in the project. `./configure`
  often writes this option in a file that is not there. Without this proof, such as in
  `-I$(ZLIB_PATH)/include`, it is another folder.
- (+) A list whose name ends with an option, `OBJS-$(CONFIG_A) += a.o`, is `OBJS-yes` when a Makefile of the project reads this one:
  the value comes from the project. In the other direction, `$(SRCS_$(BOARD))` is one of the lists that are there. FFmpeg goes from 214 to
  3,446 C files, of 3,578.
- (+) `include $(ARCH)/Makefile` reads all the folders of the project that have this file, each with its condition: `ARCH = arm`.
- (+) A variable with a `-` in its name is never an option: a shell can't give it.
- (+) A Makefile that another one includes, and that nothing starts, is not read alone.
- The build scripts are read, not run: those at the top of the project, `build.sh`, and those that a Makefile or another script starts.
  They say how the Makefiles are started (`make BUILD=out`, `make -f build.mk`), from which folder, and compile files themselves.
- (+) Both sides of an `if` and of a `case` are read, each with its condition: `$1 = release`. In a loop over the arguments, several
  options can be given at once: `an argument is -d`. What a command prints is not known.
- (+) A Makefile is still read as `make` alone does, even when a script always starts it in another way. Both are given.
- (+) `../configure` in a folder writes there the Makefile of `../Makefile.in`. A Makefile that a script writes itself,
  `cat > Makefile`, is not read.
- (+) A script whose conditions become too big is read until there, and reported.
- Everything that a project can build can be listed, with a command and in Neovim: the targets of the Makefiles and what the other tools
  make, by kind, with the condition, the line of the rule and what each one needs. The object files are only a number.
- (+) A target that is not in `.PHONY` is still a name, not a file, when its commands never say it: `clean`.
- (+) A target that is needed under more than 64 different conditions, such as a header that all the files need, is needed under all of them.
- (+) The `config.mak` or `config.mk` that `./configure` writes describes a build, that can be selected. What it doesn't give is not given.
  It is not read with the Makefiles: it is only one of the builds.
- Autoconf and Automake are read (LETO-95), decided by Pierre on 2026-12-30. Coverage means: every C file that a real build compiles is covered,
  and the others are listed with the reason.
  - `Makefile.am` is read as a Makefile, with the rules that Automake writes for `bin_PROGRAMS`, `prog_SOURCES`, `lib_LTLIBRARIES`...
    (+) `if NAME` is an unknown: `@NAME@ is on`. (+) The condition of a folder in `SUBDIRS` is not known.
  - (+) `configure.ac` is only read for a few things: its folder (`@top_srcdir@`), the folder of `config.h`, the files that replace a function of
    the system (`AC_LIBOBJ`), the lists of object files, and `AC_CONFIG_LINKS`. It is a script: the rest is not followed.
  - (+) When `./configure` gives the list of the programs, those that have their own variables are given: `src_cp_SOURCES`.
  - `build-files left <folder>` lists the C files that nothing compiles, with the reason of each one. (+) It is only a command, to try the reading
    of the build files by hand: the editor doesn't show it.
- (+) The programs that a Kbuild build runs, `hostprogs`, and `userprogs`, are given with their own options and folders, never those of the
  kernel (LETO-129). A file that is in the kernel and in such a program is there twice.
- (+) A line of a Makefile whose conditions take too much is read with simpler ones: "a condition that is too long". When all the Makefiles
  together take about 2 GB, the rest isn't read, and it is reported (LETO-95). HAProxy, with its 80 options, is read in 1 s.
  - (+) When one Makefile takes most of this memory because of a file that it includes, all of them are read again without this file, and it is
    reported (LETO-128). In RIOT, `Makefile.include` finds the modules of 650 applications, for 300 boards.
  - Decided by Pierre on 2026-12-31: the Makefiles that need such a file are read for one board at a time. (+) It is the one of `make` alone:
    nobody gives any option, so `BOARD ?= native` is `native`, and what is compiled has the condition `BOARD = native`.
  - (+) The option of this condition is the one whose usual value is the most different from one Makefile to another. Nothing names `BOARD`.
  - (+) The parts that the applications share are read once for each board, with what the first application gives them.
  - Another board is read when the user selects it, with values such as `BOARD=nucleo-f411re`: the project is then read again, as for the
    [generated build files](#generated-build-files). (+) When several editors choose different ones, the usual boards are read.
  - (+) A part that is read alone, without any application, doesn't know the folders of its headers. When a C file has no other folder,
    they are found as if no build file explained it.
  - RIOT goes from 0 to 2,068 C files, of 2,724, in about 45 s.
- (+) `A=b make -C lib` gives a variable of the environment, and the Makefiles pass on those that they receive, as Make does.
- The links that the build creates are followed (LETO-126): `ln -s`, in a rule or in a script that it starts. When a path isn't in the project and goes
  through a link, each file or folder that it can be is given, with its condition: `chip/Make.defs` is `src/stm32/Make.defs` when `CHIP = stm32`.
  - (+) It works for `include`, `VPATH`, `-I`, `make -C` and the compiled files. An `include` also proves which folders the link can be.
  - (+) A script that nothing starts, such as `./configure.sh board`, is read for its links when a Makefile includes a file that it makes.
  - (+) With more than 128 possible files, only the lines that three quarters of them say are read, and it is reported.
  - (+) The condition of the link itself isn't kept: without the link, the build doesn't work.
  - (+) `$(wildcard .config)`, when the same Makefile includes this file and it isn't in the project, can be there or not.
- (+) A variable set with `?=` to an extension or to `/`, as `OBJEXT ?= .o`, is not an option.
- (+) An option that an `include` proves to be the folder of the project is the same one in all the Makefiles, unless one of them proves something else.
- (+) `-Iarch/$(ARCH)/include` is each folder of the project that it can be, up to 64, when the first folder of the path is known.
- (+) In a compile command, an unknown text stuck to a folder of the project, `$(INCDIR)$(TOPDIR)/include`, gives a folder of the headers.
- NuttX goes from 5,922 to 8,538 C files, of 8,739. Of the 201 others, 68 are included by another `.c`. It is read in about 30 s.
- (+) A program whose name isn't known is a compiler when the name of its variable says it (`CC`, `HOSTCC`, `CC_FOR_BUILD`, `CXX`, `COMPILE`, `AS`), or
  when the command has `-c` or writes an object. `@PERL@ check.pl $(SOURCES)` only reads the files (LETO-137).
- (+) The text of a command that nobody knows can have the ones of many others in it. Beyond 8,000 characters, only its start is written, with a
  number that is the one of the whole text: two different commands stay different (LETO-136).
- (+) What the linker does with the folders and the macros is in [c-linker.md](c-linker.md).

### Meson

Approved by Pierre on 2026-12-30, and written (LETO-125). The precisions added while writing it, with a (+), are to be reviewed.

- Decided: the `meson.build` files are read by us, and never run. `compile_commands.json` stays for what no build file explains.

What is given, as for CMake: each C file with its condition, its folders and its macros, the programs, the libraries and the modules with their
files, and what can't be read, with the reason. The project is read as if it was built in its folder `build`.

The language:

- Its own evaluator, in `build-files/src/meson/`, with no dependency. Meson has no function to define and no `while`, so everything ends. But its
  values have a type: texts, numbers, booleans, lists, dictionaries and objects, such as a library.
- Both sides of each `if` are read, each with its condition. In a `foreach`, each element keeps its own condition. A `break` or a `continue`
  under a condition only counts for this condition.
- `subdir('src')` reads `src/meson.build` with the same variables, as Meson does. `subdir_done()` ends the file.
- `error()` and `assert()` refuse a configuration, as `$(error)` of Make.
- Only what can change what is compiled is followed: not `summary`, `test`, `install_data`, the messages, the translations or the documentation.

What nobody knows before the build is an unknown with a name:

| In the file | The condition |
|---|---|
| `get_option('selinux')` | `selinux = enabled`. The values that an option can have come from `meson_options.txt` or `meson.options` |
| `dependency('zlib').found()` | `the library zlib is there` |
| `find_program('gperf').found()` | `the program gperf is there` |
| `host_machine.system()`, `cpu_family()` | `the system = linux`, `the processor = x86_64` |
| `cc.has_function('memfd_create')`, and the other questions to the compiler | `the compiler has memfd_create` |
| `run_command(...)` | what the command prints, as `$(shell)` of Make |

- An option that is `auto`: its library decides. So `dependency('zlib', required: get_option('zlib'))` is not there when `zlib = disabled`, and the
  configuration where it is `enabled` without the library is refused.
- A library of the project that `dependency()` can also give, with `fallback` or a subproject, is this one only when its folder is in the project.
  A `.wrap` file that downloads it says nothing: it is then a library outside of the project. Nothing is ever downloaded.
- What `configure_file` writes is a header made by the build, as `config.h`. Its folder is given. What it contains is not used: it could say when
  `HAVE_ZLIB` is there, but this would be another ticket. It is only read when the project tests it itself, `conf.get('HAVE_ZLIB')`.
- `custom_target` and `generator` make files: a C file made like this is in "contains what isn't in the project", as for Make.
- The modules of Meson: `fs`, `keyval` and `sourceset` are read. The others, such as `gnome`, `pkgconfig` or `i18n`, compile nothing from the project.
- `static_library`, `shared_library`, `both_libraries` and `library`: the last one can be static or shared, each with its condition
  `default_library = static`, as in CMake.
- `objects: lib.extract_objects('a.c')` gives the file to the program, and doesn't compile it twice.

When a project has several build tools, as PostgreSQL with Make and Meson, all of them are read, as today with Make and CMake.

Nothing is written for one project only. QEMU is the hardest one: its `./configure` writes the list of its 69 targets, and a script writes the options of
each one. These general rules are enough for it:

- A file that the build writes, and that `keyval.load` reads, is a dictionary where nothing is known: `'CONFIG_USB'` in it is `CONFIG_USB = y`.
- A `foreach` on a list that is not known is read once, with an element that is not known: `target`.
- A path with one unknown part is each file of the project that it can be, with its condition: `'configs/targets' / target + '.mak'` gives
  `target = x86_64-softmmu`. This is already done for `include $(ARCH)/Makefile`.
- So a file that is compiled for many targets is given once, with the condition of all of them.
- (+) A variable with one unknown part in its name, `get_variable('tests_' + target)`, is each variable that it can be, with its condition.
- (+) When `keyval.load` finds some files for a name that is not known, the other names are left out: Meson would stop there.

What these rules can't cover is reported. A rule for one project only is never added without asking first.

- (+) `error()` and `assert()` are only used to make the conditions shorter, and the ones that are long to say are left out.
- (+) A condition of more than 200 tests is not made shorter: only the names of its options are shown anyway.
- (+) The macros that Meson adds by itself, `_FILE_OFFSET_BITS` and `NDEBUG`, are not given.

Compared by hand with a real `meson setup`: all the C files that it compiles are covered, with the same folders, in dav1d (64), PipeWire (364), GLib (808),
systemd (1,337) and QEMU (2,677, without what it downloads).

### Which files are read

Decided by Pierre on 2027-01-01 (LETO-134). What has a (+) was proposed by Claude, to be reviewed.

- letoscope never runs another program, except itself, and never needs one. It doesn't need git, and reads nothing in `.git`: it only looks at
  whether a folder has one. A test checks it.
- Nothing says that a file is not a part of the project: all the files of its folder are read. But some of them come second: they only answer
  when no other file does, and the answer says where it comes from. In doubt, a file comes first.
- These ones come second:
  - what a build made. Each tool leaves something that says it: `CMakeCache.txt` and `config.status` say where the sources are, Meson has a folder
    `meson-private`, and Kbuild has its `.config`, `include/generated/` and a `.a.h.cmd` beside each `a.h` that it makes;
  - what a `.gitignore` names, such as a downloaded library. It is read as a text.
- (+) A header or a Makefile that is made from a template of the project is not read: the template shows all the paths. So is what only repeats a
  `.config`, such as `autoconf.h`: Kconfig says more.
- (+) A file that a rule of a Makefile makes is not recognized without a `.gitignore`: too many files that people wrote also have a rule.
- (+) For a file that comes second, all the files are the same: the code of a library is followed as the rest.
- (+) When only the guess of a header in another file could answer, the headers that the file includes come before, even if they come second.
- (+) A renaming, or any other change of several files, never writes in a file that comes second, unless it starts from one of them. It says which
  ones are left. What is defined there can't be renamed from the project.
- (+) A copy of the project in its own folder, such as a worktree of git, is not read: most of its C files are at the same place, with the same size.
- (+) The folders of headers that `letoscope.toml` gives win over them.
- (+) What an editor and a compiler write all the time, as `a.o` and `.a.c.swp`, doesn't count as a change.

Measured on 24 projects, most of them built: in `esp32-timer-device`, whose libraries are downloaded, 344 more links out of 5,321 are sure, and
none is worse. In neovim, 29,015 out of 205,240, since its dependencies are read. About 0.5 % of the links or less are not as sure as with git,
except in nginx (4 %): its `auto/configure` writes `objs/`, that no `.gitignore` names, so these headers come first.

### Generated build files

Decided by Pierre on 2026-12-30, and written (LETO-132). What has a (+) was proposed by Claude, to be reviewed.

- The build files that a project writes itself, when it is configured, are read for the C files that no build file of the project explains.
- (+) They never change what is known of the other files. In a project made with Kbuild, they are read with the other files of Kbuild.
- (+) Such a file is a `Makefile`, a `Kbuild` or a `*.mk` that comes second and whose first lines say "generated". Those that repeat the
  project are left out: the ones made from a `Makefile.in` or a `Makefile.am`, and those of CMake.
- (+) `compile_commands.json` comes first: it is exact, and gives the headers that the build made. The generated files are for what is left.
- What comes from them is probably only the path of compilation that the user chose, and not all of them. (+) `<leader>cw` says it, with the
  name of the file and its date. The map will say it too (LETO-65). BusyBox has all its conditions there, but nothing says it in a general way.
- (+) When nothing explains a file, `<leader>cw` says it: configure the project, or give a `compile_commands.json`.
- What a build left behind only applies to this build. When the user selects another one, the project is read again without its
  `compile_commands.json`, its generated headers and its generated build files. The old answers stay there in the meantime.
  - The files of one folder are one build: `build/.config` and `build/compile_commands.json`. (+) A generated file is of the closest folder
    around it with a `.config`, a `config.status`, a `config.mak` or a `compile_commands.json`, or else of the folder of the project.
  - (+) A `defconfig`, a preset or some values have no such file: nothing was built.
  - (+) The project is only read again when these files explain something.
  - (+) Several editors share one project: the files of all the builds that they look at are used.
- (+) When nothing says that a build made them, they are read with the project.

Measured on configured copies: CPython goes from 1 to 307 C files, and BusyBox from 8 to 615.

### Any other build tool

Decided by Pierre on 2026-12-30 (LETO-115), for Bazel, SCons and the others, that are not read. What has a (+) was proposed by
Claude.

- `compile_commands.json` says where the headers are, but only for the C files that nothing else explains. Its `-D` are only for the build
  that the user selects: every side of the `#if`s stays there.
- (+) It is only one build: a header that isn't in its folders is still the closest one, as before. With several `compile_commands.json`,
  all of them count. (+) The headers of its `-include` count too. (+) They are searched as the builds that can be selected.
- A header that the build made, such as `build/config.h`, is only read for an `#include` that no file of the project answers, from these
  folders. `K` and `gd` say that the build made it. Its values never decide which sides of the `#if`s are shown. (+) When two builds made it
  differently, it isn't read.
- Libraries in unusual folders come from these commands, or from the settings of the project:

  ```toml
  [build]
  include = ["/opt/sdk/include", "~/libs/include", "third_party/include"]
  ```

  They come before the folders of the system. (+) One that isn't there is left out.
- (+) The headers of a compiler in an unusual folder, or of `--sysroot`, replace those of this computer, when all the commands use the same
  one. No program is run.
- `#include NAME` leads to the header when the macro can only be one: `#define NAME "a.h"` in the file, or else in the project, and
  `-DNAME='"a.h"'` in the build files. With two different ones, nothing is said, as before. The editor has the link on `NAME`.
- `-include a.h` in a Makefile or in CMake counts as the first `#include` of the file, when this is always there.

Kbuild and Kconfig are written (LETO-35). The precisions added while writing it, to be reviewed:

- (+) The architecture is an option like the others: `SRCARCH = arm`. All of them are read at once.
- (+) The options of the files come from the `c_flags` of the project, in its own `scripts/Makefile.lib`. Its first folders are those of any list whose
  name ends with `-dirs`, and this name is the one of the program.
- (+) `CONFIG_USB = m` in a folder's name only builds the modules of this folder, not its `obj-y`, as
  Kbuild does.
- (+) What no list says, but that the rules need, is given too: the boot images, the vDSO, the EFI stub.
- (+) A source that the build makes, such as `x509.asn1.c`, is in "not read", with this reason.
- (+) A module, `usbcore.ko`, is a new kind of product. An image is what the top Makefile starts Kbuild for, such as `bzImage`.
- (+) The user is supposed to give no other variable to Make than the options: `KCFLAGS` is empty.
- (+) Kconfig is only used to say what is impossible. When it isn't sure, a combination is possible. An
  option that is only `y` or nothing is never shown with `m`. The rest of the conditions is shown as the
  Makefiles say it, without what Kconfig adds.
- (+) A `.config` can be given: it says which files this build compiles.

CMake is written (LETO-36). The precisions added while writing it, to be
reviewed:

- (+) The outermost `CMakeLists.txt` that has a `project()` is read first, and then those that it adds. One that
  nothing adds is read alone when it has a `project()`, as many examples.
- A package of the project (LETO-127, approved by Pierre on 2026-12-30). `find_package(Name)` finds the `NameConfig.cmake` or
  `name-config.cmake` that is in the project. What has a (+) was proposed by Claude, to be reviewed:
  - (+) The package isn't run, only its functions are known. Running it was tried: each of the 1,399 samples and tests of Zephyr would read the
    whole of Zephyr again, and one of them took more than 45 s and 5 GB.
  - (+) A `CMakeLists.txt` without `project()` that nothing adds is read once, after the others, with the functions of all the `.cmake` files of the
    project. A name that several of them define is left out. It is only in "not read" when it compiles nothing.
  - (+) The files that are given to a target that nothing defines, `target_sources(app PRIVATE main.c)`, are compiled.
  - (+) In these two cases, other folders and macros can be missing: a header that isn't in the known folders can still be the closest one.
  - (+) `find_package(A HINTS $ENV{A_BASE})` proves which folder `A_BASE` is, since CMake only searches in some places below it.
- (+) `add_subdirectory(${ARCH_DIR}/${ARCH})`, when nobody knows the folder, is each folder below this one that has a `CMakeLists.txt` and that
  nothing else adds, with its condition: `ARCH = arm`. A folder with its own `project()` is left out.
- (+) A condition of CMake that is too long is cut, as in the Makefiles.
- (+) An option is what the project declares with `option()` or `set(... CACHE)`, a variable that no file sets, or one
  that is tested before it is set: `if(NOT DEFINED A) set(A 1)`. A variable that the project only uses for itself
  starts empty, even if CMake would let the user give it: `list(APPEND FILES a.c)`.
- (+) What the computer or the compiler says is an option with the name of its variable: `WIN32 is on`,
  `HAVE_POLL is on`, `CMAKE_C_COMPILER_ID = GNU`, `the target ZLIB::ZLIB exists`.
- (+) The project is read as if it was built in its folder `build`, or `_build` when it already has one, with the
  names of Linux: `build/lib/liba.a`. A library that can be static or shared is there twice, each with its condition.
- (+) `-DNDEBUG` is given when `CMAKE_BUILD_TYPE` is `Release`, `RelWithDebInfo` or `MinSizeRel`, as CMake does.
- (+) The place of a target is the line of the `CMakeLists.txt` that asks for it, even when a function of the project
  makes it.
- (+) What can't change what is compiled is not followed: summaries, headers to write, warnings of the compiler. So
  it isn't in "not read" either.
- (+) A CMake file that the project writes from one of its own files, and includes, is followed: curl gets its list of
  files this way.
- (+) A condition with more than 1000 tests isn't written: it says the names of its first options. This is also true
  for Makefiles.

Proposed:

- For a BSP, linker scripts, device trees and assembly say more about the links than the shell
  scripts, so they come before them.

### What it gives

| | Content |
| --- | --- |
| Product | its name, its kind (program, static library, shared library, image, module), its files and its libraries, each with its condition |
| Compiled file | its condition, its include folders and its macros. The same file can be compiled several times, in different ways |
| Not read | the file, the line and the reason |

### Checking it

- Against a real build, for the files and the programs: Redis, then Linux.
- With several sets of options, not only the default one, since a wrong condition doesn't show with
  a single build.

## LSP server

An editor can use the links directly, through the Language Server Protocol. It works without a
build, and shows all the `#if` sides, each with its condition.

Decided:

- It uses the linker, as the map does. For now, it is a part of letoscope. Whether it becomes its
  own project is decided later.
- **At the end, the user doesn't need clangd.** clangd is only used in tests, to compare the answers.
- Two crates: `c-queries` answers questions about C (a file and a place in, plain data out) and
  knows nothing about LSP. `lsp` is the server: messages, open files, threads.
- There is one program, `letoscope`, in its own crate, with commands: `letoscope lsp` starts the server, and `letoscope mcp` the
  tools of the coding agents. The map will be there too.
- It uses `lsp-server`, `gen-lsp-types`, `serde` and `serde_json`, only in `lsp`.
- The program takes its memory with `mimalloc`, only in the crate `letoscope`: the starts are faster, for some more memory in
  some projects. It is written in C: building letoscope needs a C compiler, using it doesn't.
- Accepting a name whose header isn't included also adds the `#include`, but only when the header is clear. In doubt,
  only the name is inserted, and the list says that the header is missing.
- A certain definition is opened at once. Several possible ones are given as a list, the best first.
  Neovim then sorts it by the name of the file: another order needs a plugin.
  The user is never sent to a wrong place without being told.
- All the files of the folder are read: see [Which files are read](#which-files-are-read). A new C file is known as soon as it is saved.
- The server follows what other programs do, such as `git checkout` and `git pull`. It looks at the dates of the folders, so no other
  dependency is needed: a file that is added, removed or replaced changes the one of its folder. (+) A file that is written in place is not
  seen before an answer reads it, or before something else changes in its folder.
- It also follows the build files: `CMakeLists.txt`, Makefiles, Kconfig and `.config`, wherever they are.

Proposed, and already done, to be reviewed by Pierre:

- (+) When only one place is found but it isn't sure, the editor goes there and a message says why.
- (+) A name defined outside the project leads to its declaration, with a message. Without a
  declaration, there is only the message.
- From a variable, a field, a parameter or a function, a key goes to the definition of its type, or of what the function returns. (+) A
  `typedef` leads to its structure, and stays there when there is none. A value of an `enum` leads to the `enum`.
- When the cursor is on a name, its other places in the file are shown, with another color where a variable or a field gets a value. (+) A
  declaration with a value gives one. `&a` doesn't, since nobody knows what is done with it.
- (+) On a keyword, those that go with it are shown: `if` and `else`, a loop or a `switch` with its `break`s, all the `return`s of a
  function. A macro followed by braces, such as `list_for_each_entry`, is a loop. On an `#if`, its `#else` and its `#endif`.
- On an `#include`, the key of the uses lists what this file uses of the header, and the text says how many times. (+) What the header
  includes itself counts too, when no other line gives it. The fields don't count. On a name, the text says which `#include` gives it,
  except when the header that is shown is the one of the line, or when several lines bring it.
- (+) After `#include`, the headers that the project includes come first, then the others that this file can include: next to it, and in
  the folders that the build gives to it. After `<`, those of the system too.
- (+) The names of the parameters are also shown in the calls through a pointer, and the names of the fields before their values in
  `struct point p = { 1, 2 }`. Nothing is shown for a field when an `#if` before it can change its place.
- (+) The local variables and the labels that nothing uses, on any side, are in grey, with a repair that deletes them when their value
  calls nothing. Nothing is said when a macro of the function has their name, or isn't known.
- (+) On a name that nothing declares, the closest one that can be written there is offered: one letter can be wrong, or two in a long
  name. A missing `;` can be added.
- What is missing in the code is shown while typing (LETO-141, groups 1 to 3, asked by Pierre on 2027-01-02): a value, a name, a `;` or a `,`
  outside the functions, and the statements that are badly formed, such as an `else` without its `if`. (+) A missing `,` can be added, and a `;`
  in the place of a `,` can be replaced. (+) Nothing is said of an `else` or a `do` when the braces of the file are wrong. (+) In an `enum`,
  two names on the same line can be a value and its attribute: the second one must be known.
- The rest of what clang says is shown too (LETO-141, groups 4 to 8): what is declared twice or differently, the types that don't go together, the
  `#` lines and the macros, the wrong numbers and declarations, and the suspicious code that compiles. (+) The warnings on suspicious code are
  on by default, each one with its own name: in the projects that were tried, nearly all that they show deserves a look. (+) Only the number
  of arguments of a function that goes in a pointer is compared, and not their types. (+) In a header, nothing is said when it is in C++.
  (+) A macro can be defined again after an `#include`, that can use it. (+) Nothing is said of `a = b` between a `NULL` and a type that
  another header gives as an `int`, outside the functions.
- What a number loses is shown (LETO-142, asked by Pierre on 2027-01-02): each warning can be turned on and off in `letoscope.toml`, and the
  defaults show more than clang. (+) What is on by default: a constant that is too large or that loses something, a test that is always the
  same, the values of two `enum`s, a pointer compared with something else, a pointer that is cut, `abs` of what has no sign, a product that
  is calculated as an `int` before it becomes larger, and a size in 1 or 2 bytes. (+) Off by default, since they are there hundreds of times
  in code that works: `sign-compared`, `lossy-conversion`, `sign-conversion`, `pointer-sign`, `const-cast` and `cast-align`.
  (+) letoscope knows between which numbers a value is: `a & 0xff` fits in a byte, and a value that was compared before is not open any more.
  (+) A cast says that a conversion is wanted, except for a pointer that is cut, and for a product that was already too large.
- Each search of the errors stops after 10 s, so that a strange file never keeps the cores busy (LETO-143, approved by Pierre on 2027-01-02).
  The limit can be changed, for the slow computers. (+) `error_limit` in the configuration of the editor comes first, then `errors` under
  `[limits]` in `letoscope.toml`. Both are in seconds, and 0 is for no limit.
  (+) What this search had found is not shown, since it can be wrong, and the first line says that the file isn't fully checked. The syntax
  is always looked at.
- On a `switch` over an `enum`, a code action adds the missing `case`s, each one with a `break`. (+) A value that is under an `#if` is
  written under the same one. Nothing is offered when a `case` isn't a value of the `enum`: the same number could be there twice.
- (+) From a definition, the same key goes to the declaration. On an `#include`, it opens the file.
- (+) What is not saved counts, in all the open files.
- (+) While the project is being read, the server answers at once that it isn't ready. Otherwise, the
  editor would jump much later, when the user is doing something else.
- (+) The uses of a name are listed with its declarations, on all the `#if` sides. Those that can be the
  ones of something else with the same name are in the list too, and a message says how many they are.
- (+) What is shown about a name: its signature or its content, its comment, the file and the line, the
  condition, and why the answer isn't sure. Up to 4 definitions.
- The value of a constant is shown: `BLUE` is 6, `sizeof(struct point)` is 12, `const int half = MAX / 2` is 8. (+) `K` on the word
  `sizeof`, `_Alignof` or `offsetof` gives the value of this call.
- The size and the alignment of a type or of a variable are shown, the place of a field, and for a structure the place of all its fields with
  the holes between them. The bit-fields, `packed`, `aligned` and `#pragma pack` count.
  - It depends on the processor: the one of the selected build. Without a build, `K` gives the answers for 64 and for 32 bits when they are
    not the same. (+) On 32 bits, the types of the headers of this computer are not known, except those of the standard: `uint64_t`, `size_t`...
  - When an `#if` of the project decides it, `K` says "depends on the build", and only gives the place of the first fields.
  - What isn't known is not shown. (+) The rules of the old compilers of Windows for the bit-fields are not followed.
- The documentation comments are shown as a small page, always in the same order: what it is, the parameters, what is returned, the notes.
  The commands of Doxygen (`@param`, `\param`) and the style of Linux (`@name:`, `Return:`) are read. (+) `K` on a parameter, a field or a
  value of an `enum` also shows what the comment of the function or of the structure says of it. (+) The small window of a call shows the
  text of the current parameter. (+) An ordinary comment stays as it is written, and so does a command that isn't known. The commands that
  only place the comment in the pages of Doxygen, such as `@ingroup`, are left out.
- (+) The outline of a file has the functions, the types with their fields and values, the variables and the macros, on all the
  `#if` sides, each with its type and its condition. Editors ask it by themselves, so nothing is said when there is no answer.
- The uses and the callers of `zmalloc` include those of `s_malloc` after `#define s_malloc zmalloc`. A message says how
  many there are, and through which names.
- (+) The callers of a function, and what it calls, are given one level at a time. A call in a macro belongs to the macro.
  The calls through a pointer that can reach the function are in the list, as "possible". When nothing says which calls these are, a
  message says at how many places the function is given or stored.
- The callers also work on a variable and on a value of an `enum`: the functions that use it, and then what calls these functions.
- `gd` on a name in a comment, in a text, or in some code that is never compiled (`#if 0`) is a guess, and a message says that it isn't
  sure. (+) Nothing happens when the definitions with this name are in several files that the file sees, or when a word such as `list` is
  only a name of a file that this one doesn't see.
- The colors also say what is a function, a variable, a field, what nothing can change (`const`), what only this file has (`static`),
  and what comes with the system.
- (+) The declaration of a name is the one that the file sees, or else all of them. Without any, it is the definition.
- (+) The search of a name takes some of its letters, as the completion. It leads to the definitions, or to the declarations
  when there is none, up to 200 places. The functions and the types come before the macros. The fields come last, with their structure.
- (+) The local variables, the parameters and the labels are followed too. They are read when a question
  needs them, only for its file, so that they cost nothing to the reading of the project.
- (+) A field is followed too: `b` in `a->b`, through the types, the `typedef`s and the macros of the project. The types
  are read when a question needs them. This part is in `c-queries`. When a type isn't known, all the fields with this
  name are proposed, and the list of the uses says how many were left out.
- (+) The names of the system, such as `printf`, `uint32_t` or the fields of `struct stat`, lead to the headers of the
  compiler and of the C library. They are read apart, after the project, and never change its links. They are used
  when the project doesn't define the name, or only in some builds: then, both are shown.
- (+) The folders of these headers are the usual ones of GCC and clang. No program is run to find them.
- (+) The headers of the system have sides for all the compilers and all the processors. Only the ones for GCC, on this
  computer, are shown. The code of the project keeps all its sides.
- (+) Completion: the fields after `a->`, the tags, the labels, the paths, the macros of an `#if`, or any name. The order
  is measured on real code, by hiding real names. A name that is only there in some builds says when. A name whose
  header isn't included comes last, from the third letter.
- A function that is accepted comes with its parentheses, and the cursor inside: `push()`. The arguments are not inserted: the small window
  shows them. After them when it takes nothing. Nothing is added when a `(` is already there, after `&`, in a list of values, or where a
  pointer to a function is expected.
- The completion also gives the form of `while`, `for`, `if`, `switch` and `do`, the directives after `#`, the attributes in
  `__attribute__((...))` and `[[...]]`, and the names of the C library whose header isn't included anywhere yet, with their `#include`.
  (+) `return` has no form. (+) These last names are a list of about 400 names, only for the headers that are installed.
- (+) The added path is one that other files of the project already write. When it works in the code but not in the
  include folders of the file, it is added and the list says it.
- (+) The line goes after the ones of the same folder, or else after the last one with the same quotes, and never in an
  `#if` that doesn't contain the cursor.
- (+) The names of the type that is expected come first in the completion. The types are compared as they are written,
  and nothing is taken away from the list.
- (+) After `case`, the values of the enum of the `switch` come first, those that it already has excepted.
- (+) The parameters of a function are shown while its arguments are written, also for a macro, a pointer or a field. All the
  sides of an `#if` are there, each with its condition, unless they have the same parameters.
- (+) While the project is being read, or when something is wrong, the completion says nothing: it is asked at each
  letter.
- (+) After such a change, the server still answers with the project of before until the new one is ready: 0.5 s for
  a project such as Redis, 5 to 10 s for ESP-IDF or Linux. Only the files whose meaning can have changed are read again.
- (+) A file that another program has changed is also seen when an answer reads it: the change is taken into account,
  and the answer is made again. So a jump never leads to the wrong line. A use that is added to a file by another
  program can still be missing from the list, until something else changes in its folder.
- (+) The dates of the build files are looked at every 2 s, or less often when there are thousands of them. Nothing is
  read again when a build writes the same text, or when only whole lines of comments or empty lines are different in a
  Makefile, in a file of CMake or in a `meson.build`.
- (+) When a macro changes in a header, the files that use it are read again once the file is saved, or after 2 s without
  any message, in small groups, the open files first. A question first reads those that contain its name. When there are
  more than 200 of them, or when nothing is found, a message says that some files are not read yet.
- (+) What was there before stays while the user writes: the lines that are not finished and hide the rest, such as `/*`
  or `{`, are left out until they are. Saving the file reads them as they are, and so does a question about them.
- The most common errors are shown while typing: code that isn't C, a wrong number of arguments, a field or a name that doesn't
  exist, an `#include` that leads nowhere. (+) They come after a pause of 0.3 s. An error on some `#if` sides only is a warning,
  and says when. (+) A name is unknown only when the code of no other file takes it from somewhere else, and when all that the file includes is known.
  A local variable with this name, a parameter in a header, or the text of a macro doesn't count. A name whose
  header isn't included, of the project or of the system, is shown when the other files that use it include this header.
- The unknown names are compared with the text that the file had when it was opened (LETO-135, then LETO-134). When a header is missing, one
  that was already there is something that letoscope doesn't understand: nothing is said, unless another file that was opened had it and
  doesn't any more, or an `#include` is gone. A new one is probably a mistake: it is shown even when a header is missing, and however many
  there are. (+) When a header is missing, a new name that looks like one of the unknown names of the file is left out: with the same start,
  `curl_`, or with upper case letters as they have. (+) When nothing is missing, a name that was already there is shown too, up to 4 of them
  in a file, except a `struct`: a pointer to it doesn't need its declaration. The limit is a mistake that is saved, closed and opened again:
  it counts as already there.
- A local variable that is used outside of its block, such as `i` after its `for`, or before its declaration, is shown even when a header is
  missing: its function declares it. The message says at which line.
- An unknown name under an `#if` is a warning, with its condition, and only when it is new since the file was opened. (+) Nothing is said when
  something else can explain it: a missing header under the same test, an older unknown name there, or a test that has this name
  (`HAVE_GETRANDOM`) or the one of another system.
- The code of the functions of a header is checked too, for the new names that nothing declares in the whole project. (+) Not when a file
  includes this header inside a function, and not for the names that are given to a macro.
- (+) A name that a macro can make is never unknown: `tsd_size_get` with `tsd_##name##_get`, or the `NAME` of `ITEM(NAME)`.
  (+) So is one that is written like a declaration, when a macro hides the rest: `IF_BIG(long) int a = 0;`.
- A name that only another `.c` file declares is shown, with this file. (+) Only when it is new: nearly all the others were another build or a
  macro.
- On a call through a field, the functions that can be called are listed: those that are stored in this field of this structure.
  The callers of a function include the calls through a pointer that can be for it, marked "possible", also when it goes through a variable or
  a parameter. (+) It is never said to be
  sure, even with only one function. (+) Without the structure, the functions of all the fields with this name are shown, with a
  message.
- The plugin finds the folder of the project without git too, for example for an archive (Pierre, 2027-01-02). (+) It takes the first one that
  exists: the folder around the file with a `.git`, the one with a `letoscope.toml`, the highest one with a build file, such as a `Makefile` or a
  `CMakeLists.txt`, then the folder where Neovim was started, when the file is in it. (+) The folder of the user, and those around it, are never
  a project. (+) For a file that is in none of them, such as a header of the system, the server that is already there answers.
- A plugin for Neovim, in `editors/nvim`, shows what LSP can't: the conditions of the places in the lists, the selected build in the status
  line, and what a macro becomes step by step, in a window. It also has all the keys and the settings in one line. (+) At each step, all the
  macros that are there are replaced once. (+) It has its own search of the names in the C files, since the one of LazyVim hides the macros and
  the variables. Its keys win over the ones of LazyVim. Nothing of the server needs this plugin.
- The definitions, the uses, the functions of a field and the calls have the same list in this plugin: over the whole width, with the code below.
  The places are in groups, one for each condition, and those that are always there come last. The file, the function and the code are in
  columns, `defined(CONFIG_X)` is written `CONFIG_X`, and the title says how many places depend on the build. A key groups them by file. (+) The
  last choice is kept until Neovim stops. (+) Without any condition, there is no group. (+) The largest groups come first. (+) The folder that
  all the places have is only in the title. (+) Without snacks.nvim, it is the quickfix list, with the condition first.
- The plugin shows that the server is searching, or how far the project is read. (+) Only after 0.2 s. (+) `Esc` closes the list and stops the
  question. (+) A list that is asked before the project is read is filled at the end.
- All the editors of a project use one server, in the background: what an editor starts only passes the messages. What one of them doesn't
  save is only for it, and so are its build and its style. The server stops by itself, 10 minutes after the last editor. (+) Another
  version of letoscope has its own server. The indexes of `~/.cache/letoscope` that nobody opened for 90 days are removed, and those
  whose project isn't there any more.
- (+) From its second start, the server answers before it reads the build files again, when neither these files nor the list of the files
  have changed. Some seconds later, the answers know the builds again. What changes the code, a selected build and the coding agents
  wait for it.
- Decided by Pierre on 2027-01-01: the first time too, it doesn't wait for build files that are long to read. (+) After 1 s, the project
  is read as if it had none: a name can have more places, and an `#include` can be another header. Then it is read again with them, in the
  background, and the line of the progress says "reading the build files". The same things wait for it, and no mistake is shown before.
- A name is changed everywhere at once: on all the `#if` sides, in the assembly, in the linker scripts and in the comments. An option of
  Kconfig changes there, in the Makefiles and in the C code together. When some places are not sure, the user picks before anything
  changes: only the sure ones, all of them, or nothing. (+) It is refused when the new name is already used where it goes, or when a file
  would not declare and use the same things after the change. (+) In a comment, a word that can be English is not sure. (+) The texts between
  quotes don't change. (+) A coding agent can't pick: the sure ones change, and a message says what is left.
- Small changes are offered at the cursor: a macro is replaced by its text, the two sides of `==`, `<`, `+`... or of an `if` are swapped, and
  the code of a function goes from its header to its `.c` file, or back. (+) Swapping isn't offered when both sides call something. (+) The
  code of a function only moves to its partner, the file with the same name, when this one already sees all that it uses.
- The code can be formatted, a file or some lines, without any other program. The code stays the same, and this is checked each time.
  The style comes from the settings of the project: see [The formatting](#the-formatting). The lines are joined, and cut when they are
  too long, as `clang-format` does it. (+) Except in a list of values, whose lines stay. The comments and the texts that are too long are
  cut, and the `#include`s are put in order when the settings ask it, as their order can matter in C. (+) The code inside a macro stays as
  it is. (+) A file with a syntax error is left as it is.
- The hover of a macro shows what it becomes where it is used, for each of its definitions, and its value when it is a constant.
  (+) A macro inside it that has several definitions stays as it is.
- (+) As with `clangd`: the names of the parameters in the calls, the folding, the selection step by step, the links of the
  `#include`s, and the colors that need the other files. How many times a function is used isn't shown above it.
- A project has its settings in `letoscope.toml`, in its folder: which warnings are shown, for all of it or for some folders, and how the
  code is formatted. A comment turns off the warnings of one line. The same file will have the architecture rules of the
  map. (+) The file is followed, and a name that doesn't exist gives a message. (+) What the configuration of the editor says comes before.
- The short questions, such as `K`, `gd` and the completion, are answered while a long one is done. (+) The long ones wait for each other. A
  question that comes after a change of the text also waits, except the completion and what is asked at each letter.
- The server works alone, or beside clangd: it then only gives what clangd can't, and the configuration of the editor says it. Alone is
  the default.
- What was read is kept on the disk, to start quickly the next time: Linux in less than 5 s, and with less than 2 GB. The answers are the
  same as after a complete reading. (+) It is a file of our own, without any database: the server always needs all of it. (+) It is in
  the cache folder of the user, not in the project.
- The names that leave the C code are followed in both directions: the options of Kconfig, the `compatible` texts of the device
  trees, the functions in assembly, and the names of the linker scripts. (+) Only the names are read, not these languages. The linker
  links them with the C code, so the map has these links too.
- The user can look at one build: the lines that it doesn't compile are greyed out, and only its definitions are shown. (+) The
  build is picked in a list, with a command, and the next start has the same one. It is
  remembered in the cache folder of the user, never in the project, and a message says it. (+) A coding agent always starts with all the
  builds. The uses of the other builds stay
  in the list, with a message. (+) Another command says what a line needs to be compiled.
- (+) An `#include` with `// IWYU pragma: keep` after it, or `export`, is never called useless.
- The attributes are understood, also behind the macros of the project. An old name is crossed out, in the code and in the
  completion. A result that must be used and isn't gives a warning.
  (+) The one of only one `#if` side counts too. (+) Nothing is said in a file whose code or build hides these warnings.
  (+) The attributes of the headers of the system only count when they do something here: glibc only asks for some results with
  an option.
- The errors that need no types are shown too: a function that ends without a `return`, a variable that is read before it has a value, a
  `break` outside of a loop, a label that isn't there, the same thing twice, a definition unlike its declaration, a `case` that is
  missing, `if (a = b)`, `if (a);`, an indentation that lies, a calculation for nothing. A variable that only receives values and a
  parameter that nothing uses are greyed out.
  Each side of an `#if` is looked at with all the others that can go with it, and the message says when it is wrong.
  (+) A variable without a value is only shown when no way at all gives it one. (+) A `switch` that has less than half of the values is
  probably wanted, unless there are 6 values or less. (+) The parameters are only shown for a `static` function that is only called.
  (+) An `#include` that is nowhere stays without a message when it looks like no other one: in the projects that were tried, all of
  them came from the build or from another system.
- The errors on types and values are shown too (LETO-114): the arguments of `printf`, a pointer for a number or for another pointer, `->` on
  a structure, a `const` that changes, an index after the end of an array, a division by zero, a shift that is too long, `sizeof` of a
  pointer in `memset`, the address of a local variable that is returned, an unknown `\q` in a text, something written in what is only a
  value (`5 = a`), a calculation on a structure, a call of something that isn't a function (LETO-135). When a type isn't sure, nothing is said.
  (+) A pointer that only differs by the sign, such as `unsigned char *` for `char *`, isn't shown: many projects do it on purpose.
  (+) Without a selected build, the sizes are those of 64 bits.
  The type that `auto` hides is shown in grey.
- What compiles but does nothing is greyed out: an `#include` that nothing needs, a `static` function that nothing uses, the
  side of an `#if` that no build can have. A guard that protects nothing is a warning. In a header, an
  `#include` is only useless when no file of the project counts on it. When more than 500 files include the header, nothing is said.
  (+) They are looked at after the rest, and this stops when a message comes from the editor.
- A code action writes the declaration of a function in the header, or its empty definition in the `.c` file, when it is nowhere. The
  condition is kept. (+) It goes beside the function that is before it, and nothing is offered when the functions around it have their
  halves in two files. (+) An editor that asks for one kind of action, for example when it saves, only gets this kind.
- Removed by Pierre on 2027-01-01 (LETO-134): what the changes since the last commit touch, and the hint about another version of a function
  that was forgotten. Both needed the last commit of git.
- A coding agent can use the server: `editors/claude-code` is a plugin for Claude Code. (+) It says that it is an agent when it
  starts the server. Its questions then wait until the project is read, and a missing answer is an error with its reason, as
  an agent doesn't see the messages.
- `letoscope mcp` gives a coding agent six tools that ask by name: find a name, the tree of the callers or of the called functions, how the
  program arrives at a function, read a
  function with what it needs, what links a file to the others, and what a change touches. They use the server of the editors. (+) Each
  place comes with its line of code and its condition. (+) A list is cut after 40 functions for each level, and says how many there are,
  by folder. (+) The dates of the files are looked at before each answer. (+) MCP is written by hand, without any new dependency.
- The selected code can go to a new variable, or to a new function. (+) Only when the program does the same thing after it: nothing is offered
  for a value that isn't always read, a type that isn't clear, or a `return` in the lines. (+) The function returns the only value that is
  read after the lines, and gets the addresses when there are several. (+) The name is `extracted`, and the plugin asks for a better one.
- A function can move to another file, with the includes that it needs. Every place is shown first, and the project is linked again to check
  that the names are still the same. When its old file still uses it, it isn't `static` any more, and the header of the new file declares it.
  (+) When it uses something that only its file has, it doesn't move, and the names are said. (+) A shared function keeps its declaration where
  it is. (+) It goes to the end of the file.
- An old option can be removed from the whole project, as if it was always on, or always off: its `#if`s, its lines in Kconfig, in the
  Makefiles and in the `defconfig` files. Every place is shown before the change. Then the functions, the variables and the macros that only
  this option used are listed, and the user picks what is deleted too. (+) The list comes again with what only these ones used. (+) A condition
  that isn't clear doesn't change, and is listed. (+) A macro that is always on has no known value, except `CONFIG_X`, that is 1. (+) The files
  that are not compiled any more are not deleted.
- When the user changes the parameters of a function, an action changes its calls and its declarations on all the `#if` sides, and asks the
  value of the new ones. Every place is shown before the change, with its lines before and after. (+) What was there before is the
  text that the file had when it was opened. (+) When the parameters only change places, a call that wasn't there then isn't sure. (+) The places where the function
  is stored in a pointer are listed, and don't change.
- The editor shows how the program arrives at a function: the calls from its start down to there, also through the pointers. (+) Up to 6
  paths, each one through another caller, and the shortest one each time: a call through a pointer counts for three. (+) A path starts from
  `main`, `start_kernel` or `app_main`, else from a system call of Linux, else from a function that nothing calls, with the place where it
  is given. (+) The files of the tests come last, and the other programs are left out.
- The versions of a function, a macro or a type can be seen side by side, with their differences: the sides of an `#if`, the processors, or
  the files that another one includes, such as `ae_epoll.c` in Redis. (+) From a definition, the versions are the ones that the other files
  can use, or those of its own file when it is `static`. (+) `main` has only one version: the others are other programs. (+) The server
  gives the texts, and our plugin for Neovim shows them.
- After an `#else` or an `#endif` that is far from its `#if`, a condition is shown in grey. (+) After an `#else`, it is the one
  of the code below it. After an `#endif`, it is the one of the `#if`, as most people write it in Linux and ESP-IDF. Far is
  20 lines. Nothing is shown when the line has a comment, nor for the guard of a header.
- The number of uses of each function is shown above it, on by default. (+) Its declarations are not counted. Above 500 files, it is the
  number of files. (+) They are counted when no other question waits.
- When the cursor stays on a name, its other places in the file light up. (+) It is the same thing on all the `#if` sides,
  and another word for it, such as `s_malloc`, is left out.
- (+) A key goes from a `.c` file to its header, and back: to the file with the same name, or else to the one that shares the
  most names with it. When several are at the same level, the user picks one. The message is the one of clangd.

Proposed, for the next steps:

- A diagnostic is shown only once its false alarms were counted on real projects.
- A renaming is checked by linking again: the links must be the same before and after.

| Step | Gives | Needs |
| --- | --- | --- |
| 1. Navigation | definition, declaration, uses, callers, search of a name, outline of a file, signature and condition under the cursor, local variables | the linker, and the local names from the parser |
| 2. Chosen build | the user picks a `.config`: its links come first, the rest is dimmed | step 1 |
| 3. Types | fields (`a->b`), completion, better links for the calls through pointers | the types of expressions |
| 4. Diagnostics and changes | the most common errors while typing, what we are sure of (useless include, broken guard, function defined nowhere), renaming on all the sides | step 1, and step 3 for the fields |

Not all the errors of a compiler: finding all of them means writing a compiler. The others are seen
when compiling.

### The formatting

Decided by Pierre on 2026-12-30 (LETO-124). What has a (+) was proposed by Claude, and approved with the rest.

**When the code is formatted**

- Without a `letoscope.toml`, such as in a project that was just cloned, nothing changes by itself: not when a file is opened, not when it is
  saved, with or without a `.clang-format`, alone or beside clangd. Only the key formats.
- With a key, `<leader>cf` in the Neovim plugin: the file, or the selected lines. It can be changed or removed in `keys`, as the others.
  It isn't in the list of `<leader>ca`.
- When a file is saved, only with `on_save = true` in the `letoscope.toml` of the project. Without it, saving changes nothing, even with a
  `.clang-format`.
- Beside clangd, letoscope formats the C files, and clangd doesn't any more. clangd keeps the C++ files.
- (+) The server can't tell a save from a key, so the key of the plugin has its own question. The usual question of LSP, the one of the
  editors without the plugin, changes nothing in a project without a `[format]` in its `letoscope.toml`. With a `[format]`, it formats, and
  it is the editor that decides if it asks at each save.
- (+) In an editor without the plugin, clangd is not stopped: its own formatting is turned off in the editor.

**Which style is followed**, the first one that exists:

1. The `[format]` part of `letoscope.toml`. What it doesn't say comes from its `style`. (+) The `.clang-format` is then not read at all: the
   two are never mixed. (+) A `[format]` with only `on_save` says nothing of the style, so the next line applies.
2. The `.clang-format` of the project, as today. The settings that are not followed are said once.
3. With the key only: the indentation that the file already has, and LLVM for the rest. (+) That is the number of spaces that is the most
   used in the file, or tabs. (+) A file without any indentation takes the one of LLVM. (+) For a selection, the whole file is looked at.

**The settings**

```toml
[format]
on_save = true
indent = 4
braces = "next-line"
line_length = 100
```

| Setting | Values | Default, with `style = "LLVM"` |
| --- | --- | --- |
| `on_save` | `true`, `false` | `false` |
| `style` | `"LLVM"`, `"Google"`, `"Chromium"`, `"Mozilla"`, `"WebKit"`, `"Microsoft"`, `"GNU"`: the values of all the settings below that are not written | `"LLVM"` |
| `indent` | a number of columns, 1 or more | `2` |
| `tabs` | `"never"`, `"indent"`: for the indentation, and spaces to align, `"always"` | `"never"` |
| `tab_width` | a number of columns, 1 or more | `8` |
| `continuation` | how far the rest of a cut line goes, when it isn't aligned | `4` |
| `line_length` | a number of columns, `0` for no limit | `80` |
| `braces` | `"same-line"`, `"next-line"`, `"next-line-functions"`: only the ones of the functions | `"same-line"` |
| `indent_case` | whether `case` is one step further than `switch` | `false` |
| `indent_labels` | whether the labels of `goto` follow the indentation | `true` |
| `indent_directives` | whether what is inside an `#if` is further, for the lines with a `#` | `false` |
| `pointer` | where the `*` goes: `"name"` for `int *a`, `"type"` for `int* a`, `"middle"` for `int * a`, `"file"` for what the file does most | `"name"` |
| `align_arguments` | whether the next lines start below what follows the `(` | `true` |
| `align_macros` | whether the values of the `#define`s that follow each other are below each other | `false` |
| `one_line` | what is put on one line when it fits, or what stays there without a `line_length`: a list of `"functions"`, `"empty-functions"`, `"conditions"`, `"loops"`, `"cases"`, `"blocks"`, `"enums"` | `["functions", "empty-functions", "enums"]` |
| `empty_lines` | the most empty lines that stay together | `1` |
| `space_after_cast` | `(int) a` | `false` |
| `space_before_parens` | `"control"`: after `if`, `for`, `while`..., `"always"`, `"never"` | `"control"` |
| `space_before_comment` | how many spaces are before a comment at the end of a line | `1` |
| `cut_comments` | whether a comment that is too long goes on the next line | `true` |
| `cut_texts` | whether a text that is too long is cut in two | `true` |
| `sort_includes` | whether the `#include`s that follow each other are put in order | `false` |
| `loop_macros` | the macros that are written like `for`: `["list_for_each"]` | `[]` |
| `condition_macros` | the macros that are written like `if` | `[]` |

- (+) The other settings of `clang-format` have no name here. A project that needs them keeps its `.clang-format`.
- (+) A name or a value that is wrong gives a message, with the line and what can be written. The last correct settings stay. When there
  are none, such as at the start, nothing is formatted, even with the key.
- The `style` setting of the plugin and of the server is removed. The `style` at the top of `letoscope.toml` goes in `[format]`. (+) At its
  old place, a message says where it goes now.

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
