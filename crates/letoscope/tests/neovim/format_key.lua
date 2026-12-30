-- The key formats, also without any settings. A save only does it when `letoscope.toml` asks it.
vim.o.swapfile = false
vim.g.mapleader = " "

local function check(condition, message)
  if not condition then error(message .. ": " .. table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, true), "|"), 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    is_ready = is_ready or client.name == "letoscope" and event.data.params.value.kind == "end"
  end,
})

local function set(lines) vim.api.nvim_buf_set_lines(0, 0, -1, true, lines) end
local function is(lines) return vim.deep_equal(vim.api.nvim_buf_get_lines(0, 0, -1, true), lines) end
local function becomes(lines, message) check(vim.wait(5000, function() return is(lines) end, 5), message) end
local function press(keys) vim.api.nvim_feedkeys(vim.keycode(keys), "mx", false) end
local function write(path, text)
  local file = assert(io.open(path, "w"))
  file:write(text)
  file:close()
end

local bad = { "void push(int a)", "{", "   a=1 ;", "   a = 2 ;", "}" }

local ok, wrong = pcall(function()
  vim.cmd.edit("queue.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  local function names(method)
    local found = vim.tbl_map(function(client) return client.name end, vim.lsp.get_clients({ bufnr = 0, method = method }))
    table.sort(found)
    return table.concat(found, " ")
  end
  if vim.g.with_clangd then
    check(vim.wait(20000, function() return names("textDocument/hover") == "clangd letoscope" end, 5), "clangd is missing")
  end
  vim.wait(300)
  for _, method in ipairs({ "textDocument/formatting", "textDocument/rangeFormatting" }) do
    check(names(method) == "letoscope", method .. " is for " .. names(method))
  end

  -- Without any settings.
  set(bad)
  vim.cmd.write()
  check(is(bad), "a save changes the file")
  write(".clang-format", "IndentWidth: 5\n")
  vim.cmd.write()
  check(is(bad), "a save changes the file, with a .clang-format")
  os.remove(".clang-format")
  press("<leader>cf")
  becomes({ "void push(int a) {", "   a = 1;", "   a = 2;", "}" }, "the key doesn't format the file")
  -- One line, with the indentation of the whole file.
  set(bad)
  press("4GV<leader>cf")
  becomes({ "void push(int a)", "{", "   a=1 ;", "   a = 2;", "}" }, "the key doesn't format the line alone")
  check(vim.api.nvim_get_mode().mode == "n", "the lines are still selected")
  -- From the last line to the first one.
  set(bad)
  press("4GVk<leader>cf")
  becomes({ "void push(int a)", "{", "   a = 1;", "   a = 2;", "}" }, "the key doesn't format the lines")

  -- With settings: the key first, as the server reads the file again then.
  local good = { "void push(int a)", "{", "    a = 1;", "    a = 2;", "}" }
  write("letoscope.toml", '[format]\nindent = 4\nbraces = "next-line"\n')
  set(bad)
  press("<leader>cf")
  becomes(good, "the settings are not followed")
  set(bad)
  vim.cmd.write()
  check(is(bad), "a save changes the file, without on_save")
  write("letoscope.toml", '[format]\non_save = true\nindent = 4\nbraces = "next-line"\n')
  check(vim.wait(5000, function()
    set(bad)
    vim.cmd.write()
    return is(good)
  end, 50), "a save doesn't format the file")
  check(vim.deep_equal(vim.fn.readfile("queue.c"), good), "the file of the disk is not formatted")
  os.remove("letoscope.toml")
  check(vim.wait(5000, function()
    set(bad)
    vim.cmd.write()
    return is(bad)
  end, 50), "a save still changes the file")

  -- The C++ files stay with clangd.
  if vim.g.with_clangd then
    vim.cmd.edit("other.cpp")
    check(vim.wait(20000, function() return names("textDocument/formatting") == "clangd" end, 5), "C++ is for " .. names("textDocument/formatting"))
    set({ "int  a;" })
    vim.cmd.write()
    check(is({ "int a;" }), "clangd doesn't format C++ any more")
  end
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
