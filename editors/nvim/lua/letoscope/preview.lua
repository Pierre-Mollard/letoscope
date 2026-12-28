-- A change of the code, before it is made: the lines before and after, in a window.
local M = {}

--- `next_step` gets what nothing uses any more, once the change is made.
function M.show(preview, client, next_step)
  vim.cmd("botright new")
  local window, buffer = vim.api.nvim_get_current_win(), vim.api.nvim_get_current_buf()
  local lines = vim.split(vim.trim(preview.text), "\n")
  vim.api.nvim_buf_set_lines(buffer, 0, -1, true, lines)
  vim.bo[buffer].buftype, vim.bo[buffer].bufhidden = "nofile", "wipe"
  vim.bo[buffer].filetype, vim.bo[buffer].modifiable = "diff", false
  -- `gF` goes to a place.
  vim.bo[buffer].path = client.root_dir or vim.fn.getcwd()
  local keys = {}
  local function map(key, title, run)
    vim.keymap.set("n", key, run, { buffer = buffer, nowait = true, desc = title })
    table.insert(keys, ("%s: %s"):format(key == "<CR>" and "Enter" or key, title))
  end
  local function change(edit)
    vim.api.nvim_win_close(window, true)
    vim.lsp.util.apply_workspace_edit(edit, client.offset_encoding)
    local files = vim.tbl_count(edit.changes or {})
    vim.notify(("letoscope: %d %s changed, not saved yet"):format(files, files == 1 and "file" or "files"))
    if next_step and #(preview.unused or {}) > 0 then next_step(preview.unused) end
  end
  if preview.hasSure then map("<CR>", "change them", function() change(preview.edit) end) end
  if preview.all then map("a", "also those that are not sure", function() change(preview.all) end) end
  map("q", "change nothing", function() vim.api.nvim_win_close(window, true) end)
  local bar = (" %s?   %s "):format(preview.title, table.concat(keys, ", "))
  vim.wo[window].winbar = bar:gsub("%%", "%%%%")
  vim.api.nvim_win_set_height(window, math.min(#lines + 2, math.floor(vim.o.lines * 0.6)))
end

return M
