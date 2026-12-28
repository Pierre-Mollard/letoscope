-- Some code goes to a variable, and some lines to a function. Each time, a better name is asked.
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
    "int old(int a)",
    "{",
    "\tif (a * 2 > 3)",
    "\t\treturn 1;",
    "\ta++;",
    "\treturn a;",
    "}",
  })
  local titles, asked, name
  vim.ui.select = function(actions, _, done)
    titles = vim.tbl_map(function(one) return one.action.title end, actions)
    done(actions[1], 1)
  end
  vim.ui.input = function(options, done)
    asked = options.default
    done(name)
  end
  vim.keymap.set("x", "ga", function() vim.lsp.buf.code_action({ context = { only = { "refactor.extract" } } }) end)
  name = "twice"
  vim.fn.cursor(3, 6)
  press("v4lga")
  wait(function() return lines():find("twice > 3", 1, true) end, "the variable is not there: " .. lines())
  check(vim.deep_equal(titles, { "extract a variable" }), vim.inspect(titles))
  check(asked == "extracted", "it proposes " .. asked)
  check(lines():find("|\tint twice = a * 2;|\tif (twice > 3)|", 1, true), "the lines are " .. lines())
  name = "one_more"
  vim.fn.cursor(6, 1)
  press("Vga")
  wait(function() return lines():find("a = one_more(a);", 1, true) end, "the function is not there: " .. lines())
  check(vim.deep_equal(titles, { "extract a function" }), vim.inspect(titles))
  check(vim.startswith(lines(), "static int one_more(int a)|{|\ta++;|\treturn a;|}||int old(int a)|{|"), "the lines are " .. lines())
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
