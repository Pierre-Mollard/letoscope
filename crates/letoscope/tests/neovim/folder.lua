-- The folder of the project is found without git too.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message, 2) end
end

local ok, wrong = pcall(function()
  local top = vim.fs.normalize(vim.fn.getcwd())
  -- The one that every test has: nothing may find it here.
  vim.fn.delete(top .. "/.git", "d")
  local function write(path)
    vim.fn.mkdir(vim.fs.dirname(top .. "/" .. path), "p")
    vim.fn.writefile({}, top .. "/" .. path)
  end
  --- The folder of a file, from the top of the test, when Neovim is in `from`.
  local function folder(path, from)
    write(path)
    vim.fn.chdir(from or "/")
    local found
    local buffer = vim.fn.bufadd(top .. "/" .. path)
    vim.lsp.config.letoscope.root_dir(buffer, function(dir) found = dir or "none" end)
    return found == top and "." or (found:gsub("^" .. vim.pesc(top) .. "/", ""))
  end
  local function is(path, expected, from)
    local found = folder(path, from)
    check(found == expected, path .. ": " .. found .. " and not " .. expected)
  end

  for _, path in ipairs({ "made/Makefile", "made/kernel/sched/Makefile", "cmake/CMakeLists.txt", "set/Makefile", "set/part/letoscope.toml",
    "git/Makefile", "git/part/letoscope.toml", "home/Makefile", "home/mine/Makefile" }) do write(path) end
  vim.fn.mkdir(top .. "/git/part/inner/.git", "p")

  is("made/kernel/sched/core.c", "made")
  is("made/kernel/sched/core.c", "made", top .. "/made/kernel/sched")
  is("made/kernel/sched/core.c", "made", top)
  is("cmake/src/a.c", "cmake")
  is("set/part/a.c", "set/part")
  is("set/a.c", "set")
  is("git/part/inner/a.c", "git/part/inner")
  is("plain/src/a.c", "plain", top .. "/plain")
  is("plain/src/a.c", "none")
  -- Never the folder of the user, even with a `Makefile`.
  vim.env.HOME = top .. "/home"
  is("home/mine/a.c", "home/mine")
  is("home/a.c", "none", top .. "/home")
  is("home/other/a.c", "none", top)
end)
if not ok then
  io.stderr:write(tostring(wrong) .. "\n")
  vim.cmd("cquit 1")
end
vim.cmd("qall!")
