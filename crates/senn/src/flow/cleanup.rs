//! Cleanup step: what a destroyed host leaves behind.

use super::context::Context;
use super::job::Job;
use crate::error::{Error, Result};
use crate::event::{Step, step};
use crate::executor::Executor;
use crate::tools::tailnet::Tailnet;

/// Removes the Tailscale devices and the `.known_hosts` key of one host.
pub struct Cleanup<'a, E: Executor> {
    /// The shared state of the herd.
    context: &'a Context<'a, E>,

    /// The host to clean up.
    host: &'a str,
}

impl<'a, E: Executor> Cleanup<'a, E> {
    /// The Cleanup job of `host` in the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E>, host: &'a str) -> Self {
        Self { context, host }
    }

    /// Removes what an old install of the host left behind: its Tailscale devices, then its
    /// `.known_hosts` key. Returns how many devices it removed.
    ///
    /// # Errors
    ///
    /// The errors of [`Tailnet::remove`] and [`crate::tools::ssh::KnownHosts::remove`].
    pub async fn remove(&self, tailnet: &Tailnet<'_, E>, step: &Step) -> Result<usize> {
        let context = self.context;

        let removed = tailnet
            .remove(self.host, &context.host_names(), step)
            .await?;
        context
            .known_hosts
            .remove(context.executor, &context.manifest.tools.ssh_keygen, self.host, step)
            .await?;

        Ok(removed)
    }

    /// Builds the tailnet client and removes what the host left behind.
    async fn clean(&self, step: &Step) -> Result<usize> {
        let tailnet = self.context.tailnet()?;
        self.remove(&tailnet, step).await
    }
}

impl<E: Executor> Job for Cleanup<'_, E> {
    type Output = usize;

    fn step(&self) -> Step {
        Step::new(step::Kind::Cleanup, Some(self.host))
    }

    /// Removes what the destroyed host left behind and returns how many devices it removed.
    ///
    /// # Errors
    ///
    /// [`Error::CleanupFailed`].
    async fn run(&self, step: &Step) -> Result<usize> {
        self.clean(step)
            .await
            .map_err(|cause| Error::cleanup(self.host, cause))
    }

    fn summary(&self, removed: &usize) -> Option<String> {
        Some(format!("{removed} devices removed"))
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
            .apply(|| Ok(true))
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
            .apply(|| Ok(true))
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
