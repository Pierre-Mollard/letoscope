# c-linker

Finds which definition each name of a C project refers to: `main.c` calls `push`, and this `push`
is the one of `queue.c`, not the one of `test/queue.c`.

It works on the code as it is written, without a build: all the sides of every `#ifdef` are
linked, each link with its condition. When nothing says which definition is the right one, it
gives all of them and says "can't tell".

It works better when it knows what the build files say: `Macros::set_search_paths` for the folders
where the compiler looks for headers, `Project::set_folder_conditions` for when each folder is there
and each file is compiled, and `Project::set_given_macros` for the macros of `-D`. It doesn't read
these files itself.

It uses `c-parser` to read the files, never reads the disk itself, and has no other dependency.
The specification is in `docs/c-linker.md`.

```rust
use c_linker::{FileContent, LinkKind, Project, View};
use c_parser::{Macros, Source};

let files = [
    ("queue.h", "void push(int a);"),
    ("queue.c", "#include \"queue.h\"\nvoid push(int a) { }"),
    ("main.c", "#include \"queue.h\"\nint main(void) { push(1); }"),
];
// The macros of the headers first: they are needed to read the files.
let mut macros = Macros::default();
macros.add("queue.h", &Source::new(files[0].1.as_bytes()));
let contents = files.map(|(path, code)| {
    FileContent::read(path, &Source::new(code.as_bytes()), &macros)
});
let project = Project::new(macros, contents.into());

let main = View::new(&project, project.find_file("main.c").unwrap());
let call = &main.file().uses()[0];
let links = main.links(call).unwrap();
assert_eq!(links.kind, LinkKind::Certain);
let place = links.list[0].place;
assert_eq!(project.file(place.file).path(), "queue.c");
```

## Commands

They are in their own crate, `c-linker-program`, which also reads the disk and the Makefiles (with
`build-files`): the linker doesn't depend on any build tool.

`cargo run --release -p c-linker-program -- <command> <folder> <about>`

| Command | Shows |
|---|---|
| `name <folder> src/main.c:12` | what the names of a line refer to, or of one column with `:12:4` |
| `where <folder> <what>` | where something is defined, declared and used, then its uses through another name such as `#define s_malloc zmalloc` |
| `callers <folder> <what> [depth]` | what calls a function, then what calls these ones |
| `calls <folder> <what> [depth]` | what a function calls, then what these ones call |
| `files <folder> <file>` | the files that a file really uses, and those that use it |
| `includes <folder> <file>` | what each `#include` of a file is good for. For a folder, those whose own content isn't used |
| `check <folder>` | the share of each kind of link, and the headers that are missing |
| `builds <folder>` | the files that describe a build: `.config`, `sdkconfig`, `compile_commands.json` |
| `left-out <folder> <file>` | the lines of a file that the selected build doesn't compile, and those that nobody can tell |
| `ask <folder>` | reads the project once, then answers the questions that are typed |

`<what>` is a name, `mutex_lock`, for everything that has this name, or a place, `src/main.c:12:4`,
for only what the name means there.

In `ask`, the same questions are typed without the folder: `callers mutex_lock 2`. After a change
in a file, `update src/main.c` reads it again, with only the files that depend on it.

### Calls through a pointer

`--pointers`, before `check` or a question, first follows the types of the whole project. For Linux, it takes a minute more. The calls
through a field or a variable then say which functions they can reach, and `callers` lists the calls that can reach a function:

```text
$ c-linker --pointers calls redis connRead
connRead, src/connection.h:218, calls 1 function
    possibly, through ConnectionType.read: connSocketRead, connTLSRead, connUnixRead   line 219
```

In the library, `FilePointers` reads each file, `PointerLinks` joins them, and `Project::set_pointers` adds them to the links, as
`LinkKind::Possible`. `StoredSearch` finds the functions of only one field or variable, and `spread_of` where a function goes,
much faster: the LSP server uses them.

### One build

`--build`, before the command, looks at one build. The definitions of the other builds are counted, not listed:

```text
c-linker --build .config where linux mutex_lock_io
c-linker --build "BUILD_TLS=yes MALLOC=libc" name redis src/zmalloc.c:80
```

In `ask`, `build .config` selects one, and `build` alone comes back to all of them.

In the library, `Selected` does it, from a `GivenBuild`: the macros and the options that are known, and which files are compiled.
It answers `Some(true)`, `Some(false)`, or `None` when nobody can tell. The index is the same for all the builds.

## How it works

1. **Files** (`file.rs`): each file is read by the parser, and only its names, places and
   conditions are kept. Names and conditions are numbers (`names.rs`, `condition.rs`).
2. **Project** (`project.rs`): puts the files together, with lists to go from a name to the files
   that declare it or use it.
3. **View** (`view.rs`): the project as one file sees it. No link is stored: each one is found when
   somebody asks for it. The definitions are looked for in the file, then in what it includes, then
   in the other files. Their conditions are compared (`logic.rs`) to know if they can be there
   together.
   When a header removes a macro, or when several headers define it, the `#define`, `#undef` and
   `#include` lines are read again in their order (`order.rs`).
   The macros of the build (`given.rs`) decide the `#ifdef`s of the files that always get them.
   The conditions of the folders and of the files (`folders.rs`) say which header an `#include` is in each build, and
   which files are never read in the same build.
   The programs (`programs.rs`) say which definitions are linked with a file.
4. **Questions** (`uses.rs`, `includes.rs`): the links in the other direction, and the useful
   `#include`s.
5. **Changes** (`project/update.rs`): the parser says which macros now mean something else, and only
   the files that contain one of their names are read again. It can be later, in small groups: a question only needs
   those that contain its name. When the list of the files changes, the two versions of
   the headers are compared in the same way.

## Known limits

- Without `--pointers`, the type of `a` in `a->read()` is not known: a call through a field gives all the functions that
  are stored in a field with this name.
- Without the programs of the project, two functions with the same name are often "can't tell". The programs come
  from Makefiles and CMake, not yet from Kbuild.
- A header made by the build is not there, so what it defines isn't either, unless the project has
  its template: `config.h.in` for `config.h`. What `./configure` puts in it is then an option of the
  project, whose result is not known. When another folder has
  a header with the same name, this one is taken instead, except in a folder of tests or examples:
  it is then "can't tell".
- The folders and the macros come from Makefiles, CMake and Kbuild. For the files that another tool compiles, or
  that nothing compiles, the closest header is taken.
- The headers of `-include` are not used, and a macro that is only given in some builds decides
  nothing.
- `#pragma weak` is not read, and `#include NAME` is never followed.
- Only 8 of the `.c` files that include a header are looked at, to know what it can see.
- The languages other than C are not read here: `Project::set_other_files` takes the names of assembly, linker scripts and device trees, and
  only the `#include` lines of the others count.
- While some files wait to be read again after the change of a macro, a new name that it makes with `##` is not known.
- After a change, a macro whose name is only made with `##`, and written nowhere, is not seen as
  changed by the files that use it.
- When a file is added, or when something else than a `.h` file starts to be included, or stops,
  the project is made again from the files that would be read in the same way (`Project::keep`). `Project::save` and `SavedProject`
  do the same when the program was closed in the meantime. A header that is only
  there as a template is in this case. A new `#include` of a `.h` file never needs it.
