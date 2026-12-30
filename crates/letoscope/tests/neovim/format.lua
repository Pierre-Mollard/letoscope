-- Formats a file, then a selection, with the question of LSP.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message .. ": " .. table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, true), "|"), 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local function is(lines) return vim.deep_equal(vim.api.nvim_buf_get_lines(0, 0, -1, true), lines) end

local ok, wrong = pcall(function()
  local file = assert(io.open(".clang-format", "w"))
  file:write("IndentWidth: 4\nBreakBeforeBraces: Linux\n")
  file:close()
  file = assert(io.open("letoscope.toml", "w"))
  file:write("[format]\non_save = false\n")
  file:close()
  vim.cmd.edit("queue.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  vim.api.nvim_buf_set_lines(0, 0, -1, true, { "void push(int a) {", "  a=1 ;", "  a = 2 ;", "}" })
  vim.lsp.buf.format({ timeout_ms = 5000 })
  check(is({ "void push(int a)", "{", "    a = 1;", "    a = 2;", "}" }), "the file is not formatted")
  vim.api.nvim_buf_set_lines(0, 0, -1, true, { "void push(int a)", "{", "  a=1 ;", "  a = 2 ;", "}" })
  vim.lsp.buf.format({ timeout_ms = 5000, range = { start = { 4, 0 }, ["end"] = { 4, 3 } } })
  check(is({ "void push(int a)", "{", "  a=1 ;", "    a = 2;", "}" }), "the line is not formatted alone")
end)
os.remove(".clang-format")
os.remove("letoscope.toml")
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
