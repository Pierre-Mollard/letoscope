#![doc = include_str!("../README.md")]

mod calls;
mod client;
mod completion;
mod hover;
mod server;
mod signature;
mod symbols;
mod text;
mod uri;
mod worker;

pub use server::serve;
