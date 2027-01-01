-- The lists of places, with what LSP can't say of each one: its condition, and the function around it.
local M = {}

local titles = {
  definition = "Definitions",
  declaration = "Declarations",
  type = "Types",
  implementation = "Functions",
  references = "Uses",
  callers = "Calls",
}
local counted = {
  definition = "definition",
  declaration = "declaration",
  type = "type",
  implementation = "function",
  references = "use",
  callers = "call",
}

local ALWAYS = "always"

-- "condition" or "file": the last choice is kept until Neovim stops.
local grouping = "condition"

local function count(number, word) return ("%d %s%s"):format(number, word, number == 1 and "" or "s") end

--- `buffer_of` gives the buffer of a file that is open.
local function byte_column(place, encoding, buffer_of)
  local start = place.range.start
  if encoding == "utf-8" then return start.character end
  local buffer = buffer_of(place.uri)
  if not buffer then return start.character end
  local line = vim.api.nvim_buf_get_lines(buffer, start.line, start.line + 1, false)[1] or ""
  return vim.str_byteindex(line, encoding, start.character, false)
end

--- `defined(CONFIG_X) && !defined(B)` is shorter without `defined`.
local function short(condition) return (condition:gsub("defined%(([%w_]+)%)", "%1")) end

---@class letoscope.Row
---@field file string
---@field path string from the folder of the project
---@field line integer
---@field column integer in bytes, from 0
---@field when? string
---@field inside string the function around it, or what it is
---@field is_use boolean and not the declaration of what is asked
---@field code string

--- Keeps what a function gives for each text: there can be 300,000 places, in far fewer files.
local function remembered(find)
  local known = {}
  return function(text)
    local found = known[text]
    if found == nil then
      found = find(text)
      known[text] = found
    end
    return found
  end
end

---@return letoscope.Row[]
local function rows_of(places, client, what)
  local root = client.root_dir and vim.fs.normalize(client.root_dir) .. "/"
  local file_of = remembered(vim.uri_to_fname)
  local path_of = remembered(function(file) return root and vim.startswith(file, root) and file:sub(#root + 1) or file end)
  local short_of = remembered(short)
  local buffers = {}
  for _, buffer in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_loaded(buffer) then buffers[vim.api.nvim_buf_get_name(buffer)] = buffer end
  end
  local function buffer_of(uri) return buffers[file_of(uri)] end
  return vim.tbl_map(function(place)
    local file = file_of(place.uri)
    local inside = place.inside
    if place.kind and place.kind ~= "use" then
      -- Each function of a field has its name.
      inside = what == "implementation" and place.name or place.kind
    end
    if place.doubt then inside = ("%s (%s)"):format(inside or "", place.doubt) end
    return {
      file = file,
      path = path_of(file),
      line = place.range.start.line + 1,
      column = byte_column(place, client.offset_encoding, buffer_of),
      when = place.when and short_of(place.when),
      inside = inside or "",
      is_use = place.kind == nil or place.kind == "use",
      code = place.text,
    }
  end, places)
end

--- The folder that all of them have, when there are several.
local function common_folder(rows)
  if #rows < 2 then return "" end
  local folder = rows[1].path:match("^(.*/)") or ""
  for _, row in ipairs(rows) do
    if folder == "" then return "" end
    while row.path:sub(1, #folder) ~= folder do
      folder = folder:sub(1, -2):match("^(.*/)") or ""
    end
  end
  return folder ~= "/" and folder or ""
end

--- The rows in groups: the ones with a condition first, the largest first, then those that are always there. By file, in the order of the
--- answer. Without any condition, there is nothing to group.
local function groups_of(rows, by)
  local groups, known = {}, {}
  for _, row in ipairs(rows) do
    local name = by == "file" and row.path or row.when or ALWAYS
    if not known[name] then
      known[name] = { name = name, rows = {}, number = #groups + 1, is_last = by ~= "file" and not row.when }
      table.insert(groups, known[name])
    end
    table.insert(known[name].rows, row)
  end
  if by == "file" then return groups end
  if #groups == 1 and groups[1].is_last then return { { rows = rows } } end
  table.sort(groups, function(a, b)
    if a.is_last ~= b.is_last then return b.is_last end
    if #a.rows ~= #b.rows then return #a.rows > #b.rows end
    return a.number < b.number
  end)
  return groups
end

--- The columns that a text takes. Nearly all of them are simple.
local function width_of(text) return text:find("[^ -~]") and vim.api.nvim_strwidth(text) or #text end

local function widest(rows, most, text)
  local width = 0
  for _, row in ipairs(rows) do
    width = math.max(width, width_of(text(row)))
    if width >= most then return most end
  end
  return width
end

local function padded(text, width)
  local own = width_of(text)
  if own <= width then return text .. (" "):rep(width - own) end
  return vim.fn.strcharpart(text, 0, width - 1) .. "…"
end

--- The lines of the list, for snacks.nvim.
local function items_of(rows, by)
  local folder = common_folder(rows)
  local by_file = by == "file"
  local function place(row) return by_file and tostring(row.line) or ("%s:%d"):format(row.path:sub(#folder + 1), row.line) end
  local first = widest(rows, 48, place)
  -- `definition` on each line says nothing.
  local is_same = #rows > 1 and rows[1].inside:match("^%l+$") and vim.iter(rows):all(function(row) return not row.is_use and row.inside == rows[1].inside end)
  local second = is_same and 0 or widest(rows, 40, function(row) return row.inside end)
  local third = by_file and widest(rows, 40, function(row) return row.when or "" end) or 0
  -- Only for the lines that are on the screen.
  local function columns_of(row)
    local columns = { { padded(place(row), first), "SnacksPickerFile" } }
    if second > 0 then table.insert(columns, { padded(row.inside, second), "Function" }) end
    if third > 0 then table.insert(columns, { padded(row.when or "", third), "SnacksPickerComment" }) end
    return columns
  end
  local items = {}
  for _, group in ipairs(groups_of(rows, by)) do
    local header = group.name
      and { header = group.name, count = #group.rows, text = "", file = group.rows[1].file, pos = { group.rows[1].line, group.rows[1].column } }
    if header then table.insert(items, header) end
    for _, row in ipairs(group.rows) do
      table.insert(items, {
        file = row.file,
        pos = { row.line, row.column },
        line = row.code,
        row = row,
        parent = header or nil,
        indent = header and "   " or " ",
        columns_of = columns_of,
        -- What the user types is looked for in all of it.
        text = table.concat({ row.path, row.inside, row.when or ALWAYS, row.code }, " "),
      })
    end
  end
  return items, folder
end

local function format(item)
  if item.header then
    return {
      { " " .. item.header, "Title" },
      { col = 0, virt_text = { { tostring(item.count) .. " ", "Number" } }, virt_text_pos = "right_align", hl_mode = "combine" },
    }
  end
  local shown = { { item.indent } }
  for _, column in ipairs(item.columns_of(item.row)) do
    table.insert(shown, column)
    table.insert(shown, { "  " })
  end
  require("snacks").picker.highlight.format(item, item.line, shown, { lang = "c" })
  return shown
end

local function in_quickfix(title, rows)
  local items = vim.tbl_map(function(row)
    local said = {}
    if row.when then table.insert(said, row.when) end
    if row.is_use and row.inside ~= "" then table.insert(said, "in " .. row.inside) end
    return {
      filename = row.file,
      lnum = row.line,
      col = row.column + 1,
      text = #said > 0 and ("[%s] %s"):format(table.concat(said, ", "), row.code) or row.code,
    }
  end, rows)
  vim.fn.setqflist({}, " ", { title = title, items = items })
  vim.cmd("botright copen")
end

--- The list over the whole width, and the code below it. The list takes the lines that it needs, but the code always has some.
local function layout_for(number)
  local all = math.floor(vim.o.lines * 0.95)
  local code = math.max(math.floor(all * 0.3), math.min(math.floor(all * 0.6), all - number - 5))
  return {
    layout = {
      box = "vertical",
      width = 0.98,
      height = 0.95,
      border = "rounded",
      title = " {title} ",
      title_pos = "left",
      { win = "input", height = 1, border = "bottom" },
      { win = "list", border = "none" },
      { win = "preview", title = " {preview} ", height = code, border = "top" },
    },
  }
end

---@class letoscope.View
---@field rows? letoscope.Row[] nothing while the server is searching
---@field title string
---@field stop? fun()

---@param view letoscope.View
local function open(snacks, view)
  local last
  local number = view.rows and #view.rows + #groups_of(view.rows, grouping) or 0
  return snacks.picker.pick({
    source = "letoscope",
    title = view.title,
    finder = function() return view.rows and (items_of(view.rows, grouping)) or {} end,
    format = format,
    preview = "file",
    layout = layout_for(number),
    show_empty = true,
    -- The groups stay in order, whatever is typed.
    sort = { fields = { "idx" } },
    matcher = { keep_parents = true, sort_empty = false },
    jump = { tagstack = true, reuse_win = true },
    -- The line of a group is only a title.
    on_change = function(picker, item)
      local cursor = picker.list.cursor
      if item and item.header then
        local step = last and cursor < last and cursor > 1 and -1 or 1
        vim.schedule(function()
          if not picker.closed and picker:current() == item then picker.list:move(step) end
        end)
      else
        last = cursor
      end
    end,
    on_close = function()
      if view.stop then view.stop() end
    end,
    actions = {
      letoscope_group = function(picker)
        grouping = grouping == "file" and "condition" or "file"
        picker:find()
      end,
      letoscope_escape = function(picker)
        -- As the other lists of snacks.nvim do it, but it stops the search at once.
        if view.stop or vim.fn.mode() ~= "i" then return picker:close() end
        vim.cmd.stopinsert()
      end,
      letoscope_quickfix = function(picker)
        local rows = {}
        for item in picker:iter() do
          if item.row then table.insert(rows, item.row) end
        end
        picker:close()
        in_quickfix(view.title, rows)
      end,
    },
    win = {
      input = {
        keys = {
          ["<c-g>"] = { "letoscope_group", mode = { "i", "n" }, desc = "Group by condition, or by file" },
          ["<c-q>"] = { "letoscope_quickfix", mode = { "i", "n" }, desc = "Quickfix list" },
          ["<Esc>"] = { "letoscope_escape", mode = { "i", "n" } },
        },
      },
      list = { keys = { ["<c-g>"] = "letoscope_group", ["<c-q>"] = "letoscope_quickfix" } },
    },
  })
end

local function title_of(what, name, rows)
  local parts = { ("%s of %s"):format(titles[what], name) }
  if rows then
    local own = what == "references" and vim.tbl_filter(function(row) return row.is_use end, rows) or rows
    table.insert(parts, count(#own, counted[what]))
    local depend = #vim.tbl_filter(function(row) return row.when ~= nil end, rows)
    if depend > 0 then table.insert(parts, ("%d %s on the build"):format(depend, depend == 1 and "depends" or "depend")) end
    local folder = common_folder(rows)
    if folder ~= "" then table.insert(parts, "in " .. folder:sub(1, -2)) end
  end
  return table.concat(parts, " · ")
end

---@param options? { without_declarations: boolean }
function M.show(what, options)
  local letoscope = require("letoscope")
  local client = letoscope.client(0)
  if not client then return vim.notify("letoscope is not there for this file", vim.log.levels.WARN) end
  local name, from = vim.fn.expand("<cword>"), vim.fn.getpos(".")
  from[1] = vim.api.nvim_get_current_buf()
  local window = vim.api.nvim_get_current_win()
  local has_snacks, snacks = pcall(require, "snacks")
  has_snacks = has_snacks and snacks.picker ~= nil
  ---@type letoscope.View
  local view = { title = title_of(what, name) }
  local picker

  local sign = has_snacks
      and {
        show = function(text)
          view.title = title_of(what, name) .. " · " .. text
          if not picker then
            picker = open(snacks, view)
          else
            picker.title = view.title
            picker:update_titles()
          end
        end,
        close = function() view.stop = nil end,
      }
    or nil

  local function done(failed, places)
    -- The user has closed the list.
    if picker and picker.closed then return end
    places = places or {}
    if options and options.without_declarations then
      places = vim.tbl_filter(function(place) return place.kind == nil or place.kind == "use" end, places)
    end
    local is_jump = #places == 1 and what ~= "references" and what ~= "callers"
    if picker and (failed or #places == 0 or is_jump) then picker:close() end
    if failed then return vim.notify("letoscope: " .. failed.message, vim.log.levels.ERROR) end
    if #places == 0 then return end
    if is_jump then
      -- `CTRL-T` comes back.
      vim.fn.settagstack(window, { items = { { tagname = name, from = from } } }, "t")
      vim.lsp.util.show_document(places[1], client.offset_encoding, { focus = true, reuse_win = true })
      return
    end
    view.rows = rows_of(places, client, what)
    view.title = title_of(what, name, view.rows)
    if not has_snacks then return in_quickfix(view.title, view.rows) end
    if not picker then
      picker = open(snacks, view)
    else
      picker.title = view.title
      picker:set_layout(layout_for(#view.rows + #groups_of(view.rows, grouping)))
      picker:find()
    end
  end

  local place = vim.lsp.util.make_position_params(0, client.offset_encoding)
  local params = vim.tbl_extend("force", place, { what = what })
  local title = title_of(what, name)
  view.stop = require("letoscope.wait").request(client, "letoscope/places", params, 0, title, done, sign)
end

return M
