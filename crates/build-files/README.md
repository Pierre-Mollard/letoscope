# build-files

Reads the build files of a project without running them, and says what they make: which files are
compiled, with which folders and macros, and which programs and libraries they give.

A build only shows one configuration. Here, all of them are read at once, and each answer has its
condition: `tls.c` is in `prog` when `BUILD_TLS = yes`.

Plain Makefiles are read. Kbuild, which Linux and U-Boot use, and CMake are not yet: a folder with
Kbuild is left alone, and reported. It never reads the disk itself, and has no dependency. The
specification is the part "Build files" of `docs/spec.md`.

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
| `check <folder>` | how many files are compiled, those that no Makefile compiles, and what can't be read |
| `products <folder>` | the programs, the libraries, and the images to write in a device |
| `product <folder> <name>` | the files and the libraries of one of them |
| `file <folder> <file>` | how a file is compiled: its folders and its macros |
| `all <folder>` | the same for all the files, on one line each |

With values at the end, only one configuration is read: `BUILD_TLS=yes` for an option, or
`"uname -s=Linux"` for what a command prints (a part of the command is enough).

What git doesn't track is ignored: it can be what a build left behind. Without git, all the files
are read.

## What it gives

- **`compiled`**: each command that compiles a file, with its condition, the folders of `-I`, the
  macros of `-D`, the headers of `-include`, and the options that are not known, such as
  `$(CFLAGS)`. A file can be compiled several times in different ways.
- **`products`**: each program, library and image (`objcopy -O binary`), with its files, its libraries, and what it contains that
  isn't in the project, such as a file that the build writes. A copy, `redis-sentinel`, contains the
  same files as the original.
- **`refused`**: the configurations that a Makefile refuses with `$(error)`. The rest says nothing
  about them.
- **`not_read`**: the file, the line and the reason.

A condition is about something that is not known before the build:

| Unknown | Example |
|---|---|
| an option: a variable that no Makefile sets, or that is set with `?=` | `BUILD_TLS = yes` |
| what a command prints: it is never run | `` `uname -s` = Linux `` |
| what `./configure` decides, in a `Makefile.in` | `@enable_static@ = 1` |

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

Each Makefile is also read from its own folder, since a script can start it. When another one
starts it, only what this one says is kept. In the configurations where it compiles nothing from its
own folder, it is read as if it was started from a folder `build` inside it, or from the one that
another Makefile gives: some are made for `make -f ../Makefile`.

## Known limits

- A new file is not seen before `git add`.
- Only the commands that compile, link, copy or start Make are read. What a script does is not
  known: `./build.sh`. So a Makefile with an unusual name, `build.mk`, is only read when another one
  includes it or starts it.
- An image made of several files, with `cat`, `dd` or `mkimage`, is not found.
- `$(MAKE)` in its own folder is not followed: `$(MAKE) CFLAGS=-g all` is another way to start the
  same thing.
- An option that adds folders, `CFLAGS=-Iextra`, is not known: it is in `unknown`.
- With more than 64 different values, a word of a command is left out, and reported.
- The name of a product can contain an unknown: `redis-server$(PROG_SUFFIX)`. The same path is there
  twice when it is an image in some configurations, and a program in the others.
- An option is taken as one word: `$(words $(OPTION))` is 1, or 0 when nobody gives it.
- A value made only of spaces is taken as empty. For Make, `$(if $(A) $(B),yes)` is true even when both
  are empty.
- Make stops when a file that a target needs is missing. Here, the command is given all the same: the
  build can write this file.
