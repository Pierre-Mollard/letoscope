-- The configuration of Neovim for the test of the formatting beside clangd: the plugin, clangd, and what formats at each save.
local here = vim.fs.dirname(vim.fs.abspath(debug.getinfo(1, "S").source:sub(2)))
vim.opt.rtp:prepend(vim.fs.normalize(here .. "/../../../../editors/nvim"))
vim.g.with_clangd = true
vim.lsp.config("clangd", {
  cmd = { vim.env.CLANGD or "clangd" },
  filetypes = { "c", "cpp" },
  root_dir = function(_, on_dir) on_dir(vim.fn.getcwd()) end,
})
vim.lsp.enable("clangd")
-- As LazyVim does it.
vim.api.nvim_create_autocmd("BufWritePre", {
  callback = function(event)
    if vim.b[event.buf].autoformat ~= false then vim.lsp.buf.format({ bufnr = event.buf, timeout_ms = 5000 }) end
  end,
})
require("letoscope").setup({ cmd = { vim.env.LETOSCOPE, "lsp", "--stay", "0" }, beside = "clangd" })
