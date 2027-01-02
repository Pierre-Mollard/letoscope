#![doc = include_str!("../README.md")]
// Without a browser, there are only the tests.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

#[cfg(target_arch = "wasm32")]
mod app;
mod camera;
#[cfg(target_arch = "wasm32")]
mod page;
#[cfg(target_arch = "wasm32")]
mod renderer;
mod scene;
mod state;

#[cfg(target_arch = "wasm32")]
use app::main;

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("This page is for a browser: `trunk build` makes it, and `letoscope map` shows it");
}
