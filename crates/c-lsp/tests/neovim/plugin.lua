-- The plugin of `editors/nvim`: the conditions in the lists, the build in the status line, and a macro step by step.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local function press(keys) vim.api.nvim_feedkeys(vim.keycode(keys), "mx", false) end

local function wait(done, message) check(vim.wait(5000, done, 5), message) end

local function window()
  for _, one in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_config(one).relative ~= "" then
      local lines = vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(one), 0, -1, true)
      local config = vim.api.nvim_win_get_config(one)
      return table.concat(lines, "|"), config.title and config.title[1][1] or "", config.footer and config.footer[1][1] or ""
    end
  end
  return "", "", ""
end

local ok, wrong = pcall(function()
  vim.cmd.edit("main.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  wait(function() return vim.fn.maparg("gd", "n") ~= "" end, "the keys are not there")
  check(vim.fn.maparg("<leader>rr", "n") ~= "" and vim.fn.maparg("<leader>cr", "n") == "", "the key is not the one that was given")
  -- Two definitions, with their conditions.
  vim.fn.cursor(8, 18)
  press("gd")
  if vim.env.SNACKS then
    local picker
    wait(function()
      picker = require("snacks").picker.get()[1]
      return picker and #picker:items() == 2
    end, "the list is not there")
    local items = picker:items()
    check(items[1].comment == "when defined(FAST)", "the condition is " .. vim.inspect(items[1].comment))
    check(items[1].pos[1] == 4 and items[2].pos[1] == 6, "the places are not right")
    local shown = {}
    for _, part in ipairs(require("snacks").picker.format.file(items[1], picker)) do table.insert(shown, part[1]) end
    check(table.concat(shown):find("when defined(FAST)", 1, true), "the line is " .. table.concat(shown))
    picker:close()
  else
    wait(function() return #vim.fn.getqflist() == 2 end, "the list is not there")
    local texts = vim.tbl_map(function(one) return one.text end, vim.fn.getqflist())
    check(texts[1] == "[when defined(FAST)] void run(void) { }", "the first line is " .. texts[1])
    vim.cmd.cclose()
    -- The uses, with the function around them.
    vim.fn.cursor(8, 18)
    vim.fn.setqflist({})
    press("gr")
    wait(function() return #vim.fn.getqflist() == 3 end, "the uses are not there")
    check(vim.fn.getqflist()[3].text:find("[in main]", 1, true), "the function is not said")
    vim.cmd.cclose()
  end
  -- Only one: it jumps, and `CTRL-T` comes back.
  vim.fn.cursor(8, 25)
  press("gd")
  wait(function() return vim.fs.basename(vim.fn.bufname()) == "queue.c" end, "gd doesn't jump")
  check(vim.fn.line(".") == 2, "it is at line " .. vim.fn.line("."))
  press("<C-t>")
  check(vim.fs.basename(vim.fn.bufname()) == "main.c", "CTRL-T doesn't come back")
  press("gH")
  -- A macro.
  vim.cmd.edit("views.c")
  wait(function() return vim.fn.maparg("<leader>ce", "n") ~= "" end, "the key of the macros is not there")
  vim.fn.cursor(5, 17)
  press("<leader>ce")
  wait(function() return window() == "((1) * 2)" end, "the window says " .. window())
  local _, title, footer = window()
  check(title:find("TWICE: 1 of 1, views.c:1", 1, true), "the title is " .. title)
  check(footer:find("replaced: TWICE", 1, true), "the footer is " .. footer)
  press("q")
  check(window() == "", "the window is still there")
  -- Two versions side by side, from the call.
  vim.cmd.edit("main.c")
  vim.fn.cursor(8, 18)
  press("<leader>cv")
  wait(function() return vim.fn.tabpagenr("$") == 2 end, "the versions are not there")
  local windows = vim.api.nvim_tabpage_list_wins(0)
  check(#windows == 2 and vim.wo[windows[1]].diff and vim.wo[windows[2]].diff, "the two versions are not compared")
  local bars = vim.tbl_map(function(one) return vim.wo[one].winbar end, windows)
  check(bars[1]:find("main.c:4, when defined(FAST)", 1, true), "the first one is " .. bars[1])
  check(bars[2]:find("main.c:6, when !defined(FAST)", 1, true), "the second one is " .. bars[2])
  vim.api.nvim_set_current_win(windows[2])
  press("<CR>")
  check(vim.fn.tabpagenr("$") == 1 and vim.fs.basename(vim.fn.bufname()) == "main.c", "Enter doesn't go to the file")
  check(vim.fn.line(".") == 6, "it is at line " .. vim.fn.line("."))
  -- The calls that lead to a function.
  vim.fn.cursor(6, 6)
  press("<leader>cp")
  wait(function() return vim.bo.filetype == "markdown" end, "the calls are not there")
  local calls = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, true), "|")
  check(calls == "How the program arrives at `run`||From `main`, in 1 call:|- `main`, main.c:8: int main(void) { run(); push(1); }", "it says " .. calls)
  vim.fn.cursor(4, 11)
  press("gF")
  check(vim.fs.basename(vim.fn.bufname()) == "main.c" and vim.fn.line(".") == 8, "gF doesn't go there")
  -- The build.
  check(require("letoscope").status() == "", "a build is selected")
  local file = assert(io.open(".config", "w"))
  file:write("CONFIG_FAST=y\n")
  file:close()
  require("letoscope").build(".config")
  wait(function() return require("letoscope").status():find("build: .config", 1, true) ~= nil end, "the status doesn't have the build")
  vim.cmd("Letoscope all-builds")
  wait(function() return require("letoscope").status() == "" end, "the status still has a build")
  -- The changes: there is no commit here, so it says why.
  local said
  vim.notify = function(text) said = text end
  vim.cmd("Letoscope changes")
  -- The message of the build can come after.
  wait(function() return said ~= nil and said:find("no commit", 1, true) ~= nil end, "nothing is said about the commit")
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
