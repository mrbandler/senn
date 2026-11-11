//! Cleanup steps: what destroyed hosts leave behind.

use crate::error::{Error, Result};
use crate::event::{Sink, Step, step};
use crate::executor::Executor;
use crate::flow::context::Context;
use crate::tools::tailnet::Tailnet;

/// Removes the Tailscale devices and the `.known_hosts` keys of destroyed hosts.
pub struct Cleanup<'a, E: Executor, S: Sink> {
    /// The shared state of the herd.
    context: &'a Context<'a, E, S>,
}

impl<'a, E: Executor, S: Sink> Cleanup<'a, E, S> {
    /// The Cleanup job for the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E, S>) -> Self {
        Self { context }
    }

    /// The Cleanup step of `host`.
    fn step(host: &str) -> Step {
        Step::new(step::Kind::Cleanup, Some(host))
    }

    /// The Cleanup steps of the destroyed `hosts`.
    pub fn steps(&self, hosts: &[String]) -> impl Iterator<Item = Step> {
        hosts.iter().map(|h| Self::step(h))
    }

    /// Cleans up the destroyed `hosts`, one after the other. The first failure stops the run.
    ///
    /// # Errors
    ///
    /// [`Error::CleanupFailed`].
    pub async fn run(&self, hosts: &[String]) -> Result<()> {
        for host in hosts {
            self.context
                .sink
                .summarized(
                    Self::step(host),
                    async |s| self.clean(host, s).await,
                    |n| format!("{n} devices removed"),
                )
                .await?;
        }

        Ok(())
    }

    /// Removes what an old install of `host` left behind: its Tailscale devices, then its
    /// `.known_hosts` key. Returns how many devices it removed.
    ///
    /// # Errors
    ///
    /// The errors of [`Tailnet::remove`] and [`crate::tools::ssh::KnownHosts::remove`].
    pub async fn remove(&self, tailnet: &Tailnet<'_, E>, host: &str, step: &Step) -> Result<usize> {
        let context = self.context;
        let removed = tailnet.remove(host, &context.names(), step).await?;
        context
            .known_hosts
            .remove(context.executor, &context.manifest.tools.ssh_keygen, host, step)
            .await?;

        Ok(removed)
    }

    /// The work of the Cleanup step of `host`.
    async fn clean(&self, host: &str, step: &Step) -> Result<usize> {
        async {
            let tailnet = self.context.tailnet()?;
            self.remove(&tailnet, host, step).await
        }
        .await
        .map_err(|cause| Error::cleanup(host, cause))
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use miette::Diagnostic;

    use crate::Herd;
    use crate::error::Error;
    use crate::event::recorder::Recorder;
    use crate::event::step::Outcome;
    use crate::event::{Event, Step};
    use crate::flow::world::World;
    use crate::manifest::tests::SAMPLE;

    #[tokio::test]
    async fn a_destroyed_host_loses_its_device_in_a_cleanup_step() {
        let dir = tempfile::tempdir().unwrap();
        // The plan's hosts_before has cloud-a and cloud-c; the manifest only cloud-a.
        let fake = World::fake(dir.path(), SAMPLE, |_| None);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let cleanup = recorder.events().into_iter().find_map(|e| match e {
            Event::Started(s) if s.label() == "cleanup cloud-c" => Some(s),
            _ => None,
        });
        let cleanup = cleanup.expect("a cleanup step for cloud-c");
        let planned = recorder.events().into_iter().find_map(|e| match e {
            Event::Planned(steps) => Some(steps),
            _ => None,
        });
        assert!(planned.unwrap().contains(&cleanup), "announced as the step it runs as");
        let deletes: Vec<Step> = fake
            .calls()
            .into_iter()
            .zip(fake.steps())
            .filter(|(c, _)| {
                c.stdin
                    .as_deref()
                    .is_some_and(|i| i.contains("request = \"DELETE\""))
            })
            .map(|(_, s)| s)
            .collect();
        assert!(deletes.contains(&cleanup), "{deletes:?}");
    }

    #[tokio::test]
    async fn a_failed_cleanup_stops_before_the_host_pipelines() {
        let dir = tempfile::tempdir().unwrap();
        // Listing devices fails during the cleanup; the install never lists them first.
        let fake = World::fake(dir.path(), SAMPLE, |command| {
            (command.program == "curl"
                && command
                    .stdin
                    .as_deref()
                    .is_some_and(|i| i.contains("request = \"GET\"")))
            .then(|| Some("\n403".to_owned()))
        });

        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await;

        let Err(Error::Step(err)) = &result else {
            panic!("no step error: {result:?}");
        };
        assert!(
            matches!(&**err, Error::CleanupFailed { cause, .. } if matches!(**cause, Error::TailnetScope)),
            "{err:?}"
        );
        assert!(!World::steps(&fake).contains(&"nixos-anywhere".to_owned()));
        let Outcome::Failed(err) = World::finished(&recorder, "cleanup cloud-c") else {
            panic!("the cleanup did not fail");
        };
        let message = err.to_string();
        assert!(message.contains("may not remove devices"), "{message}");
        let help = err.help().unwrap().to_string();
        assert!(help.contains("devices:core"), "{help}");
        assert!(help.contains("Tailscale admin console"), "{help}");
        assert!(help.contains("`ssh-keygen -R cloud-c -f .known_hosts`"), "{help}");
    }
}
