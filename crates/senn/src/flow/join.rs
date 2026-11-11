//! Join step: waits for a freshly installed host on the tailnet.

use super::context::Context;
use super::install::Install;
use super::job::Job;
use crate::error::{Error, Result};
use crate::event::{Step, step};
use crate::executor::Executor;

/// Waits for one host of a herd.
pub struct Join<'a, E: Executor> {
    /// The shared state of the herd.
    context: &'a Context<'a, E>,

    /// The host to wait for.
    host: &'a str,
}

impl<'a, E: Executor> Join<'a, E> {
    /// The Join job of `host` in the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E>, host: &'a str) -> Self {
        Self { context, host }
    }

    /// Waits until the host answers over the tailnet, as long and as often as
    /// `senn.herd.join` says. A fresh install needs this: the host reboots and joins the
    /// tailnet on its own.
    ///
    /// # Errors
    ///
    /// The errors of [`Install::is_installed`], and [`Error::NotOnTailnet`] after the timeout.
    pub async fn wait_until_installed(&self, step: &Step) -> Result<()> {
        let wait = &self.context.manifest.join.wait;

        let installed = wait
            .until(async || Install::is_installed(self.context, self.host, step).await)
            .await?;

        if installed {
            Ok(())
        } else {
            Err(Error::NotOnTailnet(self.host.to_owned()))
        }
    }
}

impl<E: Executor> Job for Join<'_, E> {
    type Output = ();

    fn step(&self) -> Step {
        Step::new(step::Kind::Join, Some(self.host))
    }

    /// Waits for the host.
    ///
    /// # Errors
    ///
    /// The errors of [`Join::wait_until_installed`].
    async fn run(&self, step: &Step) -> Result<()> {
        self.wait_until_installed(step).await
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::path::Path;

    use super::*;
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
        let context = Context::new(&fake, Path::new("/herd"), manifest(60));

        Join::new(&context, "cloud-a")
            .wait_until_installed(&step())
            .await
            .unwrap();

        assert_eq!(probes.get(), 3);
    }

    #[tokio::test]
    async fn gives_up_when_the_host_never_answers() {
        let fake = Fake::new(|_| None);
        let context = Context::new(&fake, Path::new("/herd"), manifest(0));

        let result = Join::new(&context, "cloud-a")
            .wait_until_installed(&step())
            .await;

        assert!(
            matches!(result, Err(Error::NotOnTailnet(ref h)) if h == "cloud-a"),
            "{result:?}"
        );
    }
}
