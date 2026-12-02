//! The `senn` command.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::commands::Command;
use crate::commands::apply::{self, Apply};
use crate::commands::deploy::{self, Deploy};
use crate::commands::plan::{self, Plan};
use crate::session::Session;

mod commands;
mod output;
mod session;
mod watch;

/// Git-native infrastructure on Nix and OpenTofu.
#[derive(Debug, Parser)]
#[command(name = "senn", version)]
struct Cli {
    /// Path to the herd repository.
    #[arg(long, global = true, default_value = ".")]
    herd: PathBuf,

    /// Print every line of every tool instead of live sections.
    #[arg(long, global = true)]
    plain: bool,

    /// The subcommand to run.
    #[command(subcommand)]
    command: Commands,
}

/// The `senn` subcommands.
#[derive(Debug, Clone, Subcommand)]
enum Commands {
    /// Show what would change in the core root.
    Plan(plan::Arguments),

    /// Create, install and deploy everything declared in the herd.
    Apply(apply::Arguments),

    /// Push host secrets and deploy NixOS configurations, without OpenTofu.
    Deploy(deploy::Arguments),
}

impl Cli {
    /// Starts the session of `command`, then runs it.
    async fn run(&self, command: impl Command) -> miette::Result<()> {
        let session = Session::new(&self.herd, self.plain, &command)?;
        tracing::debug!(cli = ?self, "parsed arguments");

        session.run(command).await
    }
}

/// Parses the arguments and dispatches to the subcommand.
#[tokio::main]
async fn main() -> miette::Result<()> {
    let cli = Cli::parse();

    let result = match cli.command.clone() {
        Commands::Plan(args) => cli.run(Plan::new(args)).await,
        Commands::Apply(args) => cli.run(Apply::new(args)).await,
        Commands::Deploy(args) => cli.run(Deploy::new(args)).await,
    };

    if result.is_err() {
        eprintln!(); // A blank line between the output of the run and the error.
    }

    result
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        super::Cli::command().debug_assert();
    }
}
