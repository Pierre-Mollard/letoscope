# map-page

The web page of the map, in Rust compiled to WASM. `letoscope map` serves it: see [`map`](../map/README.md).

- `state.rs` is what the page knows, and how each message changes it. It doesn't know the browser, so its tests run without one.
- `page.rs` shows what is around the drawing: the names, the cards.
- `scene.rs` turns the files and the links into points and lines. `renderer.rs` draws them, and knows nothing about code.

To build it, then the program with it inside:

```sh
cd crates/map-page && trunk build && cd ../..
cargo build --release
```

It is not in the workspace, as nothing else needs its dependencies. Its tests: `cargo test`, in this folder.
