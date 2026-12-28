-- What is shown around the code: the folding, the selection step by step, the hints, the colors and the macros.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

local ok, wrong = pcall(function()
  vim.cmd.edit("views.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  vim.wo.foldmethod = "expr"
  vim.wo.foldexpr = "v:lua.vim.lsp.foldexpr()"
  check(vim.wait(5000, function() return vim.fn.foldlevel(5) == 1 end, 5), "the function can't be folded")
  check(vim.fn.foldlevel(2) == 0, "too much can be folded")
  vim.cmd("normal! zR")
  vim.lsp.inlay_hint.enable(true)
  local function labels()
    return table.concat(vim.tbl_map(function(one) return one.inlay_hint.label end, vim.lsp.inlay_hint.get({ bufnr = 0 })), " ")
  end
  check(vim.wait(5000, function() return labels() == "first: second:" end, 5), "the hints are " .. labels())
  -- How many times each function is used, then its uses.
  local function counts()
    local found = vim.tbl_map(function(one) return one.lens.command and one.lens.command.title or "?" end, vim.lsp.codelens.get({ bufnr = 0 }))
    return table.concat(found, " ")
  end
  check(vim.wait(5000, function() vim.cmd("redraw!") return counts() == "0 uses" end, 20), "the counts are " .. counts())
  local function color()
    local found = vim.lsp.semantic_tokens.get_at_pos(0, 4, 15) or {}
    return found[1] and found[1].type
  end
  check(vim.wait(5000, function() return color() == "macro" end, 5), "the macro has no color")
  vim.fn.cursor(5, 22)
  vim.api.nvim_feedkeys("vanan", "mx", false)
  vim.wait(200)
  vim.cmd("normal! \27")
  local text = table.concat(vim.fn.getregion(vim.fn.getpos("'<"), vim.fn.getpos("'>")), "|")
  -- Neovim starts from what is larger than the letter that `v` selects.
  check(text == "TWICE(1)", "the selection is " .. text)
  vim.fn.cursor(5, 17)
  vim.lsp.buf.hover()
  local function window()
    for _, one in ipairs(vim.api.nvim_list_wins()) do
      if vim.api.nvim_win_get_config(one).relative ~= "" then
        return table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(one), 0, -1, true), "|")
      end
    end
    return ""
  end
  check(vim.wait(5000, function() return window():find("((1) * 2)", 1, true) ~= nil end, 5), "the window says " .. window())
  check(window():find("= 2", 1, true), "the value is not there")
  vim.cmd.edit("run.c")
  check(vim.wait(5000, function() vim.cmd("redraw!") return counts():find("^2 uses") ~= nil end, 20), "the counts of run.c are " .. counts())
  vim.api.nvim_win_set_cursor(0, { 6, 0 })
  vim.lsp.codelens.run()
  check(vim.wait(5000, function() return #vim.fn.getqflist() == 1 end, 5), "the uses are " .. vim.inspect(vim.fn.getqflist()))
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
