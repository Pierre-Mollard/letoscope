-- Writes a mistake, waits until Neovim shows it, and repairs it.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local function shown()
  return vim.tbl_map(function(one) return one.lnum + 1 .. ": " .. one.message end, vim.diagnostic.get(0))
end

local function wait(expected)
  local is_there = function() return vim.deep_equal(shown(), expected) end
  check(vim.wait(20000, is_there, 5), "expected " .. vim.inspect(expected) .. " and not " .. vim.inspect(shown()))
end

local ok, wrong = pcall(function()
  vim.cmd.edit("queue.c")
  vim.api.nvim_buf_set_lines(0, 1, 2, true, { "void push(int a) { a = 1 }" })
  wait({ "2: a `;` is missing after this" })
  vim.api.nvim_buf_set_lines(0, 0, 2, true, { '#include "quue.h"', "void push(int a) { a = 1; }" })
  wait({ "1: `quue.h` is not found: is it `queue.h`?" })
  vim.api.nvim_win_set_cursor(0, { 1, 0 })
  vim.lsp.buf.code_action({ apply = true })
  wait({})
  check(vim.fn.getline(1) == '#include "queue.h"', "the line is " .. vim.fn.getline(1))
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
