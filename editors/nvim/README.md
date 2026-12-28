# letoscope in Neovim

A small plugin, for what a standard LSP client can't show. Without it, everything else works the same: see
[c-lsp/README.md](../../crates/c-lsp/README.md).

- **The conditions in the lists.** `gd` and `gr` say when each place is compiled, and in which function it is:
  `[in main, when defined(FAST)] run();`. The list is the one of [snacks.nvim](https://github.com/folke/snacks.nvim), that LazyVim has, or
  the quickfix list of Neovim.
- **The selected build in the status line.**
- **A macro step by step**, in a window.
- **All the settings in one line.**

## To install it

It needs Neovim 0.11 or later, and the program: `cargo build --release -p c-lsp`. It uses `letoscope` when it is in the `PATH`, or else the one
that was built in this repository.

With LazyVim, or lazy.nvim, in `lua/plugins/letoscope.lua`:

```lua
return { dir = "~/letoscope/editors/nvim", main = "letoscope", lazy = false, opts = {} }
```

Without any plugin manager:

```lua
vim.opt.rtp:prepend("~/letoscope/editors/nvim")
require("letoscope").setup()
```

Remove the configuration of `c-lsp/README.md` if it is there: the plugin has it.

## The keys

They are only in the C files, and replace the ones of LazyVim there.

| Key | |
|---|---|
| `gd`, `gD`, `gI` | the definition, the declaration, the functions that a field can have |
| `gr`, `gC` | the uses, who calls the function |
| `grx` | on the line `12 uses` above a function: its uses. Neovim 0.12 has this key |
| `gH` | from a `.c` file to its header, and back |
| `<leader>cr` | rename |
| `<leader>cb` | look at one build |
| `<leader>cw` | what this line needs to be compiled |
| `<leader>ce` | the macro, step by step: `n` and `p` for the next step and the one before, `d` for another definition, `q` to close |
| `<leader>cg` | what the changes since the last commit touch. `gF` goes to a place, `q` closes |

`:Letoscope` has the same ones by their names: `:Letoscope build .config`, `:Letoscope changes`. `:Letoscope all-builds` comes back to all of
them.

## The settings

With the values that they have without anything:

```lua
opts = {
  -- `keys = false` for none of them. `{ uses = false }` leaves the one of LazyVim, `{ macro = "gM" }` takes another one.
  keys = { definition = "gd", uses = "gr", declaration = "gD", implementation = "gI", callers = "gC", header = "gH",
    rename = "<leader>cr", build = "<leader>cb", needs = "<leader>cw", macro = "<leader>ce", changes = "<leader>cg" },
  hints = true,         -- the names of the parameters, and the condition after a far `#endif`
  counts = true,        -- how many times each function is used
  completion = false,   -- `true` without a plugin such as blink.cmp, that does it alone
  filetypes = { "c" },  -- also "kconfig", "make", "dts", "asm" and "ld" for the options and the names of these files
  cmd = nil,            -- { "/path/to/letoscope", "lsp" }
  -- For the server. `c-lsp/README.md` explains them.
  beside = nil,         -- "clangd" when clangd is there too: the plugin also does what is needed in clangd
  build = nil,          -- "build/sdkconfig"
  style = nil,          -- "LLVM", without any .clang-format
  index = nil,          -- "none", or a folder
  twins = nil,          -- false: nothing on the other versions of a function
}
```

## The status line

`require("letoscope").status()` gives `build: .config`, or nothing when all the builds are there. In the one of LazyVim, beside the line above:

```lua
{ "nvim-lualine/lualine.nvim", opts = function(_, opts)
  table.insert(opts.sections.lualine_x, 1, { function() return require("letoscope").status() end })
end },
```
