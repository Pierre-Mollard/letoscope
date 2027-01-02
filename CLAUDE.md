# letoscope

A tool to understand, see and navigate huge codebases: it maps a codebase (C first, other
languages later) to an interactive graph in a web page.

**Status: the C parser, the C linker and the reading of plain Makefiles, of CMake and of Kbuild are written, and
Pierre is testing them. The LSP server is started: its decisions are in the spec, step by step. The rest is still
being specified.** The specs are `docs/c-parser.md`, `docs/c-linker.md` and, for the rest,
`docs/spec.md`. Don't implement the rest until Pierre says it is ready.

## Who does what

This project is fully vibe coded.

- Pierre writes the spec, tests the results and makes the commits.
- Claude writes all the implementation.

## Rules

- Don't add a feature, option or behavior that isn't in the spec: propose it, and wait for
  Pierre's review.
- When the spec or a behavior is missing or ambiguous, ask. Don't guess silently.
- Every dependency and technology is chosen together: propose it with the reason and the
  alternatives, and wait for the go before adding it.
- Never commit, amend or push. Leave the changes in the working tree.
- Pierre tests by using the program, not by reading the code: at the end of a task, say what
  changed, how to try it, and what wasn't tested or doesn't work yet.
- Tickets in Jira: move one to "In Progress" when you start it. When it is finished, Pierre stages it, and you move it to "Review".
  Pierre commits several tickets together, and moves them to "Testing" himself. Testing means: committed, and waiting for Pierre to try
  it, then approve it or leave notes. Never move a ticket to "Testing" or "Done": only Pierre does.

## Constraints already known

- C is the first language, but nothing outside the C support may assume C.
- Hard rule: letoscope works on any C project, so no code knows one project: no file name, script, variable or function that only one project,
  framework or board has. The conventions of a build tool that any project can use are fine (Make, Automake, CMake, Meson, Kbuild). When a
  general rule isn't enough, report what can't be read and ask Pierre: never add a special case.
- Hard rule: letoscope never runs another program, except itself, and never needs one, git included. It can read files that another tool wrote, such
  as a `.gitignore` or the headers of the system. When they are missing, it still works. Only the tests and `tools/` can use other programs.
- C++, Objective-C, OpenCL and CUDA are not planned for a very long while. Each one would need its own parser. Only the
  `#include` lines of the C++ files are read, to know which C headers they use.
- Neovim is the first editor to open code in, others may follow.

## Decided

- Full Rust, with the web UI in WASM.
- First step: a throwaway prototype that checks a browser can draw a huge graph smoothly in
  3D. Its code isn't kept as a base.
- 3D is in the foundations, not added later.
- There is a holistic view: the whole project with no filter, so that large-scale patterns
  emerge. One point is a file. Finer points, such as functions, come later.
- Its first layout: files of the same folder stay close, and links pull related folders closer.
- Links between files are real uses. Includes are recorded separately.
- All the compilation paths of a project are covered at once.
- The C parser is our own, isolated so that it could become its own project. Clang is only used
  in tests, to compare results.
- Drawing only some of the links while the camera moves is an optimization the user can turn
  on and off. A still picture always shows all the links.
- Architecture rules are set per project in a config file, with opinionated defaults.

## Architecture (approved)

Hexagonal: a pure core with adapters around it. The core knows nothing about C, the disk, the
web or Neovim. One Rust crate per box, so the compiler enforces the separation.
A name starts with `c-` when the crate knows C. A new language brings its own parser, linker, project and queries:

- `model`: nodes, links and their kind, and what the server of the map and its page say to each other (core)
- `c-parser`: our own C parser, which knows nothing about letoscope
- `c-linker`: finds which definition each name refers to across files, with `c-parser`. It knows
  nothing about letoscope either. The map and the LSP server both use it
- `hardware-files`: reads the names that the files about the hardware share with the C code: assembly, linker scripts and
  device trees. It knows nothing about C or letoscope. Only their names are read: a language that is really read one day
  gets its own crate. No programming language goes there
- `build-files`: which files, folders, macros and programs the build files give, with one part for
  each tool. It knows nothing about C or letoscope, and nothing else knows a build tool
- `c-project`: reads a project from the disk, and gives `c-linker` what `build-files` finds. Its
  commands are to try the linker by hand
- `c-queries`: answers questions about C, with `c-linker`: a file and a place in, plain data out. It knows nothing about
  LSP or editors
- `lsp`: the LSP server, with the messages, the open files and the threads, and the tools of the coding agents (MCP). It
  knows nothing about C: it asks `c-queries`
- `letoscope`: the only program. It reads the command, and starts the right part: `letoscope lsp`, `letoscope mcp`,
  `letoscope map`, and `letoscope graph`, which prints the graph of a project
- `c-graph`: turns the links of `c-linker` into the graph of `model`. It doesn't read the disk
- `map`: the positions of the points, the saved map, and the local web server. It knows nothing about C: it gets a graph
- `map-page`: the web page, compiled to WASM: the drawing, and the panel in the Elm pattern: one model, changed only by
  update from messages, and a view that only draws it. Its drawing knows nothing about code. It is not in the workspace, and `trunk build` in its
  folder comes before the build of `letoscope`, which has the page inside

Pierre wants few crates: a part is a module first, and gets its own crate only when something needs it.

The crates of `tools/` are only for the tests, and no crate of `crates/` uses them: `c-parser-compare` and `c-linker-compare`
compare our results with clang and with a real linker.

## Prototype (approved)

In `prototypes/holistic/`, a standalone crate: one page with 500k fake points and 2M links,
a 3D camera and a frame rate counter. Success is 30 fps or more while the camera moves, in
Pierre's browser.

Approved for it: `wgpu`, `wasm-bindgen`, `wasm-bindgen-futures`, `web-sys`, `js-sys`, `glam`,
`bytemuck`, and as build tools `trunk` and the `wasm32-unknown-unknown` target.

## LSP server (approved)

Approved for `lsp`, and only there: `lsp-server`, `gen-lsp-types`, `serde`, `serde_json`, and `toml`
for `letoscope.toml`, the settings of a project. The tests of `letoscope` also use `lsp-server` and `serde_json`, to talk with the server.

Approved for `letoscope`, and only there: `mimalloc`, to ask for memory faster.

## Map (approved)

Approved for `map`, and only there: `tiny_http`, the local web server.

Approved for `map-page`, and only there: `wgpu`, `wasm-bindgen`, `wasm-bindgen-futures`, `web-sys`, `js-sys`, `glam`, `bytemuck`, and as
build tools `trunk` and the `wasm32-unknown-unknown` target.

No SQLite for now: it will be tried later (LETO-146).

Everything else, other dependencies included, is still to be decided.
