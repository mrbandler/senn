//! Provision step: applies the plan and reads the addresses of the hosts.

use std::collections::BTreeMap;

use crate::error::Result;
use crate::event::{Sink, Step, step};
use crate::executor::Executor;
use crate::flow::context::Context;
use crate::flow::plan::Findings;
use crate::tools::tofu::Addresses;

/// Applies one plan.
pub struct Provision<'a, E: Executor, S: Sink> {
    /// The shared state of the herd.
    context: &'a Context<'a, E, S>,

    /// The plan to apply.
    findings: &'a Findings<'a, E>,
}

impl<'a, E: Executor, S: Sink> Provision<'a, E, S> {
    /// The Provision job of `findings` for the herd of `context`.
    #[must_use]
    pub const fn new(context: &'a Context<'a, E, S>, findings: &'a Findings<'a, E>) -> Self {
        Self { context, findings }
    }

    /// The Provision step, if the plan has changes.
    #[must_use]
    pub fn step(&self) -> Option<Step> {
        self.findings
            .changes
            .then(|| Step::new(step::Kind::Provision, None))
    }

    /// Applies exactly the plan, as the Provision step, and returns the addresses of the hosts.
    /// Without changes the addresses are part of the plan.
    ///
    /// # Errors
    ///
    /// The errors of [`crate::tools::tofu::Tofu::apply`] and
    /// [`crate::tools::tofu::Tofu::hosts`].
    pub async fn run(&self) -> Result<BTreeMap<String, Addresses>> {
        let tofu = &self.findings.tofu;
        let Some(step) = self.step() else {
            return tofu.hosts(&Step::new(step::Kind::Plan, None)).await;
        };

        self.context
            .sink
            .summarized(
                step,
                async |s| {
                    tofu.apply(s).await?;
                    tofu.hosts(s).await
                },
                |_| self.findings.summary.counts(),
            )
            .await
    }
}
