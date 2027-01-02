# lsp

The LSP server of letoscope: an editor starts it, and asks it where things are. It works without a
build, and covers all the `#if` sides.

For now, it answers these questions: **where is this name defined, or announced?**, **where is it used?**, **who calls this
function, and what does it call?**, **what is it?**, **what can I write here?**, **what is in this file?** and **where is the
thing with this name?** The next ones are in the tickets of LETO-24.

This crate knows LSP, the disk, the open files and the threads. It knows nothing about C: the answers
come from `c-queries`, and the project is read by `c-project`. The specification is the part "LSP
server" of `docs/spec.md`.

## In Neovim

```bash
cargo build --release -p letoscope
```

**To try it** without changing your configuration, and without any plugin:

```bash
nvim -u crates/letoscope/tests/neovim/init.lua ~/redis/src/server.c
```

`gd` goes to the definition, and `CTRL-O` comes back. `gr` lists the uses. `K` shows what a
name is. `gD` goes to the prototype, `gO` shows what is in the file, `gC` lists the functions that call this one, and `gS`
searches a name in the project. `gH` goes from a `.c` file to its header, and back. While you type, a list proposes the names: `CTRL-N` and `CTRL-P` choose, `CTRL-Y` accepts. The bottom line shows how much of the project is read.

**To keep it**, the shortest way is the [plugin](../../editors/nvim/README.md): one line, and more than what LSP can show. Without it, with Neovim
0.11 or later, in your configuration:

```lua
-- Without it, Neovim takes the headers for C++, and the server is not started for them.
vim.g.c_syntax_for_h = 1

vim.lsp.config("letoscope", {
  cmd = { "/path/to/letoscope/target/release/letoscope", "lsp" },
  filetypes = { "c" },
  root_dir = function(buffer, on_dir)
    -- A submodule only has a file `.git`: it is read with the project around it.
    local file = vim.api.nvim_buf_get_name(buffer)
    local git = vim.fs.find(".git", { path = vim.fs.dirname(file), upward = true, type = "directory" })[1]
    -- A header of the system is in no project: the server that is already there answers for it.
    local client = vim.lsp.get_clients({ name = "letoscope" })[1]
    on_dir(git and vim.fs.dirname(git) or vim.fs.root(buffer, ".git") or client and client.root_dir)
  end,
})
vim.lsp.enable("letoscope")

vim.keymap.set("n", "gd", vim.lsp.buf.definition)
vim.keymap.set("n", "gr", vim.lsp.buf.references, { nowait = true })
vim.keymap.set("n", "gD", vim.lsp.buf.declaration)
vim.keymap.set("n", "gy", vim.lsp.buf.type_definition)
vim.keymap.set("n", "gC", vim.lsp.buf.incoming_calls)
vim.keymap.set("n", "gI", vim.lsp.buf.implementation)
vim.keymap.set("n", "gS", vim.lsp.buf.workspace_symbol)
vim.keymap.set("n", "<leader>cr", vim.lsp.buf.rename)
-- Looks at one build, among those that are found on the disk.
vim.keymap.set("n", "<leader>cb", function()
  vim.lsp.get_clients({ name = "letoscope" })[1]:exec_cmd({ command = "letoscope.selectBuild", title = "" })
end)
-- What the line needs to be compiled.
vim.keymap.set("n", "<leader>cw", function()
  local client = vim.lsp.get_clients({ name = "letoscope" })[1]
  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  client:exec_cmd({ command = "letoscope.needs", title = "", arguments = { place } })
end)
-- From a `.c` file to its header, and back. Neovim has nothing for it.
vim.keymap.set("n", "gH", function()
  local file = vim.lsp.util.make_text_document_params()
  vim.lsp.buf_request(0, "textDocument/switchSourceHeader", file, function(_, uri)
    if uri then vim.cmd.edit(vim.fn.fnameescape(vim.uri_to_fname(uri))) end
  end)
end)
```

This short version only finds a project that has a `.git`. The plugin also finds the others.

With LazyVim, only the last ones are needed: `<leader>cb`, `<leader>cw`, and `gH`, for example on `<leader>ch`. It has its own ones for the others: `gd`, `gr`,
`gD`, `gI` and `<leader>cr`, `<leader>ss` for the outline, `<leader>sS` for the search. For the completion, a plugin such as blink.cmp or
nvim-cmp asks the server by itself. Without any plugin, copy the part of
[init.lua](../letoscope/tests/neovim/init.lua) about it.

## Beside clangd

Neovim puts the answers of all the servers together, and doesn't remove what is there twice. So with clangd on the same files, each
question has to go to only one of them:

| | Who answers |
|---|---|
| definition, declaration, type, uses, callers, outline, search, renaming | `letoscope`: it sees all the builds |
| completion, signature, colors, hints, folding | clangd: it knows the types of one build |
| formatting of the C files | `letoscope` with the plugin. With only the lines below, clangd |
| `K` | both. `letoscope` only says what clangd can't: the other builds and their conditions |
| what is wrong | both. `letoscope` only shows the broken guards, and the sides of the `#if`s that no build has |

```lua
vim.lsp.config("letoscope", { init_options = { beside = "clangd" } })

-- What `letoscope` answers, clangd doesn't.
vim.api.nvim_create_autocmd("LspAttach", {
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if client.name ~= "clangd" or vim.bo[event.buf].filetype ~= "c" then return end
    for _, name in ipairs({
      "definition", "declaration", "typeDefinition", "implementation", "references", "callHierarchy", "documentSymbol", "workspaceSymbol", "rename",
    }) do
      client.server_capabilities[name .. "Provider"] = false
    end
  end,
})
```

The columns are then in UTF-16, as clangd often counts them: Neovim warns when two servers of a file don't agree. In a project that also has
C++ files, clangd doesn't answer these questions for them either, once a C file is open.

`:checkhealth vim.lsp` says whether the server is started. What goes wrong is written in the log of
Neovim, `:lua vim.cmd.edit(vim.lsp.log.get_filename())`.

## Formatting

`:lua vim.lsp.buf.format()`, or `<leader>cf` in LazyVim, formats the file, or the lines that are selected. No other program is
needed: letoscope reads the style of the project, and formats by itself.

**In a project without a `letoscope.toml`, nothing changes by itself**, even with a `.clang-format`: only the key of the
[plugin](../../editors/nvim/README.md) formats. The style is the first one of these that exists:

1. the `[format]` part of `letoscope.toml`, below. The `.clang-format` isn't read then;
2. the `.clang-format`, also when `[format]` only has `on_save`;
3. with the key only: the indentation that the file already has, and LLVM for the rest. The lines that are longer than 80 columns are cut.

Without the plugin, the server can't tell a save from a key. So `vim.lsp.buf.format()` only works in a project with a `[format]`, and the
editor decides if it is done at each save.

- **The code stays the same.** The result is read again, and nothing is changed if one word or one symbol is not the same.
- All the `#if` sides are formatted.
- It does the indentation, the spaces inside the lines, the empty lines and the braces. With a `ColumnLimit`, each statement is put on one
  line, and cut again if it is too long, with the same costs as clang-format.
- **The comments** that are too long go on the next line, unless `ReflowComments` is `false`, and `//a` becomes `// a`. **The texts** that
  are too long are cut in two, unless `BreakStringLiterals` is `false`.
- **The macros:** with `AlignConsecutiveMacros`, the values of the `#define`s that follow each other are below each other. With
  `AlignEscapedNewlines`, the `\` too. The code inside a macro stays as it is.
- **The `#include`s** are put in order only with `sort_includes = true`, or when `SortIncludes` is written in the `.clang-format`: in C, their order can matter.
- When something isn't finished, such as a parenthesis that is never closed, nothing is changed, and a message says where.
- `// clang-format off` and `on` work.

**The settings**, in the `letoscope.toml` of the folder of the project. All of them can be left out:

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

The file is followed. When something in it is wrong, a message says the line and what can be written, and the last correct settings stay.

How many lines of code are the same as with clang-format 18, comments and macros excepted:

| | In the file | Formatted here |
|---|---|---|
| Linux, `kernel/` | 92.8 % | 98.7 % |
| Linux, `drivers/net/` | 89.3 % | 98.6 % |
| Linux, `fs/` | 87.8 % | 98.4 % |
| Linux, `sound/` | 83.0 % | 98.0 % |
| Redis, with the style of LLVM | 12.5 % | 97.8 % |

Some of the others are on purpose:

- the lines of a list of values stay where you put them. Only a value that is too long is cut;
- a comment at the end of a line never cuts the code before it.

These stay as they are: `asm`, the code inside a macro, and the spaces before the value of a `#define` when nothing asks to align them. The
first time, a message says all the settings of your `.clang-format` that are not followed.

## Everything that the project can build

The command `letoscope.targets`, `<leader>ct` in Neovim, lists the targets of the Makefiles, and the programs, the libraries, the images and
the modules of CMake, of Kbuild and of the build scripts. They are sorted by kind, each with the line of its rule, its condition and what it
needs. In Redis:

```text
## Only names (238)

check   src/Makefile:550
    needs test

## Programs (150)

src/redis-server$(PROG_SUFFIX)   src/Makefile:476
    needs 125 object files
    made of 125 files

## Generated headers (3)

src/fmtargs.h   src/Makefile:518
    when PYTHON is not empty or `which python3 || which python` is not empty
    needs utils/generate-fmtargs.py
```

A name is what `make` accepts and that is not a file: it is in `.PHONY`, or its rule doesn't seem to write anything. The object files are only
counted. When a rule has more than 10 targets, only the first 3 are written. The build files are read again each time: it takes 0.5 s in
Redis, and 11 s in FFmpeg or in Linux.

## The name under the cursor

When the cursor stays on a name, the editor can show its other places in the file, on all the `#if` sides. A variable or a field has two
colors: one where it gets a value (`a = 1`, `a++`, `int a = 1`), the other where it is read.

On a keyword, those that go with it are shown: from `break` to its loop, from an `else` to its `if`, from a `return` to the others of the
function, from a `goto` to its label. On an `#if`, its `#else` and its `#endif`. LazyVim shows them alone. Without a plugin:

```lua
vim.api.nvim_create_autocmd("CursorHold", { callback = vim.lsp.buf.document_highlight })
vim.api.nvim_create_autocmd("CursorMoved", { callback = vim.lsp.buf.clear_references })
```

## The other half of a function

A code action (`gra` in Neovim, `<leader>ca` in LazyVim) on the first lines of a function writes the half that is missing:

- its declaration in the header, for a function of a `.c` file that is not announced anywhere;
- its empty definition in the `.c` file, for a declaration that nothing defines.

It goes next to the function that is before it in this file, and in the same file as this one. The condition is kept: a function under
`#ifdef FAST` is declared under the same one. Nothing is offered for a `static` function, when the functions just before and after this
one have their halves in two files, or when a parameter has no name.

The file that changes is opened, and not saved.

## Renaming

`<leader>cr` changes a name everywhere, on all the `#if` sides at once: in the C code, in the assembly, in the linker scripts, and in the
comments. It works from an assembly file too. The name can be a function, a variable, a type, a macro, a field, a value of an enum, a parameter
or a label. In several files, the changes are not saved: `:wall` does it.

- **When some places are not sure, nothing changes before you pick.** The message says how many places are sure, how many are not, and where
  the first ones are: change only the sure ones, change all of them, or close the list to change nothing. A place isn't sure when it can be
  something else: `sds` in a header that doesn't include `sds.h`, or `a->size` in a macro when two structures have a `size`.
- In the comments, `old_name`, `old()`, `@old` and `x->old` are sure. A word that can be English, such as `count`, is not.
- The comments of the files that don't use the name only change when no other thing of the project has the same name.
- The texts between quotes never change.
- **An option of Kconfig** can be renamed from any file: `CONFIG_X` in the C code, the Makefiles, the `defconfig`s and the documentation, and
  `X` in Kconfig, all at once. A name that a Makefile builds, such as `CONFIG_$(PHASE_)X`, is not sure.

It refuses, says why, and changes nothing, when:

- the new name is already there, in a file that would use it or in a header that it sees, or it is a word of C;
- the name comes from the system, or from a macro that makes it in several pieces, such as `run_##a`;
- a file read again with the new name doesn't declare and use the same things as before.

## The errors while typing

Once you stop typing for a moment, what is wrong is underlined. The server doesn't compile: it only shows what is wrong on
every computer, and it looks at all the `#if` sides. An error that is only on one side is a warning, and says when: "a `;` is
missing after this, when `defined(CONFIG_SMP)`".

| It shows | Its code |
|---|---|
| code that isn't C: a `;`, a bracket, a comma, a value or a name that is missing, also outside the functions; an `else` without its `if`, a `do` without its `while`, a `for` without its two `;`; a brace that is never closed, an `#if` without its `#endif` | `syntax` |
| a call with too many arguments, or not enough, also through a pointer, and of a macro | `arguments` |
| a field that the structure doesn't have. It can write the one that is close to it: `cuont` becomes `count` | `unknown-field` |
| a name that nothing declares, or whose header isn't included. It can add the `#include`, or write the name that is close to it: `conter` becomes `counter`. Also a local variable that is used outside of its block, or before its declaration | `unknown-name` |
| an `#include` that leads nowhere, when it looks like another one: `"quue.h"`. It can repair it | `missing-file` |
| the same variable twice in a block, the same function, type, field or value twice in a file, the same `case` or label twice. Also the same name with two types, or a `static` function that isn't when it is declared first | `repeated` |
| a function that isn't the same as in its header: its result, or its parameters | `different-declaration` |
| a `goto` to a label that isn't in the function | `unknown-label` |
| a `break`, a `continue` or a `case` outside of a loop or of a `switch` | `misplaced` |
| a variable in a `case`, or a call in the first value of a global variable | `not-a-constant` |
| `void a;`, an array without its size or with less than 0 values, a structure that contains itself, a field with a value or with more bits than its type | `wrong-declaration` |

**What compiles, but is probably a mistake**, is a warning:

| It shows | Its code |
|---|---|
| the end of a function that must give a value, without a `return` | `missing-return` |
| a `return` without a value, or with one that the function doesn't give | `return-value` |
| a variable that is read before it has a value, whatever the way to arrive there | `no-value` |
| `if (a = b)`. It can write `==`. With one more pair of parentheses, nothing is said | `assigned-test` |
| `if (a);`, where the `;` is all that depends on the test | `empty-body` |
| a line that looks as if it was in the `if` above, that has no braces | `indentation` |
| `a == b;`, whose value goes nowhere | `does-nothing` |
| a `switch` without `default` that forgets some values of its `enum`. `<leader>ca` adds them. Nothing is said when it only has a few of them, nor for a value that counts the others, such as `COLOR_MAX` | `missing-case` |

**The types and the values.** Each expression of a function gets a type, once its macros are replaced:

| It shows | Its code |
|---|---|
| the arguments of `printf`, of `scanf` and of the functions with the attribute `format`: one that is missing, one too many, or one of another type: "`%d` wants an `int`, and this is a `long`" | `format` |
| a pointer for a number, a number for a pointer, a pointer to something else, or a function that doesn't take as many arguments. Also in the lists between braces, outside the functions too | `wrong-pointer` |
| a structure for something else. It is an error | `wrong-type` |
| `->` on a structure, `.` on a pointer, `*` or `[ ]` on a number. It is an error | `not-a-pointer` |
| `5 = a`, `f() = a`, `5++`: something that can't receive a value. It is an error | `not-a-place` |
| a calculation, a comparison or a test on a structure, `i + i` or `i * 2` on pointers, `%` or `~` on a `double`, a `switch` on a pointer. It is an error | `not-a-number` |
| the value of a function that gives none, or of `*a` when `a` is a `void *`. It is an error | `void-value` |
| `a(1)`, when `a` is a number, a structure or a pointer to one of them. It is an error | `not-a-function` |
| a pointer to something `const` that goes in one that could change it | `const-removed` |
| a change of something `const`. It is an error | `const-written` |
| a constant that is too big for where it goes: `unsigned char a = 300;`. Nothing is said for `-1` in a type without a sign, nor for `0xff` in a `char` | `too-big` |
| an index before the start of an array, or after its end. `&a[3]` can be written for an array of 3 | `out-of-array` |
| a division by zero | `divided-by-zero` |
| a shift by more bits than the value has | `long-shift` |
| `memset(a, 0, sizeof(a))`, where `a` is a pointer. Also `memcpy`, `memmove`, `memcmp`, `strncpy` and `strncmp` | `pointer-size` |
| the address of a local variable that the function returns | `returned-local` |
| a letter that means nothing after a `\`: `"\q"` | `unknown-escape` |
| what C does in another order than it looks: `a & 1 == 0`, `a << 1 + b`, `a \|\| b && c`, `!a == b` | `order` |
| a test that is always true or always false: `1 < a < 3`, `a != 1 \|\| a != 2`, `if (f)` when `f` is a function, `a == 300` when `a` is an `unsigned char`, `a < 0` when `a` has no sign | `always-same` |
| `a == "b"`, that compares where the texts are | `text-compared` |
| `a = a++`, `a++ + a`: C doesn't say what is done first | `no-order` |
| the same field twice between braces: `{ .a = 1, .a = 2 }` | `given-twice` |
| a macro that is defined again as something else, without `#undef` before | `macro-redefined` |
| a calculation of constants that is too large for its type: `2147483647 + 1` | `overflow` |
| a product that is calculated as an `int`, and only becomes larger after: `long c = a * b;`, `malloc(a * b)`, `1 << a` in an `unsigned long`. Nothing is said when the values are small, such as `a & 0xff`, or when they were compared with something before | `early-overflow` |
| a constant that loses something: `int a = 1.5;`, or 5 in a field of 2 bits | `lost-value` |
| a `size_t` that goes in 1 or 2 bytes, when nothing compared it before | `size-lost` |
| a value of an `enum` in another one, or compared with it | `mixed-enums` |
| a pointer that is compared with a number, or with another type of pointer | `pointer-compared` |
| `(int)pointer`, that only keeps a part of it | `cut-pointer` |
| `abs(a)`, when `a` has no sign | `useless-abs` |

**Off, for who wants all of them.** They are there hundreds of times in code that works. To have one of them, write `sign-conversion = true`
under `[warnings]` in `letoscope.toml`:

| It shows | Its code |
|---|---|
| `a < b` or `a == b`, where only one of them can be less than 0, and nothing tested it before | `sign-compared` |
| every conversion that can lose something: a `long` in an `int`, an `int` in a `char`, a `double` in an `int` | `lossy-conversion` |
| every conversion that can change the sign: an `int` in an `unsigned`, and back | `sign-conversion` |
| a `char *` for an `unsigned char *` | `pointer-sign` |
| a cast that removes `const` | `const-cast` |
| a cast to a pointer whose type can't start anywhere: `(int *)text` | `cast-align` |

For all of them, a cast says that the conversion is wanted, and what is known of the value counts: `char c = a & 0x7f;` loses nothing.

As soon as a type isn't sure, for example because a header is missing or because it depends on an `#if`, nothing is said. Without a
selected build, the sizes are those of 64 bits, and those of small processors are not looked at. What a macro does wrong by itself isn't shown.

All of them are looked for on all the sides of the `#if`s, and the message says when: "the end is reached without a `return`, when `!defined(FAST)`". A
macro that isn't known here could change anything, so nothing is said around it.

**What compiles, but does nothing**, is greyed out:

| It shows | Its code |
|---|---|
| an `#include` that nothing needs, on any `#if` side, or that is there twice. In a header, only if none of the files that include it counts on it. With `// IWYU pragma: keep` after it, or `export`, nothing is said | `useless-include` |
| a `static` function, a local variable or a label that nothing uses, in any build. For a variable and a label, it can delete it. Also a variable that only receives values. What a macro of the function can use is not shown | `unused` |
| a parameter that nothing uses, in a `static` function that is only called: when its address goes somewhere, what calls it decides its parameters | `unused-parameter` |
| the side of an `#if` that no build can have: `#ifndef A` inside `#ifdef A` | `never-true` |
| the guard of a header that protects nothing, because the `#define` has another name. This one is a warning | `broken-guard` |

**What the attributes say.** They are also understood behind a macro of the project, such as `__must_check` in Linux:

| It shows | Its code |
|---|---|
| the result of a function that must be used, and isn't: `get();`. It is a warning, and `(void)get();` says that it is wanted | `ignored-result` |
| a name that is `deprecated`, with the text that says what to use instead. It is crossed out, also in the completion, where it comes later. Nothing is said in a file that hides these warnings: a `#pragma` for `-Wdeprecated-declarations`, or a macro such as `OPENSSL_SUPPRESS_DEPRECATED` | `old` |

**A file that takes too long.** Each search stops after 10 s, and gives nothing. The first line then says that some errors are not looked for:
`not-checked`. On a slow computer, choose another limit, in seconds, in the configuration of the editor. `0` is for no limit:

```lua
vim.lsp.config("letoscope", { init_options = { error_limit = 30 } })
```

With the plugin of Neovim, it is `opts = { error_limit = 30 }`. For a project with a file that needs more, it can be in its `letoscope.toml`:

```toml
[limits]
errors = 30
```

The one of the editor comes first.

**To turn some of them off** for everybody who works on the project, write a `letoscope.toml` in its folder:

```toml
[format]
on_save = true
indent = 4

[warnings]
unused-parameter = false
missing-case = false

[[folder]]
path = "vendor"
warnings = false

[[folder]]
path = "vendor/ours"
warnings = { no-value = true }
```

`[format]` is explained in [Formatting](#formatting). The names of the warnings are the codes of these lists. The smallest folder decides, and a file can be a `path` too. For one line, write a comment at its end,
or alone on the line before: `// letoscope: ignore missing-return`. Without any name, nothing is said of this line. The file is read again when
it changes, and a message says when a name in it is wrong. What the configuration of the editor says comes before.

A repair is a "code action": `gra` in Neovim, `<leader>ca` in LazyVim. It adds or removes an `#include`, corrects a name, a path or a
guard, adds a `;` or a `,`, and replaces one by the other. When two names are as close, nothing is offered. When the project includes headers that nobody knows here, only a
local variable is close enough to be sure, and the other names that nothing declares are not shown.

In a header that a big part of the project includes, the useless `#include`s come after the rest: up to 3 s later in Linux. The server still
answers in the meantime. When more than 500 files include it, nothing is said: not all of them are looked at.

**A name that is unknown.** The text that the file had when you opened it helps: when a header is missing, a name that was already there can
come from it, and nothing is said. A new one is probably a mistake, and is shown. So a mistake that you save, close and open again can be
left out then. When nothing is missing, it is always shown.

**What it doesn't show.** Some mistakes on types: the types of the arguments of a call through a pointer, and too many values for an array. And what can come
from something that the project doesn't know, such as a library that isn't installed or a header that the build makes: a name
that another file also uses is never shown as unknown.

Projects that compile show almost nothing: 28 files with a report of `syntax` on the 58,000 of Linux, and several of them are
real mistakes, in code that nobody compiles.

## For a coding agent

[editors/claude-code](../../editors/claude-code/README.md) is a plugin for Claude Code. It asks for another behavior, with
`"agent": true` in the `initializationOptions`. An agent never sees the messages, and believes an empty answer:

- its questions wait until the project is read, and until what has changed on the disk is read again;
- when there is no answer, it gets an error with the reason, such as "this file is not on the disk";
- `K` ends with how the name is used: the number of uses in each folder, the doubts, and the fields where a function is stored. A list of
  places can't say it, and a list of thousands of places takes all its memory;
- only what doesn't compile is shown as wrong. It would "repair" a function that is not used.

`letoscope mcp` gives it six tools that ask by name, and not by place: `find_name`, `call_tree`, `paths_to`, `read_code`, `file_links` and
`change_impact`. The plugin starts it too. For any other agent that knows MCP, the command is `letoscope mcp`, from the folder of the project.
It uses the same server as the editors: on Linux, it starts in 0.04 s when one of them is open.

## From C to the other files

A name often leaves the C code. `gd`, `gr` and `K` follow it, in both directions:

| From | `gd` goes to | `gr` also lists |
|---|---|---|
| `CONFIG_SMP`, in C, a Makefile or Kconfig | its `config SMP` in Kconfig. `K` shows its help | the Makefiles, Kconfig and the C code |
| `"vendor,chip"` in the `compatible` of a device tree | the drivers with `.compatible = "vendor,chip"`, or `IRQCHIP_DECLARE(name, "vendor,chip", f)` | the other device trees |
| the same text in a driver | the device trees that use it | the other drivers |
| a function written in assembly | its `SYM_FUNC_START` or its label, in a `.S` | the calls in assembly |
| a `call` or a `bl` in a `.S` | the function, in C or in assembly | the calls in C |
| `_etext`, `__bss_start` | the line of the linker script | the other linker scripts |

The callers of a function (`gC`) have those of the assembly too. Only the names are read, not the languages: a text made by a macro isn't
found. When a file is for one processor, in `arch/x86`, the
definitions of the other ones are left out.

This works in C without anything to do. To start from the other files, Neovim has to give them to the server:

```lua
vim.lsp.config("letoscope", { filetypes = { "c", "kconfig", "make", "dts", "asm", "ld" } })
```

What is written in these files counts once it is saved.

## Several editors on one project

All the Neovim of a project, and the coding agents, use one server: on Linux, the second one starts in 0.04 s, and takes 4 MB instead of
3 GB. There is nothing to configure. What the editor starts is a small relay, and the server is in the background.

- **What one editor doesn't save is only for it.** The others see the file of the disk until then. The selected build, the style and the
  encoding are also the ones of each editor.
- The server stops by itself, 10 minutes after the last editor. For another time, `cmd = { "letoscope", "lsp", "--stay", "60" }`, in minutes.
- `cmd = { "letoscope", "lsp", "--alone" }` gives its own server to an editor, as before. It is also what happens when the server can't be
  shared, for example when no folder is given, or on Windows.
- Another version of letoscope, or another `IDF_PATH`, has its own server: after an update, the editors that are open keep the old one.
- The socket is in `$XDG_RUNTIME_DIR/letoscope`, or in `~/.cache/letoscope`, that nobody else can read. What the server writes is in the
  `.log` file beside it.
- The long questions are answered one after the other. In the meantime, the short ones of the same editor are answered at once.

## The first start

When the build files take more than about 1 s to read, the server doesn't wait for them: it reads the code alone, and answers. Then it reads
everything again in the background with the build files, and the line of the progress says "reading the build files".

| | First answers | With the build files |
|---|---|---|
| PostgreSQL | 1.5 s | 8 s |
| MicroPython | 1.2 s | 16 s |
| NuttX | 2.3 s | 28 s |
| RIOT | 2.3 s | 36 s |

With 8 threads, on 2027-01-01. In the meantime, a name can have more places, an `#include` can be another header, and no mistake is shown. A
renaming and the choice of a build say to ask again later. A coding agent waits.

## The second start

What was read is written on the disk, in `~/.cache/letoscope` or in `$XDG_CACHE_HOME/letoscope`. The next time, only what has
changed since is read, and the answers are the same as after a complete reading.

| | First start | Next starts | Memory, some seconds later | Index |
|---|---|---|---|---|
| U-Boot | 7 s | 0.8 s | 0.3 GB | 60 MB |
| ESP-IDF | 8 s | 0.9 s | 0.6 GB | 96 MB |
| Linux | 28 s | 1.9 s | 1.5 to 1.8 GB | 500 MB |

With 4 threads, and the files already in the memory of the computer.

- A project with less than 500 C files has no index, unless its build files are long to read: reading it takes less than a second.
- A file isn't read when it has the same size and the same dates as the last time.
- The build files (Makefiles, CMake, Kconfig...) are read after the first answers: 3 to 4 s later in these projects. Until then, `gd` can
  show some definitions that are never in the same build. A renaming, a selected build and a coding agent wait for it. When one of
  them has changed, or when files were added or removed, they are read first.
- With more than 50 files that have changed, or more than 3 headers, such as after a `git pull`, the start takes some seconds more. The
  index is then written again.
- The index is only for one version of `letoscope`: after an update, the next start is a first one.
- The index of a project that is not there any more, or that nobody opened for 90 days, is removed when another one is written. The whole
  folder can be deleted at any time.

To put it somewhere else, or to have none:

```lua
vim.lsp.config("letoscope", { init_options = { index = "none" } })  -- or the path of a folder
```

## Where the headers are

The Makefiles, Automake, Kbuild, CMake and Meson say it. For any other tool, such as Bazel or SCons, build the project once so that it writes a
`compile_commands.json`, in its folder or up to 4 folders deep: letoscope reads the folders of the headers in it, and those that the build
made, such as `build/config.h`. `K` and `gd` then say "made by the build". Nothing has to be selected, and all the `#if` sides stay there.

For a library in an unusual place, add its folder to `letoscope.toml`: a whole path, one from the folder of the project, or one that starts
with `~/`. The project is read again when the file changes.

```toml
[build]
include = ["/opt/sdk/include"]
```

`#include NAME` leads to the header when `NAME` can only be one, and Neovim shows it as a link.

## Looking at one build

By default, all the `#if` sides are there at once. `<leader>cb` shows the builds that are on the disk, then the configurations that
the project lists itself, and the one that you pick is the only one that counts, until you pick "all the builds":

- the lines that it doesn't compile are greyed out, as comments. When it doesn't compile the file at all, all of it is;
- `gd`, `gD` and `K` leave out the definitions of the other builds. `K` says how many there are, and when they are all in other
  builds, they are shown with a message;
- `gr` still lists all the uses, and says how many are not in this build.

A build is a file that it left behind: `.config` for a project made with Kbuild, the `config.mak` or `config.mk` that
`./configure` writes, as in FFmpeg, and `compile_commands.json` for
anything else. They are searched in the project, 4 folders deep. When the file changes, for example after `make menuconfig`, it is
read again 2 s later.

Nothing has to be built: the `defconfig` files of a project made with Kconfig (Linux, U-Boot, NuttX), in a folder `configs`, and the
presets of `CMakePresets.json` are in the list too, as `configs/rpi_4_defconfig` or `CMakePresets.json:release`. There can be a thousand
of them: with a list that filters, as the one of LazyVim, type a part of the name. The values that a `defconfig` doesn't give are found in
the Kconfig files, as `make rpi_4_defconfig` does it. Those that only the compiler knows are not sure.

What isn't sure is never greyed out: a macro of the compiler, or one that a generated header gives.

`<leader>cw` says what the line under the cursor needs to be compiled, and why it isn't in the selected build:

```text
this line needs CONFIG_SMP && !CONFIG_NUMA. it is not in .config, without CONFIG_SMP
```

When the project has no build file for the C file, it also says where the answers come from: `only build/Makefile, written 2 days ago, says how the
file is compiled: probably one configuration among others`, or `nothing says how the file is compiled`. The first case is for the projects
that write their own Makefiles, as CPython and BusyBox: once they are configured, these files are read. They only count for their build, as
`compile_commands.json`: when you pick another one, the project is read again without them, and the old answers stay in the meantime.

The next start looks at the same build again, and a message says it. The choice is beside the index, in `~/.cache/letoscope`, never in the
project. To always start with one build, or to give one that isn't found, add it to the configuration:

```lua
vim.lsp.config("letoscope", { init_options = { build = "build/.config" } })
```

For another editor, the commands are `letoscope.selectBuild`, with a name or nothing, and `letoscope.needs`, with a place.

## What `gd` does

| The definition is | |
|---|---|
| certain | goes there |
| one of several, or depends on the build | shows the list. When there is only one place, goes there and says why it isn't sure |
| from the system, such as `printf` | opens the header of the compiler or of the C library |
| outside the project | goes to the declaration when there is one, and says it |

`gy` goes to the type instead: from a variable, a parameter, a field, or a function, for what it returns. A `typedef` leads to its
structure when it has one.

On a name in a comment, in a text or under `#if 0`, `gd` goes to the only thing that can have this name, and says that it isn't sure.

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
copy the part of [init.lua](../letoscope/tests/neovim/init.lua) about it.

## Colors, hints and folding

These are asked by the editor by itself, and each one can be turned off there:

- **Colors:** Neovim already colors C, and letoscope adds what it can't know: a macro that looks like a function or a constant,
  the values of an enum, the types defined with `typedef`, the parameters, the functions, the global variables and the fields. The groups
  are `@lsp.type.macro.c`, `enumMember`, `type`, `parameter`, `function`, `variable` and `property`. What a name is more is another
  group: `@lsp.mod.readonly.c` for a `const`, `@lsp.mod.static.c`, `@lsp.mod.defaultLibrary.c` for what
  comes with the system, and `@lsp.mod.deprecated.c` for an old name. Your
  colors decide what is shown: many of them only change a few of these groups.
- **The names of the parameters**, before the arguments that don't already say the same thing: `push(list: b, count: 1, size)`.
  Also in a call through a pointer, `ops->run(depth: 1)`, and before the values of a structure: `struct point p = { x: 1, y: 2 }`.
  After a variable that is declared with `auto`, its type: `auto a: struct item * = find(1)`.
  `:lua vim.lsp.inlay_hint.enable(false)` turns them off. LazyVim has `<leader>uh`, and shows them from the start.
- **How many times each function is used**, above it: `12 uses`, on all the `#if` sides, without its declarations. It is
  `used in about 7171 files` when there are more than 500, as counting would take too long. Neovim 0.12 only shows it when it is asked:

  ```lua
  vim.lsp.codelens.enable(true)
  -- `grx` lists the uses of the function of this line.
  vim.lsp.commands["letoscope.uses"] = function(command)
    local place = command.arguments[1]
    vim.api.nvim_win_set_cursor(0, { place.line + 1, place.character })
    vim.lsp.buf.references({ includeDeclaration = false })
  end
  ```

- **Folding:** the blocks, the sides of the `#if`s, the comments, the `#include`s and `#pragma region`, with
  `vim.wo.foldmethod = "expr"` and `vim.wo.foldexpr = "v:lua.vim.lsp.foldexpr()"`.
- **Selection step by step:** the word, the argument, what is between the parentheses, the statement, the block, the side of an
  `#if`. `an` makes it larger, and `in` smaller, when something is selected in Neovim 0.12.
- **`gx` on an `#include`** gives its file to the program that the system uses for it. To open it in Neovim, use `gd`.

## After a far `#endif`

When an `#else` or an `#endif` is 20 lines or more after its `#if`, a condition is written in grey at the end of the line, as
people do in a comment: `!CONFIG_SMP` after the `#else`, for the code below it, and `CONFIG_SMP` after the `#endif`, for the
`#if` that ends there. Nothing is shown when the line already has a comment, nor for the guard of a header.

LazyVim shows it alone, and `<leader>uh` turns it off and on. In Neovim alone: `vim.lsp.inlay_hint.enable()`.

## Who calls a function

`gC` lists the functions that call the one under the cursor, and `vim.lsp.buf.outgoing_calls()` what it calls. Both sides of
an `#if` are there. A plugin that shows a tree can go further: the callers of the callers. On a variable or a value of an `enum`, `gC` lists
the functions that use it.

- A call of `s_malloc` is one of `zmalloc` after `#define s_malloc zmalloc`. A plugin that shows the details says "through
  s_malloc".
- A call that is in a macro belongs to this macro: its own callers are one level further.
- When the function is given or stored somewhere, the calls through a pointer that can be for it are in the list too: through a
  field, `a->read(1)`, or through a variable or a parameter that gets it, `handler = a->read; handler(1)`. A plugin that shows the
  details says "through file_operations.read_iter, possible".
- When more than 3000 files use a field with this name, such as `start` in Linux, only its direct calls are there.
- In the other direction, a call through a field or a variable gives the functions that it can reach, when there are 20 of them or
  less. A message says how many calls go through another pointer, and which functions are not in the project.
- When a function has several definitions, the editor first asks which one.

`gD` goes to the prototype of a function, or to the `extern` of a variable: the one that the file sees, or else all of them.
Without any, it does the same as `gd`.

## The parameters of a function change

Change the first line of the function as usual, then ask for the actions of the line (`<leader>ca` in LazyVim): `change 41 calls and 3
declarations of push`. What was there before is the text that the file had when you opened it.

- A new parameter needs a value in the calls. Our plugin for Neovim asks it, and proposes `false`, `NULL` or `0`. The other editors get this
  value without any question.
- Every place is shown before the change, with its lines before and after. In the plugin, `Enter` changes them. The other editors ask with a
  message. The files are not saved.
- The parameters are found again by their names, whatever their order. One that only has another name, or another type, isn't a new one: only
  the declarations follow.
- The definitions on the other sides of an `#if` follow too, with their own names.
- When the parameters only change places, a call that wasn't there when you opened its file was maybe already changed: it is "not sure", and
  needs `a`.
- What nothing can change is listed: where the function is stored in a pointer, the calls whose arguments come from a macro, and a parameter
  that is gone but that the function still uses.

Each file is read again before anything is shown: it must declare and use the same things, besides the arguments that come or go.

## Extract a variable, or a function

Select some code, and ask for the actions. They are only offered when the program does the same thing after them, and the new name is
`extracted`: our plugin asks for a better one at once.

- **`extract a variable`** puts the selected value in a new line before its statement, with its type. It isn't offered when the value isn't
  always read (`b` in `a && b`), when it is read several times (the test of a loop), or when its type isn't clear.
- **`extract a function`** puts the selected lines in a new function, before the one that has them. What they read becomes a parameter. When
  they change one value that is read after them, the function returns it. With several of them, it gets their addresses. A variable that only
  these lines use goes with them. The `#if`s around the lines, and an attribute such as `__init` in Linux, are kept. It isn't offered when the
  lines have a `return`, a `goto`, or a `break` that leaves them, also inside a macro, nor when there is an `#if` between them.

## Small changes at the cursor

In the same list of actions:

- on a macro, **`` replace `MAX` by its text ``** writes what the macro says, with its arguments. The macros inside stay, so you can go on one step
  at a time. It isn't offered when several definitions are possible, or in a line that starts with `#`;
- on `==`, `<`, `+`, `*`, `&`, `|` or `^`, **`` swap the two sides of `==` ``**: `a < b` becomes `b > a`. It isn't offered when both sides call
  something, as the order would change;
- on `if` or `else`, **`` invert this `if` ``** swaps the two branches, and says the opposite test;
- on the first lines of a function, **`` move the code of `size` to `queue.c` ``** leaves only its declaration in the header, without `static
  inline`. From a `.c` file, the declaration of the header becomes `static inline` with the code. It is only offered when the other file already
  sees all that the function uses.

## Move a function to another file

On the first lines of a function, the action `move size to another file` asks where. The first proposals are the files that use it the most.
Every place is shown before the change, and the project is linked with it: when a name isn't the same thing any more, it is said.

- **The function** goes to the end of the file, with its comment, its `#if`, and a line such as `EXPORT_SYMBOL(size);`.
- **The new file** gets the `#include`s that it needs: for the names, the fields, and the macros. When a header needs another one before it,
  this one is added too.
- **When its old file still uses it**, a `static` function becomes a shared one, and the header of the new file declares it. The old file
  includes this header.
- **A `static inline` function** can also go to a header.

It says why when it can't: the function uses something that only its file has, the two files are never in the same program, or another
function has the same name. What it can't add by itself is listed: "`b.c` has to include something for `x`".

## Remove an old option

On `CONFIG_X`, or on a macro in an `#if`, the actions of the line have `remove CONFIG_X, always on` and `remove CONFIG_X, always off`. In our
plugin, `:Letoscope settle CONFIG_X off` does the same from anywhere. Every place is shown before the change. For `CONFIG_SMP` in Linux, this
is 2,983 places in 868 files, in less than 1 s.

- **In the C code**, the assembly and the device trees, its `#if`s go away, with the side that is never compiled any more. What is left of a
  condition keeps its text: `#if defined(CONFIG_X) && A` becomes `#if A`. `IS_ENABLED(CONFIG_X)` becomes `1` or `0`, and its own `#define` goes.
- **In Kconfig**, the option goes away, with the `select`s that turn it on. `depends on X && A` becomes `depends on A`.
- **In the Makefiles**, `obj-$(CONFIG_X) += a.o` becomes `obj-y += a.o`, or goes away, and so do its `ifeq`s.
- **In the `defconfig` files**, its lines go away.

What isn't clear doesn't change, and is listed with the reason: a macro whose value is used, an option of Kconfig that can never be on any more,
a comment, the documentation, or `-DX` in a Makefile.

Then comes the list of the functions, the variables and the macros that only this option used. Remove the lines of what you want to keep with
`dd`, and `Enter` deletes the others with their declarations and their comments. The list comes back with what only these ones used, until nothing
is left. The other editors don't have this list: a message only says how many there are.

## How the program arrives here

The command `letoscope.paths`, with the place of the cursor, gives the calls from the start of the program down to a function, as a text. In
our plugin for Neovim, it is `<leader>cp`, and `gF` goes to a line:

```text
How the program arrives at `serverCron`

From `main`, in 4 calls, 1 of them possible:
- `main`, src/server.c:8839: aeMain(server.el);
- `aeMain`, src/ae.c:502: aeProcessEvents(eventLoop, AE_ALL_EVENTS|
- `aeProcessEvents`, src/ae.c:472: processed += processTimeEvents(eventLoop);
- `processTimeEvents`, src/ae.c:337: retval = te->timeProc(eventLoop, id, te->clientData); (possible, through `aeTimeEvent.timeProc`)
```

- Up to 6 paths, each one through another caller of the function: the closest callers first.
- A path is the shortest one. A call through a pointer counts for three, since it is only possible.
- It starts from `main`, `start_kernel` or `app_main`, or else from a system call of Linux. When nothing calls the first function, the place where
  it is given is shown: `module_init(start)`, or `kthread_run(kjournald2, ...)`.
- A `main` of another program of the project is left out, when the build files say which files each program has.
- 4000 functions are looked at, and 16 of them through pointers. In Linux, it takes 0.7 s most of the time, and 2.5 s at most on 60 functions.

## The functions behind a pointer

On `file->f_op->read(...)`, `gI` lists the functions that can be called: those that the project stores in the field `read` of a
`struct file_operations`, and not in the one of another structure. It works from the declaration of the field too. They are found
in `.read = f`, `a->read = f`, `{ 1, f }`, through a function such as `set_read(a, f)`, and in a field that is copied from another
one. A macro can store them too: `DEVICE_ATTR(name, 0444, show, store)`, `INIT_WORK(&a->work, f)`, or a whole table of
`MAKE_CMD(...)` in a file that others include.

A list is never sure: a function that comes through a `void *`, or that a macro names in its own definition, can be missing. When nothing says
which structure it is, or when nothing is stored in it, the functions of all the fields with this name are shown, with a message.

It works on the call of a variable or of a parameter too: `gI` on `handler(1)` lists all that `handler` can be. On anything else, it does
the same as `gd`.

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
- for a macro, what it becomes where the cursor is, with its arguments and once all the macros inside are replaced too, and its
  value when it is a constant: `= 4096 (0x1000)`. A macro inside that has several definitions stays as it is;
- the comment written just before it, or on the same line. Without any, the one of its declaration. The comments with `@param` or `@name:`
  are shown as a small page: what it is, the parameters, what is returned, the notes. On a parameter or a field, only its part;
- the value of a constant, such as `BLUE` or `sizeof(struct point)`. `K` also works on the word `sizeof`;
- the size of a type or a variable, the place of a field, and for a structure the place of all its fields, with the holes. It is for the
  processor of the selected build, or else for 64 and for 32 bits. "Its size depends on the build" means that an `#if` decides it;
- what its attributes say, also behind a macro: "Its result must be used", "Old: use `b()`", "It never returns". On a word of
  `__attribute__((...))` or `[[...]]`, what this attribute does;
- the file and the line, and when it is there: "when `defined(CONFIG_SMP)`";
- the `#include` of this file that gives it, when it is another header: "Given by `#include "server.h"`";
- on an `#include`, the names of this file that come from it, and how many times: "Used here: `push` (2 times), `queue`". `gr` lists
  their places. The fields are not counted;
- why the answer isn't sure: "Depends on the build: 2 definitions", with each of them, up to 4.

## What the outline and the search do

`gO` lists what the file declares outside its functions: functions, types with their fields and their values, variables and
macros. In a plugin that shows it as a tree, such as the ones of LazyVim, each name also has its type, such as
`int (struct queue *queue)`, says "declaration" when it is defined somewhere else, and "when `CONFIG_SMP`" when it isn't always there. Nothing disappears while you write.

The search finds a name of the whole project, by some of its letters: `mutex_l`, or `mli` for `mutex_lock_io`. The best
ones come first, up to 200 places. It leads to the definitions, on all the `#if` sides, or to the declarations when there is
no definition. The fields are there too, with their structure.

## What the completion does

| After | It proposes |
|---|---|
| `a->` or `a.`, and `.` in an initializer | the fields of the structure |
| `struct`, `union`, `enum` | their names |
| `goto` | the labels of the function |
| `case` | the values of the enum of the `switch`, first those that are not there yet. When the value is an `int`, the other `case`s say which enum it is |
| `#include <` or `"` | the paths that the project includes, then the other headers that this file can include. After `<`, those of the system too |
| `#` | the directives. `#endif`, `#else` and `#elif` only when an `#if` is open |
| `__attribute__((` and `[[` | the attributes, with what they need: `aligned()` |
| the start of a statement | also the whole form of `while`, `for`, `if`, `switch` and `do`. The word alone is above it |
| `#if`, `#ifdef` | the macros that are tested somewhere, such as `CONFIG_SMP` |
| anything else | the local names, then what the file sees and the words of C. From the third letter, the names of the other headers that start with them come last, and add their `#include`. Also the usual names of the C library when no file of the project has their header yet: `EXIT_FAILURE` |

- The names of the type that is expected come first: after `=` and the comparisons, in the arguments of a call and after
  `return`. When it is an enum, its values are at the top.
- The first letters of the parts of a name are enough: `mli` for `mutex_lock_io`.
- A field can be a macro: `sk_family` in Linux is `__sk_common.skc_family`. It is proposed after `sk->`.
- A name that isn't there in all the builds says when it is: "when `CONFIG_SMP`".
- The name that is selected shows the same text as `K`.
- Nothing is proposed for the name of something new, in a comment or in a text.
- A function comes with its parentheses, and the cursor is inside: `push()`. It is after them when the function takes nothing. They are
  not added when a `(` is already there, nor when it is only given: after `&`, in a list of values, or for a parameter that is a
  pointer to a function.

### The parameters of a function

After `push(` and after each comma, a window shows what the function takes, with the parameter that you are writing. It
works for a function, a macro, a pointer and a field such as `ops->run(`: its parameters can also come from a `typedef`. When
the sides of an `#if` have other parameters, all of them are shown, each with its condition. With too many arguments, no
parameter is marked.

LazyVim and blink.cmp ask it by themselves. In Neovim alone, `CTRL-S` asks for it in insert mode. The part of
[init.lua](../letoscope/tests/neovim/init.lua) about it does it after `(` and `,`.

### The `#include` that comes with a name

When the header of a name isn't included, accepting the name also adds the line. One `u` takes both back. The list says it
before:

| In the list | When the name is accepted |
|---|---|
| "adds sys/stat.h" | the line is added |
| "adds driver/gpio.h, not in the include folders" | the line is added, but the build files must change too |
| "gpio.h is not included" | only the name is inserted: the right header isn't clear |

- The path is written as the other files of the project do. A header that only other headers include is replaced by
  the one that everybody includes: `sys/stat.h`, and not `bits/stat.h`.
- It isn't clear when two headers that never go together have the name, when the path leads to another header from this
  file, or when nobody shows how to write it from another folder.
- The line goes after the ones of the same folder, or else after the last one with the same quotes. It is never put in
  an `#if` that doesn't contain the cursor. The first one of a file goes after the comment of the start and the `#define`s.
- In an `#if`, nothing is added: a macro is often tested because it can be missing.

For all of them, the text that is not saved counts, in all the open files.

## Which files are read

All the files on the disk, in the folder of the project. letoscope never runs another program, and doesn't need git.

Some files only answer when no other one does:

- those that a build made. CMake, Meson, Autoconf and Kbuild leave what says it;
- those that a `.gitignore` names, such as a downloaded library.

So a copy of a function in `build/` never makes an answer less sure, but `gd` still opens the code of a library in `managed_components/`.
`K` and a message say when an answer comes from there. Renaming a name, or any other change of several files, never writes in these files,
unless you start it from one of them. What another build made is left out when you select a build.

A copy of the whole project inside its folder, such as a worktree of git, isn't read.

## When the files change

| What changes | When it is known |
|---|---|
| a text in the editor, saved or not | at once |
| a new C file, written in the editor | once it is saved |
| a file that a program adds, removes or replaces, as `git checkout` and `git pull` do | 1 to 2 s later, plus the time to read what has changed |
| `.config`, the `CMakeLists.txt`, the Makefiles and the Kconfig files, by any program | 2 to 3 s later, plus this time |
| a file that a program writes in place | when an answer reads this file, or the next time that files come or go in its folder |

In a Makefile, a file of CMake or a `meson.build`, a new line of comment changes nothing: nothing is read again.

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

The memory is higher for this moment: 1.5 GB instead of 0.6 for ESP-IDF.

## What it doesn't do yet

- The headers of the system are searched in the usual folders of GCC and of clang. A compiler that is somewhere else isn't asked: that would mean running it.

- Adding an `#include` of something else than a `.h` file takes the time of the second table above. The server says it.
- When the editor gives several folders, only the first one is read.
- Neovim alone can't show the condition of each place in a list of definitions: LSP has no text for a place. [Our plugin](../../editors/nvim/README.md)
  does it.

## Speed

Measured on 4 cores, for one letter: 3 ms on Redis, 4 ms on U-Boot, 6 ms on ESP-IDF, and 7 ms on Linux, where the
first question in a new file can take 0.1 s. A search takes 5 ms on Redis, 20 ms on ESP-IDF and 0.1 s on Linux. The callers of a
function take 1 to 50 ms, and 2 s for `kfree` in Linux, with its 39,000 calls. An outline takes 1 to 2 ms, and up to 1 s for a file of Linux full of macros. `gr` on a field that thousands of files of Linux use takes 1 to 5 s.
Reading Linux takes 30 s, and up to 3.2 GB for this moment.

During a `gr` of 5 s on `NULL` in Linux, with its 216,000 places, `K` and `gd` still take 10 ms, and the completion 0.1 s. A `K` that
comes after a change of the text waits for the end of the `gr`.

After a new `#include`, the server is busy for a moment: 0.15 s on ESP-IDF, less on the others.

## How it works

1. **`server.rs`** reads the messages in order and keeps the text of the open files. It does nothing
   long, so typing never waits.
2. **`worker.rs`** is another thread, that owns the project. It takes the changes and the questions one
   after the other: each answer is about the text that the editor had when it asked. A change is taken
   into account after 0.3 s without any message, or when a question comes. The completion doesn't wait for it: it
   only needs the text of the file, which comes with the question. When the date of a folder has changed, a third thread
   looks at the dates of all the files, and prepares the new version of the project if it is needed. A long question, such as `gr`, and
   the search of the errors are done in another thread too: until their end, the project doesn't change, the short questions are
   answered, and the others wait.
3. **`text.rs`** turns the lines and the columns of the editor into offsets in bytes, and back. The
   editor chooses how a column is counted: UTF-8, UTF-16 or UTF-32.
4. **`memory.rs`** gives the memory back after a reading. Without it, a third of the memory would be holes between what is still used.
5. **`client.rs`** sends the answers. Each question gets exactly one, even when it is cancelled or when
   the answer crashes.

An editor jumps when the answer comes, whatever the user is doing then. So while the project is being
read, the server answers at once that it isn't ready, instead of later.

## When something looks wrong

The server can write the whole session in a file:

```lua
vim.lsp.config("letoscope", { cmd = { "/path/to/letoscope", "lsp", "--record", "/tmp/session.jsonl" } })
```

**This file contains the code of all the files that were open**, so it is only written when it is asked, and it stays on the computer. To
play it again, and to see which answers are not the same and which ones take the longest:

```bash
cargo run --release -p letoscope --example replay -- /tmp/session.jsonl
```

The project has to be as it was at the start of the session.

## Tests

The small cases are in the tests of `c-queries`: each one is a text, with `^` for the cursor and `[[...]]` for what must be found. Here,
`tests/server.rs` puts a small editor in front of the server.

The tests of the crate `letoscope` start the real program.

The others are only run when they are asked, because they need something more:

| | What it checks | What it needs |
|---|---|---|
| `tests/neovim.rs` | the keys, in the real Neovim, alone and beside clangd | Neovim 0.11, clangd |
| `random_edits` | after any edits of a real project, the answers are those of a server that has just started | a project |
| `compared_with_clangd` | the definitions that clangd finds in its build are in our answer | a project with a `compile_commands.json`, clangd |

All of them at once, on Redis:

```bash
PROJECT=~/redis cargo test --release -p c-queries -p lsp -p letoscope -- --include-ignored --nocapture
```

The project is copied, so nothing changes in it. `NVIM` and `CLANGD` give other programs, `SEED` other edits and other questions, and
`COUNT` more of them.

The speed and the memory, to compare with an older table. Nothing else has to run at the same time:

```bash
cargo run --release -p letoscope --example measure -- ~/redis ~/esp-idf ~/linux
```

On 4 cores, on 2026-12-28:

| | redis | esp-idf | linux-6.8 |
|---|---|---|---|
| C files | 848 | 11228 | 58112 |
| First start | 855 ms | 8.8 s | 29.4 s |
| Second start | 629 ms | 6.9 s | 4.3 s |
| Definition: half of them | 0.5 ms | 0.8 ms | 0.6 ms |
| Definition: 99 of 100 | 31 ms | 18 ms | 31 ms |
| Definition: the worst | 42 ms | 52 ms | 158 ms |
| Uses of a common name | `size_t`, 8,419: 117 ms | `uint32_t`, 173,056: 2.8 s | `ENOMEM`, 49,371: 1.5 s |
| A letter, then the completion: half | 1.3 ms | 1.2 ms | 4.9 ms |
| A letter, then the completion: the worst | 13 ms | 13 ms | 36 ms |
| Memory after the start | 75 MB | 550 MB | 1470 MB |
| Memory at the end | 101 MB | 908 MB | 1688 MB |
| The most memory | 139 MB | 1647 MB | 2061 MB |
