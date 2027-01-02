# letoscope in Neovim

A small plugin, for what a standard LSP client can't show. Without it, everything else works the same: see
[lsp/README.md](../../crates/lsp/README.md).

- **The conditions in the lists.** `gd`, `gr`, `gI` and `gC` group the places by condition, with the function around each one. The list needs
  [snacks.nvim](https://github.com/folke/snacks.nvim), that LazyVim has. Without it, it is the quickfix list of Neovim:

  ```text
  Uses of resched_curr · 45 uses · 26 depend on the build · in kernel/sched
   CONFIG_SCHED_CORE                                              4
     core.c:266     sched_core_dequeue   resched_curr(rq);
     core.c:6313    pick_next_task       resched_curr(rq_i);
     ...
   always                                                        19
     core.c:1064    resched_cpu          resched_curr(rq);
     ...
  ```
- **It says when it is searching**, or how far the project is read, and `Esc` stops it.
- **The selected build in the status line.**
- **A macro step by step**, in a window.
- **The changes in many files are shown before they are made**: the lines before and after, `Enter` to change them, `a` for those that are not
  sure too, `q` to leave.
- **The selected code goes to a variable or to a function**: ask for the actions on it, then give the new name.
- **A function goes to another file**: ask for the actions on its first line, then give the file. `<Tab>` completes it.
- **An old option goes away from the whole project**, then what only it used: `:Letoscope settle CONFIG_SMP on`, or the actions of the line.
- **How the program arrives at a function**, from `main` down to it, also through the pointers.
- **The versions of a function side by side**, with their differences: the two sides of an `#if`, or two processors.
- **All the settings in one line.**

## To install it

It needs Neovim 0.11 or later, and the program: `cargo build --release -p letoscope`. It uses `letoscope` when it is in the `PATH`, or else the one
that was built in this repository.

With LazyVim, or lazy.nvim, in `lua/plugins/letoscope.lua`:

```lua
return { dir = "~/letoscope/editors/nvim", name = "letoscope", main = "letoscope", lazy = false, opts = {} }
```

Without any plugin manager:

```lua
vim.opt.rtp:prepend("~/letoscope/editors/nvim")
require("letoscope").setup()
```

Remove the configuration of `lsp/README.md` if it is there: the plugin has it.

## The folder of the project

The plugin takes the first one that exists:

1. the folder around the file that has a `.git`;
2. the one that has a `letoscope.toml`. An empty one is enough;
3. the highest one that has a build file: `Makefile`, `CMakeLists.txt`, `meson.build`, `configure`...;
4. the folder where Neovim was started, when the file is in it.

Your home folder is never a project. For a header of the system, the project that is already open answers.

## The keys

They are only in the C files, and replace the ones of LazyVim there.

All of them are in **[KEYS.md](KEYS.md)**, with the commands, the keys inside the windows, and the ones of LazyVim that letoscope answers. The most
useful ones:

| Key | |
|---|---|
| `gd`, `gr`, `gI`, `gC` | the definition, the uses, the functions that a field can have, who calls the function |
| `<leader>sS` | search a name in the project |
| `<leader>cw` | what this line needs to be compiled |
| `<leader>cv`, `<leader>cp` | the versions side by side, how the program arrives here |
| `<leader>ca` | the actions: extract, move, change the parameters... |
| `<leader>cr` | rename |

## The settings

With the values that they have without anything:

```lua
opts = {
  -- `keys = false` for none of them. `{ uses = false }` leaves the one of LazyVim, `{ macro = "gM" }` takes another one.
  keys = { definition = "gd", uses = "gr", declaration = "gD", type = "gy", implementation = "gI", callers = "gC", header = "gH",
    rename = "<leader>cr", build = "<leader>cb", needs = "<leader>cw", macro = "<leader>ce", versions = "<leader>cv", paths = "<leader>cp",
    targets = "<leader>ct", format = "<leader>cf",
    search = "<leader>sS", symbols = "<leader>ss" },
  hints = true,         -- the names of the parameters, the types of `auto`, and the condition after a far `#endif`
  counts = true,        -- how many times each function is used
  completion = false,   -- `true` without a plugin such as blink.cmp, that does it alone
  filetypes = { "c" },  -- also "kconfig", "make", "dts", "asm" and "ld" for the options and the names of these files
  cmd = nil,            -- { "/path/to/letoscope", "lsp" }
  -- For the server. `lsp/README.md` explains them.
  beside = nil,         -- "clangd" when clangd is there too: the plugin also does what is needed in clangd
  build = nil,          -- "build/.config"
  index = nil,          -- "none", or a folder
  error_limit = nil,    -- seconds for each search of the errors: 10 without it, more on a slow computer, 0 for no limit
}
```

## The formatting

`<leader>cf` formats the file, or the selected lines. Nothing is formatted when a file is saved, unless the `letoscope.toml` of the project has:

```toml
[format]
on_save = true
```

This is also true for what LazyVim does at each save, and for clangd with `beside = "clangd"`: the C++ files stay as they were. In LazyVim,
`<leader>uF` still turns its own formatting on for one file. The other settings, and the style that is followed without them, are in
[lsp/README.md](../../crates/lsp/README.md#formatting).

## The status line

`require("letoscope").status()` gives `build: .config`, or nothing when all the builds are there. In the one of LazyVim, beside the line above:

```lua
{ "nvim-lualine/lualine.nvim", opts = function(_, opts)
  table.insert(opts.sections.lualine_x, 1, { function() return require("letoscope").status() end })
end },
```
