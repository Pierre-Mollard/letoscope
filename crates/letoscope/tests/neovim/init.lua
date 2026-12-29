-- The configuration of Neovim for the tests. To try the server on a project, without any other plugin:
--   cargo build --release -p letoscope
--   nvim -u crates/letoscope/tests/neovim/init.lua ~/redis/src/server.c
-- `gd` goes to the definition, and `CTRL-O` comes back. `gr` lists the uses. `K` shows what a name is. `gH` goes from a `.c`
-- file to its header, and back. While you type, a list proposes the names: `CTRL-N` and `CTRL-P` choose, `CTRL-Y` accepts.

local here = vim.fs.dirname(vim.fs.abspath(debug.getinfo(1, "S").source:sub(2)))
local program = vim.env.LETOSCOPE or vim.fs.normalize(here .. "/../../../../target/release/letoscope")

-- Without it, Neovim takes the headers for C++, and the server is not started for them.
vim.g.c_syntax_for_h = 1
vim.o.hidden = true

vim.lsp.config("letoscope", {
  -- `--stay 0`: only for the tests, the server stops with the last editor.
  cmd = { program, "lsp", "--stay", "0" },
  filetypes = { "c" },
  root_dir = function(buffer, on_dir)
    -- A submodule only has a file `.git`: it is read with the project around it.
    local file = vim.api.nvim_buf_get_name(buffer)
    local git = vim.fs.find(".git", { path = vim.fs.dirname(file), upward = true, type = "directory" })[1]
    -- A header of the system is in no project: the server that is already there answers for it.
    local client = vim.lsp.get_clients({ name = "letoscope" })[1]
    on_dir(git and vim.fs.dirname(git) or vim.fs.root(buffer, ".git") or client and client.root_dir)
  end,
})
vim.lsp.enable("letoscope")
vim.keymap.set("n", "gd", vim.lsp.buf.definition)
-- `nowait`: Neovim has its own keys that start with `gr`.
vim.keymap.set("n", "gr", vim.lsp.buf.references, { nowait = true })
vim.keymap.set("n", "gD", vim.lsp.buf.declaration)
-- Who calls the function, then the search of a name in the project.
vim.keymap.set("n", "gC", vim.lsp.buf.incoming_calls)
vim.keymap.set("n", "gI", vim.lsp.buf.implementation)
vim.keymap.set("n", "<leader>cr", vim.lsp.buf.rename)
vim.keymap.set("n", "gS", vim.lsp.buf.workspace_symbol)
-- Looks at one build, among those that are found on the disk.
vim.keymap.set("n", "<leader>cb", function()
  vim.lsp.get_clients({ name = "letoscope" })[1]:exec_cmd({ command = "letoscope.selectBuild", title = "" })
end)
-- What the line needs to be compiled.
vim.keymap.set("n", "<leader>cw", function()
  local client = vim.lsp.get_clients({ name = "letoscope" })[1]
  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  client:exec_cmd({ command = "letoscope.needs", title = "", arguments = { place } })
end)
-- From a `.c` file to its header, and back. Neovim has nothing for it.
vim.keymap.set("n", "gH", function()
  local file = vim.lsp.util.make_text_document_params()
  vim.lsp.buf_request(0, "textDocument/switchSourceHeader", file, function(_, uri)
    if uri then vim.cmd.edit(vim.fn.fnameescape(vim.uri_to_fname(uri))) end
  end)
end)

-- In grey, the condition of an `#else` or an `#endif` that is far from its `#if`.
vim.lsp.inlay_hint.enable()

-- How many times each function is used, above it. `grx` on this line lists the uses.
vim.lsp.codelens.enable(true)
vim.lsp.commands["letoscope.uses"] = function(command)
  local place = command.arguments[1]
  vim.api.nvim_win_set_cursor(0, { place.line + 1, place.character })
  vim.lsp.buf.references({ includeDeclaration = false })
end

-- The other places of the name under the cursor light up, when it stops for a moment.
vim.o.updatetime = 300
vim.api.nvim_create_autocmd("CursorHold", {
  callback = function()
    if #vim.lsp.get_clients({ bufnr = 0, method = "textDocument/documentHighlight" }) > 0 then
      vim.lsp.buf.document_highlight()
    end
  end,
})
vim.api.nvim_create_autocmd({ "CursorMoved", "InsertEnter" }, { callback = function() vim.lsp.buf.clear_references() end })

-- Neovim only completes after `->` and what looks like it. This is for each letter; a plugin such as blink.cmp does it alone.
vim.o.completeopt = "menuone,noselect,popup,fuzzy"
vim.api.nvim_create_autocmd("LspAttach", {
  callback = function(event)
    local client = assert(vim.lsp.get_client_by_id(event.data.client_id))
    if not client.server_capabilities.completionProvider then return end
    local characters = client.server_capabilities.completionProvider.triggerCharacters
    if not vim.list_contains(characters, "a") then
      for letter in ("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_"):gmatch(".") do
        table.insert(characters, letter)
      end
    end
    vim.lsp.completion.enable(true, client.id, event.buf, { autotrigger = true })
  end,
})

-- The parameters of a function, after its parenthesis and after each comma. `CTRL-S` asks for them at any time.
vim.api.nvim_create_autocmd("TextChangedI", {
  callback = function()
    local before = vim.api.nvim_get_current_line():sub(1, vim.api.nvim_win_get_cursor(0)[2])
    if before:match("[(,]%s*$") and #vim.lsp.get_clients({ bufnr = 0 }) > 0 then
      vim.lsp.buf.signature_help({ silent = true, focusable = false })
    end
  end,
})

vim.o.statusline = "%f %m %= %{v:lua.vim.lsp.status()}"
vim.api.nvim_create_autocmd("LspProgress", { command = "redrawstatus" })
