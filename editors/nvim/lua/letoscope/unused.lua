-- What nothing uses any more after a change: the user keeps the lines of what has to be deleted too.
local M = {}

function M.show(things, client, delete)
  vim.cmd("botright new")
  local window, buffer = vim.api.nvim_get_current_win(), vim.api.nvim_get_current_buf()
  local lines = {}
  for number, one in ipairs(things) do lines[number] = ("%d. %s `%s`  %s"):format(number, one.what, one.name, one.line) end
  vim.api.nvim_buf_set_lines(buffer, 0, -1, true, lines)
  vim.bo[buffer].buftype, vim.bo[buffer].bufhidden = "nofile", "wipe"
  vim.bo[buffer].filetype = "markdown"
  vim.bo[buffer].path = client.root_dir or vim.fn.getcwd()
  local function map(key, title, run) vim.keymap.set("n", key, run, { buffer = buffer, nowait = true, desc = title }) end
  map("<CR>", "Delete these ones", function()
    local left = {}
    for _, line in ipairs(vim.api.nvim_buf_get_lines(buffer, 0, -1, true)) do
      local one = things[tonumber(line:match("^(%d+)%. "))]
      if one then table.insert(left, { name = one.name, path = one.path }) end
    end
    vim.api.nvim_win_close(window, true)
    if #left > 0 then delete(left) end
  end)
  map("q", "Delete nothing", function() vim.api.nvim_win_close(window, true) end)
  vim.wo[window].winbar = " Nothing uses them any more.   dd: keep this one, Enter: delete the others, gF: look at it, q: delete nothing "
  vim.api.nvim_win_set_height(window, math.min(#lines + 2, math.floor(vim.o.lines * 0.6)))
end

return M
