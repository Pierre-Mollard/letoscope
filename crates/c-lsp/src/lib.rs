#![doc = include_str!("../README.md")]

mod client;
mod completion;
mod hover;
mod server;
mod text;
mod uri;
mod worker;

pub use server::serve;
