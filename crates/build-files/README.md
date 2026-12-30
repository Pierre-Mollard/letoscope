# build-files

Reads the build files of a project without running them, and says what they make: which files are
compiled, with which folders and macros, and which programs and libraries they give.

A build only shows one configuration. Here, all of them are read at once, and each answer has its
condition: `tls.c` is in `prog` when `BUILD_TLS = yes`.

Plain Makefiles are read, Automake, CMake, Meson, and Kbuild with its Kconfig files, which Linux and U-Boot use. It never reads the disk itself, and has no dependency. The specification is the part "Build files"
of `docs/spec.md`.

```rust
use build_files::Build;

let makefile = "
ifeq ($(BUILD_TLS),yes)
OBJECTS = tls.o
endif
prog: main.o $(OBJECTS)
\t$(CC) -o $@ $^
%.o: %.c
\tcc -Iinclude -c $<
";
let files = [("Makefile", makefile), ("main.c", ""), ("tls.c", ""), ("include/a.h", "")];
let read = |path: &str| {
    let mut files = files.iter();
    files.find(|(other, _)| *other == path).map(|(_, text)| text.to_string())
};
let build = Build::read(files.iter().map(|(path, _)| *path), &read);

let main = &build.compiled[0];
assert_eq!(&*main.file, "main.c");
assert_eq!(main.folders[0].path.as_deref(), Some("include"));
let (when, file) = &build.products[0].files[1];
assert_eq!((&**file, when.to_string()), ("tls.c", "BUILD_TLS = yes".to_string()));
```

## Commands

`cargo run --release -p build-files -- <command> <folder>`

| Command | Shows |
|---|---|
| `check <folder>` | how many files are compiled, those that nothing compiles, and what can't be read |
| `left <folder>` | the C files that nothing compiles, with the reason of each one. For Kbuild too |
| `products <folder>` | the programs, the libraries, and the images to write in a device |
| `product <folder> <name>` | the files and the libraries of one of them |
| `file <folder> <file>` | how a file is compiled: its folders and its macros |
| `all <folder>` | the same for all the files, on one line each |

For Linux, U-Boot, and the other projects made with Kbuild:

| Command | Shows |
|---|---|
| `kbuild <folder>` | how many files are compiled, and what can't be read |
| `kbuild <folder> <file or folder>` | the options that each file needs. For one file, also its folders and its macros. `.` is everything |
| `kbuild <folder> --config <.config>` | the files that are compiled with the options of a build. In U-Boot, also those of its first stages |
| `kbuild-products <folder> [name]` | the kernel, its modules, its libraries and its images, or the files of one of them |
| `kbuild-option <folder> <CONFIG_NAME>` | what an option needs, what turns it on, and the others of the same choice |

For Makefiles and CMake, with values at the end, only one configuration is read: `BUILD_TLS=yes` for an option, or
`"uname -s=Linux"` for what a command prints (a part of the command is enough). For CMake, what the computer says is
also an option: `UNIX=1`, `CMAKE_SYSTEM_NAME=Linux`, `HAVE_POLL=1`. For ESP-IDF, the chip is `IDF_TARGET=esp32c3`:
without it, it is `esp32`.

What git doesn't track is ignored: it can be what a build left behind. Without git, all the files
are read, except the headers and the Makefiles that `./configure` made from a template of the project: it says
it at their start.

## What it gives

- **`compiled`**: each command that compiles a file, with its condition, the folders of `-I`, the
  macros of `-D`, the headers of `-include`, and the options that are not known, such as
  `$(CFLAGS)`. A file can be compiled several times in different ways.
- **`products`**: each program, library and image (`objcopy -O binary`), with its files, its libraries, and what it contains that
  isn't in the project, such as a file that the build writes. A copy, `redis-sentinel`, contains the
  same files as the original.
- **`refused`**: the configurations that a Makefile refuses with `$(error)`, or CMake with
  `message(FATAL_ERROR)`. The rest says nothing about them.
- **`not_read`**: the file, the line and the reason.

`OptionIndex` is apart, for an editor: where Kconfig describes each option, with its help, and where Kconfig and the Makefiles use it.

A condition is about something that is not known before the build:

| Unknown | Example |
|---|---|
| an option: a variable that no Makefile sets, or that is set with `?=` | `BUILD_TLS = yes` |
| what a command prints: it is never run | `` `uname -s` = Linux `` |
| what `./configure` decides, in a `Makefile.in` | `@enable_static@ = 1` |
| what `if(NAME)` looks at, in CMake: `1`, `ON`, `YES`... | `BUILD_SHARED_LIBS is on` |

`Condition::holds` says whether it is true in one configuration, and `Build::read_one` only reads
this one. Both must agree: the tests check it.

## How it works

1. **Conditions** (`conditions.rs`): each one is a number. Two conditions that are true in the same
   configurations have the same number, so they are compared at once.
2. **Texts** (`text.rs`): the value of a variable is a list of pieces, each with its condition. What
   is not known is one special character inside.
3. **Evaluator** (`make/evaluator.rs`, `functions.rs`, `template.rs`): reads the lines as Make does,
   with both sides of each `ifeq`.
4. **Targets** (`make/walk.rs`, `rules.rs`): goes from the targets to what they need, and finds the
   commands of each one. The rules that Make knows by itself are in `usual.mk`.
5. **Commands** (`make/shell.rs`, `commands.rs`): cuts the lines as the shell does. `cc -c a.c`
   compiles a file, `$(MAKE) -C lib` starts another Makefile, with its variables.
6. **Products** (`make/products.rs`): what `cc -o`, `ar`, `ld`, `objcopy`, `cp`, `ln` and `mv` make, joined by
   the paths of the files, also between Makefiles.

7. **Targets** (`make/targets.rs`, then `targets.rs`): everything that can be asked to the build, by kind. Only `Targets::read`
   does it.

### Autoconf and Automake

`make/automake.rs` gives the evaluator what a Makefile doesn't say. A `Makefile.am` is read by the same evaluator, then the rules of its
programs are added from the names of its variables. `configure.ac` is a script: only a few of its macros are read, in `Configured`.

`make/python.rs` does the same for the modules of CPython: `Modules/Setup*` have a line for each one.

### CMake

It is another language, with its own evaluator, in `cmake/`. Both sides of each `if` are read, each with its
condition. The outermost `CMakeLists.txt` with a `project()` is read first, then what it adds.

1. **Commands** (`syntax.rs`, `blocks.rs`): cuts the files, then puts the commands inside the `if`, the loops and
   the functions.
2. **What is useful** (`useful.rs`): most commands of a big project check the compiler, or write a header or a
   summary. Those that can't change what is compiled are removed first.
3. **Evaluator** (`evaluator.rs`, `variable.rs`, `test.rs`, `lists.rs`, `regex.rs`): runs the rest. Each value that a
   variable gets is a layer, with its condition. They are only put together where something reads the variable.
4. **Targets** (`targets.rs`): what `add_library`, `target_link_libraries`... say.
5. **Result** (`expressions.rs`, `made.rs`): once everything is read, what each target gets from its libraries, and
   the `$<...>` expressions.

A project is read as if `cmake -B build` made it: a library is `build/lib/liba.a`. The names are those of Linux.

The components of ESP-IDF have their own functions, such as `idf_component_register`. The real ones start Python and a
second CMake, so they are not followed: what they do is in `esp_idf.cmake`, a short file read like the others. No other
file adds a component, so `esp_idf.rs` finds them, and which one a name asks for: the one of the same project, or else
the one of ESP-IDF. A component is the library `build/esp-idf/log/liblog.a`, from the folder of its project.

The projects are read first. Each one says which components its program has, and whether it is the bootloader, the TEE or
an application. The components are then read once for all of them, with an option that says which program is built. A
component that the bootloader doesn't need is only for the others.

An application is usually in another folder than ESP-IDF. `Build.framework` then says what is missing and where it can be,
and `Framework::read` reads both together, as if ESP-IDF was a folder of the application: it gives the folders where the
headers are, for each file of the application. Only the chip is known, so that the folders of the options that are off
are there too, at the end. The options come from `sdkconfig`. Without it, `kconfig/usual.rs` finds the value that each
one has by default, from the `Kconfig` files, as the first build does.

Most of the time is spent on what each library gets from the others: there are 1,900 of them in ESP-IDF, and each one sees
about 90 components. So this work can be shared. `Build::parts` says in how many parts it is worth reading a project,
several threads can each read one with `Build::read_part`, and `Build::join` puts them together. Each part reads all the
files, but only finishes its own libraries. The result is the same as with `Build::read`: the tests check it for each
project. The crate itself starts no thread.

### Meson

Its language has no function to define and no loop without an end, so `meson/` simply runs its files, with both sides of each `if`.

1. **Statements** (`syntax.rs`): cuts the files. A line that is not understood is reported, and the rest is read.
2. **Values** (`value.rs`): they have a type. One that depends on the configuration has several cases, but a list has only one: each of its
   elements has its own condition. The same for what is true or false.
3. **Evaluator** (`evaluator.rs`, `functions.rs`, `methods.rs`): runs the statements. What nobody knows before the build is an unknown: an
   option, a library, what the compiler answers, a file that the build writes.
4. **Targets** (`targets.rs`): how each file is compiled, and what the programs contain.

### Kbuild

`Kbuild::read` gives the files, the products, and what is not read. In each folder of Linux, a Makefile
only gives lists, such as `obj-$(CONFIG_USB) += usbcore.o`.

1. **Folders** (`kbuild/mod.rs`): the lists are read by the same evaluator, once for all the options and
   all the architectures. What `scripts/Makefile.build` does with them is known by the code. When each
   folder is built is found after, from the top one.
2. **Rules** (`kbuild/follow.rs`): what no list says is found from the rules, such as the files of
   `bzImage` or of the vDSO.
3. **Products** (`kbuild/products.rs`): each file goes in the kernel, a module, a library or an image.
4. **Options** (`kconfig.rs`): what each option needs, and what turns it on. It says that two files are
   never in the same build: `Kbuild::together`. When it isn't sure, they can be.
5. **Folders of the headers** (`kbuild/search.rs`): `Kbuild::searches` gives one list for each architecture
   that the options of a file allow. Most files share the same few hundred lists. The one of the file itself is
   left out: only a build outside of the sources gives it. `Kbuild::macros` gives the names of the macros.

The options are the unknowns: `CONFIG_USB = y`, and `SRCARCH = arm` for the architecture. A text has no
quotes: `CONFIG_SYS_CPU = armv8`. In U-Boot, `CONFIG_SPL_BUILD = y` is the first stage.

Each Makefile is also read from its own folder, since a script can start it. When another one
starts it, only what this one says is kept. In the configurations where it compiles nothing from its
own folder, it is read as if it was started from a folder `build` inside it, or from the one that
another Makefile gives: some are made for `make -f ../Makefile`.

## Known limits

For Kbuild:

- `Build::read` doesn't give the files of Kbuild: they are in `Kbuild`.
- The macros and the folders that a rule only gives to its own target, `$(vobjs): KBUILD_CFLAGS += -DA`,
  are not known: in Linux, it is the vDSO of x86.
- What depends on the compiler, such as `-DCONFIG_CC_HAS_K_CONSTRAINT`, is not known.
- The programs that the build runs (`hostprogs`) are given with their own options, without those of the kernel. Their files in C++, or that
  Yacc and Lex write, are not. When a folder is only entered for one file, its programs are given with the condition of this file.
- The modules outside of the project are not given.
- The objects of a `lib.a` are given to this library. The kernel only takes those that it needs.
- The options that the user gives to Make, `KCFLAGS=-DA`, are supposed to be empty.
- A condition that would be too long is "a condition that is too long": nobody can say if it is true.
- An option that more than 12 others turn on is supposed to be possible everywhere.
- Two files are compared from what each one needs, alone. When one needs an option that several others
  turn on, and none of these goes with the other file, they are still said to be possible together:
  `clock_sun4i.c` and `clock_sun6i.c` in U-Boot.

For CMake:

- What needs another project is not known: the folders and the macros of `ZLIB::ZLIB`, a project that the build
  downloads, or the functions of the modules that come with CMake (`add_jar`). They are reported, or given as a
  library outside of the project.
- `if(DEFINED A)` can be wrong when `A` is a copy of an option that is given empty.
- One library that is made in several folders, depending on an option, has the path and the options of the first one.

For ESP-IDF:

- `$ENV{IDF_PATH}` hidden in another variable is not followed: the application is then not recognized.
- The programs of the ULP processor and `project_include.cmake` are not read. Of the second version of the build,
  `cmakev2`, only the programs are.
- The bootloader is read once, as in ESP-IDF: the components that a project adds or replaces in its own bootloader
  (`bootloader_components`) are read, but they are in no program.
- The options `CONFIG_...` are independent: nothing says that `CONFIG_IDF_TARGET_ESP32` goes with `IDF_TARGET = esp32`,
  or what Kconfig says of the others.
- An application can change a component of ESP-IDF for itself only: it is reported, and the component stays as it is.
- `EXTRA_COMPONENT_DIRS` is not read. A component of another folder is only found when no other one has its name.
- What `check_symbol_exists`, `find_package` or `execute_process` say is an option with the name of the variable.
- The options of the computer are independent: nothing says that `WIN32` and `UNIX` are never both on.
- A value with more than 64 different texts is not known, and reported.
- Toolchain files, presets, precompiled headers, and `cmake_language(EVAL)` are not read.
- A list whose name is made of other variables, in a function, can be read for nothing: SDL takes 8 s. The others
  take less than a second, or 4 s for lvgl.

For both:

- A condition with more than 1000 tests only says how many options it depends on, and the names of the first ones.
- A new file is not seen before `git add`.

For Meson:

- Two questions about the same text are independent: nothing says that `target is like %-softmmu` and `target is like %-user` are never both true.
- The options of the compiler that it doesn't know are kept: only the folders and the macros matter.
- A string that depends on more than 64 configurations is not known.

For the targets: those of Meson, the custom ones of CMake (`add_custom_target`) and the names of Kbuild (`menuconfig`) are not listed. A rule that gives
`$@` to a script can write a file or not: its target is then said to be a file, as the tests of FFmpeg.

For Makefiles:

- Only the commands that compile, link, copy, or start Make or a script are read. A Makefile with an unusual name,
  `build.mk`, is only read when another one or a script includes it or starts it.
- A script (`make/script.rs`) is read when it is at the top of the project, or when something starts it by its name, with
  `.sh` or `.bash` at the end. What a command prints is one unknown, and so are arrays, `${A%.c}` and `$((A + 1))`. The body of a
  `while` is read once. `eval`, `xargs`, `find -exec` and a Makefile that a script writes are not followed.
- An image made of several files, with `cat`, `dd` or `mkimage`, is not found.
- `$(MAKE)` in its own folder is not followed: `$(MAKE) CFLAGS=-g all` is another way to start the
  same thing.
- An option that adds folders, `CFLAGS=-Iextra`, is not known: it is in `unknown`.
- A folder can be there twice, each time with a condition: the compiler ignores the second one when it has the first
  one. This is only shown when a folder between them has a header with the same path.
- With more than 64 different values, a word of a command is left out, and reported.
- For Automake, the conditions of `SUBDIRS` and a file that another program writes, such as `gnulib.mk`, are not known.
- A line can only add some conditions (`MOST_IN_LINE`), and so can all the Makefiles together (`MANY_NODES`): the rest is then reported.
  Nothing is known of RIOT, where each of the 1,900 Makefiles reads the whole project. MicroPython takes 20 s.
- When a variable that the user can give is compared with many words that depend on other options, in
  `$(filter-out $(COMPAT),$(OBJS))`, the condition is only one question: `$(OBJS) is in ...`.
- A Makefile with hundreds of optional files is slow to read: 26 s for the one of git.
- The name of a product can contain an unknown: `redis-server$(PROG_SUFFIX)`. The same path is there
  twice when it is an image in some configurations, and a program in the others.
- An option is taken as one word: `$(words $(OPTION))` is 1, or 0 when nobody gives it.
- A value made only of spaces is taken as empty. For Make, `$(if $(A) $(B),yes)` is true even when both
  are empty.
- Make stops when a file that a target needs is missing. Here, the command is given all the same: the
  build can write this file.
