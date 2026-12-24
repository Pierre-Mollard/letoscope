# letoscope

A tool to understand, see and navigate huge codebases: it maps a codebase (C first, other
languages later) to an interactive graph in a web page.

**Status: specification.** Only the prototype below is approved. Don't start the real
implementation until Pierre says the spec is ready.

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

## Constraints already known

- C is the first language, but nothing outside the C support may assume C.
- Neovim is the first editor to open code in, others may follow.

## Decided

- Full Rust, with the web UI in WASM.
- First step: a throwaway prototype that checks a browser can draw a huge graph smoothly in
  3D. Its code isn't kept as a base.
- 3D is in the foundations, not added later.
- There is a holistic view: the whole project with no filter, so that large-scale patterns
  emerge. One point is a function or a struct.
- Two layouts for it: pure force (the default), and height = layer.
- Drawing only some of the links while the camera moves is an optimization the user can turn
  on and off. A still picture always shows all the links.
- Architecture rules are set per project in a config file, with opinionated defaults.

## Architecture (approved)

Hexagonal: a pure core with adapters around it. The core knows nothing about C, SQLite, the
web or Neovim. One Rust crate per box, so the compiler enforces the separation:

- `model`: nodes, links, "certain" or "possible" links (core)
- `analysis`: layouts, architecture rules, flows (core)
- `lang-c`: C code to graph, with libclang
- `store`: saves and loads the index, in SQLite
- `editor`: opens code, Neovim first
- `protocol`: messages between the server and the page
- `server`: wires everything together
- `render`: draws the graph in 2D and 3D, knows nothing about code
- `ui`: the web page, in the Elm pattern: one model, changed only by update from messages,
  and a view that only draws it

## Prototype (approved)

In `prototypes/holistic/`, a standalone crate: one page with 500k fake points and 2M links,
a 3D camera and a frame rate counter. Success is 30 fps or more while the camera moves, in
Pierre's browser.

Approved for it: `wgpu`, `wasm-bindgen`, `wasm-bindgen-futures`, `web-sys`, `js-sys`, `glam`,
`bytemuck`, and as build tools `trunk` and the `wasm32-unknown-unknown` target.

Everything else, other dependencies included, is still to be decided.
