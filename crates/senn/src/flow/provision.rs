//! Provision step: applies the plan and reads the addresses of the hosts.

use std::collections::BTreeMap;

use super::job::Job;
use super::plan::Findings;
use crate::error::Result;
use crate::event::{Step, step};
use crate::executor::Executor;
use crate::tools::tofu::Addresses;

/// Applies one plan.
pub struct Provision<'a, E: Executor> {
    /// The plan to apply.
    findings: &'a Findings<'a, E>,
}

impl<'a, E: Executor> Provision<'a, E> {
    /// The Provision job of `findings`.
    #[must_use]
    pub const fn new(findings: &'a Findings<'a, E>) -> Self {
        Self { findings }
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
    /// The errors of [`crate::tools::tofu::Tofu::apply`] and
    /// [`crate::tools::tofu::Tofu::hosts`].
    async fn run(&self, step: &Step) -> Result<Self::Output> {
        let tofu = &self.findings.tofu;

        tofu.apply(step).await?;
        tofu.hosts(step).await
    }

    fn summary(&self, _addresses: &Self::Output) -> Option<String> {
        Some(self.findings.summary.counts())
    }
}
