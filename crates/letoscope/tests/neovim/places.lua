-- The list of places in snacks.nvim: the groups, the search in it, and what it shows while the server is searching. `SNACKS` gives the folder
-- of snacks.nvim: without it, there is nothing to test here.
vim.o.swapfile = false
vim.o.columns, vim.o.lines = 160, 45

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local function wait(done, message) check(vim.wait(5000, done, 5), type(message) == "function" and message() or message) end
local function press(keys) vim.api.nvim_feedkeys(vim.keycode(keys), "mx", false) end
local function picker() return require("snacks").picker.get()[1] end
local function lines()
  local one = picker()
  local all = one and vim.api.nvim_buf_get_lines(one.list.win.buf, 0, -1, true) or {}
  all = vim.tbl_filter(function(line) return vim.trim(line) ~= "" end, all)
  -- snacks.nvim has a column before each line.
  return table.concat(vim.tbl_map(function(line) return line:sub(2) end, all), "|")
end
local function wait_for(expected) wait(function() return lines() == expected end, function() return "the lines are " .. lines() end) end

local ok, wrong = pcall(function()
  if not vim.env.SNACKS then return end
  vim.cmd.edit("option.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  vim.api.nvim_buf_set_lines(0, 0, -1, true, {
    "static void step(int a) { }",
    "#ifdef CONFIG_FAST",
    "void walk(void) { step(1); step(2); }",
    "#endif",
    "#ifdef SMALL",
    "void small(void) { step(3); }",
    "#endif",
    "void run(void) { step(4); }",
  })
  wait(function() return vim.fn.maparg("gr", "n") ~= "" end, "the keys are not there")
  vim.fn.cursor(1, 13)
  press("gr")
  local walk = "void walk(void) { step(1); step(2); }"
  local by_condition = " CONFIG_FAST|   option.c:3  walk        "
    .. walk
    .. "|   option.c:3  walk        "
    .. walk
    .. "| SMALL|   option.c:6  small       void small(void) { step(3); }"
    .. "| always|   option.c:1  definition  static void step(int a) { }|   option.c:8  run         void run(void) { step(4); }"
  wait_for(by_condition)
  check(picker().title == "Uses of step · 4 uses · 3 depend on the build", "the title is " .. picker().title)
  -- The line of a group is not selected.
  wait(function() return not picker():current().header end, "a title is selected")
  check(picker():current().pos[1] == 3, "it starts at line " .. picker():current().pos[1])

  -- What is typed is looked for in the conditions too, and the title of the group stays.
  picker().input:set("small")
  picker():find({ refresh = false })
  wait_for(" SMALL|   option.c:6  small       void small(void) { step(3); }")
  picker().input:set("")
  picker():find({ refresh = false })
  wait_for(by_condition)

  -- By file: the condition is on each line. The choice is kept for the next list.
  local by_file = " option.c|   1  definition               static void step(int a) { }|   3  walk        CONFIG_FAST  "
    .. walk
    .. "|   3  walk        CONFIG_FAST  "
    .. walk
    .. "|   6  small       SMALL        void small(void) { step(3); }|   8  run                      void run(void) { step(4); }"
  picker():action("letoscope_group")
  wait_for(by_file)
  picker():close()
  press("gr")
  wait_for(by_file)
  picker():action("letoscope_group")
  wait_for(by_condition)
  picker():close()

  -- The calls have their conditions too. Without any condition, there is no group.
  vim.fn.cursor(1, 13)
  press("gC")
  wait(function() return picker() and lines():find("^ CONFIG_FAST|") end, function() return "the calls are " .. lines() end)
  check(picker().title == "Calls of step · 4 calls · 3 depend on the build", "the title is " .. picker().title)
  picker():close()

  -- A slow server: the list is there before the answer. When it is closed, the question stops.
  local client = vim.lsp.get_clients({ name = "letoscope" })[1]
  local request, stopped = client.request, nil
  client.request = function(self, method, params, done, buffer)
    if method ~= "letoscope/places" then return request(self, method, params, done, buffer) end
    vim.defer_fn(function() request(self, method, params, done, buffer) end, 600)
    return true, 4242
  end
  client.cancel_request = function(_, id) stopped = id end
  press("gr")
  vim.wait(100)
  check(picker() == nil, "the list is there too early")
  wait(function() return picker() and picker().title == "Uses of step · searching..." end, "nothing says that it is searching")
  picker():close()
  wait(function() return stopped == 4242 end, "the question goes on")
  vim.wait(800)
  check(picker() == nil, "the list came back")
  press("gr")
  wait_for(by_condition)
  picker():close()
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
