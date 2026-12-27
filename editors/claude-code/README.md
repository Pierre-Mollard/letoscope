# letoscope in Claude Code

A plugin that lets Claude Code ask letoscope about C code, instead of searching with `grep`: where a name is defined and
used, who calls a function, what it calls, what a file contains. It works without a build, and on all the `#if` sides.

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

Then ask something such as "who calls addReplyNull? Use the LSP tool". `/plugin` says in its tab "Errors" when the server
can't start.

## To know

- Only one server answers for a kind of file. If the plugin `clangd-lsp` is enabled, disable it in `/plugin`.
- It needs Claude Code 2.1.288 or later, for `requestTimeout`: the first question waits until the project is read, which
  takes less than a second for Redis and about 40 seconds for Linux.
- Claude Code doesn't start any server like this one in its cloud sessions.
- `initializationOptions` has `"agent": true`. Without it, the server answers at once and explains the rest in messages that
  only a person sees: see the README of `c-lsp`.
- Claude doesn't see how sure an answer is, except in the hover: that some uses can be the ones of another function with the
  same name, or that a function can also be called through a pointer.
- There are no errors after an edit yet, and "find implementations" doesn't exist.
