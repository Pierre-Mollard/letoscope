# The keys and the commands of letoscope in Neovim

All of them are only in the C files. `<leader>` is the space in LazyVim. To change a key, or to remove it, see "The settings" in the
[README](README.md#the-settings).

## To look at the code

| Key | What it does | Example |
|---|---|---|
| `gd` | the definition. With several of them, a list with their conditions | on `mutex_lock`: one for `CONFIG_PREEMPT_RT`, one for the others |
| `gD` | the declaration | from the code of a function to its line in the header |
| `gy` | the definition of its type. For a function, of what it returns | on `list` in `struct queue *list`: `struct queue` |
| `gI` | the functions that a field or a variable can have | on `read` in `file->f_op->read(...)` |
| `gr` | all the uses, and the declarations | on a function, a type, a field, a macro, `CONFIG_X`. On an `#include`: what this file uses of it |
| `grx` | the uses of a function, on the line `12 uses` above it. Neovim 0.12 has this key | |
| `gC` | the calls of a function, also through the pointers: those are marked `possible` | on `ext4_file_read_iter`: `through file_operations.read_iter, possible` |
| `gH` | from a `.c` file to its header, and back | |
| `<leader>sS` | search a name in the project: functions, types, macros, variables. Needs snacks.nvim | `mutex_lo` |
| `<leader>ss` | search a name in this file. Needs snacks.nvim | |
| `<leader>cw` | what this line needs to be compiled, in a small window that goes away when the cursor moves | `this line needs CONFIG_SMP` |
| `<leader>ce` | what a macro becomes, step by step | on `container_of` |
| `<leader>cv` | the versions of a function, a macro or a type, side by side | on `mutex_lock` |
| `<leader>cp` | how the program arrives at this function: the calls from its start down to it | on `ext4_mkdir`: from the system call `mkdirat` |
| `<leader>cg` | what the changes since the last commit touch | |
| `<leader>ct` | everything that the project can build, by kind: the names such as `clean`, the programs, the libraries, the images, the generated files | |
| `<leader>cb` | look at one build. The rest of the code is shown as a comment | needs a `.config`, an `sdkconfig`, the `config.mak` of `./configure`, or a `compile_commands.json` |

`CTRL-O` comes back after a jump, and `CTRL-T` after `gd`.

## To change the code

| Key | What it does |
|---|---|
| `<leader>cr` | rename, everywhere and on all the `#if` sides. When some places are not sure, you pick |
| `<leader>ca` | the actions for the place of the cursor, or for the selected code |
| `<leader>cf` | formats the file, or the selected lines. Without any style in the project, the file keeps its indentation |

`<leader>ca` is the one of LazyVim. letoscope offers there:

| Action | Where |
|---|---|
| `add ...`, `remove ...` | on an error, a warning or a useless `#include` |
| ``declare `f` in `x.h` ``, ``define `f` in `x.c` `` | on the first line of a function that has only one of the two |
| `change 3 calls and 1 declaration of ...` | on the first line of a function, after you changed its parameters. It asks the value of the new ones |
| `` move `f` to another file `` | on the first line of a function. `<Tab>` completes the path |
| `` remove `CONFIG_X`, always on `` or `always off` | on an option, or on a macro in an `#if` |
| `extract a variable`, `extract a function` | on some selected code. It asks the name |

The changes in several files are shown before they are made, and nothing is saved: `:wall` does it.

## The commands

| Command | |
|---|---|
| `:Letoscope settle CONFIG_X on`, or `off` | removes an option from the whole project, as if it was always on, or always off |
| `:Letoscope build sdkconfig` | looks at this build. Without a name, a list |
| `:Letoscope all-builds` | comes back to all the builds |
| `:Letoscope definition` | the same as `gd`. Each key has its command: `definition`, `declaration`, `type`, `implementation`, `uses`, `callers`, `header`, `search`, `symbols`, `needs`, `macro`, `versions`, `paths`, `changes`, `targets`, `rename` |

`<Tab>` completes them.

## In the list of places

`gd`, `gr`, `gI` and `gC` have the same one. The places are in groups, one for each condition. Those that are always there come last.

| Key | |
|---|---|
| any text | keeps the lines that have it, in the file, the function, the condition or the code: `SMP`, or `core.c` |
| `CTRL-G` | groups by file, then by condition again. The choice is kept until Neovim stops |
| `Enter` | goes to the place. `CTRL-V` and `CTRL-S` open it beside, or below, and `CTRL-T` in a tab |
| `CTRL-N`, `CTRL-P` | the next line, the one before |
| `CTRL-F`, `CTRL-B` | move in the code that is shown below |
| `CTRL-Q` | puts the lines in the quickfix list |
| `Esc`, twice | closes. While it is searching, once is enough, and the question stops |

Without snacks.nvim, the places go to the quickfix list of Neovim, with the condition first: `[CONFIG_SMP, in resched_cpu] resched_curr(rq);`.

## In the other windows

| Window | Keys |
|---|---|
| a macro, step by step | `n` and `p`, or `Tab` and `Shift-Tab`: the next step, the one before. `d`: another definition. `q`: closes |
| the versions side by side | `Enter`: goes to this line. `o`: another version there. `q`: closes |
| what my changes touch, how the program arrives here, what the project can build | `gF`: goes to a line. `q`: closes |
| a change, before it is made | `Enter`: makes it. `a`: also the places that are not sure. `gF`: goes to a line. `q`: changes nothing |
| what nothing uses any more, after an option is removed | `dd`: keeps this one. `Enter`: deletes the others. `gF`: looks at it. `q`: deletes nothing |

## The keys of LazyVim that letoscope answers

| Key | |
|---|---|
| `K` | what a name is: its declaration, its comment, its value, its conditions, and how much it is used |
| `gK`, and `CTRL-K` while you type | the parameters of the call |
| `]]`, `[[` | the next place of the name under the cursor in the file, the one before |
| `]d`, `[d`, `]e`, `[e` | the next error or warning, the one before |
| `gai`, `gao` | who calls the function, and what it calls: the lists of LazyVim, without the conditions |
| `<leader>uh` | hides the names of the parameters, and shows them again |
| `<leader>cl` | the servers of this file |

`gy`, the type of a variable, has no answer from letoscope.

While you type, blink.cmp gets the names from letoscope: after `a->`, in `#include <`, after `case `...

## With clangd beside

With `beside = "clangd"`, each question goes to only one of the two:

- **letoscope**: all the keys of the first table, `<leader>cr`, and in `<leader>ca` its own actions;
- **clangd**: the completion, the parameters of a call, the formatting of the C++ files, the errors, `]]`, and `gy`;
- **both**: `K`. letoscope only adds what clangd can't know, for a name with several versions.

## When nothing happens

- **The project is still being read.** The list says it, with a percentage, and is filled at the end. The messages say it for the others.
- **There is no answer.** A message says why: "no build is found in this project", "nothing calls it directly in the project".
- **The keys are the ones of LazyVim.** `:verbose nmap gd` must say "Definition, with its conditions". If it doesn't, letoscope isn't started in this
  file: `:checkhealth vim.lsp`.
