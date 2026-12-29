-- The configuration of Neovim for the test of the plugin. To try it, after `cargo build --release -p letoscope`:
--   nvim -u crates/letoscope/tests/neovim/with-plugin.lua ~/redis/src/server.c
local here = vim.fs.dirname(vim.fs.abspath(debug.getinfo(1, "S").source:sub(2)))
vim.opt.rtp:prepend(vim.fs.normalize(here .. "/../../../../editors/nvim"))
if vim.env.SNACKS then
  vim.opt.rtp:prepend(vim.env.SNACKS)
  require("snacks").setup({ picker = { enabled = true } })
end
-- For the tests, the server stops with the last editor.
local cmd = vim.env.LETOSCOPE and { vim.env.LETOSCOPE, "lsp", "--stay", "0" } or nil
require("letoscope").setup({ cmd = cmd, keys = { rename = "<leader>rr" } })
vim.o.statusline = "%f %= %{v:lua.require('letoscope').status()} %{v:lua.vim.lsp.status()}"
