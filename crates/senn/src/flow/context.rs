//! What the jobs of one run share.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::executor::Executor;
use crate::layout::Layout;
use crate::manifest::Manifest;
use crate::tools::http::Http;
use crate::tools::secrets::Secrets;
use crate::tools::ssh::{Fresh, Known, Ssh};
use crate::tools::tailnet::Tailnet;
use crate::tools::tofu::Tofu;

/// One loaded herd and the means to work on it.
pub struct Context<'a, E: Executor> {
    /// Runs the tools.
    pub executor: &'a E,

    /// Where Senn keeps its files in the herd repository.
    pub layout: Layout,

    /// The manifest of the herd.
    pub manifest: Manifest,

    /// SSH to the hosts of the herd.
    pub ssh: Ssh<'a, E, Known>,

    /// The secrets backend of the herd.
    pub secrets: Secrets<'a, E>,

    /// OpenTofu, for the roots of the herd.
    pub tofu: Tofu<'a, E>,
}

impl<'a, E: Executor> Context<'a, E> {
    /// The context of the herd at `path` with `manifest`.
    #[must_use]
    pub fn new(executor: &'a E, path: &Path, manifest: Manifest) -> Self {
        let layout = Layout::new(path);
        let tools = &manifest.tools;

        let ssh = Ssh::known(
            executor,
            &tools.ssh,
            &tools.ssh_keygen,
            layout.known_hosts(),
            manifest.install.connect_timeout,
        );

        Self {
            executor,
            ssh,
            layout,
            secrets: Secrets::new(executor, &manifest.tools.backend),
            tofu: Tofu::new(executor, &manifest.tools.tofu),
            manifest,
        }
    }

    /// The names of the herd's hosts.
    #[must_use]
    pub fn host_names(&self) -> Vec<&str> {
        self.manifest.hosts.keys().map(String::as_str).collect()
    }

    /// The tailnet client; only installs and destroys need it. Building it makes no request.
    ///
    /// # Errors
    ///
    /// The errors of [`Tailnet::new`].
    pub fn tailnet(&self) -> Result<Tailnet<'_, E>> {
        let http = Http::new(self.executor, &self.manifest.tools.curl);

        Tailnet::new(http, &self.secrets, &self.manifest.tailnet, &self.manifest.join.tags)
    }

    /// The SSH client for a fresh server that logs in only with the install key at `key`.
    #[must_use]
    pub fn fresh_ssh(&self, key: PathBuf) -> Ssh<'a, E, Fresh> {
        Ssh::fresh(
            self.executor,
            &self.manifest.tools.ssh,
            key,
            self.manifest.install.connect_timeout,
        )
    }
}
