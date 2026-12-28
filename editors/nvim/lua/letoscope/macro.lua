-- What a macro becomes, step by step, in a window.
local M = {}

local function show(answer)
  local buffer = vim.api.nvim_create_buf(false, true)
  vim.bo[buffer].bufhidden, vim.bo[buffer].filetype = "wipe", "c"
  -- One place of the list for each definition, and the step that is shown.
  local number, step = 1, 1
  local window

  local function draw()
    local definition = answer.definitions[number]
    local now = definition.steps[step]
    local lines = vim.split(now.text, "\n")
    vim.bo[buffer].modifiable = true
    vim.api.nvim_buf_set_lines(buffer, 0, -1, true, lines)
    vim.bo[buffer].modifiable = false
    local when = definition.when and (", when " .. definition.when) or ""
    local title = (" %s: %d of %d, %s%s "):format(answer.name, step, #definition.steps, definition.place, when)
    local replaced = #now.replaced > 0 and ("replaced: " .. table.concat(now.replaced, ", ")) or "all that is left"
    local keys = "n next, p previous" .. (#answer.definitions > 1 and ", d other definition" or "") .. ", q close"
    local footer = (" %s   %s "):format(replaced, keys)
    local width = vim.fn.strdisplaywidth(title)
    for _, line in ipairs({ footer, unpack(lines) }) do width = math.max(width, vim.fn.strdisplaywidth(line)) end
    local size = { width = math.min(width, vim.o.columns - 4), height = math.min(#lines, math.floor(vim.o.lines / 2)) }
    local config = vim.tbl_extend("force", size, { title = title, footer = footer })
    if window then
      vim.api.nvim_win_set_config(window, config)
    else
      local place = { relative = "cursor", row = 1, col = 0, style = "minimal", border = "rounded" }
      window = vim.api.nvim_open_win(buffer, true, vim.tbl_extend("force", place, config))
      vim.wo[window].wrap = true
    end
  end

  local function go(by)
    local next_step = step + by
    if answer.definitions[number].steps[next_step] then
      step = next_step
      draw()
    end
  end

  local function map(keys, run)
    for _, key in ipairs(keys) do vim.keymap.set("n", key, run, { buffer = buffer, nowait = true }) end
  end
  map({ "n", "<Tab>", "<Right>" }, function() go(1) end)
  map({ "p", "<S-Tab>", "<Left>" }, function() go(-1) end)
  map({ "d" }, function()
    number, step = number % #answer.definitions + 1, 1
    draw()
  end)
  map({ "q", "<Esc>" }, function() vim.api.nvim_win_close(window, true) end)
  vim.api.nvim_create_autocmd("WinLeave", {
    buffer = buffer,
    once = true,
    callback = function()
      if vim.api.nvim_win_is_valid(window) then vim.api.nvim_win_close(window, true) end
    end,
  })
  draw()
end

function M.show() require("letoscope").ask("letoscope/macro", nil, show) end

return M
