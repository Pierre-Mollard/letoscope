-- The lists of places, with what LSP can't say of each one: the condition, and the function around it.
local M = {}

local titles = {
  definition = "Definitions",
  declaration = "Declarations",
  implementation = "Functions of this field",
  references = "Uses",
}

local function byte_column(place, encoding)
  local start = place.range.start
  local buffer = vim.uri_to_bufnr(place.uri)
  if encoding == "utf-8" or not vim.api.nvim_buf_is_loaded(buffer) then return start.character end
  local line = vim.api.nvim_buf_get_lines(buffer, start.line, start.line + 1, false)[1] or ""
  return vim.str_byteindex(line, encoding, start.character, false)
end

--- What is shown before the code: `main(), when defined(FAST)`
local function about(place)
  local parts = {}
  if place.kind == "use" and place.inside then parts[1] = "in " .. place.inside end
  if place.kind == "declaration" then parts[1] = "declared" end
  if place.when then table.insert(parts, "when " .. place.when) end
  return table.concat(parts, ", ")
end

local function in_snacks(snacks, title, places, encoding)
  local items = {}
  for number, place in ipairs(places) do
    local file, said = vim.uri_to_fname(place.uri), about(place)
    items[number] = {
      file = file,
      pos = { place.range.start.line + 1, byte_column(place, encoding) },
      line = place.text,
      comment = said ~= "" and said or nil,
      -- What the user types is looked for in all of it.
      text = table.concat({ file, said, place.text }, " "),
    }
  end
  snacks.picker.pick({
    source = "letoscope",
    title = title,
    items = items,
    format = "file",
    preview = "file",
    confirm = "jump",
    jump = { tagstack = true, reuse_win = true },
  })
end

local function in_quickfix(title, places, encoding)
  local items = {}
  for number, place in ipairs(places) do
    local said = about(place)
    items[number] = {
      filename = vim.uri_to_fname(place.uri),
      lnum = place.range.start.line + 1,
      col = byte_column(place, encoding) + 1,
      text = said ~= "" and ("[%s] %s"):format(said, place.text) or place.text,
    }
  end
  vim.fn.setqflist({}, " ", { title = title, items = items })
  vim.cmd("botright copen")
end

---@param options? { without_declarations: boolean }
function M.show(what, options)
  local letoscope = require("letoscope")
  local name, from = vim.fn.expand("<cword>"), vim.fn.getpos(".")
  from[1] = vim.api.nvim_get_current_buf()
  local window = vim.api.nvim_get_current_win()
  letoscope.ask("letoscope/places", { what = what }, function(places, client)
    if options and options.without_declarations then
      places = vim.tbl_filter(function(place) return place.kind == nil or place.kind == "use" end, places)
    end
    if #places == 0 then return end
    if #places == 1 and what ~= "references" then
      -- `CTRL-T` comes back.
      vim.fn.settagstack(window, { items = { { tagname = name, from = from } } }, "t")
      vim.lsp.util.show_document(places[1], client.offset_encoding, { focus = true, reuse_win = true })
      return
    end
    local title = ("%s of %s"):format(titles[what], name)
    local has_snacks, snacks = pcall(require, "snacks")
    if has_snacks and snacks.picker then
      in_snacks(snacks, title, places, client.offset_encoding)
    else
      in_quickfix(title, places, client.offset_encoding)
    end
  end)
end

return M
