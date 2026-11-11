//! Join step: waits for a freshly installed host on the tailnet.

use std::time::Instant;

use crate::error::{Error, Result};
use crate::event::{Sink, Step, step};
use crate::executor::Executor;
use crate::flow::context::Context;
use crate::flow::install::Install;

/// Waits for hosts of one herd.
pub struct Join<'a, E: Executor, S: Sink> {
    /// The shared state of the herd.
    context: &'a Context<'a, E, S>,
}

impl<'a, E: Executor, S: Sink> Join<'a, E, S> {
    /// The Join job for the hosts of the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E, S>) -> Self {
        Self { context }
    }

    /// Waits for `host`, as its Join step.
    ///
    /// # Errors
    ///
    /// The errors of [`Join::wait_until_installed`].
    pub async fn run(&self, host: &str) -> Result<()> {
        self.context
            .sink
            .step(Step::new(step::Kind::Join, Some(host)), async |s| {
                self.wait_until_installed(host, s).await
            })
            .await
    }

    /// Waits until `host` answers over the tailnet, as long and as often as
    /// `senn.herd.join` says. A fresh install needs this: the host reboots and joins the
    /// tailnet on its own.
    ///
    /// # Errors
    ///
    /// The errors of [`Install::is_installed`], and [`Error::NotOnTailnet`] after the timeout.
    pub async fn wait_until_installed(&self, host: &str, step: &Step) -> Result<()> {
        let install = Install::new(self.context);
        let wait = &self.context.manifest.join.wait;
        let start = Instant::now();
        loop {
            if install.is_installed(host, step).await? {
                return Ok(());
            }
            if start.elapsed() >= wait.timeout() {
                return Err(Error::NotOnTailnet(host.to_owned()));
            }
            tokio::time::sleep(wait.interval()).await;
        }
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::event::recorder::Recorder;
    use crate::executor::fake::Fake;
    use crate::manifest::Manifest;
    use crate::manifest::tests::SAMPLE;

    fn step() -> Step {
        Step::new(step::Kind::Join, Some("cloud-a"))
    }

    /// The manifest of [`SAMPLE`], with a join wait of `timeout` seconds and no pause.
    fn manifest(timeout: u64) -> Manifest {
        let mut m = Manifest::parse(SAMPLE).unwrap();
        m.join.wait.timeout = timeout;
        m.join.wait.interval = 0;
        m
    }

    #[tokio::test]
    async fn waits_until_the_host_answers_over_the_tailnet() {
        let probes = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = probes.clone();
        // The third probe succeeds.
        let fake = Fake::new(move |_| {
            counted.set(counted.get() + 1);
            (counted.get() >= 3).then(String::new)
        });
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), manifest(60));

        Join::new(&context)
            .wait_until_installed("cloud-a", &step())
            .await
            .unwrap();

        assert_eq!(probes.get(), 3);
    }

    #[tokio::test]
    async fn gives_up_when_the_host_never_answers() {
        let fake = Fake::new(|_| None);
        let recorder = Recorder::default();
        let context = Context::new(&fake, &recorder, Path::new("/herd"), manifest(0));

        let result = Join::new(&context)
            .wait_until_installed("cloud-a", &step())
            .await;

        assert!(
            matches!(result, Err(Error::NotOnTailnet(ref h)) if h == "cloud-a"),
            "{result:?}"
        );
    }
}
