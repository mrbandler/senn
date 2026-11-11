//! `senn deploy`.

use clap::Args;

use crate::commands::{Command, Herd};
use crate::session::Session;

/// The arguments of `senn deploy`.
#[derive(Debug, Clone, Args)]
pub struct Arguments {
    /// Only this host.
    pub host: Option<String>,
}

/// Pushes host secrets and deploys NixOS configurations.
pub struct Deploy {
    /// The parsed command line arguments.
    args: Arguments,
}

impl Command for Deploy {
    const NAME: &str = "deploy";

    type Args = Arguments;

    fn new(args: Self::Args) -> Self {
        Self { args }
    }

    async fn execute(self, herd: &Herd<'_>, _: &Session) -> senn::Result<()> {
        herd.deploy(self.args.host.as_deref()).await
    }
}
