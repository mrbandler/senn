//! The `senn` subcommands and the [`Command`] trait they implement.

pub mod apply;
pub mod deploy;
pub mod plan;

use senn::executor::System;

use crate::output::reporter::Reporter;
use crate::session::Session;

/// The herd of a run, as the commands get it.
pub type Herd<'a> = senn::Herd<'a, System<'a, Reporter>, Reporter>;

/// A `senn` subcommand: built from its arguments, then run on a loaded herd.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Command {
    /// The name of the subcommand, as typed.
    const NAME: &str;

    /// The clap arguments of the command.
    type Args;

    /// The command with its parsed arguments.
    fn new(args: Self::Args) -> Self;

    /// Whether the output prints the complete plan.
    fn diff(&self) -> bool {
        false
    }

    /// Runs the command on `herd`, inside `session`.
    ///
    /// # Errors
    ///
    /// The errors of the [`senn::Herd`] workflow it runs.
    async fn execute(self, herd: &Herd<'_>, session: &Session) -> senn::Result<()>;
}
