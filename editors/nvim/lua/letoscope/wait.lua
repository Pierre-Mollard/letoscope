-- Asks the server something, and shows that it is searching when the answer takes more than a moment.
local M = {}

local MOMENT = 200

-- How far the project is read, in percents, by client. Nothing once it is read.
local reading = {}
-- What waits for the end of the reading, by client.
local waiting = {}

local function text_of(client)
  local percentage = reading[client.id]
  return percentage and ("reading the project: %d %%"):format(percentage) or "searching..."
end

local function follow(event)
  local client = vim.lsp.get_client_by_id(event.data.client_id)
  local value = event.data.params.value
  if not client or client.name ~= "letoscope" or type(value) ~= "table" then return end
  if value.kind == "begin" and value.title == "reading the project" then
    reading[client.id] = 0
  elseif reading[client.id] and value.kind == "report" then
    reading[client.id] = value.percentage or reading[client.id]
  elseif value.kind == "end" then
    reading[client.id] = nil
  end
  for _, one in ipairs(waiting[client.id] or {}) do one.look() end
end

function M.setup(group) vim.api.nvim_create_autocmd("LspProgress", { group = group, callback = follow }) end

--- Whether a message only says what is already on the screen.
function M.is_known(message) return next(waiting) ~= nil and vim.startswith(message, "still reading the project") end

-- A small message, that stays until the answer.
local function note(title)
  local snacks = rawget(_G, "Snacks")
  local notifier = snacks and snacks.config and snacks.config.notifier and snacks.config.notifier.enabled and snacks.notifier
  local is_shown = false
  return {
    show = function(text)
      is_shown = true
      if notifier then
        notifier.notify(text, "info", { id = "letoscope.searching", title = title, timeout = false })
      else
        vim.api.nvim_echo({ { ("%s: %s"):format(title, text) } }, false, {})
        vim.cmd.redraw()
      end
    end,
    close = function()
      if not is_shown then return end
      if notifier then
        notifier.hide("letoscope.searching")
      else
        vim.api.nvim_echo({ { "" } }, false, {})
      end
    end,
  }
end

---@class letoscope.Sign
---@field show fun(text: string) called when it takes time, and each time that the text changes
---@field close fun() called with the answer

--- `done` gets the error and the answer. Gives a function that stops the question.
---@param sign? letoscope.Sign Without it, a small message.
function M.request(client, method, params, buffer, title, done, sign)
  sign = sign or note(title)
  -- With 0, Neovim doesn't send what was just typed before the question.
  if buffer == 0 then buffer = vim.api.nvim_get_current_buf() end
  local is_over, is_slow, is_late, id, last = false, false, false, nil, nil
  local one = {}
  local send

  local function leave()
    is_over = true
    local list = vim.tbl_filter(function(other) return other ~= one end, waiting[client.id] or {})
    waiting[client.id] = #list > 0 and list or nil
    sign.close()
  end

  function one.look()
    if is_over then return end
    local text = text_of(client)
    if is_slow and text ~= last then
      last = text
      vim.schedule(function()
        if not is_over then sign.show(text) end
      end)
    end
    -- The server had no answer before the end of the reading.
    if is_late and not reading[client.id] then
      is_late = false
      vim.schedule(function()
        if not is_over then send() end
      end)
    end
  end

  function send()
    local _, number = client:request(method, params, function(failed, answer)
      if is_over then return end
      local is_empty = answer == nil or answer == vim.NIL
      if not failed and is_empty and reading[client.id] then
        is_late = true
        return
      end
      leave()
      done(failed, not is_empty and answer or nil)
    end, buffer)
    id = number
  end

  waiting[client.id] = waiting[client.id] or {}
  table.insert(waiting[client.id], one)
  vim.defer_fn(function()
    is_slow = true
    one.look()
  end, MOMENT)
  send()
  return function()
    if is_over then return end
    leave()
    if id then client:cancel_request(id) end
  end
end

return M
