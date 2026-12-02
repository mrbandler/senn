//! `senn apply`.

use std::io::Write;

use clap::Args;
use tokio::io::{AsyncBufReadExt, BufReader};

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

/// Creates, installs and deploys everything declared in the herd.
pub struct Apply {
    /// The parsed command line arguments.
    args: Arguments,
}

impl Apply {
    /// Asks [`QUESTION`] on stderr and reads the answer from stdin. Only `y` means yes. The
    /// live output of `session` stays paused until the answer is read. Without input, for
    /// example from `/dev/null`, the answer is no.
    async fn ask(session: &Session) -> senn::Result<bool> {
        let _pause = session.pause();

        eprint!("{QUESTION} [y/N] ");
        std::io::stderr().flush()?;

        let mut answer = String::new();
        let mut stdin = BufReader::new(tokio::io::stdin());
        if stdin.read_line(&mut answer).await? == 0 {
            eprintln!(); // Without input, no Enter ends the line of the question.
        }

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
        let confirm = async || if yes { Ok(true) } else { Self::ask(session).await };

        herd.apply(confirm).await
    }
}
