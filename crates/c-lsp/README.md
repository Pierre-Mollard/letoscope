# c-lsp

The LSP server of letoscope: an editor starts it, and asks it where things are. It works without a
build, and covers all the `#if` sides.

For now, it answers four questions: **where is this name defined?**, **where is it used?**, **what
is it?** and **what can I write here?** The next ones are in the tickets of LETO-24.

This crate knows LSP, the disk, the open files and the threads. It knows nothing about C: the answers
come from `c-ide`, and the project is read by `c-linker-program`. The specification is the part "LSP
server" of `docs/spec.md`.

## In Neovim

```bash
cargo build --release -p c-lsp
```

**To try it** without changing your configuration, and without any plugin:

```bash
nvim -u crates/c-lsp/tests/neovim/init.lua ~/redis/src/server.c
```

`gd` goes to the definition, and `CTRL-O` comes back. `gr` lists the uses. `K` shows what a
name is. While you type, a list proposes the names: `CTRL-N` and `CTRL-P` choose, `CTRL-Y` accepts. The bottom line shows how much of the project is read.

**To keep it**, with Neovim 0.11 or later, in your configuration:

```lua
-- Without it, Neovim takes the headers for C++, and the server is not started for them.
vim.g.c_syntax_for_h = 1

vim.lsp.config("letoscope", {
  cmd = { "/path/to/letoscope/target/release/letoscope", "lsp" },
  filetypes = { "c" },
  -- A header of the system is in no project: the server that is already there answers for it.
  root_dir = function(buffer, on_dir)
    local client = vim.lsp.get_clients({ name = "letoscope" })[1]
    on_dir(vim.fs.root(buffer, ".git") or client and client.root_dir)
  end,
})
vim.lsp.enable("letoscope")

vim.keymap.set("n", "gd", vim.lsp.buf.definition)
vim.keymap.set("n", "gr", vim.lsp.buf.references, { nowait = true })
```

The two keys are not needed with LazyVim, which has them already. For the completion, a plugin such as blink.cmp or
nvim-cmp asks the server by itself. Without any plugin, copy the part of
[init.lua](tests/neovim/init.lua) about it.
 With clangd on the same file, `gd` shows a list: Neovim puts the answers of both together, and doesn't
remove what is there twice.

`:checkhealth vim.lsp` says whether the server is started. What goes wrong is written in the log of
Neovim, `:lua vim.cmd.edit(vim.lsp.log.get_filename())`.

## What `gd` does

| The definition is | |
|---|---|
| certain | goes there |
| one of several, or depends on the build | shows the list. When there is only one place, goes there and says why it isn't sure |
| from the system, such as `printf` | opens the header of the compiler or of the C library |
| outside the project | goes to the declaration when there is one, and says it |

From a definition, it goes to its declaration. On an `#include`, it opens the file. On the field of `a->b`, it
goes to its line in the structure of `a`: the type is followed from file to file, through the macros such as
`container_of`. When it isn't known, all the fields with this name are shown, if they are not too many.

The names of the system are only there when the project includes their header, directly or not. The same keys work from
these headers: `gr` on `printf`, in `stdio.h`, lists its uses in the project. When the project has its own definition
in some builds only, both are shown. The headers have a side for each compiler and each processor: only those for GCC on
this computer are shown.

The server gives the best place first, but Neovim sorts its lists by the name of the file.

## What `gr` does

It lists the definitions, the declarations and all the uses, on all the `#if` sides: for a function, a
type, a macro, a variable, a parameter, a label, a field or a value of an enum. It gives the same list from any of
these places.

When a use can be the one of another thing with the same name, it is in the list, and a message says how
many of them there are.

For a field, only the uses in the same structure are listed: `size` of `struct a`, not the one of `struct b`.
When the type of a variable isn't known, a message says how many uses were left out.

The functions called through a field (`a->run()`) are not in the list of the uses of the function.

## What `K` does

It shows, in a window:

- the signature of a function, the content of a type, a macro, or the declaration of a variable. What is long
  is cut;
- the comment written just before it, or on the same line. Without any, the one of its declaration;
- the file and the line, and when it is there: "when `defined(CONFIG_SMP)`";
- why the answer isn't sure: "Depends on the build: 2 definitions", with each of them, up to 4.

## What the completion does

| After | It proposes |
|---|---|
| `a->` or `a.`, and `.` in an initializer | the fields of the structure |
| `struct`, `union`, `enum` | their names |
| `goto` | the labels of the function |
| `#include <` or `"` | the paths that the project includes |
| `#if`, `#ifdef` | the macros that are tested somewhere, such as `CONFIG_SMP` |
| anything else | the local names, then what the file sees and the words of C. From the third letter, the names of the other headers that start with them come last, and add their `#include` |

- The first letters of the parts of a name are enough: `mli` for `mutex_lock_io`.
- A field can be a macro: `sk_family` in Linux is `__sk_common.skc_family`. It is proposed after `sk->`.
- A name that isn't there in all the builds says when it is: "when `CONFIG_SMP`".
- The name that is selected shows the same text as `K`.
- Nothing is proposed for the name of something new, in a comment or in a text.
- No parentheses are inserted.

### The `#include` that comes with a name

When the header of a name isn't included, accepting the name also adds the line. One `u` takes both back. The list says it
before:

| In the list | When the name is accepted |
|---|---|
| "adds sys/stat.h" | the line is added |
| "adds driver/gpio.h, not in the include folders" | the line is added, but the build files must change too: in ESP-IDF, the `REQUIRES` of the component |
| "gpio.h is not included" | only the name is inserted: the right header isn't clear |

- The path is written as the other files of the project do. A header that only other headers include is replaced by
  the one that everybody includes: `sys/stat.h`, and not `bits/stat.h`.
- It isn't clear when two headers that never go together have the name, when the path leads to another header from this
  file, or when nobody shows how to write it from another folder.
- The line goes after the ones of the same folder, or else after the last one with the same quotes. It is never put in
  an `#if` that doesn't contain the cursor. The first one of a file goes after the comment of the start and the `#define`s.
- In an `#if`, nothing is added: a macro is often tested because it can be missing.

For all of them, the text that is not saved counts, in all the open files.

## Applications for ESP-IDF

ESP-IDF is usually in another folder than the application. Its headers are read apart, like those of the C library: all
its names are proposed, with their `#include`, and `gd`, `K` and `gr` follow them.

It is searched in this order, and nothing is run. The server says which one it takes, or that there is none:

1. the one of the last build of the application, in `build/project_description.json`;
2. `IDF_PATH`, when the editor is started from a shell where `export.sh` was called;
3. those that `install.sh` noted, in `~/.espressif/idf-env.json`;
4. `~/esp/esp-idf`, then `~/.espressif/<version>/esp-idf`.

- Only one chip is read: the one of `sdkconfig`, or of `sdkconfig.defaults`, or else `esp32`.
- The options come from `sdkconfig`. Before the first build, they have the values that this build would give them. The
  names of what is off are there too, and say "not in the include folders".
- The examples of ESP-IDF show which header to include: `driver/gpio.h` for `gpio_num_t`, and not `soc/gpio_num.h`,
  that declares it. They also give the order of the names.
- `freertos/task.h` has an `#error` without `freertos/FreeRTOS.h`: both lines are added when they are missing.

## What it doesn't do yet

- The headers of the system are searched in the usual folders of GCC and of clang, and in the ones of the compilers of
  ESP-IDF. A compiler that is somewhere else isn't asked: that would mean running it.
- For an application of ESP-IDF, `gd` opens the header of ESP-IDF, not the `.c` file: these ones are not read. The
  components that the component manager downloads, in `managed_components/`, are not read either.
- A change in `sdkconfig` or in a `CMakeLists.txt` is only seen after a restart of the server.
- A new file is only known after `git add` and a restart of the server. The same after a `git pull` or
  a change of branch: only the open files are followed.
- The parameters of a function are not shown while its arguments are typed.
- Adding an `#include` of something else than a `.h` file needs to read the whole project again. The server says it.
- When the editor gives several folders, only the first one is read.

## Speed

Measured on 4 cores, for one letter: 3 ms on Redis, 4 ms on U-Boot, 6 ms on ESP-IDF, and 7 ms on Linux, where the
first question in a new file can take 0.1 s. `gr` on a field that thousands of files of Linux use takes 1 to 5 s.
Reading Linux takes 35 s and 3.3 GB. A small application for ESP-IDF is ready in 0.7 s, with the 2,600 headers of
ESP-IDF, and a letter takes 5 ms.

After a new `#include`, the server is busy for a moment: 0.15 s on ESP-IDF, less on the others.

## How it works

1. **`server.rs`** reads the messages in order and keeps the text of the open files. It does nothing
   long, so typing never waits.
2. **`worker.rs`** is another thread, that owns the project. It takes the changes and the questions one
   after the other: each answer is about the text that the editor had when it asked. A change is taken
   into account after 0.3 s without any message, or when a question comes. The completion doesn't wait for it: it
   only needs the text of the file, which comes with the question.
3. **`text.rs`** turns the lines and the columns of the editor into offsets in bytes, and back. The
   editor chooses how a column is counted: UTF-8, UTF-16 or UTF-32.
4. **`client.rs`** sends the answers. Each question gets exactly one, even when it is cancelled or when
   the answer crashes.

An editor jumps when the answer comes, whatever the user is doing then. So while the project is being
read, the server answers at once that it isn't ready, instead of later.

## Tests

`tests/server.rs` puts a small editor in front of the server. `tests/neovim.rs` uses the real Neovim,
only when it is asked:

```bash
cargo test -p c-lsp --test neovim -- --ignored
```
