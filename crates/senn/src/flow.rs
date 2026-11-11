//! What runs when: the workflows, their order and their schedule.
//!
//! The `senn` workflows on one herd: plan, apply (create, install, configure) and deploy.
//! [`Herd`] only knows the order of the jobs; each job has its own type.

pub mod cleanup;
pub mod configure;
pub mod context;
pub mod evaluate;
pub mod install;
pub mod join;
pub mod plan;
pub mod provision;
pub mod schedule;

#[cfg(test)]
mod world;

use std::path::Path;

use futures_util::FutureExt;

use crate::error::{Error, Result};
use crate::event::{Event, Sink, Step};
use crate::executor::Executor;
use crate::flow::cleanup::Cleanup;
use crate::flow::configure::Configure;
use crate::flow::context::Context;
use crate::flow::evaluate::Evaluate;
use crate::flow::install::Install;
use crate::flow::join::Join;
use crate::flow::plan::Plan;
use crate::flow::provision::Provision;
use crate::flow::schedule::Schedule;
use crate::manifest::Manifest;
use crate::tools::tofu::Addresses;

/// One herd: its repository and its manifest.
pub struct Herd<'a, E: Executor, S: Sink> {
    /// The shared state of the jobs of this herd.
    context: Context<'a, E, S>,
}

impl<'a, E: Executor, S: Sink> Herd<'a, E, S> {
    /// Loads the herd at `path` by building its manifest with Nix, as the Evaluate step.
    ///
    /// # Errors
    ///
    /// The errors of [`Evaluate::run`].
    pub async fn load(executor: &'a E, sink: &'a S, path: &Path) -> Result<Self> {
        let manifest = Evaluate::new(executor, sink).run(path).await?;

        Ok(Self {
            context: Context::new(executor, sink, path, manifest),
        })
    }

    /// The manifest of the herd.
    #[must_use]
    pub const fn manifest(&self) -> &Manifest {
        &self.context.manifest
    }

    /// Shows what would change in the core root, without changing anything.
    ///
    /// # Errors
    ///
    /// The errors of [`Plan::run`].
    pub async fn plan(&self) -> Result<()> {
        Plan::new(&self.context).run().await.map(drop)
    }

    /// Brings every host to its declared state:
    ///
    /// 1. Plan the core root; if it changes anything and `confirm` returns `true`, apply
    ///    exactly that plan (Provision).
    /// 2. For every host the plan destroyed: remove its Tailscale devices and its `.known_hosts` key (Cleanup).
    /// 3. For every host at the same time: install it if it is not on the tailnet (once the
    ///    server accepts the install key, its old devices and its `.known_hosts` key are removed first), wait for it to
    ///    join, push its secrets and deploy it. A failed host stops only its own pipeline.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetOAuthMissing`] if the plan creates or destroys a host and the herd has no
    /// `senn.herd.tailnet.oauth`, and [`Error::Aborted`] if `confirm` returns `false`, both
    /// before anything changes; the errors of the Plan and Provision steps and
    /// [`Error::CleanupFailed`], which stop the run; [`Error::UnknownHost`] if a host of
    /// the manifest has no address, before any pipeline starts; [`Error::HostsFailed`] if any
    /// host pipeline failed.
    pub async fn apply(&self, confirm: &dyn Fn() -> Result<bool>) -> Result<()> {
        let context = &self.context;
        let configure = Configure::new(context);
        let plan = Plan::new(context);
        let findings = plan.run().await?;
        plan.check(&findings)?;
        if findings.changes && !confirm()? {
            return Err(Error::Aborted);
        }

        let provision = Provision::new(context, &findings);
        let cleanup = Cleanup::new(context);
        let hosts = context.names();
        let mut steps: Vec<Step> = provision.step().into_iter().collect();
        steps.extend(cleanup.steps(&findings.destroyed));
        steps.extend(configure.steps(&hosts));
        context.sink.handle(&Event::Planned(steps));

        let addresses = provision.run().await?;
        cleanup.run(&findings.destroyed).await?;

        let mut schedule = Schedule::new();
        for host in hosts {
            let addr = addresses
                .get(host)
                .ok_or_else(|| Error::UnknownHost(host.to_owned()))?;
            let pipeline = self.pipeline(&configure, host, addr).boxed_local();
            schedule.add(host.to_owned(), Vec::new(), pipeline);
        }

        configure.finish(schedule.run().await)
    }

    /// Pushes secrets and deploys `host`, or every host at the same time. No OpenTofu.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownHost`], and [`Error::HostsFailed`] if any host failed.
    pub async fn deploy(&self, host: Option<&str>) -> Result<()> {
        let context = &self.context;
        let configure = Configure::new(context);
        let hosts = match host {
            Some(h) => vec![context.manifest.host(h).map(|_| h)?],
            None => context.names(),
        };
        context
            .sink
            .handle(&Event::Planned(configure.steps(&hosts).collect()));

        let mut schedule = Schedule::new();
        for host in hosts {
            schedule.add(host.to_owned(), Vec::new(), configure.run(host).boxed_local());
        }

        configure.finish(schedule.run().await)
    }

    /// Install (only if the host is not on the tailnet), Join (only after an install), then
    /// Configure, for one host. A failed Install or Join finishes Configure as skipped.
    async fn pipeline(&self, configure: &Configure<'_, E, S>, host: &str, addr: &Addresses) -> Result<()> {
        let context = &self.context;
        let fresh = Install::new(context)
            .run(host, addr)
            .await
            .inspect_err(|_| configure.skip(host, "install failed"))?;
        if fresh {
            Join::new(context)
                .run(host)
                .await
                .inspect_err(|_| configure.skip(host, "join failed"))?;
        }

        configure.run(host).await
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::recorder::Recorder;
    use crate::event::step;
    use crate::flow::world::World;
    use crate::manifest::tests::SAMPLE;

    #[tokio::test]
    async fn a_failing_host_does_not_stop_the_others() {
        let dir = tempfile::tempdir().unwrap();
        // cloud-b's deploy fails.
        let fake = World::fake(dir.path(), &World::two_hosts(), |command| {
            (command.program == "deploy" && command.args[0].ends_with("#cloud-b")).then_some(None)
        });
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await;

        assert!(
            matches!(&result, Err(Error::HostsFailed(h)) if h == &["cloud-b".to_owned()]),
            "{result:?}"
        );
        let deploys: Vec<_> = fake
            .calls()
            .into_iter()
            .filter(|c| c.program == "deploy")
            .map(|c| c.args[0].clone())
            .collect();
        assert_eq!(deploys.len(), 2, "both hosts deployed: {deploys:?}");
    }

    #[tokio::test]
    async fn the_plan_announces_the_coming_steps() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), &World::two_hosts(), |_| None);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let planned = recorder.events().into_iter().find_map(|e| match e {
            Event::Planned(steps) => Some(steps.into_iter().map(|s| s.label()).collect::<Vec<_>>()),
            _ => None,
        });
        assert_eq!(
            planned.unwrap(),
            ["provision", "cleanup cloud-c", "configure cloud-a", "configure cloud-b"]
        );
    }

    #[tokio::test]
    async fn apply_runs_create_install_configure_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        assert_eq!(
            World::steps(&fake),
            [
                "nix",
                "tofu init",
                "tofu plan",
                "tofu show",
                "tofu show",
                "tofu apply",
                "tofu output",
                "curl",
                "curl",
                "delete device",
                "probe",
                "key check",
                "curl",
                "curl",
                "delete device",
                "nixos-anywhere",
                "probe",
                "push",
                "deploy"
            ]
        );
    }

    #[tokio::test]
    async fn apply_reports_each_step_kind_as_a_step() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await
            .unwrap();

        let started: Vec<String> = recorder
            .events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Started(s) => Some(s.label()),
                _ => None,
            })
            .collect();
        assert_eq!(
            started,
            [
                "evaluate",
                "plan",
                "provision",
                "cleanup cloud-c",
                "install cloud-a",
                "join cloud-a",
                "configure cloud-a"
            ]
        );
    }

    #[tokio::test]
    async fn declining_the_plan_aborts_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(false))
            .await;

        assert!(matches!(result, Err(Error::Aborted)), "{result:?}");
        assert_eq!(
            World::steps(&fake),
            ["nix", "tofu init", "tofu plan", "tofu show", "tofu show"]
        );
    }

    #[tokio::test]
    async fn no_changes_skips_confirmation_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, World::unchanged);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await
            .unwrap();

        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn a_failed_install_skips_the_configure_step() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |command| {
            (command.program == "nixos-anywhere").then_some(None)
        });
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| Ok(true))
            .await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert!(matches!(
            World::finished(&recorder, "configure cloud-a"),
            step::Outcome::Skipped(reason) if reason == "install failed"
        ));
    }

    #[tokio::test]
    async fn a_failed_join_skips_the_configure_step() {
        let dir = tempfile::tempdir().unwrap();
        // The host never answers over the tailnet.
        let fake = World::fake(dir.path(), SAMPLE, |command| {
            let probe = command.args.last().is_some_and(|a| a == "true")
                && !command.args.contains(&"IdentitiesOnly=yes".to_owned());
            (command.program == "ssh" && probe).then_some(None)
        });
        let recorder = Recorder::default();
        let mut herd = Herd::load(&fake, &recorder, dir.path()).await.unwrap();
        herd.context.manifest.join.wait.timeout = 0;

        let result = herd.apply(&|| Ok(true)).await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert!(matches!(
            World::finished(&recorder, "configure cloud-a"),
            step::Outcome::Skipped(reason) if reason == "join failed"
        ));
    }
}
