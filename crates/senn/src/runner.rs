//! Running external programs.
//!
//! Every tool Senn orchestrates (nix, tofu, nixos-anywhere, deploy-rs, ssh, the secrets
//! backend) runs through a [`Runner`], so tests can replace it with a fake.

mod cmd;
mod system;

#[cfg(test)]
pub mod fake;

use crate::error::{Error, Result};
use crate::event::Step;

pub use cmd::Cmd;
pub use system::System;

/// The result of a finished program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Exit code, `None` if a signal ended the program.
    pub code: Option<i32>,

    /// Captured stdout, empty unless the command was built with [`Cmd::capture`].
    pub stdout: String,
}

/// Runs programs. [`System`] runs real processes; tests use a fake.
///
/// Every call belongs to a [`Step`], so the output of a tool lands in the right section.
/// [`System`] reports both output streams of a tool as events.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Runner {
    /// Runs `cmd` to completion as part of `step`. A non-zero exit is not an error here; see
    /// [`Runner::run`].
    ///
    /// # Errors
    ///
    /// [`Error::Spawn`] if the program cannot start, [`Error::Io`] if stdin or stdout
    /// fails, [`Error::Protocol`] if captured stdout is not UTF-8.
    async fn exec(&self, cmd: &Cmd, step: &Step) -> Result<Output>;

    /// Runs `cmd` and returns its stdout (empty unless captured).
    ///
    /// # Errors
    ///
    /// The errors of [`Runner::exec`], and [`Error::Failed`] if the program exits non-zero.
    async fn run(&self, cmd: &Cmd, step: &Step) -> Result<String> {
        let out = self.exec(cmd, step).await?;
        if out.code == Some(0) {
            Ok(out.stdout)
        } else {
            Err(Error::Failed {
                program: cmd.program.clone(),
                code: out.code,
            })
        }
    }
}
