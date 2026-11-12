//! Provision step: applies the plan and reads the addresses of the hosts.

use std::collections::BTreeMap;

use super::job::Job;
use crate::error::Result;
use crate::event::{Step, step};
use crate::executor::Executor;
use crate::tools::tofu::Addresses;
use crate::tools::tofu::plan::Summary;
use crate::tools::tofu::root::Root;

/// Applies one plan.
pub struct Provision<'a, E: Executor> {
    /// The prepared core root, with the plan to apply.
    core: &'a Root<'a, E>,

    /// The summary of the plan.
    summary: &'a Summary,
}

impl<'a, E: Executor> Provision<'a, E> {
    /// The Provision job of the plan in `core`, with its `summary`.
    #[must_use]
    pub const fn new(core: &'a Root<'a, E>, summary: &'a Summary) -> Self {
        Self { core, summary }
    }
}

impl<E: Executor> Job for Provision<'_, E> {
    type Output = BTreeMap<String, Addresses>;

    fn step(&self) -> Step {
        Step::new(step::Kind::Provision, None)
    }

    /// Applies exactly the plan and returns the addresses of the hosts.
    ///
    /// # Errors
    ///
    /// The errors of [`Root::apply`] and [`Root::hosts`].
    async fn run(&self, step: &Step) -> Result<Self::Output> {
        let core = self.core;

        core.apply(step).await?;
        core.hosts(step).await
    }

    fn summary(&self, _addresses: &Self::Output) -> Option<String> {
        Some(self.summary.counts())
    }
}
