//! Running external programs.
//!
//! Every tool Senn orchestrates (nix, tofu, nixos-anywhere, deploy-rs, ssh, the secrets
//! backend) runs through an [`Executor`], so tests can replace it with a fake.

mod command;
mod system;

#[cfg(test)]
pub mod fake;

use crate::error::{Error, Result};
use crate::event::Step;

pub use command::Command;
pub use system::System;

/// The result of a finished program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Exit code, `None` if a signal ended the program.
    pub code: Option<i32>,

    /// Captured stdout, empty unless the command was built with [`Command::capture`].
    pub stdout: String,
}

/// Runs programs. [`System`] runs real processes; tests use a fake.
///
/// Every call belongs to a [`Step`], so the output of a tool lands in the right section.
/// [`System`] reports the stderr of a tool as events, and its stdout too unless the command
/// captures it.
///
/// Tools run non-interactively: without [`Command::stdin`] a tool gets no input and fails if it
/// asks for some.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Executor {
    /// Runs `command` to completion as part of `step`. A non-zero exit is not an error here; see
    /// [`Executor::run`].
    ///
    /// # Errors
    ///
    /// [`Error::Spawn`] if the program cannot start, [`Error::Io`] if stdin or stdout
    /// fails, [`Error::NotUtf8`] if captured stdout is not UTF-8.
    async fn exec(&self, command: &Command, step: &Step) -> Result<Output>;

    /// Runs `command` and returns its stdout (empty unless captured).
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::exec`], and [`Error::Failed`] if the program exits non-zero.
    async fn run(&self, command: &Command, step: &Step) -> Result<String> {
        let result = self.exec(command, step).await?;

        if result.code == Some(0) {
            Ok(result.stdout)
        } else {
            Err(Error::Failed {
                program: command.program.clone(),
                code: result.code,
            })
        }
    }
}
