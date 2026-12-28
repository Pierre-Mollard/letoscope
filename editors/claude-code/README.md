# letoscope in Claude Code

A plugin that lets Claude Code ask letoscope about C code, instead of searching with `grep`: where a name is defined and
used, who calls a function, what it calls, what a file contains. It works without a build, and on all the `#if` sides.

It gives two things, with one server for both, and for the editors of the same project:

- **Five tools of its own** (MCP), that ask by name. Each place comes with its line of code and its condition, a long list says how long it is,
  and what isn't known is said.

  | Tool | Answer |
  |---|---|
  | `find_name` | where a name is defined and declared, with its conditions, and how much it is used. For a field, the functions that it can have. The close names when nothing has it |
  | `call_tree` | who calls a function, or what it calls, up to 5 levels, and the calls through pointers |
  | `read_code` | the whole code of a function, a type or a macro, with what it needs |
  | `file_links` | what a file really uses in the others, and what uses it |
  | `change_impact` | what a change of a name can break, or what the changes since the last commit touch |

- **The `LSP` tool of Claude Code**, that asks by place, and the errors after an edit.

## To use it

Claude Code starts the program `letoscope`, so it has to be in the `PATH`. From this repository:

```bash
cargo install --path crates/c-lsp
```

To try the plugin once, from the folder of a C project in git:

```bash
claude --plugin-dir ~/letoscope/editors/claude-code
```

To keep it, for all the projects:

```bash
mkdir -p ~/.claude/skills && ln -s ~/letoscope/editors/claude-code ~/.claude/skills/letoscope
```

Then ask something such as "who calls addReplyNull?". `/plugin` says in its tab "Errors" when a server can't start.

Without the plugin, only the tools, for one project or for another agent that knows MCP:

```bash
claude mcp add letoscope -- letoscope mcp
```

## Is it better than `grep`?

20 questions on Linux 6.8, such as "which functions call `mutex_lock_io`" or "which files change if I add a parameter to `mas_find_rev`", with the
same prompt, once with the tools and once without. Claude Code 2.1.358 with Sonnet, on 2026-12-28:

| | With the tools | Without |
|---|---|---|
| Right and complete | 19 of 20 | 20 of 20 |
| Text written by Claude | 907 tokens | 1,253 tokens |
| Text read by Claude | 82,000 tokens | 83,000 tokens |
| Half of the answers take less than | 7 s | 9 s |
| All of them | $0.86 | $0.99 |

So **not for these questions**: each name is there once in Linux, and `git grep` finds it as well. The answer that isn't complete is a call through a
local variable, `call_iter = file->f_op->read_iter`, that the tools don't follow. Claude used the tools by itself in 17 questions of 20. This says
nothing of the names that many files have, such as `probe`, nor of a deep tree of callers: they were not asked.

## To know

- Only one server answers for a kind of file. If the plugin `clangd-lsp` is enabled, disable it in `/plugin`.
- It needs Claude Code 2.1.288 or later, for `requestTimeout`: the first question waits until the project is read, which
  takes less than a second for Redis, and about 30 seconds for Linux the first time, then 8.
- Claude Code doesn't start any LSP server in its cloud sessions. The tools can still be there.
- The tools look at the dates of the files before each answer, so they see the edits of Claude. A new C file counts even before `git add`.
- `initializationOptions` has `"agent": true`. Without it, the server answers at once and explains the rest in messages that
  only a person sees: see the README of `c-lsp`.
- A list doesn't say how sure it is, so the hover does it: how many uses in which folders, how many of them can be the ones of another
  function with the same name, and through which pointers the function can also be called. The hover of a name can then take some seconds in Linux.
- After an edit, Claude gets the errors that no build would compile. The rest is left out, such as a function that is not used: Claude would
  "repair" good code.
- "Find implementations" gives the functions that a field such as `file->f_op->read` can have.
- An option (`CONFIG_SMP`), a device tree and an assembly file are followed too, but not from a `Kconfig` file: Claude Code only knows a
  server by the end of the names of the files.
