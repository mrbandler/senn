//! The `senn` command.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::task::Poll;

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

/// What Senn prints when Ctrl-C ends a run, before it exits with 130.
const INTERRUPTED: &str = "interrupted; deploy-rs rolls back an unconfirmed activation";

/// What Senn prints when Ctrl-C comes while `tofu apply` runs.
const WAITING: &str = "waiting for tofu apply to stop; Ctrl-C again to exit at once";

impl Cli {
    /// Asks `question` on stderr and reads the answer from stdin. Only `y` means yes.
    ///
    /// Nothing runs while the prompt is open, so Ctrl-C exits with 130 at once. The run waits
    /// here in a sync closure, which can't see the Ctrl-C of `main`, so the prompt watches
    /// for it itself.
    fn ask(question: &str) -> senn::Result<bool> {
        eprint!("{question} [y/N] ");
        std::io::stderr().flush()?;
        let read = tokio::task::spawn_blocking(|| {
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).map(|_| answer)
        });
        let answer = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                tokio::select! {
                    answer = read => answer.map_err(std::io::Error::other),
                    _ = tokio::signal::ctrl_c() => {
                        eprintln!("\n{INTERRUPTED}");
                        std::process::exit(130);
                    },
                }
            })
        })??;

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
    let mut work = Box::pin(async {
        match cli.command {
            Command::Plan { .. } => herd.plan().await,
            Command::Apply { .. } => herd.apply(&confirm).await,
            Command::Deploy { host } => herd.deploy(host.as_deref()).await,
        }
    });
    tokio::select! {
        result = &mut work => return Ok(result?),
        _ = tokio::signal::ctrl_c() => {},
    }
    // tofu got the Ctrl-C too and stops on its own. Dropping `work` would close its output
    // pipes, and its next write would end it by SIGPIPE before it saves its state. So `work`
    // runs on until tofu is done, or until a second Ctrl-C.
    if runner.guarded() > 0 {
        reporter.suspend(&mut || eprintln!("{WAITING}"));
        let stopped = std::future::poll_fn(|cx| {
            if work.as_mut().poll(cx).is_ready() || runner.guarded() == 0 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        tokio::select! {
            () = stopped => {},
            _ = tokio::signal::ctrl_c() => {},
        }
    }
    // `exit` runs no destructors, so drop `work` first, and with it every child process
    // (`kill_on_drop`).
    drop(work);
    reporter.suspend(&mut || eprintln!("{INTERRUPTED}"));
    std::process::exit(130);
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        super::Cli::command().debug_assert();
    }
}
