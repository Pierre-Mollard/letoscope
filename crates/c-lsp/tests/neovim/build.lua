-- Looks at one build: what it leaves out is greyed out, and `gd` goes to the function that it has.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message .. ", at " .. vim.fn.bufname() .. ":" .. vim.fn.line("."), 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local offered
vim.ui.select = function(items, _, pick)
  offered = vim.tbl_map(function(one) return one.title end, items)
  pick(items[1], 1)
end
vim.fn.inputlist = function(items)
  offered = items
  return 1
end

local function is_dimmed(line)
  local tokens = vim.lsp.semantic_tokens.get_at_pos(0, line - 1, 0) or {}
  return #tokens > 0 and tokens[1].type == "comment"
end

local ok, wrong = pcall(function()
  local file = assert(io.open(".config", "w"))
  file:write("CONFIG_FAST=y\n")
  file:close()
  vim.cmd.edit("run.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  check(not is_dimmed(2) and not is_dimmed(4), "something is dimmed too early")
  vim.api.nvim_feedkeys(vim.keycode("<leader>cb"), "mx", false)
  check(vim.wait(5000, function() return is_dimmed(4) end, 5), "the other side is not dimmed")
  check(not is_dimmed(2), "the right side is dimmed")
  check(table.concat(offered or {}, " "):find(".config", 1, true), "the build is not in the list")
  vim.fn.cursor(6, 25)
  vim.api.nvim_feedkeys("gd", "mx", false)
  check(vim.wait(5000, function() return vim.fn.line(".") == 2 end, 5), "gd doesn't lead to the right side")
  vim.fn.cursor(4, 1)
  vim.cmd("messages clear")
  vim.api.nvim_feedkeys(vim.keycode("<leader>cw"), "mx", false)
  local said = function() return vim.fn.execute("messages"):find("this line needs !CONFIG_FAST", 1, true) ~= nil end
  check(vim.wait(5000, said, 5), "nothing says what the line needs: " .. vim.fn.execute("messages"))
end)
os.remove(".config")
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
