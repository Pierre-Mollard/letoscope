-- Types in a second Neovim, as a person does, and stops with an error when the list isn't the right one.
local here = vim.fs.dirname(vim.fs.abspath(debug.getinfo(1, "S").source:sub(2)))
local command = { vim.v.progpath, "--embed", "--headless", "-u", here .. "/init.lua" }
local nvim = vim.fn.jobstart(command, { rpc = true })
-- The details are only shown when there is a screen.
vim.rpcrequest(nvim, "nvim_ui_attach", 120, 40, { rgb = true })
local function lua(code, ...) return vim.rpcrequest(nvim, "nvim_exec_lua", code, { ... }) end
local function type(keys) vim.rpcrequest(nvim, "nvim_input", keys) end

local function wait(what, message)
  if not vim.wait(20000, what, 10) then
    error(message .. ": " .. vim.inspect(lua([[return { vim.fn.complete_info({ "matches" }).matches, vim.fn.getline(".") }]])), 2)
  end
end

local function list()
  local items = lua([[return vim.fn.complete_info({ "matches" }).matches or {}]])
  return vim.tbl_map(function(item) return item.word end, items)
end

local ok, wrong = pcall(function()
  lua([[
    vim.o.swapfile = false
    vim.api.nvim_create_autocmd("LspProgress", {
      callback = function(event) vim.g.is_ready = vim.g.is_ready or event.data.params.value.kind == "end" end,
    })
    vim.cmd.edit("main.c")
  ]])
  wait(function() return lua("return vim.g.is_ready") == true end, "the project is not read")
  -- After `->`: all the fields.
  type("Gostruct node *after(struct node *a) { return a->")
  wait(function() return vim.deep_equal(list(), { "next", "previous" }) end, "a-> doesn't propose the fields")
  type("pr")
  wait(function() return vim.deep_equal(list(), { "previous" }) end, "a->pr doesn't propose previous")
  -- Slower than Neovim, that waits a little before some of its questions.
  for _, keys in ipairs({ "<C-n>", "<C-y>", "; pus" }) do
    type(keys)
    vim.wait(500)
  end
  wait(function() return list()[1] == "push" end, "pus doesn't propose push")
  type("<C-n>")
  -- Its details, beside the list.
  local function details()
    return lua([[
      local window = vim.fn.complete_info({ "selected", "preview_winid" }).preview_winid
      if not window or not vim.api.nvim_win_is_valid(window) then return "" end
      return table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(window), 0, -1, true), " ")
    ]])
  end
  wait(function() return details():find("void push(int a)", 1, true) ~= nil end, "push has no details")
  -- The cursor is between the parentheses.
  type("<C-y>")
  vim.wait(500)
  type("1<Right>; }<Esc>")
  local expected = "struct node *after(struct node *a) { return a->previous; push(1); }"
  wait(function() return lua([[return vim.fn.getline(".")]]) == expected end, "the line is not the right one")
  -- The header of this one isn't included: it is added with the name, and the cursor stays with its line.
  type("ovoid more(void) { stack_p")
  wait(function() return list()[1] == "stack_push" end, "stack_p doesn't propose stack_push")
  type("<C-n>")
  vim.wait(500)
  type("<C-y>")
  local function top() return lua([[return vim.fn.getline(1, 3)]]) end
  local with_header = { '#include "queue.h"', '#include "stack.h"', "#include <stdio.h>" }
  wait(function() return vim.deep_equal(top(), with_header) end, "the header is not added")
  -- `<C-g>U`: moving would start another step for `u`.
  type("2<C-g>U<Right>; stack_p")
  vim.wait(500)
  type("<Esc>")
  expected = "void more(void) { stack_push(2); stack_p"
  wait(function() return lua([[return vim.fn.getline(".")]]) == expected end, "the cursor is on another line")
  if not vim.deep_equal(top(), with_header) then error("the header is added twice") end
  -- One key takes both back.
  type("u")
  local without = { '#include "queue.h"', "#include <stdio.h>", "#ifdef FAST" }
  wait(function() return vim.deep_equal(top(), without) end, "the header is still there")
  -- The parameters of a function, once its parenthesis is open.
  type("<Esc>Govoid call(void) { push(")
  local function windows()
    return lua([[
      local shown = {}
      for _, window in ipairs(vim.api.nvim_list_wins()) do
        if vim.api.nvim_win_get_config(window).relative ~= "" then
          vim.list_extend(shown, vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(window), 0, -1, true))
        end
      end
      return table.concat(shown, " ")
    ]])
  end
  wait(function() return windows():find("void push(int a)", 1, true) ~= nil end, "push( doesn't show the parameters")
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.fn.jobstop(nvim)
vim.cmd(ok and "qa!" or "cquit!")
