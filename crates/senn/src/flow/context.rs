//! What the jobs of one run share.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::event::Sink;
use crate::manifest::Manifest;
use crate::runner::Runner;
use crate::tools::http::Http;
use crate::tools::secrets::Secrets;
use crate::tools::ssh::KnownHosts;
use crate::tools::tailnet::Tailnet;

/// One loaded herd and the means to work on it.
pub struct Context<'a, R: Runner, S: Sink> {
    /// Runs the tools.
    pub runner: &'a R,

    /// Where the steps are reported.
    pub sink: &'a S,

    /// The herd repository, the root of its flake.
    pub path: PathBuf,

    /// The manifest of the herd.
    pub manifest: Manifest,

    /// The `.known_hosts` of the herd.
    pub known_hosts: KnownHosts,

    /// The secrets backend of the herd.
    pub secrets: Secrets<'a, R>,
}

impl<'a, R: Runner, S: Sink> Context<'a, R, S> {
    /// The context of the herd at `path` with `manifest`.
    #[must_use]
    pub fn new(runner: &'a R, sink: &'a S, path: &Path, manifest: Manifest) -> Self {
        Self {
            runner,
            sink,
            path: path.to_owned(),
            known_hosts: KnownHosts::new(path),
            secrets: Secrets::new(runner, &manifest.tools.backend),
            manifest,
        }
    }

    /// The names of the herd's hosts.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.manifest.hosts.keys().map(String::as_str).collect()
    }

    /// The tailnet client; only installs and destroys need it. Building it makes no request.
    ///
    /// # Errors
    ///
    /// The errors of [`Tailnet::new`].
    pub fn tailnet(&self) -> Result<Tailnet<'_, R>> {
        Tailnet::new(
            Http::new(self.runner, &self.manifest.tools.curl),
            &self.secrets,
            &self.manifest.tailnet,
            &self.manifest.join,
        )
    }
}
