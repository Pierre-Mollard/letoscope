#![doc = include_str!("../README.md")]

mod calls;
mod client;
mod completion;
mod diagnostics;
mod hints;
mod hover;
mod lens;
mod mcp;
mod memory;
mod outline;
mod own;
mod record;
mod selected;
mod server;
mod settings;
#[cfg(unix)]
mod share;
mod signature;
mod style;
mod symbols;
mod text;
mod uri;
mod worker;

pub use mcp::mcp;
pub use outline::outline;
pub use record::record;
pub use server::{alone, serve};
#[cfg(unix)]
pub use share::{relay, share};
