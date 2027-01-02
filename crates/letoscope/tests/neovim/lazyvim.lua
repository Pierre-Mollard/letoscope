-- What LazyVim does around the plugin: its keys come later, and noice.nvim removes the handler of the messages. The part of the keys needs
-- snacks.nvim: `SNACKS` gives its folder.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local function wait(done, message) check(vim.wait(5000, done, 5), message) end
local function key(name) return vim.fn.maparg(name, "n", false, true).desc end

local ok, wrong = pcall(function()
  vim.lsp.handlers["window/showMessage"] = nil
  local said = {}
  vim.notify = function(message, level, options) table.insert(said, { message, level, options and options.title }) end
  if vim.env.SNACKS then
    for name, title in pairs({ gd = "Goto Definition", gr = "References", ["<leader>ss"] = "LSP Symbols" }) do
      Snacks.keymap.set("n", name, "<nop>", { lsp = {}, desc = title })
      Snacks.keymap.set("n", name, "<nop>", { lsp = { method = "textDocument/definition" }, desc = title })
    end
  end
  vim.cmd.edit("option.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  -- snacks.nvim waits 100 ms.
  vim.wait(300)
  check(key("gd") == "Definition, with its conditions", "gd is " .. tostring(key("gd")))
  check(key("gr") == "Uses, with their conditions", "gr is " .. tostring(key("gr")))
  if vim.env.SNACKS then
    check(key("<leader>ss") == "Names of this file, with the macros", "ss is " .. tostring(key("<leader>ss")))
  else
    check(key("<leader>ss") == nil, "it takes a key for nothing")
  end

  -- Another server starts in the same file, such as clangd.
  local function nothing() end
  local other = function()
    return { request = function(method, _, done)
      vim.schedule(function() done(nil, method == "initialize" and { capabilities = { definitionProvider = true } } or nil) end)
      return true, 1
    end, notify = nothing, is_closing = function() return false end, terminate = nothing }
  end
  vim.lsp.start({ name = "other", cmd = other, root_dir = vim.fn.getcwd() })
  wait(function() return #vim.lsp.get_clients({ name = "other" }) == 1 end, "the other server doesn't start")
  vim.wait(300)
  check(key("gd") == "Definition, with its conditions", "with another server, gd is " .. tostring(key("gd")))

  require("letoscope").build("nowhere")
  wait(function() return #said > 0 end, "the message is lost")
  check(said[1][1]:find("nowhere", 1, true) and said[1][3] == "letoscope", vim.inspect(said))

  -- What a line needs is in a window at the cursor, and not in a message.
  said = {}
  vim.fn.cursor(2, 1)
  require("letoscope").needs()
  local window
  wait(function()
    window = vim.iter(vim.api.nvim_list_wins()):find(function(one) return vim.api.nvim_win_get_config(one).relative ~= "" end)
    return window ~= nil
  end, "the window is not there")
  local lines = vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(window), 0, -1, true)
  -- This project has no build file.
  local unknown = "nothing says how the file is compiled: configure the project, or give a compile_commands.json"
  check(vim.deep_equal(lines, { "this line needs CONFIG_FAST", unknown }), "the window says " .. vim.inspect(lines))
  check(#said == 0, "it is also in a message: " .. vim.inspect(said))
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
