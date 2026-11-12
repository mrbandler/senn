//! What the jobs of one run share.

use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::event::Step;
use crate::executor::{Command, Executor};
use crate::manifest::Manifest;
use crate::tools::http::Http;
use crate::tools::secrets::Secrets;
use crate::tools::ssh::{KnownHosts, Login};
use crate::tools::tailnet::Tailnet;
use crate::tools::tofu::Tofu;

/// One loaded herd and the means to work on it.
pub struct Context<'a, E: Executor> {
    /// Runs the tools.
    pub executor: &'a E,

    /// The herd repository, the root of its flake.
    pub path: PathBuf,

    /// The manifest of the herd.
    pub manifest: Manifest,

    /// The `.known_hosts` of the herd.
    pub known_hosts: KnownHosts,

    /// The secrets backend of the herd.
    pub secrets: Secrets<'a, E>,

    /// OpenTofu, for the roots of the herd.
    pub tofu: Tofu<'a, E>,
}

impl<'a, E: Executor> Context<'a, E> {
    /// The context of the herd at `path` with `manifest`.
    #[must_use]
    pub fn new(executor: &'a E, path: &Path, manifest: Manifest) -> Self {
        Self {
            executor,
            path: path.to_owned(),
            known_hosts: KnownHosts::new(path),
            secrets: Secrets::new(executor, &manifest.tools.backend),
            tofu: Tofu::new(executor, &manifest.tools.tofu),
            manifest,
        }
    }

    /// The herd's Senn state directory, `<herd>/.senn`. Git ignores it.
    #[must_use]
    pub fn state_dir(&self) -> PathBuf {
        self.path.join(super::STATE_DIR)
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
        Tailnet::new(
            Http::new(self.executor, &self.manifest.tools.curl),
            &self.secrets,
            &self.manifest.tailnet,
            &self.manifest.join,
        )
    }

    /// Checks whether `host` answers: root SSH to it over the tailnet works. Install and
    /// Join both ask this.
    ///
    /// A fresh machine is not on the tailnet yet. An installed host doesn't accept the
    /// install key. So a wrong "no answer" can't lead to wiping a running host.
    ///
    /// # Errors
    ///
    /// The errors of [`Executor::exec`] if `ssh` can't start. A failed connection is `false`.
    pub async fn answers(&self, host: &str, step: &Step) -> Result<bool> {
        let login = Login(host).to_string();

        let args = ["-o".to_owned(), self.connect_timeout()]
            .into_iter()
            .chain(self.known_hosts.options())
            .chain([login, "true".to_owned()]);

        let command = &Command::new(&self.manifest.tools.ssh).args(args).build();

        Ok(self.executor.exec(command, step).await?.code == Some(0))
    }

    /// The SSH option that bounds how long one connection attempt may take, from
    /// `senn.herd.install.connectTimeout`.
    #[must_use]
    pub fn connect_timeout(&self) -> String {
        format!("ConnectTimeout={}", self.manifest.install.connect_timeout)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::step;
    use crate::executor::fake::Fake;
    use crate::manifest::tests::SAMPLE;

    fn step() -> Step {
        Step::new(step::Kind::Install, Some("cloud-a"))
    }

    #[tokio::test]
    async fn a_host_answers_when_root_ssh_over_the_tailnet_works() {
        let m = Manifest::parse(SAMPLE).unwrap();

        let up = Fake::new(|_| Some(String::new()));
        let context = Context::new(&up, Path::new("/herd"), m.clone());
        assert!(context.answers("cloud-a", &step()).await.unwrap());
        assert_eq!(up.calls()[0].args.last().unwrap(), "true");
        assert!(up.calls()[0].args.contains(&"root@cloud-a".to_owned()));
        assert!(
            up.calls()[0]
                .args
                .contains(&"UserKnownHostsFile=/herd/.known_hosts".to_owned())
        );

        let down = Fake::new(|_| None);
        let context = Context::new(&down, Path::new("/herd"), m);
        assert!(!context.answers("cloud-a", &step()).await.unwrap());
    }
}
