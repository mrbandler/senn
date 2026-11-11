//! Configure step: push host secrets over the tailnet, then deploy with deploy-rs.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::event::{Event, Sink, Step, step};
use crate::executor::{Command, Executor};
use crate::flow::context::Context;
use crate::flow::schedule;

/// Where host secrets live on every host. The base aspect creates it with mode 0700.
const SECRETS_DIR: &str = "/var/lib/senn/secrets";

/// Deploys hosts of one herd.
pub struct Configure<'a, E: Executor, S: Sink> {
    /// The shared state of the herd.
    context: &'a Context<'a, E, S>,
}

impl<'a, E: Executor, S: Sink> Configure<'a, E, S> {
    /// The Configure job for the hosts of the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E, S>) -> Self {
        Self { context }
    }

    /// The Configure step of `host`.
    fn step(host: &str) -> Step {
        Step::new(step::Kind::Configure, Some(host))
    }

    /// The Configure steps of `hosts`.
    pub fn steps(&self, hosts: &[&str]) -> impl Iterator<Item = Step> {
        hosts.iter().map(|h| Self::step(h))
    }

    /// Pushes the secrets of `host` and deploys it, as its Configure step.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownHost`], the errors of [`crate::tools::secrets::Secrets::read`], and the
    /// errors of [`Executor::run`] if SSH or deploy-rs fails.
    pub async fn run(&self, host: &str) -> Result<()> {
        self.context
            .sink
            .step(Self::step(host), async |s| {
                self.push_secrets(host, s).await?;
                self.deploy(host, s).await
            })
            .await
    }

    /// Reports the Configure step of `host` as skipped `because` of an earlier failure; it
    /// never started.
    pub fn skip(&self, host: &str, because: &str) {
        self.context.sink.handle(&Event::Finished {
            step: Self::step(host),
            outcome: step::Outcome::Skipped(because.to_owned()),
            duration: Duration::ZERO,
        });
    }

    /// Reports skipped hosts as their Configure steps and turns the outcomes into the result
    /// of the run.
    ///
    /// # Errors
    ///
    /// [`Error::HostsFailed`] if any host did not succeed.
    pub fn finish(&self, outcomes: BTreeMap<String, schedule::Outcome>) -> Result<()> {
        let mut failed = Vec::new();
        for (host, outcome) in outcomes {
            if let schedule::Outcome::Skipped { because } = &outcome {
                self.skip(&host, &format!("{because} failed"));
            }
            if outcome != schedule::Outcome::Done {
                failed.push(host);
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(Error::HostsFailed(failed))
        }
    }

    /// Pushes every secret of `host` to `/var/lib/senn/secrets/<name>` over SSH.
    ///
    /// The value goes over stdin, never into arguments, so it doesn't show up in process
    /// lists. The file gets mode 0600 and is replaced atomically. One SSH connection per
    /// secret.
    async fn push_secrets(&self, host: &str, step: &Step) -> Result<()> {
        for (name, reference) in &self.context.manifest.host(host)?.secrets {
            let value = self.context.secrets.read(reference, step).await?;
            // `name` is a `secrets::Name`, so it is safe inside this shell command.
            // umask 077 gives the file mode 0600; `mv` replaces the old file atomically.
            let file = format!("{SECRETS_DIR}/{name}");
            let tmp = format!("{SECRETS_DIR}/.{name}.tmp");
            let remote = format!(
                "umask 077 && mkdir -p {SECRETS_DIR} && chmod 700 {SECRETS_DIR} && cat > {tmp} && mv {tmp} {file}"
            );
            self.context
                .executor
                .run(
                    &Command::new(&self.context.manifest.tools.ssh)
                        .args(
                            self.context
                                .known_hosts
                                .options()
                                .into_iter()
                                .chain([format!("root@{host}"), remote]),
                        )
                        .stdin(value)
                        .build(),
                    step,
                )
                .await?;
        }

        Ok(())
    }

    /// Deploys `host` with deploy-rs.
    ///
    /// Checks are skipped: they would build Linux closures on the operator's machine. The
    /// deploy nodes build on the host and roll back if the host becomes unreachable.
    async fn deploy(&self, host: &str, step: &Step) -> Result<()> {
        let target = format!("{}#{host}", self.context.path.display());

        self.context
            .executor
            .run(
                &Command::new(&self.context.manifest.tools.deploy)
                    .args([
                        target,
                        "--skip-checks".to_owned(),
                        "--ssh-opts".to_owned(),
                        self.context.known_hosts.options_line(),
                    ])
                    .build(),
                step,
            )
            .await
            .map(drop)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::Herd;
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
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), m);

        Configure::new(&context)
            .push_secrets("cloud-a", &step())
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
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), m);

        Configure::new(&context)
            .deploy("cloud-a", &step())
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
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), m);

        let result = Configure::new(&context)
            .push_secrets("cloud-a", &step())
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
