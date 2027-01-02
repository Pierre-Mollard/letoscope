# c-linker: API

`README.md` explains how it works inside, and has an example.

## Overview

```text
Macros of all the headers (c-parser)
   │
   ▼
FileContent::read, for each file: can be done by several threads
   │  Project::new
   ▼
Project ── View::new(file) ──► View: the project as one file sees it
                               ├─ links(used)        what a name refers to
                               ├─ links_of(declared) the other definitions of the same thing
                               ├─ uses_of(targets)   what uses some definitions
                               ├─ files_used()       the files that this one uses
                               └─ include_uses()     what each #include is good for
```

All the offsets are in bytes from the start of a file. `c_parser::Source::position` gives the line.

## `Project`

| Function | Gives |
|---|---|
| `Project::new(macros, contents)` | the project. `macros` must have all the headers, as those given to `FileContent::read` |
| `files()`, `file(id)`, `find_file(path)` | the files: numbers, a `File`, or the number from a path |
| `built_when(file)` | when a file is compiled, as the build files write it. `None` when they don't say it |
| `texts_given_by(file)` | the texts that it gives to a field or to a macro: each with the field, and its offset |
| `name(id)`, `find_name(text)` | the text of a name, or its number |
| `declared_as(name)`, `places(file)` | the `Place`s that declare or define a name, or everything in a file |
| `declared(place)`, `name_of(place)` | what is declared there: a `Declared`, and its name |
| `condition(place)`, `condition_at(file, offset)` | the `#if` condition of a definition, or of some code |
| `alias_of(place)`, `aliases(name)` | the function that a definition is only another name for, or all the other names of a function |
| `used_in(name)` | the files that use a name, whatever it means there |
| `headers()`, `macros()` | those of `c-parser` |
| `set_given_macros(files)` | says which macros the build gives to some files: for each path, some `GivenMacro`, with a `name`, and `is_always` when the file gets it in all the builds |
| `set_apart(function)` | gives a function that says, from two paths, whether two `.c` files are never compiled for the same build. It is asked very often, by several threads: it must be quick. When it isn't sure, it says `false` |
| `add_unused_templates(paths)` | the templates such as `config.h.in` that are not read, given by `c_parser::IncludedFiles::unused_templates`: `change` then knows that a new `#include` needs one of them |
| `add_others(includes)` | adds what the files in other languages include, read with `c_parser::Includes::find`: a header that they need is not useless |

A `Place` is a declaration or a definition: a file, and a number in it.

### After a change

| Function | |
|---|---|
| `change(path, &source)` | takes the new code of a file into account, and gives the files to read again at once: this one, and the few that lead to other headers now. `None` when the whole project has to be |
| `replace(contents)` | takes them once they are read again |
| `old_files()` | the files that contain a macro that has changed. They can be read again later, in as many groups as needed, each one given to `replace` |
| `old_files_with(word)` | those that contain a word: once they are read, everything is right about this name |

Between `change` and `replace`, nothing else can be asked, and `replace` must always follow `change`: when a file
can't be read any more, read the whole project again. The answers would stay wrong otherwise.

An old file still says what it declared and used before the change of the macro. Another file can be changed in the
meantime.

When files are added or removed, or when `change` gives `None`:

| Function | |
|---|---|
| `has_text(file, text)` | whether a file had this text when it was read |
| `keep(&macros, files)` | gives a `Kept`: the files that would be read in the same way with these new macros. `files` are the paths of the new version, each with the `TextHash` of its text |
| `Kept::has(path)` | whether this file is kept. The others have to be read with `FileContent::read` |
| `Project::with_kept(macros, kept, paths, contents)` | puts all of them together. `paths` are all the files, in order, and `contents` those that were read. The result is the same as with `Project::new` |

`set_given_macros`, `set_programs` and the others then have to be called again, as for a new project.

## `File`

| Function | Gives |
|---|---|
| `path()` | from the folder of the project |
| `declared()` | the `Declared`: name, `kind`, `range()`, `word()`, `is_defined()`, `is_static()`, `is_weak()`, `is_alias()`, `is_from_build()` for a macro that `./configure` decides |
| `uses()` | the `Used`: name, `kind` (the one of `c-parser`), `word()`, `is_local()`, `is_in_macro()`, `is_test()` for a name tested by an `#if` |
| `includes()` | its `#include` lines |
| `computed_includes()` | the lines such as `#include NAME`, where a macro gives the header: they are not followed |

`headers_of(file)` gives the headers that a file includes, directly or not, and `sees(file, other)` says it for one of
them. `names_from(0)` gives all the names: the new ones are always the last ones.

## `View`

It keeps what it finds: use the same one for all the questions about a file. It can't be shared
between threads, but each thread can have its own.

`links(used)` gives a `Links`, or `None` for a local variable:

| | |
|---|---|
| `kind` | `Certain`, `DependsOnBuild`, `CantTell` or `Outside` |
| `list` | the definitions, the closest files first. Each `Link` has a `place` and a `condition`: when the name refers to it |
| `declared` | where the file sees it announced, without its definition |
| `is_given` | in some builds, it is a macro that the build gives, `-DUSE_JEMALLOC`: `list` is for the others |

`links_to(name, kind)` gives the same for a name that would be used at the end of the file.

`include_at(offset)` gives the files that an `#include` can be.

## Who uses it

```text
let targets = Targets::new(&project, places);   // or Targets::outside(name), for `printf`,
                                                // or Targets::named(&project, name) for everything
for file in targets.files(&project) {           // can be done by several threads
    let uses: Vec<Reference> = View::new(&project, file).uses_of(&targets);
}
```

A `Reference` has the `file`, the `used`, the `kind` of link, the definition it goes `to`, the
`field` where it is stored, and what it is `inside`: a function, a macro, a variable or a type.
`is_call()` tells a call from the other uses.

`targets.other_names(&project)` gives the macros that are only another name for a target: `s_malloc` for `zmalloc`, after
`#define s_malloc zmalloc`. Their uses are those of a `Targets` made of these places. `is_whole_value()` says it of the use
of `zmalloc` in this line.

`View::files_used()` and `files_using(project, &targets, &uses)` count the names between two files:
a `FileUse` has the other `file`, the best `kind`, and how many names are `defined` or only
`declared` there.

## `include_uses()`

For each `#include`, an `IncludeUse` with its `usefulness`, the `names` that need it, and `from`:

| Usefulness | |
|---|---|
| `Used` | the file uses, or defines, something that the header declares. Or the header is a part of its code |
| `ForItsIncludes` | the file only uses headers that this one includes (`from`), and no other `#include` gives them |
| `ForOthers` | the file is a header that doesn't use it, but another file (`from`) relies on it |
| `Useless` | everything works without it |
| `CantTell` | it can be useful: for a field that several structures have, for the system headers, or because too many files include this one, because of a `#pragma` or an `#undef`, or because a file in another language includes it |
| `Outside` | the header is not in the project |

Each `#include` is looked at alone: when two of them give the same thing, both are `Useless`, and
`if_stays` gives the other one, which has to stay: where it starts. There are several of them when no
other line gives everything.
