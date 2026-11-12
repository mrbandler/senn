//! Plan step: what the core root would change and which hosts that touches.

use std::collections::BTreeMap;

use super::context::Context;
use super::job::Job;
use crate::error::Result;
use crate::event::{Step, step};
use crate::executor::Executor;
use crate::layout::Layout;
use crate::tools::tofu::Addresses;
use crate::tools::tofu::plan::Summary;
use crate::tools::tofu::root::Root;

/// What the Plan step found.
pub struct Findings {
    /// The summary of the plan.
    pub summary: Summary,

    /// The hosts the plan destroys.
    pub destroys: Vec<String>,

    /// Whether the plan creates a host.
    pub creates: bool,

    /// The addresses of the hosts, read from the state. `Some` exactly when there are no
    /// changes: then Provision does not run and cannot read them.
    pub addresses: Option<BTreeMap<String, Addresses>>,
}

impl Findings {
    /// Whether there are changes. Only then are the addresses unknown before Provision.
    #[must_use]
    pub const fn changes(&self) -> bool {
        self.addresses.is_none()
    }

    /// Checks that the herd of `context` can do what the plan needs. Install and Cleanup need
    /// the tailnet client: no OAuth client fails now, before Provision changes anything.
    ///
    /// # Errors
    ///
    /// [`crate::Error::TailnetOAuthMissing`] if the plan creates or destroys a host and the
    /// herd has no `senn.herd.tailnet.oauth`.
    pub fn check<E: Executor>(&self, context: &Context<'_, E>) -> Result<()> {
        if self.creates || !self.destroys.is_empty() {
            context.tailnet()?;
        }

        Ok(())
    }
}

/// Plans the core root of one herd.
pub struct Plan<'a, E: Executor> {
    /// The shared state of the herd.
    context: &'a Context<'a, E>,
}

impl<'a, E: Executor> Plan<'a, E> {
    /// The Plan job for the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E>) -> Self {
        Self { context }
    }
}

impl<'a, E: Executor> Job for Plan<'a, E> {
    /// The prepared core root, with the plan to apply, and what the plan does.
    type Output = (Root<'a, E>, Findings);

    fn step(&self) -> Step {
        Step::new(step::Kind::Plan, None)
    }

    /// Prepares the core root, initializes it, plans it and reads the plan. Without changes it
    /// also reads the addresses of the hosts from the state.
    ///
    /// # Errors
    ///
    /// The errors of [`crate::tools::tofu::Tofu::prepare`], [`Root::init`], [`Root::plan`],
    /// [`Root::show_json`], [`Root::show_text`], [`Summary::parse`] and [`Root::hosts`].
    async fn run(&self, step: &Step) -> Result<Self::Output> {
        let context = self.context;
        let manifest = &context.manifest;

        let dir = context.layout.root(Layout::CORE);
        let core = context
            .tofu
            .prepare(&dir, &manifest.core, &manifest.provision, &context.secrets, step)
            .await?;

        core.init(step).await?;

        let exit_changes = core.plan(step).await?;
        let json = core.show_json(step).await?;
        let text = core.show_text(step).await?;
        let summary = Summary::parse(&json, &text)?;

        // Tofu said so by its exit code or the summary lists a change.
        let changes = exit_changes || summary.has_changes();
        let destroys = summary.destroys(manifest);
        let creates = changes && summary.creates(manifest);

        let addresses = if changes { None } else { Some(core.hosts(step).await?) };

        let findings = Findings {
            summary,
            destroys,
            creates,
            addresses,
        };

        Ok((core, findings))
    }

    fn summary(&self, (_, findings): &Self::Output) -> Option<String> {
        Some(findings.summary.counts())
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
            .apply(async || {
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
            .apply(async || {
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
            .apply(async || panic!("must not ask"))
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
            .apply(async || panic!("must not ask"))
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
            .apply(async || panic!("must not ask"))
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
