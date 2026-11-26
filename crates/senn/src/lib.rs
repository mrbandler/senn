//! The logic of Senn, a Git-native infrastructure tool for single operators.
//!
//! The `senn` command (crate `senn-cli`) is a thin layer over this crate. Its modules are
//! internal to Senn and have no stable API. Backends written in Rust use the crate
//! [`senn-protocol`](https://docs.rs/senn-protocol) instead. The user documentation is the [book](https://mrbandler.github.io/senn/).
//!
//! [`Herd`] holds what runs when: it binds the order of the jobs, each job has its own type.
//! [`Layout`] tells where Senn keeps its files in the herd. The clients of the external tools
//! are internal; [`executor`] runs them, and [`event`] reports what happens. [`Summary`] is
//! the plan that [`event::Event::Plan`] carries.

mod error;
pub mod event;
pub mod executor;
mod flow;
mod layout;
mod manifest;
mod tools;

pub use error::{Error, Result};
pub use flow::Herd;
pub use layout::Layout;
pub use tools::tofu::plan::Summary;
