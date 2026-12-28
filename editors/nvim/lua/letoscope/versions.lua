-- Two versions of the same function side by side, with their differences.
local M = {}

local function about(one) return one.place .. (one.when and (", when " .. one.when) or "") end

--- Asks which version to show, among those that are not shown yet.
local function pick(answer, shown, done)
  local others = vim.tbl_filter(function(one) return not vim.list_contains(shown, one) end, answer.versions)
  if #others == 1 then return done(others[1]) end
  vim.ui.select(others, { prompt = "Compare " .. answer.name .. " with", format_item = about }, function(one)
    if one then done(one) end
  end)
end

local function show(answer, encoding)
  local left = answer.versions[(answer.current or 0) + 1]
  -- What each window shows.
  local shown = {}

  local put

  local function buffer_of(one)
    local buffer = vim.api.nvim_create_buf(false, true)
    vim.api.nvim_buf_set_lines(buffer, 0, -1, true, vim.split(one.text, "\n"))
    vim.bo[buffer].bufhidden, vim.bo[buffer].filetype, vim.bo[buffer].modifiable = "wipe", "c", false
    local function map(key, title, run) vim.keymap.set("n", key, run, { buffer = buffer, nowait = true, desc = title }) end
    map("q", "Close", function() vim.cmd.tabclose() end)
    map("<CR>", "Go to this line", function()
      local cursor = vim.api.nvim_win_get_cursor(0)
      local line = one.first_line + cursor[1]
      vim.cmd.tabclose()
      -- `CTRL-O` comes back.
      vim.lsp.util.show_document(one.location, encoding, { focus = true, reuse_win = true })
      vim.api.nvim_win_set_cursor(0, { line, cursor[2] })
    end)
    if #answer.versions > 2 then
      map("o", "Another version there", function()
        local window = vim.api.nvim_get_current_win()
        pick(answer, vim.tbl_values(shown), function(other) put(window, other) end)
      end)
    end
    return buffer
  end

  function put(window, one)
    vim.api.nvim_win_call(window, function() vim.cmd("diffoff") end)
    vim.api.nvim_win_set_buf(window, buffer_of(one))
    shown[window] = one
    local wo = vim.wo[window]
    -- A `%` is special there.
    local more = #answer.versions > 2 and (", o other of the %d"):format(#answer.versions) or ""
    wo.winbar = (" %s   (Enter goes there%s, q closes)"):format(about(one), more):gsub("%%", "%%%%")
    -- The numbers of the lines are the ones of the file.
    wo.statuscolumn = ("%%{v:virtnum ? '' : v:lnum + %d} "):format(one.first_line)
    -- All the code is there: the parts that are the same are not hidden.
    vim.api.nvim_win_call(window, function() vim.cmd("diffthis") end)
    wo.foldenable, wo.wrap = false, false
  end

  pick(answer, { left }, function(right)
    vim.cmd("tabnew")
    vim.bo.bufhidden = "wipe"
    local first = vim.api.nvim_get_current_win()
    vim.cmd("rightbelow vsplit")
    local second = vim.api.nvim_get_current_win()
    put(first, left)
    put(second, right)
    vim.api.nvim_set_current_win(first)
  end)
end

function M.show()
  require("letoscope").ask("letoscope/versions", nil, function(answer, client) show(answer, client.offset_encoding) end)
end

return M
