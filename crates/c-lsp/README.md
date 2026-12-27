# c-lsp

The LSP server of letoscope: an editor starts it, and asks it where things are. It works without a
build, and covers all the `#if` sides.

For now, it answers these questions: **where is this name defined, or announced?**, **where is it used?**, **who calls this
function, and what does it call?**, **what is it?**, **what can I write here?**, **what is in this file?** and **where is the
thing with this name?** The next ones are in the tickets of LETO-24.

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
name is. `gD` goes to the prototype, `gO` shows what is in the file, `gC` lists the functions that call this one, and `gS`
searches a name in the project. `gH` goes from a `.c` file to its header, and back. While you type, a list proposes the names: `CTRL-N` and `CTRL-P` choose, `CTRL-Y` accepts. The bottom line shows how much of the project is read.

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
vim.keymap.set("n", "gD", vim.lsp.buf.declaration)
vim.keymap.set("n", "gC", vim.lsp.buf.incoming_calls)
vim.keymap.set("n", "gS", vim.lsp.buf.workspace_symbol)
-- From a `.c` file to its header, and back. Neovim has nothing for it.
vim.keymap.set("n", "gH", function()
  local file = vim.lsp.util.make_text_document_params()
  vim.lsp.buf_request(0, "textDocument/switchSourceHeader", file, function(_, uri)
    if uri then vim.cmd.edit(vim.fn.fnameescape(vim.uri_to_fname(uri))) end
  end)
end)
```

With LazyVim, only the last key is needed, for example on `<leader>ch`. It has its own ones for the others: `gd`, `gr` and
`gD`, `<leader>ss` for the outline, `<leader>sS` for the search. For the completion, a plugin such as blink.cmp or
nvim-cmp asks the server by itself. Without any plugin, copy the part of
[init.lua](tests/neovim/init.lua) about it.
 With clangd on the same file, `gd` shows a list: Neovim puts the answers of both together, and doesn't
remove what is there twice.

`:checkhealth vim.lsp` says whether the server is started. What goes wrong is written in the log of
Neovim, `:lua vim.cmd.edit(vim.lsp.log.get_filename())`.

## For a coding agent

[editors/claude-code](../../editors/claude-code/README.md) is a plugin for Claude Code. It asks for another behavior, with
`"agent": true` in the `initializationOptions`. An agent never sees the messages, and believes an empty answer:

- its questions wait until the project is read, and until what has changed on the disk is read again;
- when there is no answer, it gets an error with the reason, such as "this file is not on the disk".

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

After `#define s_malloc zmalloc`, the uses of `s_malloc` are also in the list of `zmalloc`: a message says how many there are.

For a field, only the uses in the same structure are listed: `size` of `struct a`, not the one of `struct b`.
When the type of a variable isn't known, a message says how many uses were left out.

The functions called through a field (`a->run()`) are not in the list of the uses of the function.

## The name under the cursor

When the cursor stays on a name, its other places in the file light up: the same thing on all the `#if` sides, and not another
one with the same name. LazyVim does it alone, and `]]` and `[[` go to the next one and to the previous one. In Neovim alone,
copy the part of [init.lua](tests/neovim/init.lua) about it.

## After a far `#endif`

When an `#else` or an `#endif` is 20 lines or more after its `#if`, a condition is written in grey at the end of the line, as
people do in a comment: `!CONFIG_SMP` after the `#else`, for the code below it, and `CONFIG_SMP` after the `#endif`, for the
`#if` that ends there. Nothing is shown when the line already has a comment, nor for the guard of a header.

LazyVim shows it alone, and `<leader>uh` turns it off and on. In Neovim alone: `vim.lsp.inlay_hint.enable()`.

## Who calls a function

`gC` lists the functions that call the one under the cursor, and `vim.lsp.buf.outgoing_calls()` what it calls. Both sides of
an `#if` are there. A plugin that shows a tree can go further: the callers of the callers.

- A call of `s_malloc` is one of `zmalloc` after `#define s_malloc zmalloc`. A plugin that shows the details says "through
  s_malloc".
- A call that is in a macro belongs to this macro: its own callers are one level further.
- When the function is given or stored somewhere, a message says at how many places: it can then be called through a
  pointer, and these calls are not in the list.
- In the other direction, a message says how many calls go through a pointer, and which functions are not in the project.
- When a function has several definitions, the editor first asks which one.

`gD` goes to the prototype of a function, or to the `extern` of a variable: the one that the file sees, or else all of them.
Without any, it does the same as `gd`.

## From a `.c` file to its header, and back

`gH` goes to the other file of the pair. They share names: the header announces what the other one defines, whatever their
names and their folders are.

- The file with the same name is preferred: `hyperloglog.c` leads to `hyperloglog.h`, and not to `server.h`, which announces
  more of its functions. When they share no name, because the header only has types, it must be close: the same folder, or
  `src/` and `include/` side by side.
- Without such a file, the one that shares the most names: `t_list.c` leads to `server.h`.
- When several are at the same level, for example one for each processor, the editor shows a list, with up to 50 files.
- A message says when no file goes with this one.

LSP has nothing for it. The server knows the message of clangd, `textDocument/switchSourceHeader`, so a plugin made for clangd
can work too.

## What `K` does

It shows, in a window:

- the signature of a function, the content of a type, a macro, or the declaration of a variable. What is long
  is cut;
- the comment written just before it, or on the same line. Without any, the one of its declaration;
- the file and the line, and when it is there: "when `defined(CONFIG_SMP)`";
- why the answer isn't sure: "Depends on the build: 2 definitions", with each of them, up to 4.

## What the outline and the search do

`gO` lists what the file declares outside its functions: functions, types with their fields and their values, variables and
macros. In a plugin that shows it as a tree, such as the ones of LazyVim, each name also says "declaration" when it is
defined somewhere else, and "when `CONFIG_SMP`" when it isn't always there. Nothing disappears while you write.

The search finds a name of the whole project, by some of its letters: `mutex_l`, or `mli` for `mutex_lock_io`. The best
ones come first, up to 200 places. It leads to the definitions, on all the `#if` sides, or to the declarations when there is
no definition.

## What the completion does

| After | It proposes |
|---|---|
| `a->` or `a.`, and `.` in an initializer | the fields of the structure |
| `struct`, `union`, `enum` | their names |
| `goto` | the labels of the function |
| `case` | the values of the enum of the `switch`, first those that are not there yet. When the value is an `int`, the other `case`s say which enum it is |
| `#include <` or `"` | the paths that the project includes |
| `#if`, `#ifdef` | the macros that are tested somewhere, such as `CONFIG_SMP` |
| anything else | the local names, then what the file sees and the words of C. From the third letter, the names of the other headers that start with them come last, and add their `#include` |

- The names of the type that is expected come first: after `=` and the comparisons, in the arguments of a call and after
  `return`. When it is an enum, its values are at the top.
- The first letters of the parts of a name are enough: `mli` for `mutex_lock_io`.
- A field can be a macro: `sk_family` in Linux is `__sk_common.skc_family`. It is proposed after `sk->`.
- A name that isn't there in all the builds says when it is: "when `CONFIG_SMP`".
- The name that is selected shows the same text as `K`.
- Nothing is proposed for the name of something new, in a comment or in a text.
- No parentheses are inserted.

### The parameters of a function

After `push(` and after each comma, a window shows what the function takes, with the parameter that you are writing. It
works for a function, a macro, a pointer and a field such as `ops->run(`: its parameters can also come from a `typedef`. When
the sides of an `#if` have other parameters, all of them are shown, each with its condition. With too many arguments, no
parameter is marked.

LazyVim and blink.cmp ask it by themselves. In Neovim alone, `CTRL-S` asks for it in insert mode. The part of
[init.lua](tests/neovim/init.lua) about it does it after `(` and `,`.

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

## When the files change

| What changes | When it is known |
|---|---|
| a text in the editor, saved or not | at once |
| a new C file, written in the editor | once it is saved, if git doesn't ignore it |
| `git add`, `git checkout`, `git pull`, `git stash`… | 1 to 2 s later, plus the time to read what has changed |
| `sdkconfig`, the `CMakeLists.txt`, the Makefiles and the Kconfig files, by any program | 2 to 3 s later, plus this time |
| another file that a program changes, without git | when an answer reads this file, or at the next change of git |

Nobody has to restart the server for that. It reads what has changed on the side, and answers with the version of
before in the meantime. The line of the progress says "reading what has changed". A new file is not known at once, and the
server says it.

While you write, the lines that would hide the rest of the file are left out until they are finished: a comment without
its `*/`, a function without its `}`. A question about these lines still reads them. Once the file is saved, all of it is
read as it is.

When you change a macro in a header, the files that use it are read again once the header is saved, or after 2 s without
typing. It is done in small groups, so the server still answers. A question first reads the files that it needs. When
there are too many, it answers with the others, and says it.

For `list_entry` of Linux, 7,700 files take about 15 s. In the meantime, a letter takes at most 0.1 s, and the first `gd`
up to 0.9 s.

Only the files whose meaning can have changed are read again. When files come and go, or when a header changes:

| | On the side | The server is busy | Reading everything |
|---|---|---|---|
| Redis | 0.5 s | 0.1 s | 0.8 s |
| U-Boot | 4.5 s | 1 s | 8 s |
| ESP-IDF | 5 s | 2 s | 9 s |
| Linux | 8 s | 2.5 s | 38 s |

The memory is higher for this moment: 4.3 GB instead of 3.5 for Linux.

## What it doesn't do yet

- The headers of the system are searched in the usual folders of GCC and of clang, and in the ones of the compilers of
  ESP-IDF. A compiler that is somewhere else isn't asked: that would mean running it.
- For an application of ESP-IDF, `gd` opens the header of ESP-IDF, not the `.c` file: these ones are not read. The
  components that the component manager downloads, in `managed_components/`, are not read either.
- A change in ESP-IDF itself is only seen after a restart of the server.
- Without git, a file that another program adds or removes is not seen before a restart, or before a new file is saved in
  the editor.
- Adding an `#include` of something else than a `.h` file takes the time of the second table above. The server says it.
- When the editor gives several folders, only the first one is read.

## Speed

Measured on 4 cores, for one letter: 3 ms on Redis, 4 ms on U-Boot, 6 ms on ESP-IDF, and 7 ms on Linux, where the
first question in a new file can take 0.1 s. A search takes 5 ms on Redis, 20 ms on ESP-IDF and 0.1 s on Linux. The callers of a
function take 1 to 50 ms, and 2 s for `kfree` in Linux, with its 39,000 calls. An outline takes 1 to 2 ms, and up to 1 s for a file of Linux full of macros. `gr` on a field that thousands of files of Linux use takes 1 to 5 s.
Reading Linux takes 35 s and 3.3 GB. A small application for ESP-IDF is ready in 0.7 s, with the 2,600 headers of
ESP-IDF, and a letter takes 5 ms.

After a new `#include`, the server is busy for a moment: 0.15 s on ESP-IDF, less on the others.

## How it works

1. **`server.rs`** reads the messages in order and keeps the text of the open files. It does nothing
   long, so typing never waits.
2. **`worker.rs`** is another thread, that owns the project. It takes the changes and the questions one
   after the other: each answer is about the text that the editor had when it asked. A change is taken
   into account after 0.3 s without any message, or when a question comes. The completion doesn't wait for it: it
   only needs the text of the file, which comes with the question. When git has changed something, a third thread
   looks at the dates of all the files, and prepares the new version of the project if it is needed.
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
