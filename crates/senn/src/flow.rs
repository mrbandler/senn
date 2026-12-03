//! What runs when: the workflows, their order and their schedule.
//!
//! The `senn` workflows on one herd: plan, apply (create, install and deploy every host) and deploy (without OpenTofu).
//! [`Herd`] only knows the order of the jobs; each job has its own type.

mod cleanup;
mod context;
mod deploy;
mod evaluate;
mod install;
mod job;
mod join;
mod plan;
mod provision;
mod schedule;

#[cfg(test)]
mod world;

use std::path::Path;

use cleanup::Cleanup;
use context::Context;
use deploy::Deploy;
use evaluate::Evaluate;
use install::Install;
use job::Job;
use join::Join;
use plan::Plan;
use provision::Provision;
use schedule::Schedule;

use crate::error::{Error, Result};
use crate::event::{Event, Sink, Step};
use crate::executor::Executor;
use crate::manifest::Manifest;
use crate::tools::tofu::Addresses;

/// One herd: its repository and its manifest.
pub struct Herd<'a, E: Executor, S: Sink> {
    /// The shared state of the jobs of this herd.
    context: Context<'a, E>,

    /// Where the steps are reported.
    sink: &'a S,
}

impl<'a, E: Executor, S: Sink> Herd<'a, E, S> {
    /// Loads the herd at `path` by building its manifest with Nix, as the Evaluate step.
    ///
    /// # Errors
    ///
    /// [`Error::Step`] if Nix can't build the manifest or the manifest doesn't parse.
    pub async fn load(executor: &'a E, sink: &'a S, path: &Path) -> Result<Self> {
        let manifest = Evaluate::new(executor, path).execute(sink).await?;

        Ok(Self {
            context: Context::new(executor, path, manifest),
            sink,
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
    /// The errors of the Plan step, as [`Error::Step`].
    pub async fn plan(&self) -> Result<()> {
        let (_, findings) = Plan::new(&self.context).execute(self.sink).await?;
        self.sink.handle(&Event::Plan(findings.summary));

        Ok(())
    }

    /// Brings every host to its declared state:
    ///
    /// 1. Plan the core root; if it changes anything and `confirm` returns `true`, apply
    ///    exactly that plan (Provision).
    /// 2. For every host the plan destroyed: remove its Tailscale devices and its
    ///    `.known_hosts` key (Cleanup).
    /// 3. For every host at the same time: install it if it is not on the tailnet (once the
    ///    server accepts the install key, its old devices and its `.known_hosts` key are
    ///    removed first), wait for it to join, push its secrets and deploy it. A failed host
    ///    stops only its own pipeline.
    ///
    /// # Errors
    ///
    /// [`Error::TailnetOAuthMissing`] if the herd has no `senn.herd.tailnet.oauth`, at once
    /// before Plan; [`Error::Aborted`] if `confirm` returns `false`, before anything changes;
    /// the errors of the Plan and Provision steps and [`Error::CleanupFailed`], which stop the
    /// run; [`Error::UnknownHost`] if a host of the manifest has no address, before any
    /// pipeline starts; [`Error::HostsFailed`] if any host pipeline failed.
    pub async fn apply(&self, confirm: impl AsyncFnOnce() -> Result<bool>) -> Result<()> {
        let context = &self.context;
        let sink = self.sink;

        // Install and Cleanup need the tailnet client. Which hosts they touch is known only
        // during the run (a replaced server, a host that is down), so fail before Plan.
        context.tailnet()?;

        // Generate a plan
        let (core, findings) = Plan::new(context).execute(sink).await?;
        sink.handle(&Event::Plan(findings.summary.clone()));
        if findings.changes() && !confirm().await? {
            return Err(Error::Aborted);
        }

        // Set up jobs
        let hosts = context.host_names();
        let provision = Provision::new(&core, &findings.summary);
        let cleanups: Vec<_> = findings
            .destroys
            .iter()
            .map(|host| Cleanup::new(context, host))
            .collect();
        let deploys = hosts.iter().map(|host| Deploy::new(context, host).step());

        // Set up steps
        let mut steps: Vec<Step> = Vec::new();
        if findings.changes() {
            steps.push(provision.step());
        }
        steps.extend(cleanups.iter().map(Job::step));
        steps.extend(deploys);
        sink.handle(&Event::Planned(steps));

        // Run provisioning
        let addresses = match findings.addresses {
            Some(addresses) => addresses,
            None => provision.execute(sink).await?,
        };

        // Run cleanups
        for cleanup in &cleanups {
            cleanup.execute(sink).await?;
        }

        // Schedule the host pipelines
        let mut schedule = Schedule::new(context.manifest.parallel);
        for host in hosts {
            let addr = addresses
                .get(host)
                .ok_or_else(|| Error::UnknownHost(host.to_owned()))?;

            schedule.add(host, self.pipeline(host, addr));
        }

        schedule.run().await
    }

    /// Pushes secrets and deploys `host`, or every host at the same time. No OpenTofu.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownHost`], and [`Error::HostsFailed`] if any host failed.
    pub async fn deploy(&self, host: Option<&str>) -> Result<()> {
        let context = &self.context;
        let sink = self.sink;

        let hosts = match host {
            Some(h) => vec![context.manifest.host(h).map(|_| h)?],
            None => context.host_names(),
        };

        let deploys: Vec<_> = hosts
            .iter()
            .map(|host| Deploy::new(context, host))
            .collect();

        let steps = deploys.iter().map(Job::step).collect();
        sink.handle(&Event::Planned(steps));

        let mut schedule = Schedule::new(context.manifest.parallel);
        for (host, deploy) in hosts.into_iter().zip(&deploys) {
            schedule.add(host, deploy.execute(sink));
        }

        schedule.run().await
    }

    /// Install (only if the host is not on the tailnet), Join (only after an install), then
    /// Deploy, for one host. A failed Install or Join finishes Deploy as skipped.
    async fn pipeline(&self, host: &str, addr: &Addresses) -> Result<()> {
        let context = &self.context;
        let sink = self.sink;
        let deploy = Deploy::new(context, host);

        let fresh = Install::new(context, host, addr)
            .execute(sink)
            .await
            .inspect_err(|_| deploy.skip(sink, "install failed"))?;

        if fresh {
            Join::new(context, host)
                .execute(sink)
                .await
                .inspect_err(|_| deploy.skip(sink, "join failed"))?;
        }

        deploy.execute(sink).await
    }
}

#[cfg(test)]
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
            .apply(async || Ok(true))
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
            .apply(async || Ok(true))
            .await
            .unwrap();

        let planned = recorder.events().into_iter().find_map(|e| match e {
            Event::Planned(steps) => Some(steps.into_iter().map(|s| s.label()).collect::<Vec<_>>()),
            _ => None,
        });
        assert_eq!(
            planned.unwrap(),
            ["provision", "cleanup cloud-c", "deploy cloud-a", "deploy cloud-b"]
        );
    }

    #[tokio::test]
    async fn apply_runs_create_install_deploy_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(async || Ok(true))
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
                "create key",
                "curl",
                "delete device",
                "key check",
                "nixos-anywhere",
                "probe",
                "push",
                "probe",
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
            .apply(async || Ok(true))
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
                "deploy cloud-a"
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
            .apply(async || Ok(false))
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
            .apply(async || panic!("must not ask"))
            .await
            .unwrap();

        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn without_oauth_apply_fails_before_any_tofu_call() {
        let dir = tempfile::tempdir().unwrap();
        // The plan would have no changes.
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), World::unchanged);

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(async || panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)), "{result:?}");
        assert_eq!(World::steps(&fake), ["nix"]);
    }

    #[tokio::test]
    async fn without_oauth_a_replaced_host_fails_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        // The plan replaces cloud-a, which stays in the hosts before the plan.
        let plan = r#"{"format_version":"1.2",
          "resource_changes":[{"address":"hcloud_server.cloud-a","type":"hcloud_server",
            "change":{"actions":["delete","create"],"after":{}}}],
          "output_changes":{"hosts":{"before":{"cloud-a":{}}}}}"#;
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), move |command| {
            (command.program == "tofu" && command.args.contains(&"-json".to_owned())).then(|| Some(plan.to_owned()))
        });

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(async || panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)), "{result:?}");
        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn without_oauth_plan_and_deploy_work() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), World::installed);
        let recorder = Recorder::default();
        let herd = Herd::load(&fake, &recorder, dir.path()).await.unwrap();

        herd.plan().await.unwrap();
        herd.deploy(None).await.unwrap();

        assert!(!fake.programs().contains(&"curl".to_owned()));
    }

    #[tokio::test]
    async fn deploy_reaches_every_host_and_a_failed_one_stops_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), &World::two_hosts(), |command| {
            let failed = command.program == "deploy" && command.args[0].ends_with("#cloud-a");

            failed.then_some(None).or_else(|| World::installed(command))
        });
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .deploy(None)
            .await;

        assert!(
            matches!(&result, Err(Error::HostsFailed(h)) if h == &["cloud-a".to_owned()]),
            "{result:?}"
        );
        let planned = recorder.events().into_iter().find_map(|e| match e {
            Event::Planned(steps) => Some(steps.into_iter().map(|s| s.label()).collect::<Vec<_>>()),
            _ => None,
        });
        assert_eq!(planned.unwrap(), ["deploy cloud-a", "deploy cloud-b"]);
        let targets: Vec<String> = fake
            .calls()
            .into_iter()
            .filter(|c| c.program == "deploy")
            .map(|c| c.args[0].rsplit('#').next().unwrap().to_owned())
            .collect();
        assert_eq!(targets.len(), 2, "{targets:?}");
        assert!(targets.contains(&"cloud-a".to_owned()) && targets.contains(&"cloud-b".to_owned()));
        assert!(matches!(
            World::finished(&recorder, "deploy cloud-b"),
            step::Outcome::Ok(_)
        ));
    }

    #[tokio::test]
    async fn a_failed_install_skips_the_deploy_step() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |command| {
            (command.program == "nixos-anywhere").then_some(None)
        });
        let recorder = Recorder::default();

        let result = Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(async || Ok(true))
            .await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert!(matches!(
            World::finished(&recorder, "deploy cloud-a"),
            step::Outcome::Skipped(reason) if reason == "install failed"
        ));
    }

    #[tokio::test]
    async fn a_failed_join_skips_the_deploy_step() {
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

        let result = herd.apply(async || Ok(true)).await;

        assert!(matches!(result, Err(Error::HostsFailed(_))), "{result:?}");
        assert!(matches!(
            World::finished(&recorder, "deploy cloud-a"),
            step::Outcome::Skipped(reason) if reason == "join failed"
        ));
    }
}
