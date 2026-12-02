//! `senn plan`.

use clap::Args;

use crate::commands::{Command, Herd};
use crate::session::Session;

/// The arguments of `senn plan`.
#[derive(Debug, Clone, Args)]
pub struct Arguments {
    /// Print the complete OpenTofu plan, not only the summary.
    #[arg(long)]
    pub diff: bool,
}

/// Shows what would change in the core root.
pub struct Plan {
    /// The parsed command line arguments.
    args: Arguments,
}

impl Command for Plan {
    const NAME: &str = "plan";

    type Args = Arguments;

    fn new(args: Self::Args) -> Self {
        Self { args }
    }

    fn diff(&self) -> bool {
        self.args.diff
    }

    async fn execute(self, herd: &Herd<'_>, _: &Session) -> senn::Result<()> {
        herd.plan().await
    }
}
