# letoscope

The program. It reads the command, and starts the right part:

| Command | Starts |
|---|---|
| `letoscope lsp` | the server for the editors, from the crate [`lsp`](../lsp/README.md). An editor starts it |
| `letoscope mcp` | the tools for the coding agents, from the same crate. The agent starts it |
| `letoscope map <folder>` | the map of a project, in a web page, from the crate [`map`](../map/README.md). It needs its page, built first: see [`map-page`](../map-page/README.md) |
| `letoscope graph <folder>` | the files of a project and the links between them, as text: what the map draws, from the crate [`c-graph`](../c-graph/README.md) |

The map will have a command too. Nothing else is here, except the tests that need the real program: in Neovim, with several editors, with
an agent, and on real projects. The README of `lsp` explains them.

```bash
cargo build --release -p letoscope
```

Building it needs a C compiler, such as GCC or clang, for `mimalloc`, which gives the memory faster than the system. Using it doesn't.
