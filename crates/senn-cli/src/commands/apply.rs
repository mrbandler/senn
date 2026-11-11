//! `senn apply`.

use std::io::Write;

use clap::Args;

use crate::commands::{Command, Herd};
use crate::session::Session;

/// What Senn asks before it applies changes.
const QUESTION: &str = "Apply these changes?";

/// The arguments of `senn apply`.
#[derive(Debug, Clone, Args)]
pub struct Arguments {
    /// Apply OpenTofu changes without asking.
    #[arg(long)]
    pub yes: bool,

    /// Print the complete OpenTofu plan, not only the summary.
    #[arg(long)]
    pub diff: bool,
}

/// Creates, installs and configures everything declared in the herd.
pub struct Apply {
    /// The parsed command line arguments.
    args: Arguments,
}

impl Apply {
    /// Asks [`QUESTION`] on stderr and reads the answer from stdin. Only `y` means yes.
    fn ask() -> senn::Result<bool> {
        eprint!("{QUESTION} [y/N] ");
        std::io::stderr().flush()?;
        let read = tokio::task::spawn_blocking(|| {
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer).map(|_| answer)
        });
        let answer = Session::prompt(read).map_err(std::io::Error::other)??;

        Ok(answer.trim().eq_ignore_ascii_case("y"))
    }
}

impl Command for Apply {
    const NAME: &str = "apply";

    type Args = Arguments;

    fn new(args: Self::Args) -> Self {
        Self { args }
    }

    fn diff(&self) -> bool {
        self.args.diff
    }

    async fn execute(self, herd: &Herd<'_>, session: &Session) -> senn::Result<()> {
        let yes = self.args.yes;
        let confirm = || {
            let mut answer = Ok(yes);
            if !yes {
                session.suspend(&mut || answer = Self::ask());
            }
            answer
        };

        herd.apply(&confirm).await
    }
}
