-- Gives another name to a function that two files use.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local ok, wrong = pcall(function()
  vim.cmd.edit("queue.h")
  vim.fn.search("push")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  vim.lsp.buf.rename("add")
  local is_done = function() return vim.fn.getline(vim.fn.line(".")):find("add") ~= nil end
  check(vim.wait(20000, is_done, 5), "the line is " .. vim.fn.getline("."))
  for _, path in ipairs({ "queue.c", "queue.h" }) do
    vim.cmd("edit " .. path)
    check(vim.fn.search("\\<push\\>", "w") == 0, path .. " still has the old name: " .. vim.fn.getline("."))
    check(vim.fn.search("\\<add\\>", "w") > 0, path .. " doesn't have the new name")
    vim.cmd("silent write")
  end
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
