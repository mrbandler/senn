//! The `senn` command.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use miette::IntoDiagnostic;
use senn::herd::Herd;
use senn::runner::System;
use tracing_subscriber::EnvFilter;

use crate::plain::Plain;
use crate::reporter::{Log, Renderer, Reporter};
use crate::tty::Tty;

mod plain;
mod reporter;
mod tty;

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

    #[command(subcommand)]
    command: Command,
}

/// The `senn` subcommands.
#[derive(Debug, Subcommand)]
enum Command {
    /// Show what would change in the core root.
    Plan {
        /// Print the complete OpenTofu plan, not only the summary.
        #[arg(long)]
        diff: bool,
    },

    /// Create, install and configure everything declared in the herd.
    Apply {
        /// Apply OpenTofu changes without asking.
        #[arg(long)]
        yes: bool,

        /// Print the complete OpenTofu plan, not only the summary.
        #[arg(long)]
        diff: bool,
    },

    /// Push host secrets and deploy NixOS configurations, without OpenTofu.
    Deploy {
        /// Only this host.
        host: Option<String>,
    },
}

impl Command {
    /// The name of the subcommand, as typed.
    const fn name(&self) -> &'static str {
        match self {
            Self::Plan { .. } => "plan",
            Self::Apply { .. } => "apply",
            Self::Deploy { .. } => "deploy",
        }
    }
}

impl Cli {
    /// Asks `question` on stderr and reads the answer from stdin. Only `y` means yes.
    fn ask(question: &str) -> senn::Result<bool> {
        eprint!("{question} [y/N] ");
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;

        Ok(answer.trim().eq_ignore_ascii_case("y"))
    }
}

/// Logs `tracing` into the log file of the run, then runs the subcommand.
#[tokio::main]
async fn main() -> miette::Result<()> {
    let cli = Cli::parse();
    let path = std::fs::canonicalize(&cli.herd).into_diagnostic()?;
    let log = Log::create(&path, cli.command.name()).into_diagnostic()?;
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(log.file().into_diagnostic()?))
        .init();
    tracing::debug!(?cli, "parsed arguments");

    println!(
        "senn {} · herd {} · log {}",
        cli.command.name(),
        path.display(),
        log.path().display()
    );
    let diff = matches!(
        cli.command,
        Command::Plan { diff: true } | Command::Apply { diff: true, .. }
    );
    let renderer: Box<dyn Renderer> = if cli.plain || !std::io::stdout().is_terminal() {
        Box::new(Plain::new(std::io::stdout(), diff))
    } else {
        Box::new(Tty::new(log.path().to_owned(), diff))
    };
    let reporter = Reporter::new(renderer, log);
    let runner = System::new(&reporter);
    let herd = Herd::load(&runner, &reporter, &path).await?;
    let yes = matches!(cli.command, Command::Apply { yes: true, .. });
    let confirm = || {
        let mut answer = Ok(yes);
        if !yes {
            reporter.suspend(&mut || answer = Cli::ask("Apply these changes?"));
        }
        answer
    };
    let work = async {
        match cli.command {
            Command::Plan { .. } => herd.plan().await,
            Command::Apply { .. } => herd.apply(&confirm).await,
            Command::Deploy { host } => herd.deploy(host.as_deref()).await,
        }
    };
    // `select!` drops `work` before a branch runs, and with it every child process
    // (`kill_on_drop`).
    tokio::select! {
        result = work => result?,
        _ = tokio::signal::ctrl_c() => {
            reporter.suspend(&mut || eprintln!("interrupted; deploy-rs rolls back an unconfirmed activation"));
            std::process::exit(130);
        },
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        super::Cli::command().debug_assert();
    }
}
