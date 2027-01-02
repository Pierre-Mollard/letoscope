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
    type = "gy",
    -- The functions that a field can have.
    implementation = "gI",
    callers = "gC",
    header = "gH",
    rename = "<leader>cr",
    build = "<leader>cb",
    needs = "<leader>cw",
    macro = "<leader>ce",
    versions = "<leader>cv",
    paths = "<leader>cp",
    targets = "<leader>ct",
    -- The file, or the selected lines.
    format = "<leader>cf",
    -- Only with snacks.nvim: LazyVim hides the macros and the variables there.
    search = "<leader>sS",
    symbols = "<leader>ss",
  },
  -- The names of the parameters, and the condition after a far `#endif`.
  hints = true,
  -- How many times each function is used, above it. `grx` on the line lists the uses.
  counts = true,
  -- Neovim proposes the names at each letter. Only without a plugin such as blink.cmp, that does it alone.
  completion = false,
  -- "clangd": the two work together, and each question goes to only one of them.
  beside = nil,
  -- For the server: the build to look at, and the folder of the index.
  build = nil,
  index = nil,
  -- The longest time of each search of the errors in a file, in seconds: 10 without it, 0 for no limit.
  error_limit = nil,
}

local titles = {
  definition = "Definition, with its conditions",
  uses = "Uses, with their conditions",
  declaration = "Declaration",
  type = "Definition of its type",
  implementation = "Functions that this field can have",
  callers = "Who calls this function",
  header = "Header or source file",
  rename = "Rename",
  build = "Look at one build",
  needs = "What this line needs to be compiled",
  macro = "Macro, step by step",
  versions = "Versions side by side",
  paths = "How the program arrives here",
  targets = "Everything that the project can build",
  format = "Format the file, or the selected lines",
  search = "Names of the project, with the macros",
  symbols = "Names of this file, with the macros",
}

-- The selected build of each client.
local builds = {}
-- The clients whose project is formatted when a file is saved.
local on_save = {}

---@return vim.lsp.Client?
function M.client(buffer)
  return vim.lsp.get_clients({ name = "letoscope", bufnr = buffer })[1]
end

--- Asks the server something about the place of the cursor. `done` gets the answer. The server says by itself why there is none.
function M.ask(method, params, done)
  local client = M.client(0)
  if not client then return vim.notify("letoscope is not there for this file", vim.log.levels.WARN) end
  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  require("letoscope.wait").request(client, method, vim.tbl_extend("force", place, params or {}), 0, "letoscope", function(failed, answer)
    if failed then return vim.notify("letoscope: " .. failed.message, vim.log.levels.ERROR) end
    if answer ~= nil then done(answer, client) end
  end)
end

local function command(name, arguments, done)
  local client = M.client()
  if not client then return vim.notify("letoscope is not started", vim.log.levels.WARN) end
  -- Neovim waits a little before it sends the changes of the files. A notification sends all of them.
  client:notify("$/setTrace", { value = "off" })
  require("letoscope.wait").request(client, "workspace/executeCommand", { command = name, arguments = arguments }, 0, "letoscope", function(failed, answer)
    if failed then return vim.notify("letoscope: " .. failed.message, vim.log.levels.ERROR) end
    if done and answer ~= nil then done(answer) end
  end)
end

for _, what in ipairs({ "definition", "declaration", "type", "implementation" }) do
  M[what] = function() require("letoscope.places").show(what) end
end

function M.uses(options) require("letoscope.places").show("references", options) end

function M.callers() require("letoscope.places").show("callers") end

function M.rename() vim.lsp.buf.rename() end

--- The names of the project that contain what is typed: all of them, with the macros and the variables.
function M.search() require("letoscope.symbols").search() end

--- The names of the file.
function M.symbols() require("letoscope.symbols").file() end

function M.macro() require("letoscope.macro").show() end

--- The versions of the function, the macro or the type under the cursor, side by side.
function M.versions() require("letoscope.versions").show() end

--- Looks at one build. Without a name, a list shows those that are on the disk. An empty one is for all of them.
function M.build(name) command("letoscope.selectBuild", name and { name } or {}) end

-- In a small window at the cursor. It goes away when the cursor moves, or with `q` once it is entered with a second `<leader>cw`.
function M.needs()
  local client = M.client(0)
  if not client then return end
  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  command("letoscope.needs", { place }, function(text)
    -- One line for each thing that is said.
    local lines = vim.split(text, ". ", { plain = true })
    local options = { border = "rounded", title = " compiled when ", focus_id = "letoscope.needs", wrap = true, max_width = 100 }
    vim.lsp.util.open_floating_preview(lines, "", options)
  end)
end

--- Formats the file, or the selected lines, even in a project without any settings.
function M.format()
  local buffer = vim.api.nvim_get_current_buf()
  local client = M.client(buffer)
  if not client then return vim.notify("letoscope is not there for this file", vim.log.levels.WARN) end
  local params = vim.lsp.util.make_text_document_params(buffer)
  local asked = { textDocument = params }
  if vim.api.nvim_get_mode().mode:match("^[vV\22]") then
    local first, last = vim.fn.line("v"), vim.fn.line(".")
    if first > last then first, last = last, first end
    -- The server takes the whole lines.
    asked.range = { start = { line = first - 1, character = 0 }, ["end"] = { line = last - 1, character = 0 } }
    vim.cmd.normal({ vim.keycode("<Esc>"), bang = true })
  end
  local tick = vim.api.nvim_buf_get_changedtick(buffer)
  require("letoscope.wait").request(client, "letoscope/format", asked, buffer, "letoscope", function(failed, edits)
    if failed then return vim.notify("letoscope: " .. failed.message, vim.log.levels.ERROR) end
    if not edits or not vim.api.nvim_buf_is_valid(buffer) then return end
    if vim.api.nvim_buf_get_changedtick(buffer) ~= tick then
      return vim.notify("letoscope: not formatted, the text has changed since then", vim.log.levels.WARN)
    end
    vim.lsp.util.apply_text_edits(edits, buffer, client.offset_encoding)
  end)
end

-- The longest time that a file waits before it is saved.
local MOST = 2000

local function format_before_save(buffer)
  local client = M.client(buffer)
  if not client or not on_save[client.id] then return end
  local asked = { textDocument = vim.lsp.util.make_text_document_params(buffer), isSave = true }
  local answer, late = client:request_sync("letoscope/format", asked, MOST, buffer)
  local failed = late or answer and answer.err and answer.err.message
  if failed then return vim.notify("letoscope: saved without formatting: " .. failed, vim.log.levels.WARN) end
  local edits = answer and answer.result
  if edits and edits ~= vim.NIL then vim.lsp.util.apply_text_edits(edits, buffer, client.offset_encoding) end
end

function M.header()
  local client = M.client(0)
  if not client then return end
  client:request("textDocument/switchSourceHeader", vim.lsp.util.make_text_document_params(), function(_, uri)
    if uri and uri ~= vim.NIL then vim.cmd.edit(vim.fn.fnameescape(vim.uri_to_fname(uri))) end
  end, vim.api.nvim_get_current_buf())
end

-- With more lines, the plugins that draw markdown stop Neovim for minutes.
local MOST_MARKDOWN = 1000

-- What stands out in a text that isn't markdown. Neovim only looks at the lines on the screen.
local marks = {
  { "Title", [[^## .*$]] },
  { "Directory", [[\S\+:\d\+$]] },
  { "Conditional", [[^    when ]] },
  { "Comment", [[^    \%(needs\|made of\|and\) ]] },
}

-- A text of the server, in a window. `gF` goes to a place.
local function show_text(text, client, is_markdown)
  vim.cmd("botright new")
  local buffer = vim.api.nvim_get_current_buf()
  vim.api.nvim_buf_set_lines(buffer, 0, -1, true, vim.split(vim.trim(text), "\n"))
  vim.bo[buffer].buftype, vim.bo[buffer].bufhidden = "nofile", "wipe"
  is_markdown = is_markdown ~= false and vim.api.nvim_buf_line_count(buffer) <= MOST_MARKDOWN
  vim.bo[buffer].filetype, vim.bo[buffer].modifiable = is_markdown and "markdown" or "letoscope", false
  for number, mark in ipairs(is_markdown and {} or marks) do
    local name = "letoscopeMark" .. number
    vim.cmd(("syntax match %s /%s/ | highlight default link %s %s"):format(name, mark[2], name, mark[1]))
  end
  -- The paths start from the folder of the project.
  vim.bo[buffer].path = client and client.root_dir or vim.fn.getcwd()
  vim.keymap.set("n", "q", "<cmd>close<cr>", { buffer = buffer, desc = "Close" })
  vim.api.nvim_win_set_height(0, math.min(vim.api.nvim_buf_line_count(buffer) + 1, 20))
end

--- The programs, the libraries, the generated files, and the names such as `clean`.
function M.targets() command("letoscope.targets", {}, function(text) show_text(text, M.client(), false) end) end

--- The calls from the start of the program to the function under the cursor.
function M.paths()
  local client = M.client(0)
  if not client then return end
  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  command("letoscope.paths", { place }, function(text) show_text(text, client) end)
end

--- For the status line: the selected build, or nothing when all of them are there.
function M.status()
  local client = M.client(0)
  local name = client and builds[client.id]
  return name and ("build: " .. name) or ""
end

-- The value of each new parameter, one after the other. `done` gets all of them, or nothing when the user gives up.
local function ask_values(added, values, done)
  local one = added[#values + 1]
  if not one then return done(values) end
  local prompt = ("Value of `%s` in the calls: "):format(one.text)
  vim.ui.input({ prompt = prompt, default = one.default }, function(value)
    if not value or vim.trim(value) == "" then return end
    table.insert(values, value)
    ask_values(added, values, done)
  end)
end

-- Shows a change, then what nothing uses any more after it, until nothing is left.
local remove
function remove(name, argument)
  command(name, { argument }, function(preview)
    local client = M.client()
    require("letoscope.preview").show(preview, client, function(things)
      require("letoscope.unused").show(things, client, function(left) remove("letoscope.delete", { things = left }) end)
    end)
  end)
end

-- Asks the file where a function goes, then shows the change.
local function move(asked, name, files)
  local client = M.client(0)
  if not client then return end
  local root = client.root_dir or vim.fn.getcwd()
  -- `<Tab>` completes the paths of the project.
  _G.letoscope_files = function(start)
    local found = vim.tbl_filter(function(file) return vim.startswith(file, start) end, files or {})
    for _, path in ipairs(vim.fn.glob(vim.fs.joinpath(root, start) .. "*", false, true)) do
      local file = path:sub(#root + 2)
      local is_folder = vim.fn.isdirectory(path) == 1
      if is_folder or file:match("%.[ch]$") then table.insert(found, file .. (is_folder and "/" or "")) end
    end
    return vim.fn.uniq(vim.fn.sort(found))
  end
  local options = { prompt = ("Move `%s` to: "):format(name), default = (files or {})[1], completion = "customlist,v:lua.letoscope_files" }
  vim.ui.input(options, function(file)
    if not file or vim.trim(file) == "" then return end
    command("letoscope.move", { vim.tbl_extend("force", asked, { to = file, files = {} }) }, function(preview)
      require("letoscope.preview").show(preview, client)
    end)
  end)
end

--- An option that is always on, or always off, goes away from the whole project: `:Letoscope settle CONFIG_SMP on`.
function M.settle(name, value)
  if not name or value ~= "on" and value ~= "off" then
    return vim.notify("letoscope: the name of an option, then on or off", vim.log.levels.ERROR)
  end
  remove("letoscope.settle", { name = name, isOn = value == "on" })
end

local function default_command()
  if vim.fn.executable("letoscope") == 1 then return { "letoscope", "lsp" } end
  local here = vim.fs.dirname(vim.fs.abspath(debug.getinfo(1, "S").source:sub(2)))
  local built = vim.fs.normalize(here .. "/../../../../target/release/letoscope")
  return { vim.uv.fs_stat(built) and built or "letoscope", "lsp" }
end

-- What the folder of a project has, when nothing else says where it is.
local BUILD_FILES = { "Makefile", "makefile", "GNUmakefile", "Kbuild", "CMakeLists.txt", "meson.build", "configure.ac", "configure" }

--- The folder of the project of a file, without git: an archive has no `.git`.
local function root_without_git(file)
  local home = vim.fs.normalize(vim.uv.os_homedir() or "/")
  -- Neither the folder of the user nor what is around it is a project: all of it would be read.
  local function can_be(folder) return folder ~= "/" and not vim.startswith(home .. "/", folder .. "/") end
  local around = vim.iter(vim.fs.parents(file)):filter(can_be):totable()
  for _, folder in ipairs(around) do
    if vim.uv.fs_stat(folder .. "/letoscope.toml") then return folder end
  end
  -- The highest one: each folder of Linux has its `Makefile`.
  for index = #around, 1, -1 do
    for _, name in ipairs(BUILD_FILES) do
      if vim.uv.fs_stat(around[index] .. "/" .. name) then return around[index] end
    end
  end
  local here = vim.fs.normalize(vim.fn.getcwd())
  return vim.list_contains(around, here) and here or nil
end

local function root(buffer, on_dir)
  local file = vim.fs.normalize(vim.api.nvim_buf_get_name(buffer))
  -- A submodule only has a file `.git`: it is read with the project around it.
  local git = vim.fs.find(".git", { path = vim.fs.dirname(file), upward = true, type = "directory" })[1]
  local folder = git and vim.fs.dirname(git) or vim.fs.root(buffer, ".git")
  -- A header of the system is in no project: the server that is already there answers for it.
  if not folder and not vim.startswith(file, "/usr/") then folder = root_without_git(file) end
  local client = M.client()
  on_dir(folder or client and client.root_dir)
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

local function snacks()
  local found = rawget(_G, "Snacks")
  return found and found.did_setup ~= false and found or nil
end

-- The small windows of snacks.nvim and noice.nvim cut the long lines.
local function folded(message)
  local width = 60
  if not snacks() or #message <= width then return message end
  local lines, line = {}, ""
  for word in message:gmatch("%S+") do
    if line ~= "" and #line + #word >= width then
      table.insert(lines, line)
      line = word
    else
      line = line == "" and word or line .. " " .. word
    end
  end
  table.insert(lines, line)
  return table.concat(lines, "\n")
end

-- LazyVim gives its keys to snacks.nvim, that sets them again each time that a server starts in a file, a little later. For the same key, the
-- last one that was given wins: so ours are given again too.
local function set_keys(buffer, options)
  local lazy = snacks()
  for name, key in pairs(options.keys or {}) do
    local is_there = M[name] and (lazy or name ~= "search" and name ~= "symbols")
    if key and is_there then
      local run = function() M[name]() end
      -- `nowait`: Neovim has its own keys that start with `gr`.
      local mode = name == "format" and { "n", "x" } or "n"
      vim.keymap.set(mode, key, run, { buffer = buffer, nowait = true, desc = titles[name] })
      if lazy and lazy.keymap then
        lazy.keymap.set(mode, key, run, { lsp = { name = "letoscope" }, nowait = true, desc = titles[name] })
      end
    end
  end
end

-- The values of the enum are proposed after `case `: a space opens no list by itself.
local function propose_cases(buffer, options)
  vim.api.nvim_create_autocmd("InsertCharPre", {
    group = vim.api.nvim_create_augroup("letoscope.case" .. buffer, {}),
    buffer = buffer,
    callback = function()
      if vim.v.char ~= " " then return end
      vim.schedule(function()
        local before = vim.api.nvim_get_current_line():sub(1, vim.api.nvim_win_get_cursor(0)[2])
        if not before:match("%f[%w_]case $") or vim.api.nvim_get_mode().mode:sub(1, 1) ~= "i" then return end
        local blink = package.loaded["blink.cmp"]
        if blink then
          blink.show()
        elseif options.completion then
          vim.lsp.completion.get()
        end
      end)
    end,
  })
end

local function attach(client, buffer, options)
  propose_cases(buffer, options)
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
    "definition", "declaration", "typeDefinition", "implementation", "references", "callHierarchy", "documentSymbol", "workspaceSymbol", "rename",
  }) do
    client.server_capabilities[name .. "Provider"] = false
  end
end

-- clangd has the same abilities for all its files: this is only for the C ones. It would format them in the style of LLVM.
local function keep_c_from_clangd(client, options)
  if client.letoscope_is_kept then return end
  client.letoscope_is_kept = true
  local supports = client.supports_method
  -- `client:supports_method(...)`, or the older `client.supports_method(...)`.
  client.supports_method = function(first, ...)
    local method, buffer = first, (...)
    if type(first) == "table" then
      method, buffer = ...
    end
    if type(buffer) == "table" then buffer = buffer.bufnr end
    if buffer == 0 then buffer = vim.api.nvim_get_current_buf() end
    local is_format = method == "textDocument/formatting" or method == "textDocument/rangeFormatting"
    if is_format and buffer and vim.api.nvim_buf_is_valid(buffer) and vim.list_contains(options.filetypes, vim.bo[buffer].filetype) then
      return false
    end
    return supports(first, ...)
  end
end

-- LazyVim formats each file that is saved, with any server. Only `letoscope.toml` decides it for these ones.
local function stop_lazyvim(buffer, options)
  if vim.list_contains(options.filetypes, vim.bo[buffer].filetype) and vim.b[buffer].autoformat == nil then
    vim.b[buffer].autoformat = false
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
      index = options.index,
      error_limit = options.error_limit,
    },
    handlers = {
      -- The server says there that it isn't sure, or why there is no answer. A plugin can remove the one of Neovim: noice.nvim does it.
      ["window/showMessage"] = function(_, said)
        if require("letoscope.wait").is_known(said.message) then return end
        local levels = { vim.log.levels.ERROR, vim.log.levels.WARN }
        vim.notify(folded(said.message), levels[said.type] or vim.log.levels.INFO, { title = "letoscope" })
      end,
      ["letoscope/build"] = function(_, build, context)
        builds[context.client_id] = build.name ~= vim.NIL and build.name or nil
        vim.cmd.redrawstatus({ bang = true })
      end,
      ["letoscope/formatOnSave"] = function(_, said, context) on_save[context.client_id] = said.isOn end,
    },
    on_exit = function(_, _, id)
      builds[id], on_save[id] = nil, nil
    end,
  })
  vim.lsp.commands["letoscope.uses"] = function(one)
    local place = one.arguments[1]
    vim.api.nvim_win_set_cursor(0, { place.line + 1, place.character })
    M.uses({ without_declarations = true })
  end
  vim.lsp.commands["letoscope.parameters"] = function(one)
    local asked = one.arguments[1]
    ask_values(asked.added or {}, {}, function(values)
      asked.values = values
      command("letoscope.parameters", { asked }, function(preview)
        require("letoscope.preview").show(preview, M.client())
      end)
    end)
  end
  vim.lsp.commands["letoscope.move"] = function(one)
    local asked = one.arguments[1]
    move(asked, asked.name, asked.files)
  end
  vim.lsp.commands["letoscope.settle"] = function(one) remove("letoscope.settle", one.arguments[1]) end
  -- After an extraction: the cursor goes on the new name, to give it a better one.
  vim.lsp.commands["letoscope.name"] = function(one)
    local place = one.arguments[1]
    local window = vim.fn.bufwinid(vim.uri_to_bufnr(place.textDocument.uri))
    if window == -1 then return end
    vim.api.nvim_set_current_win(window)
    -- The old selection is still there.
    vim.cmd.normal({ vim.keycode("<Esc>"), bang = true })
    vim.api.nvim_win_set_cursor(window, { place.position.line + 1, place.position.character })
    M.rename()
  end
  local group = vim.api.nvim_create_augroup("letoscope", {})
  require("letoscope.wait").setup(group)
  vim.api.nvim_create_autocmd("FileType", {
    group = group,
    pattern = options.filetypes,
    callback = function(event) stop_lazyvim(event.buf, options) end,
  })
  for _, buffer in ipairs(vim.api.nvim_list_bufs()) do stop_lazyvim(buffer, options) end
  vim.api.nvim_create_autocmd("BufWritePre", { group = group, callback = function(event) format_before_save(event.buf) end })
  vim.api.nvim_create_autocmd("LspAttach", {
    group = group,
    callback = function(event)
      local client = vim.lsp.get_client_by_id(event.data.client_id)
      if not client then return end
      -- After the keys that the configuration of the user sets for each server.
      vim.schedule(function()
        if vim.api.nvim_buf_is_valid(event.buf) and M.client(event.buf) then set_keys(event.buf, options) end
      end)
      if client.name == "letoscope" then
        vim.schedule(function()
          if vim.api.nvim_buf_is_valid(event.buf) then attach(client, event.buf, options) end
        end)
      elseif options.beside == client.name and vim.bo[event.buf].filetype == "c" then
        share_with_clangd(client)
        keep_c_from_clangd(client, options)
      end
    end,
  })
  vim.api.nvim_create_user_command("Letoscope", function(one)
    local name, argument = one.fargs[1], one.fargs[2]
    if name == "all-builds" then return M.build("") end
    if name == "settle" then return M.settle(argument, one.fargs[3]) end
    if not titles[name] then return vim.notify("letoscope: " .. name .. " is not known", vim.log.levels.ERROR) end
    M[name](argument)
  end, {
    nargs = "+",
    desc = "The questions of letoscope",
    complete = function(start)
      local names = vim.list_extend(vim.tbl_keys(titles), { "all-builds", "settle" })
      table.sort(names)
      return vim.tbl_filter(function(name) return vim.startswith(name, start) end, names)
    end,
  })
  vim.lsp.enable("letoscope")
end

return M
