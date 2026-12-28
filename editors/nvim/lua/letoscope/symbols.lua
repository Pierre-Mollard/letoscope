-- The search of the names, in the project and in the file. The lists of LazyVim only have some kinds of names, without the macros.
local M = {}

local every_kind = { default = true }

function M.search()
  local has_snacks, snacks = pcall(require, "snacks")
  if not (has_snacks and snacks.picker) then return vim.lsp.buf.workspace_symbol() end
  local title = "Names of the project"
  snacks.picker.lsp_workspace_symbols({
    title = title,
    filter = every_kind,
    show_empty = true,
    finder = function(options, context)
      local is_empty = context.filter.search == ""
      -- Without a letter, there is nothing to look for.
      local now = is_empty and title .. ": type one" or title
      if context.picker.title ~= now then
        context.picker.title = now
        context.picker:update_titles()
      end
      if is_empty then return {} end
      return require("snacks.picker.source.lsp").symbols(options, context)
    end,
  })
end

function M.file()
  local has_snacks, snacks = pcall(require, "snacks")
  if not (has_snacks and snacks.picker) then return vim.lsp.buf.document_symbol() end
  snacks.picker.lsp_symbols({ title = "Names of this file", filter = every_kind })
end

return M
