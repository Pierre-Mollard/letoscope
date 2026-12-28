-- An option that is always off goes away, then what only it used.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local function wait(done, message) check(vim.wait(5000, done, 5), message) end
local function press(keys) vim.api.nvim_feedkeys(vim.keycode(keys), "mx", false) end
local function lines() return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, true), "|") end

local ok, wrong = pcall(function()
  vim.cmd.edit("option.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  vim.api.nvim_buf_set_lines(0, 0, -1, true, {
    "#ifdef CONFIG_FAST",
    "/* Only for it. */",
    "static int only(void) { return 1; }",
    "#endif",
    "static int other(void) { return 2; }",
    "int old(void)",
    "{",
    "#ifdef CONFIG_FAST",
    "\treturn other() + only();",
    "#else",
    "\treturn 0;",
    "#endif",
    "}",
  })
  vim.fn.cursor(1, 10)
  local titles
  vim.ui.select = function(actions, _, done)
    titles = vim.tbl_map(function(one) return one.action.title end, actions)
    done(actions[2], 2)
  end
  vim.lsp.buf.code_action()
  wait(function() return vim.bo.filetype == "diff" end, "the lines are not shown")
  check(vim.deep_equal(titles, { "remove `CONFIG_FAST`, always on", "remove `CONFIG_FAST`, always off" }), vim.inspect(titles))
  check(vim.wo.winbar:find("remove `CONFIG_FAST`, always off: ", 1, true), "the title is " .. vim.wo.winbar)
  check(lines():find("Kconfig:1|-config FAST|-\tbool \"Faster\"", 1, true), "the lines are " .. lines())
  press("<CR>")
  check(vim.bo.filetype == "markdown", "nothing says what is not used any more")
  check(lines():find("1. function `other`  option.c:5: static int other(void) { return 2; }", 1, true), "it says " .. lines())
  press("<CR>")
  wait(function() return vim.bo.filetype == "diff" end, "the function is not shown")
  check(lines() == "option.c:1|-static int other(void) { return 2; }", "the lines are " .. lines())
  press("<CR>")
  check(vim.fs.basename(vim.fn.bufname()) == "option.c", "the window is still there")
  check(lines() == "int old(void)|{|\treturn 0;|}", "the file is " .. lines())
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
