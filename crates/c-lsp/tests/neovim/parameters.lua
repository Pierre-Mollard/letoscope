-- The parameters of a function change: the value of the new one is asked, and the lines are shown before the change.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local function wait(done, message) check(vim.wait(5000, done, 5), message) end

local ok, wrong = pcall(function()
  vim.fn.system({ "git", "-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "-q", "-m", "one" })
  check(vim.v.shell_error == 0, "there is no commit")
  vim.cmd.edit("queue.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  vim.api.nvim_buf_set_lines(0, 1, 2, true, { "void push(int a, bool wait) { }" })
  vim.fn.cursor(2, 6)
  local asked
  vim.ui.input = function(options, done)
    asked = options
    done("true")
  end
  vim.ui.select = function(actions, _, done)
    for number, one in ipairs(actions) do
      if one.action.title:find("^change") then return done(one, number) end
    end
  end
  vim.lsp.buf.code_action({ context = { only = { "refactor.rewrite" } } })
  wait(function() return vim.bo.filetype == "diff" end, "the lines are not shown")
  check(asked.prompt == "Value of `bool wait` in the calls: " and asked.default == "false", "it asks " .. vim.inspect(asked))
  local lines = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, true), "|")
  local expected = "main.c:8|-int main(void) { run(); push(1); }|+int main(void) { run(); push(1, true); }"
    .. "|queue.h:1|-void push(int a);|+void push(int a, bool wait);"
  check(lines == expected, "the lines are " .. lines)
  check(vim.wo.winbar:find("change 1 call and 1 declaration of `push`?", 1, true), "the title is " .. vim.wo.winbar)
  vim.api.nvim_feedkeys(vim.keycode("<CR>"), "mx", false)
  check(vim.fs.basename(vim.fn.bufname()) == "queue.c", "the window is still there")
  vim.cmd("silent wall")
  check(vim.fn.readfile("main.c")[8] == "int main(void) { run(); push(1, true); }", "the call is the same")
  check(vim.fn.readfile("queue.h")[1] == "void push(int a, bool wait);", "the declaration is the same")
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
