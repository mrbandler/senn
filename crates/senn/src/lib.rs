//! The logic of Senn, a Git-native infrastructure tool for single operators.
//!
//! The `senn` command (crate `senn-cli`) is a thin layer over this crate. Its modules are
//! internal to Senn and have no stable API. Backends written in Rust use the crate
//! [`senn-protocol`](https://docs.rs/senn-protocol) instead. The user documentation is the [book](https://mrbandler.github.io/senn/).
//!
//! [`flow`] holds what runs when: [`Herd`] binds the order of the jobs, each job has its own
//! type. [`tools`] holds the clients of the external tools, [`executor`] runs them, and [`event`]
//! reports what happens.

mod error;
pub mod event;
pub mod executor;
pub mod flow;
pub mod manifest;
pub mod tools;

pub use error::{Error, Result};
pub use flow::Herd;
