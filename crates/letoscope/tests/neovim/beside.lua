-- With clangd on the same files: each question has one answer, and nothing is there twice.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message .. ", at " .. vim.fn.bufname() .. ":" .. vim.fn.line("."), 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    is_ready = is_ready or client.name == "letoscope" and event.data.params.value.kind == "end"
  end,
})

-- As LazyVim does it.
vim.lsp.config("clangd", {
  cmd = { vim.env.CLANGD or "clangd" },
  filetypes = { "c" },
  root_dir = function(_, on_dir) on_dir(vim.fn.getcwd()) end,
  capabilities = { offsetEncoding = { "utf-16" } },
})
vim.lsp.enable("clangd")

-- The lines of the README.
vim.lsp.config("letoscope", { init_options = { beside = "clangd" } })
vim.api.nvim_create_autocmd("LspAttach", {
  callback = function(event)
    local client = vim.lsp.get_client_by_id(event.data.client_id)
    if client.name ~= "clangd" or vim.bo[event.buf].filetype ~= "c" then return end
    for _, name in ipairs({
      "definition", "declaration", "implementation", "references", "callHierarchy", "documentSymbol", "workspaceSymbol", "rename",
    }) do
      client.server_capabilities[name .. "Provider"] = false
    end
  end,
})

local function answers(method)
  local names = {}
  for _, client in ipairs(vim.lsp.get_clients({ bufnr = 0, method = method })) do
    table.insert(names, client.name)
  end
  table.sort(names)
  return table.concat(names, " ")
end

local ok, wrong = pcall(function()
  vim.cmd.edit("main.c")
  check(vim.wait(20000, function() return is_ready and answers("textDocument/hover") == "clangd letoscope" end, 5), "a server is missing")
  for method, names in pairs({
    ["textDocument/definition"] = "letoscope",
    ["textDocument/references"] = "letoscope",
    ["textDocument/rename"] = "letoscope",
    ["workspace/symbol"] = "letoscope",
    ["textDocument/completion"] = "clangd",
    ["textDocument/formatting"] = "clangd",
    ["textDocument/signatureHelp"] = "clangd",
  }) do
    check(answers(method) == names, method .. ": " .. answers(method))
  end
  for _, client in ipairs(vim.lsp.get_clients()) do
    check(client.offset_encoding == "utf-16", client.name .. " counts in " .. client.offset_encoding)
  end
  -- Jumps, without a list of the same place twice.
  vim.fn.cursor(8, 25)
  vim.api.nvim_feedkeys("gd", "mx", false)
  check(vim.wait(5000, function() return vim.fs.basename(vim.fn.bufname()) == "queue.c" end, 5), "gd doesn't lead to push")
  -- Since Neovim 0.13, a jump is also in the quickfix list.
  check(vim.fn.line(".") == 2 and #vim.fn.getqflist() <= 1, "gd doesn't jump")
  vim.cmd.edit("main.c")
  -- Both say something of a function with two versions, and only clangd of the others.
  local function shown(line, column)
    vim.fn.cursor(line, column)
    local found = {}
    for _, client in ipairs(vim.lsp.get_clients({ bufnr = 0 })) do
      local at = vim.lsp.util.make_position_params(0, client.offset_encoding)
      local answer
      vim.wait(10000, function()
        answer = client:request_sync("textDocument/hover", at, 5000, 0)
        return client.name ~= "clangd" or answer and answer.result
      end, 50)
      found[client.name] = answer and answer.result and answer.result.contents.value
    end
    return found
  end
  local run = shown(8, 18)
  check(run.clangd, "clangd says nothing")
  check(run.letoscope:find("`main.c:4`, when `defined(FAST)`", 1, true), run.letoscope)
  check(not run.letoscope:find("void run", 1, true), run.letoscope)
  local push = shown(8, 25)
  check(push.clangd and not push.letoscope, "both say the same of push")
  local said = vim.fn.execute("messages")
  check(not said:find("offset_encoding", 1, true), said)
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
