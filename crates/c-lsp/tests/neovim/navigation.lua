-- Presses `gd`, `gr` and `K` on some names, and stops Neovim with an error when it doesn't go to the right place.
vim.o.swapfile = false

local function check(condition, message)
  if not condition then error(message .. ", at " .. vim.fn.bufname() .. ":" .. vim.fn.line("."), 2) end
end

local is_ready = false
vim.api.nvim_create_autocmd("LspProgress", {
  callback = function(event) is_ready = is_ready or event.data.params.value.kind == "end" end,
})

-- Neovim gives a file to the server a moment after it is opened.
local function edit(file)
  vim.cmd.edit(file)
  check(vim.wait(5000, function() return #vim.lsp.get_clients({ bufnr = 0 }) == 1 end, 5), "no server for " .. file)
end

-- Puts the cursor on a word, presses `gd`, then waits until the cursor is in this file, on this line.
local function gd(word, file, line)
  check(vim.fn.search("\\<" .. word .. "\\>", "bw") > 0, word .. " is not there")
  vim.api.nvim_feedkeys("gd", "mx", false)
  local there = function() return vim.fs.basename(vim.fn.bufname()) == file and vim.fn.line(".") == line end
  check(vim.wait(5000, there, 5), "gd on " .. word .. " doesn't lead to " .. file .. ":" .. line)
end

local ok, wrong = pcall(function()
  edit("main.c")
  check(vim.wait(20000, function() return is_ready end, 5), "the project is not read")
  gd("push", "queue.c", 2)
  -- From the definition to the declaration.
  gd("push", "queue.h", 1)
  local function is_there() return #vim.lsp.get_clients({ bufnr = 0 }) == 1 end
  check(vim.wait(5000, is_there, 5), "the server is not there for a header")
  -- What is not saved counts too. Neovim sends the changes of the other files a moment later.
  edit("queue.c")
  vim.fn.append(0, { "int é; // 😀", "" })
  vim.wait(300)
  edit("main.c")
  gd("push", "queue.c", 4)
  -- To another language, and back.
  edit("option.c")
  gd("CONFIG_FAST", "Kconfig", 1)
  edit("option.c")
  -- The only function that a field has.
  edit("run.c")
  vim.fn.search("a->step", "w")
  vim.fn.search("step")
  vim.api.nvim_feedkeys("gI", "mx", false)
  local is_at_stored = function() return vim.fn.getline("."):find("void walk_twice", 1, true) ~= nil end
  check(vim.wait(5000, is_at_stored, 5), "gI doesn't lead to the function that is stored")
  edit("main.c")
  local function list(keys, word, count)
    vim.cmd("silent! cclose")
    vim.fn.setqflist({})
    edit("main.c")
    vim.fn.search("\\<" .. word .. "\\>", "bw")
    vim.api.nvim_feedkeys(keys, "mx", false)
    local there = function() return #vim.fn.getqflist() == count end
    check(vim.wait(5000, there, 5), keys .. " on " .. word .. " doesn't give " .. count .. " places")
  end
  -- Two definitions.
  list("gd", "run", 2)
  -- Its declaration, its definition and its use.
  list("gr", "push", 3)
  -- Its signature, in a window.
  vim.cmd("silent! cclose")
  edit("main.c")
  vim.fn.search("\\<push\\>", "bw")
  vim.api.nvim_feedkeys("K", "mx", false)
  local function shown()
    for _, window in ipairs(vim.api.nvim_list_wins()) do
      if vim.api.nvim_win_get_config(window).relative ~= "" then
        return table.concat(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(window), 0, -1, true), "\n")
      end
    end
    return ""
  end
  check(vim.wait(5000, function() return shown():find("void push(int a)", 1, true) end, 5), "K shows nothing")
  -- The other places of the name under the cursor.
  vim.cmd("silent! close")
  edit("main.c")
  vim.fn.search("\\<count\\>", "bw")
  vim.api.nvim_exec_autocmds("CursorHold", {})
  local space = vim.api.nvim_create_namespace("nvim.lsp.references")
  local function lit() return #vim.api.nvim_buf_get_extmarks(0, space, 0, -1, {}) end
  check(vim.wait(5000, function() return lit() == 3 end, 5), "the places of count don't light up: " .. lit())
  -- The condition of a far `#endif`.
  vim.cmd("new far.c")
  vim.fn.setline(1, vim.list_extend(vim.list_extend({ "#ifdef FAST" }, vim.fn["repeat"]({ "int a;" }, 30)), { "#endif" }))
  vim.bo.filetype = "c"
  local function hints()
    return vim.tbl_map(function(one) return one.inlay_hint.label end, vim.lsp.inlay_hint.get({ bufnr = 0 }))
  end
  local has_hint = function() return vim.deep_equal(hints(), { "FAST" }) end
  check(vim.wait(5000, has_hint, 5), "no hint after #endif: " .. vim.inspect(hints()))
  vim.cmd("bwipeout!")
  -- From a file to its header, and back.
  for _, file in ipairs({ "queue.h", "queue.c", "queue.h" }) do
    if vim.fs.basename(vim.fn.bufname()) == "main.c" then edit("queue.c") end
    vim.api.nvim_feedkeys("gH", "mx", false)
    local there = function() return vim.fs.basename(vim.fn.bufname()) == file and is_there() end
    check(vim.wait(5000, there, 5), "gH doesn't lead to " .. file)
  end
  -- Several files: Neovim shows them, and the user picks one.
  local offered
  vim.ui.select = function(items, options, pick)
    offered = vim.tbl_map(options.format_item, items)
    pick(items[2])
  end
  edit("clock.h")
  vim.api.nvim_feedkeys("gH", "mx", false)
  local there = function() return vim.endswith(vim.fn.bufname(), "x86/clock.c") end
  check(vim.wait(5000, there, 5), "gH doesn't lead to the file that was picked")
  check(vim.deep_equal(offered, { "arm/clock.c", "x86/clock.c" }), "gH offers " .. vim.inspect(offered))
  edit("main.c")
  -- A field.
  gd("next", "queue.h", 2)
  -- A parameter, and its two uses.
  list("gr", "count", 3)
  -- The outline, then the search of a name in the project.
  vim.cmd("silent! cclose")
  edit("main.c")
  vim.api.nvim_feedkeys("gO", "mx", false)
  local function shown_in(get)
    return function()
      return vim.tbl_map(function(item) return item.text end, get(0, { items = 0 }).items)
    end
  end
  local outline = shown_in(function(_, what) return vim.fn.getloclist(0, what) end)
  local has_outline = function() return vim.tbl_contains(outline(), "[Function] twice") end
  check(vim.wait(5000, has_outline, 5), "gO doesn't show the functions: " .. vim.inspect(outline()))
  vim.cmd("silent! lclose")
  vim.fn.setqflist({})
  vim.lsp.buf.workspace_symbol("stpu")
  local names = shown_in(function(_, what) return vim.fn.getqflist(what) end)
  local has_name = function() return vim.deep_equal(names(), { "[Function] stack_push" }) end
  check(vim.wait(5000, has_name, 5), "the search doesn't find stack_push: " .. vim.inspect(names()))
  -- Who calls a function, and where it is announced.
  vim.cmd("silent! cclose")
  edit("main.c")
  vim.fn.setqflist({})
  vim.fn.search("\\<push\\>", "bw")
  vim.api.nvim_feedkeys("gC", "mx", false)
  local has_caller = function() return vim.deep_equal(names(), { "main" }) end
  check(vim.wait(5000, has_caller, 5), "main doesn't call push: " .. vim.inspect(names()))
  vim.cmd("silent! cclose")
  edit("main.c")
  vim.fn.search("\\<push\\>", "bw")
  vim.api.nvim_feedkeys("gD", "mx", false)
  local in_header = function() return vim.fs.basename(vim.fn.bufname()) == "queue.h" end
  check(vim.wait(5000, in_header, 5), "the declaration of push is not in queue.h")
  -- The system: from its header, the same server answers.
  vim.cmd("silent! cclose")
  edit("main.c")
  vim.fn.search("\\<printf\\>", "bw")
  vim.api.nvim_feedkeys("gd", "mx", false)
  local function at() return vim.fn.bufname() == "/usr/include/stdio.h" and vim.fn.expand("<cword>") == "printf" end
  check(vim.wait(5000, at, 5), "gd on printf doesn't open stdio.h")
  local function has_server() return #vim.lsp.get_clients({ bufnr = 0 }) == 1 end
  check(vim.wait(5000, has_server, 5), "the server is not there for stdio.h")
  check(#vim.lsp.get_clients() == 1, "another server is started")
  vim.fn.setqflist({})
  vim.api.nvim_feedkeys("gr", "mx", false)
  check(vim.wait(5000, function() return #vim.fn.getqflist() == 1 end, 5), "gr in stdio.h doesn't give the use")
end)
if not ok then io.stderr:write(tostring(wrong) .. "\n") end
vim.cmd(ok and "qa!" or "cquit!")
