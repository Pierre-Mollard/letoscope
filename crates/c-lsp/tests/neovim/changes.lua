-- Adds, moves and removes files as a person does, and stops Neovim with an error when `gd` or `gr` doesn't follow.
vim.o.swapfile = false
vim.o.autoread = true

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

-- Presses keys on a word of a file, again and again until the answer is there.
local function press(keys, file, word, is_done, message)
  local function try()
    vim.cmd("silent! cclose")
    vim.fn.setqflist({})
    vim.cmd.edit(file)
    -- Neovim gives a file to the server a moment after it is opened.
    vim.wait(5000, function() return #vim.lsp.get_clients({ bufnr = 0 }) == 1 end, 5)
    vim.fn.search("\\<" .. word .. "\\>", "bw")
    vim.api.nvim_feedkeys(keys, "mx", false)
    return vim.wait(500, is_done, 5)
  end
  if not vim.wait(20000, try, 100) then
    error(message .. ", but " .. vim.fn.bufname() .. ":" .. vim.fn.line("."), 2)
  end
end

local function gd(file, word, to, line)
  local there = function() return vim.fn.fnamemodify(vim.fn.bufname(), ":.") == to and vim.fn.line(".") == line end
  press("gd", file, word, there, "gd on " .. word .. " has to lead to " .. to .. ":" .. line)
end

local function git(...) assert(vim.system({ "git", ... }):wait().code == 0) end
local function commit()
  git("add", "--all")
  git("-c", "user.name=a", "-c", "user.email=a@example.com", "commit", "--quiet", "--message", "a")
end

local ok, wrong = pcall(function()
  vim.cmd.edit("main.c")
  assert(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  commit()
  git("checkout", "--quiet", "-b", "other")
  -- A new file, written in the editor: git doesn't know it yet.
  vim.cmd.edit("new.c")
  vim.fn.setline(1, { '#include "queue.h"', "void fresh(void) { push(2); }" })
  vim.cmd.write()
  gd("new.c", "push", "queue.c", 2)
  local count = function(expected) return function() return #vim.fn.getqflist() == expected end end
  press("gr", "main.c", "push", count(4), "gr on push has to give 4 places")
  -- Another program moves a file.
  vim.cmd.edit("main.c")
  vim.cmd("silent! bwipeout queue.c")
  vim.fn.mkdir("src")
  git("mv", "queue.c", "src/queue.c")
  gd("main.c", "push", "src/queue.c", 2)
  commit()
  -- And back to the first branch, where the new file isn't.
  vim.cmd.edit("main.c")
  vim.cmd("silent! bwipeout new.c src/queue.c")
  git("checkout", "--quiet", "-")
  gd("main.c", "push", "queue.c", 2)
  press("gr", "main.c", "push", count(3), "gr on push has to give 3 places")
end)

if ok then vim.cmd("qall!") end
io.stderr:write(tostring(wrong) .. "\n" .. vim.fn.execute("messages") .. "\n")
vim.cmd("cquit")
