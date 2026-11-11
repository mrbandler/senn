//! Plan step: what the core root would change and which hosts that touches.

use crate::error::Result;
use crate::event::{Event, Sink, Step, step};
use crate::executor::Executor;
use crate::flow::context::Context;
use crate::manifest::Manifest;
use crate::tools::tofu::Tofu;
use crate::tools::tofu::plan::Summary;

/// What the Plan step found.
pub struct Findings<'a, E: Executor> {
    /// The prepared core root, with the plan to apply.
    pub tofu: Tofu<'a, E>,

    /// The summary of the plan.
    pub summary: Summary,

    /// Whether there are changes: tofu said so by its exit code or the summary lists a change.
    pub changes: bool,

    /// The hosts the plan destroys.
    pub destroyed: Vec<String>,

    /// Whether the plan creates a host.
    pub created: bool,
}

/// Plans the core root of one herd.
pub struct Plan<'a, E: Executor, S: Sink> {
    /// The shared state of the herd.
    context: &'a Context<'a, E, S>,
}

impl<'a, E: Executor, S: Sink> Plan<'a, E, S> {
    /// The Plan job for the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E, S>) -> Self {
        Self { context }
    }

    /// Prepares the core root, initializes it, plans it and reads the plan, as the Plan step,
    /// then reports the plan.
    ///
    /// # Errors
    ///
    /// The errors of [`Tofu::prepare`], [`Tofu::init`] and [`Tofu::plan`].
    pub async fn run(&self) -> Result<Findings<'a, E>> {
        let findings = self
            .context
            .sink
            .summarized(
                Step::new(step::Kind::Plan, None),
                async |s| self.read(s).await,
                |findings| findings.summary.counts(),
            )
            .await?;
        self.context
            .sink
            .handle(&Event::Plan(findings.summary.clone()));

        Ok(findings)
    }

    /// Checks that the herd can do what `findings` need. Install and Cleanup need the tailnet
    /// client: no OAuth client fails now, before Provision changes anything.
    ///
    /// # Errors
    ///
    /// [`crate::Error::TailnetOAuthMissing`] if the plan creates or destroys a host and the
    /// herd has no `senn.herd.tailnet.oauth`.
    pub fn check(&self, findings: &Findings<'_, E>) -> Result<()> {
        if findings.created || !findings.destroyed.is_empty() {
            self.context.tailnet()?;
        }

        Ok(())
    }

    /// The work of the Plan step.
    async fn read(&self, step: &Step) -> Result<Findings<'a, E>> {
        let context = self.context;
        let tofu = Tofu::prepare(
            context.executor,
            &context.manifest,
            &context.secrets,
            &context.path,
            step,
        )
        .await?;
        tofu.init(step).await?;
        let exit_changes = tofu.plan(step).await?;
        let summary = Summary::parse(&tofu.show_json(step).await?, &tofu.show_text(step).await?)?;
        let changes = exit_changes || summary.has_changes();
        let destroyed = Self::destroyed(&summary, &context.manifest);
        let created = changes && Self::creates(&summary, &context.manifest);

        Ok(Findings {
            tofu,
            summary,
            changes,
            destroyed,
            created,
        })
    }

    /// The hosts in the state that the manifest no longer has.
    fn destroyed(summary: &Summary, manifest: &Manifest) -> Vec<String> {
        summary
            .hosts_before
            .iter()
            .filter(|h| !manifest.hosts.contains_key(*h))
            .cloned()
            .collect()
    }

    /// Whether the manifest has a host that is not in the state. Holds only with changes:
    /// without them nothing is created, even if the plan doesn't list the hosts before.
    fn creates(summary: &Summary, manifest: &Manifest) -> bool {
        manifest
            .hosts
            .keys()
            .any(|h| !summary.hosts_before.contains(h))
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use crate::Herd;
    use crate::error::{Error, Result};
    use crate::event::recorder::Recorder;
    use crate::event::{Event, Step};
    use crate::executor::fake::Fake;
    use crate::executor::{Command, Executor, Output};
    use crate::flow::world::World;
    use crate::manifest::tests::SAMPLE;

    #[tokio::test]
    async fn plan_reports_the_plan_even_when_empty() {
        for (changes, expected) in [(true, true), (false, false)] {
            let dir = tempfile::tempdir().unwrap();
            let fake = World::fake(dir.path(), SAMPLE, move |command| {
                if changes { None } else { World::unchanged(command) }
            });
            let recorder = Recorder::default();

            Herd::load(&fake, &recorder, dir.path())
                .await
                .unwrap()
                .plan()
                .await
                .unwrap();

            let plans: Vec<_> = recorder
                .events()
                .into_iter()
                .filter_map(|e| match e {
                    Event::Plan(p) => Some(p.has_changes()),
                    _ => None,
                })
                .collect();
            assert_eq!(plans, [expected]);
        }
    }

    #[tokio::test]
    async fn apply_reports_the_plan_before_asking_for_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let fake = World::fake(dir.path(), SAMPLE, |_| None);
        let recorder = Recorder::default();

        Herd::load(&fake, &recorder, dir.path())
            .await
            .unwrap()
            .apply(&|| {
                assert!(
                    recorder
                        .events()
                        .iter()
                        .any(|e| matches!(e, Event::Plan(_)))
                );
                Ok(true)
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_exit_code_of_changes_is_enough_to_ask_and_apply() {
        let dir = tempfile::tempdir().unwrap();
        let fake = ExitTwo(World::fake(dir.path(), SAMPLE, World::unchanged));
        let asked = std::cell::Cell::new(false);

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| {
                asked.set(true);
                Ok(true)
            })
            .await
            .unwrap();

        assert!(asked.get());
        assert!(World::steps(&fake.0).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn without_oauth_a_destroy_fails_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        // The plan destroys cloud-c.
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), |_| None);

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)), "{result:?}");
        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn without_oauth_a_new_host_fails_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        // The plan creates cloud-b and destroys nothing.
        let plan = r#"{"format_version":"1.2",
          "resource_changes":[{"address":"hcloud_server.cloud-b","type":"hcloud_server",
            "change":{"actions":["create"],"after":{}}}],
          "output_changes":{"hosts":{"before":{"cloud-a":{}}}}}"#;
        let fake = World::fake(dir.path(), &World::without_oauth(&World::two_hosts()), move |command| {
            (command.program == "tofu" && command.args.contains(&"-json".to_owned())).then(|| Some(plan.to_owned()))
        });

        let result = Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await;

        assert!(matches!(result, Err(Error::TailnetOAuthMissing)), "{result:?}");
        assert!(!World::steps(&fake).contains(&"tofu apply".to_owned()));
    }

    #[tokio::test]
    async fn without_oauth_a_run_that_installs_and_destroys_nothing_works() {
        let dir = tempfile::tempdir().unwrap();
        // No changes, so no hosts before the plan; the host is already on the tailnet.
        let fake = World::fake(dir.path(), &World::without_oauth(SAMPLE), |command| {
            World::unchanged(command).or_else(|| (command.program == "ssh").then(|| Some(String::new())))
        });

        Herd::load(&fake, &Recorder::default(), dir.path())
            .await
            .unwrap()
            .apply(&|| panic!("must not ask"))
            .await
            .unwrap();

        assert!(!fake.programs().contains(&"curl".to_owned()));
    }

    /// Makes `tofu plan` exit 2 (changes); everything else as the inner fake.
    struct ExitTwo(Fake);

    #[allow(clippy::unused_async_trait_impl, reason = "a fake answers at once")]
    impl Executor for ExitTwo {
        async fn exec(&self, command: &Command, step: &Step) -> Result<Output> {
            let mut out = self.0.exec(command, step).await?;
            if command.program == "tofu" && command.args.first().is_some_and(|a| a == "plan") {
                out.code = Some(2);
            }
            Ok(out)
        }
    }
}
