#![doc = include_str!("../README.md")]

mod beyond;
mod calls;
mod client;
mod completion;
mod diagnostics;
mod hints;
mod hover;
mod memory;
mod record;
mod selected;
mod server;
mod signature;
mod symbols;
mod text;
mod uri;
mod worker;

pub use record::record;
pub use server::serve;
