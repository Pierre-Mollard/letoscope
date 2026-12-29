# letoscope in Claude Code

A plugin that lets Claude Code ask letoscope about C code, instead of searching with `grep`: where a name is defined and
used, who calls a function, what it calls, what a file contains. It works without a build, and on all the `#if` sides.

It gives two things, with one server for both, and for the editors of the same project:

- **Six tools of its own** (MCP), that ask by name. Each place comes with its line of code and its condition, a long list says how long it is,
  and what isn't known is said.

  | Tool | Answer |
  |---|---|
  | `find_name` | where a name is defined and declared, with its conditions, and how much it is used. For a field, the functions that it can have. The close names when nothing has it |
  | `call_tree` | who calls a function, or what it calls, up to 5 levels, and the calls through pointers |
  | `paths_to` | the calls from `main`, a system call or an interrupt down to a function, also through pointers |
  | `read_code` | the whole code of a function, a type or a macro, with what it needs |
  | `file_links` | what a file really uses in the others, and what uses it |
  | `change_impact` | what a change of a name can break, or the files that use a field, or what the changes since the last commit touch |

- **The `LSP` tool of Claude Code**, that asks by place, and the errors after an edit.

## To use it

Claude Code starts the program `letoscope`, so it has to be in the `PATH`. From this repository:

```bash
cargo install --path crates/letoscope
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

Claude doesn't answer better with it. It answers for less when the question is a tree of callers.

Two times 20 questions on Linux 6.8, with the same prompt, once with the tools and once without. Claude Code 2.1.358 with Sonnet, on 2026-12-28:

| | With the tools | Without |
|---|---|---|
| **Questions about one name**, right and complete | 19 of 20 | 20 of 20 |
| Text written by Claude, for each | 907 tokens | 1,253 tokens |
| Half of the answers take less than | 7 s | 9 s |
| All of them | $0.86 | $0.99 |
| **Harder questions**, right and complete | 20 of 20 | 20 of 20 |
| Text written by Claude, for each | 1,300 tokens | 1,472 tokens |
| Half of the answers take less than | 12 s | 13 s |
| All of them | $1.20 | $1.31 |

- The first ones are such as "which functions call `mutex_lock_io`". The answer that isn't complete is a call through a local variable, that the
  tools didn't follow then. They do now.
- The harder ones are system calls that macros write, functions kept in variables, a field to rename, conditions, paths from a system call to a
  driver, and trees of 2 or 3 levels.
- **For the 4 questions about trees and lists of calls, the tools are clearly better**: $0.14 and 34 s for all of them, and $0.34 and 76 s without.
- **For the others, they bring nothing**: `git grep` finds a name as well, and Claude knows how to read the rest.
- For the 2 questions about a field to rename, the tools were slower, up to 111 s and 39 s without: `change_impact` didn't know the fields. It does
  now, and the same question takes 39 s.

The answers were checked with `git grep` and by reading the code, not with these tools. Each question was asked only once, on one project, so a small
difference says nothing.

## To know

- Only one server answers for a kind of file. If the plugin `clangd-lsp` is enabled, disable it in `/plugin`.
- It needs Claude Code 2.1.288 or later, for `requestTimeout`: the first question waits until the project is read, which
  takes less than a second for Redis, and about 30 seconds for Linux the first time, then 8.
- Claude Code doesn't start any LSP server in its cloud sessions. The tools can still be there.
- The tools look at the dates of the files before each answer, so they see the edits of Claude. A new C file counts even before `git add`.
- `initializationOptions` has `"agent": true`. Without it, the server answers at once and explains the rest in messages that
  only a person sees: see the README of `lsp`.
- A list doesn't say how sure it is, so the hover does it: how many uses in which folders, how many of them can be the ones of another
  function with the same name, and through which pointers the function can also be called. The hover of a name can then take some seconds in Linux.
- After an edit, Claude gets the errors that no build would compile. The rest is left out, such as a function that is not used: Claude would
  "repair" good code.
- "Find implementations" gives the functions that a field such as `file->f_op->read` can have.
- An option (`CONFIG_SMP`), a device tree and an assembly file are followed too, but not from a `Kconfig` file: Claude Code only knows a
  server by the end of the names of the files.
