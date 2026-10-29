//! The logic of Senn, a Git-native infrastructure tool for single operators.
//!
//! The `senn` command (crate `senn-cli`) is a thin layer over this crate. Its modules are
//! internal to Senn and have no stable API. Backends written in Rust use the crate
//! [`senn-protocol`](https://docs.rs/senn-protocol) instead. The user documentation is the [book](https://mrbandler.github.io/senn/).

pub mod deployer;
mod error;
pub mod event;
pub mod herd;
pub mod http;
pub mod installer;
pub mod known_hosts;
pub mod manifest;
pub mod plan;
pub mod runner;
pub mod schedule;
pub mod secrets;
pub mod tailnet;
pub mod tofu;

pub use error::{Error, Result};
