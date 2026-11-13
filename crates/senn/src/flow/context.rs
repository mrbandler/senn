//! What the jobs of one run share.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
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

    /// The tailnet client, if the herd has an OAuth client.
    tailnet: Option<Tailnet<'a, E>>,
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

        let tailnet = manifest.tailnet.oauth.clone().map(|oauth| {
            let http = Http::new(executor, &tools.curl);
            let tags = manifest.join.tags.clone();

            Tailnet::new(http, oauth, tags)
        });

        Self {
            executor,
            ssh,
            layout,
            secrets: Secrets::new(executor, &tools.backend),
            tofu: Tofu::new(executor, &tools.tofu),
            tailnet,
            manifest,
        }
    }

    /// The names of the herd's hosts.
    #[must_use]
    pub fn host_names(&self) -> Vec<&str> {
        self.manifest.hosts.keys().map(String::as_str).collect()
    }

    /// The tailnet client of the run; Install and Cleanup need it.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetOAuthMissing`] if the herd has no `senn.herd.tailnet.oauth`.
    pub const fn tailnet(&self) -> Result<&Tailnet<'a, E>> {
        match &self.tailnet {
            Some(tailnet) => Ok(tailnet),
            None => Err(Error::TailnetOAuthMissing),
        }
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

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::executor::fake::Fake;
    use crate::flow::world::World;
    use crate::manifest::tests::SAMPLE;

    #[test]
    fn without_oauth_the_tailnet_client_is_an_error() {
        let fake = Fake::new(|_| None);
        let json = World::without_oauth(SAMPLE);
        let manifest = Manifest::parse(&json).unwrap();
        let context = Context::new(&fake, Path::new("/herd"), manifest);

        let result = context.tailnet();

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)));
        assert_eq!(fake.calls().len(), 0);
    }
}
