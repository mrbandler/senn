//! Configure step: push host secrets over the tailnet, then deploy with deploy-rs.

use super::context::Context;
use super::job::Job;
use crate::error::Result;
use crate::event::{Step, step};
use crate::executor::{Command, Executor};
use crate::tools::ssh::Login;

/// Deploys one host of a herd.
pub struct Configure<'a, E: Executor> {
    /// The shared state of the herd.
    context: &'a Context<'a, E>,

    /// The host to deploy.
    host: &'a str,
}

impl<'a, E: Executor> Configure<'a, E> {
    /// The Configure job of `host` in the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E>, host: &'a str) -> Self {
        Self { context, host }
    }

    /// Pushes every secret of the host to `<senn.herd.secrets.dir>/<name>` over SSH. The base
    /// aspect creates that directory with mode 0700.
    ///
    /// The value goes over stdin, never into arguments, so it doesn't show up in process
    /// lists. The file gets mode 0600 and is replaced atomically. One SSH connection per
    /// secret.
    async fn push_secrets(&self, step: &Step) -> Result<()> {
        let host = self.host;
        let dir = &self.context.manifest.secrets.dir;

        for (name, reference) in &self.context.manifest.host(host)?.secrets {
            let value = self.context.secrets.read(reference, step).await?;

            // `name` is a `secrets::Name`, so it is safe inside this shell command.
            // umask 077 gives the file mode 0600; `mv` replaces the old file atomically.
            let file = format!("{dir}/{name}");
            let tmp = format!("{dir}/.{name}.tmp");
            let remote = format!("umask 077 && mkdir -p {dir} && chmod 700 {dir} && cat > {tmp} && mv {tmp} {file}");

            let login = Login(host).to_string();

            let args = self
                .context
                .known_hosts
                .options()
                .into_iter()
                .chain([login, remote]);

            let command = &Command::new(&self.context.manifest.tools.ssh)
                .args(args)
                .stdin(value)
                .build();

            self.context.executor.run(command, step).await?;
        }

        Ok(())
    }

    /// Deploys the host with deploy-rs.
    ///
    /// Checks are skipped: they would build Linux closures on the operator's machine. The
    /// deploy nodes build on the host and roll back if the host becomes unreachable.
    async fn deploy(&self, step: &Step) -> Result<()> {
        let target = format!("{}#{}", self.context.path.display(), self.host);
        let args = [
            target,
            "--skip-checks".to_owned(),
            "--ssh-opts".to_owned(),
            self.context.known_hosts.options_line(),
        ];

        let command = &Command::new(&self.context.manifest.tools.deploy)
            .args(args)
            .build();

        self.context.executor.run(command, step).await.map(drop)
    }
}

impl<E: Executor> Job for Configure<'_, E> {
    type Output = ();

    fn step(&self) -> Step {
        Step::new(step::Kind::Configure, Some(self.host))
    }

    /// Pushes the secrets of the host and deploys it.
    ///
    /// # Errors
    ///
    /// [`crate::Error::UnknownHost`], the errors of [`crate::tools::secrets::Secrets::read`],
    /// and the errors of [`Executor::run`] if SSH or deploy-rs fails.
    async fn run(&self, step: &Step) -> Result<()> {
        self.push_secrets(step).await?;
        self.deploy(step).await
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::Herd;
    use crate::error::Error;
    use crate::event::recorder::Recorder;
    use crate::executor::fake::Fake;
    use crate::flow::world::World;
    use crate::manifest::Manifest;
    use crate::manifest::tests::SAMPLE;

    fn step() -> Step {
        Step::new(step::Kind::Configure, None)
    }

    #[tokio::test]
    async fn pushes_each_secret_over_ssh_via_stdin() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let fake = Fake::new(|command| match command.program.as_str() {
            "backend" => Some(r#"{"value":"tskey"}"#.to_owned()),
            "ssh" => Some(String::new()),
            _ => None,
        });
        let context = Context::new(&fake, Path::new("/herd"), m);

        Configure::new(&context, "cloud-a")
            .push_secrets(&step())
            .await
            .unwrap();

        let ssh = fake
            .calls()
            .into_iter()
            .find(|c| c.program == "ssh")
            .unwrap();
        let n = ssh.args.len();
        assert_eq!(ssh.args[n - 2], "root@cloud-a");
        assert!(
            ssh.args
                .contains(&"UserKnownHostsFile=/herd/.known_hosts".to_owned())
        );
        assert_eq!(
            ssh.args[n - 1],
            "umask 077 && mkdir -p /var/lib/senn/secrets && chmod 700 /var/lib/senn/secrets \
             && cat > /var/lib/senn/secrets/.tailscale-authkey.tmp \
             && mv /var/lib/senn/secrets/.tailscale-authkey.tmp /var/lib/senn/secrets/tailscale-authkey"
        );
        assert_eq!(ssh.stdin.as_deref(), Some("tskey"));
        assert!(!ssh.args.iter().any(|a| a.contains("tskey")), "secret leaked into args");
    }

    #[tokio::test]
    async fn deploys_one_host() {
        let m = Manifest::parse(SAMPLE).unwrap();
        let fake = Fake::new(|_| Some(String::new()));
        let context = Context::new(&fake, Path::new("/herd"), m);

        Configure::new(&context, "cloud-a")
            .deploy(&step())
            .await
            .unwrap();

        let calls = fake.calls();
        assert_eq!(calls[0].program, "deploy");
        assert_eq!(
            calls[0].args,
            [
                "/herd#cloud-a",
                "--skip-checks",
                "--ssh-opts",
                "-o BatchMode=yes -o UserKnownHostsFile=/herd/.known_hosts -o StrictHostKeyChecking=accept-new -o HashKnownHosts=no"
            ]
        );
    }

    #[tokio::test]
    async fn failed_push_stops_before_the_next_secret() {
        let mut m = Manifest::parse(SAMPLE).unwrap();
        let host = m.hosts.get_mut("cloud-a").unwrap();
        host.secrets
            .insert("second".to_owned().try_into().unwrap(), "op://v/x/y".to_owned());
        let fake = Fake::new(|command| (command.program == "backend").then(|| r#"{"value":"v"}"#.to_owned()));
        let context = Context::new(&fake, Path::new("/herd"), m);

        let result = Configure::new(&context, "cloud-a")
            .push_secrets(&step())
            .await;

        assert!(matches!(result, Err(Error::Failed { .. })));
        assert_eq!(fake.programs().iter().filter(|p| *p == "ssh").count(), 1);
    }

    #[tokio::test]
    async fn deploy_one_host_pushes_only_its_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, World::unchanged);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .deploy(Some("cloud-a"))
            .await
            .unwrap();

        assert_eq!(World::steps(&fake), ["nix", "push", "deploy"]);
        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .deploy(Some("nope"))
            .await;
        assert!(matches!(result, Err(Error::UnknownHost(_))), "{result:?}");
    }
}
