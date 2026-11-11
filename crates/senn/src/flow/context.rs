//! What the jobs of one run share.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::event::Sink;
use crate::executor::Executor;
use crate::manifest::Manifest;
use crate::tools::http::Http;
use crate::tools::secrets::Secrets;
use crate::tools::ssh::KnownHosts;
use crate::tools::tailnet::Tailnet;

/// One loaded herd and the means to work on it.
pub struct Context<'a, E: Executor, S: Sink> {
    /// Runs the tools.
    pub executor: &'a E,

    /// Where the steps are reported.
    pub sink: &'a S,

    /// The herd repository, the root of its flake.
    pub path: PathBuf,

    /// The manifest of the herd.
    pub manifest: Manifest,

    /// The `.known_hosts` of the herd.
    pub known_hosts: KnownHosts,

    /// The secrets backend of the herd.
    pub secrets: Secrets<'a, E>,
}

impl<'a, E: Executor, S: Sink> Context<'a, E, S> {
    /// The context of the herd at `path` with `manifest`.
    #[must_use]
    pub fn new(executor: &'a E, sink: &'a S, path: &Path, manifest: Manifest) -> Self {
        Self {
            executor,
            sink,
            path: path.to_owned(),
            known_hosts: KnownHosts::new(path),
            secrets: Secrets::new(executor, &manifest.tools.backend),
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
    pub fn tailnet(&self) -> Result<Tailnet<'_, E>> {
        Tailnet::new(
            Http::new(self.executor, &self.manifest.tools.curl),
            &self.secrets,
            &self.manifest.tailnet,
            &self.manifest.join,
        )
    }
}
