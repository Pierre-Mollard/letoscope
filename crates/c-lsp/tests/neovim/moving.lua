-- A function goes to another file, once its lines are shown.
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
    "/* What it does. */",
    "int moved_one(int a) { return a; }",
    "",
    "int old(void) { return 0; }",
  })
  vim.fn.cursor(2, 6)
  local titles, asked
  vim.ui.select = function(actions, _, done)
    titles = vim.tbl_map(function(one) return one.action.title end, actions)
    for number, one in ipairs(actions) do
      if one.action.title:find("^move") then return done(one, number) end
    end
  end
  vim.ui.input = function(options, done)
    asked = options
    done("views.c")
  end
  vim.lsp.buf.code_action()
  wait(function() return vim.bo.filetype == "diff" end, "the lines are not shown: " .. vim.inspect(titles))
  check(asked.prompt == "Move `moved_one` to: ", "it asks " .. asked.prompt)
  check(vim.wo.winbar:find("move `moved_one` to views.c: 2 places in 2 files", 1, true), "the title is " .. vim.wo.winbar)
  check(lines():find("+/* What it does. */|+int moved_one(int a) { return a; }", 1, true), "the lines are " .. lines())
  press("<CR>")
  check(lines() == "int old(void) { return 0; }", "the file is " .. lines())
  vim.cmd.edit("views.c")
  check(vim.endswith(lines(), "}||/* What it does. */|int moved_one(int a) { return a; }"), "the other file is " .. lines())
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
