//! Evaluate step: builds the manifest with Nix.

use std::path::Path;

use super::job::Job;
use crate::error::Result;
use crate::event::{Step, step};
use crate::executor::Executor;
use crate::manifest::Manifest;

/// Evaluates a herd. It runs before there is a context, because the context needs the manifest.
pub struct Evaluate<'a, E: Executor> {
    /// Runs the evaluation.
    executor: &'a E,

    /// The herd repository.
    path: &'a Path,
}

impl<'a, E: Executor> Evaluate<'a, E> {
    /// The Evaluate job of the herd at `path`, which runs Nix with `executor`.
    #[must_use]
    pub const fn new(executor: &'a E, path: &'a Path) -> Self {
        Self { executor, path }
    }
}

impl<E: Executor> Job for Evaluate<'_, E> {
    type Output = Manifest;

    fn step(&self) -> Step {
        Step::new(step::Kind::Evaluate, None)
    }

    /// Builds the manifest of the herd.
    ///
    /// # Errors
    ///
    /// The errors of [`Manifest::load`].
    async fn run(&self, step: &Step) -> Result<Manifest> {
        Manifest::load(self.executor, self.path, step).await
    }

    fn summary(&self, manifest: &Manifest) -> Option<String> {
        Some(format!("herd {}", manifest.herd))
    }
}
