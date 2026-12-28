-- letoscope in Neovim, in one line: require("letoscope").setup()
local M = {}

---@class letoscope.Options
local defaults = {
  -- The program, and its arguments. By default, `letoscope` of the PATH, or else the one that is built in this repository.
  cmd = nil,
  filetypes = { "c" },
  -- The keys of the C files. `false` for none of them, or `{ definition = "gd", uses = false }` to change some.
  keys = {
    definition = "gd",
    uses = "gr",
    declaration = "gD",
    -- The functions that a field can have.
    implementation = "gI",
    callers = "gC",
    header = "gH",
    rename = "<leader>cr",
    build = "<leader>cb",
    needs = "<leader>cw",
    macro = "<leader>ce",
    changes = "<leader>cg",
  },
  -- The names of the parameters, and the condition after a far `#endif`.
  hints = true,
  -- How many times each function is used, above it. `grx` on the line lists the uses.
  counts = true,
  -- Neovim proposes the names at each letter. Only without a plugin such as blink.cmp, that does it alone.
  completion = false,
  -- "clangd": the two work together, and each question goes to only one of them.
  beside = nil,
  -- For the server: the build to look at, the style without any .clang-format, the folder of the index, and `twins = false`.
  build = nil,
  style = nil,
  index = nil,
  twins = nil,
}

local titles = {
  definition = "Definition, with its conditions",
  uses = "Uses, with their conditions",
  declaration = "Declaration",
  implementation = "Functions that this field can have",
  callers = "Who calls this function",
  header = "Header or source file",
  rename = "Rename",
  build = "Look at one build",
  needs = "What this line needs to be compiled",
  macro = "Macro, step by step",
  changes = "What my changes touch",
}

-- The selected build of each client.
local builds = {}

---@return vim.lsp.Client?
function M.client(buffer)
  return vim.lsp.get_clients({ name = "letoscope", bufnr = buffer })[1]
end

--- Asks the server something about the place of the cursor. `done` gets the answer. The server says by itself why there is none.
function M.ask(method, params, done)
  local client = M.client(0)
  if not client then return vim.notify("letoscope is not there for this file", vim.log.levels.WARN) end
  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  client:request(method, vim.tbl_extend("force", place, params or {}), function(failed, answer)
    if failed then return vim.notify("letoscope: " .. failed.message, vim.log.levels.ERROR) end
    if answer ~= nil and answer ~= vim.NIL then done(answer, client) end
  end, 0)
end

local function command(name, arguments, done)
  local client = M.client()
  if not client then return vim.notify("letoscope is not started", vim.log.levels.WARN) end
  client:request("workspace/executeCommand", { command = name, arguments = arguments }, function(failed, answer)
    if failed then return vim.notify("letoscope: " .. failed.message, vim.log.levels.ERROR) end
    if done and answer ~= nil and answer ~= vim.NIL then done(answer) end
  end, 0)
end

for _, what in ipairs({ "definition", "declaration", "implementation" }) do
  M[what] = function() require("letoscope.places").show(what) end
end

function M.uses(options) require("letoscope.places").show("references", options) end

function M.callers() vim.lsp.buf.incoming_calls() end

function M.rename() vim.lsp.buf.rename() end

function M.macro() require("letoscope.macro").show() end

--- Looks at one build. Without a name, a list shows those that are on the disk. An empty one is for all of them.
function M.build(name) command("letoscope.selectBuild", name and { name } or {}) end

function M.needs()
  local client = M.client(0)
  if client then command("letoscope.needs", { vim.lsp.util.make_position_params(0, client.offset_encoding) }) end
end

function M.header()
  local client = M.client(0)
  if not client then return end
  client:request("textDocument/switchSourceHeader", vim.lsp.util.make_text_document_params(), function(_, uri)
    if uri and uri ~= vim.NIL then vim.cmd.edit(vim.fn.fnameescape(vim.uri_to_fname(uri))) end
  end, 0)
end

--- What the changes since the last commit touch, in a window. `gF` goes to a place.
function M.changes()
  command("letoscope.changes", {}, function(text)
    vim.cmd("botright new")
    local buffer = vim.api.nvim_get_current_buf()
    vim.api.nvim_buf_set_lines(buffer, 0, -1, true, vim.split(vim.trim(text), "\n"))
    vim.bo[buffer].buftype, vim.bo[buffer].bufhidden = "nofile", "wipe"
    vim.bo[buffer].filetype, vim.bo[buffer].modifiable = "markdown", false
    -- `src/a.c:12`, and not `src/a.c:12.`
    vim.bo[buffer].path = vim.fn.getcwd()
    vim.keymap.set("n", "q", "<cmd>close<cr>", { buffer = buffer, desc = "Close" })
    vim.api.nvim_win_set_height(0, math.min(vim.api.nvim_buf_line_count(buffer) + 1, 20))
  end)
end

--- For the status line: the selected build, or nothing when all of them are there.
function M.status()
  local client = M.client(0)
  local name = client and builds[client.id]
  return name and ("build: " .. name) or ""
end

local function default_command()
  if vim.fn.executable("letoscope") == 1 then return { "letoscope", "lsp" } end
  local here = vim.fs.dirname(vim.fs.abspath(debug.getinfo(1, "S").source:sub(2)))
  local built = vim.fs.normalize(here .. "/../../../../target/release/letoscope")
  return { vim.uv.fs_stat(built) and built or "letoscope", "lsp" }
end

local function root(buffer, on_dir)
  -- A submodule only has a file `.git`: it is read with the project around it.
  local file = vim.api.nvim_buf_get_name(buffer)
  local git = vim.fs.find(".git", { path = vim.fs.dirname(file), upward = true, type = "directory" })[1]
  -- A header of the system is in no project: the server that is already there answers for it.
  local client = M.client()
  on_dir(git and vim.fs.dirname(git) or vim.fs.root(buffer, ".git") or client and client.root_dir)
end

local function complete_each_letter(client, buffer)
  local provider = client.server_capabilities.completionProvider
  if not provider then return end
  if not vim.list_contains(provider.triggerCharacters, "a") then
    for letter in ("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_"):gmatch(".") do
      table.insert(provider.triggerCharacters, letter)
    end
  end
  vim.lsp.completion.enable(true, client.id, buffer, { autotrigger = true })
end

local function attach(client, buffer, options)
  for name, key in pairs(options.keys or {}) do
    if key and M[name] then
      -- `nowait`: Neovim has its own keys that start with `gr`.
      vim.keymap.set("n", key, function() M[name]() end, { buffer = buffer, nowait = true, desc = titles[name] })
    end
  end
  if options.hints and client:supports_method("textDocument/inlayHint") then
    vim.lsp.inlay_hint.enable(true, { bufnr = buffer })
  end
  -- Neovim 0.12 or later.
  if options.counts and vim.lsp.codelens.enable then vim.lsp.codelens.enable(true, { bufnr = buffer }) end
  if options.completion then complete_each_letter(client, buffer) end
end

-- What letoscope answers, clangd doesn't.
local function share_with_clangd(client)
  for _, name in ipairs({
    "definition", "declaration", "implementation", "references", "callHierarchy", "documentSymbol", "workspaceSymbol", "rename",
  }) do
    client.server_capabilities[name .. "Provider"] = false
  end
end

---@param given? letoscope.Options
function M.setup(given)
  given = given or {}
  local options = vim.tbl_deep_extend("force", defaults, given)
  if given.keys == false then options.keys = false end
  -- Without it, Neovim takes the headers for C++, and the server is not started for them.
  vim.g.c_syntax_for_h = 1
  vim.lsp.config("letoscope", {
    cmd = options.cmd or default_command(),
    filetypes = options.filetypes,
    root_dir = root,
    init_options = {
      plugin = true,
      beside = options.beside,
      build = options.build,
      style = options.style,
      index = options.index,
      twins = options.twins,
    },
    handlers = {
      ["letoscope/build"] = function(_, build, context)
        builds[context.client_id] = build.name ~= vim.NIL and build.name or nil
        vim.cmd.redrawstatus({ bang = true })
      end,
    },
    on_exit = function(_, _, id) builds[id] = nil end,
  })
  vim.lsp.commands["letoscope.uses"] = function(one)
    local place = one.arguments[1]
    vim.api.nvim_win_set_cursor(0, { place.line + 1, place.character })
    M.uses({ without_declarations = true })
  end
  local group = vim.api.nvim_create_augroup("letoscope", {})
  vim.api.nvim_create_autocmd("LspAttach", {
    group = group,
    callback = function(event)
      local client = vim.lsp.get_client_by_id(event.data.client_id)
      if not client then return end
      if client.name == "letoscope" then
        -- After the keys that the configuration of the user sets for each server, such as those of LazyVim.
        vim.schedule(function()
          if vim.api.nvim_buf_is_valid(event.buf) then attach(client, event.buf, options) end
        end)
      elseif options.beside == client.name and vim.bo[event.buf].filetype == "c" then
        share_with_clangd(client)
      end
    end,
  })
  vim.api.nvim_create_user_command("Letoscope", function(one)
    local name, argument = one.fargs[1], one.fargs[2]
    if name == "all-builds" then return M.build("") end
    if not titles[name] then return vim.notify("letoscope: " .. name .. " is not known", vim.log.levels.ERROR) end
    M[name](argument)
  end, {
    nargs = "+",
    desc = "The questions of letoscope",
    complete = function(start)
      local names = vim.list_extend(vim.tbl_keys(titles), { "all-builds" })
      table.sort(names)
      return vim.tbl_filter(function(name) return vim.startswith(name, start) end, names)
    end,
  })
  vim.lsp.enable("letoscope")
end

return M
