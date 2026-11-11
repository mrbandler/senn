//! Evaluate step: builds the manifest with Nix.

use std::path::Path;

use crate::error::Result;
use crate::event::{Sink, Step, step};
use crate::executor::Executor;
use crate::manifest::Manifest;

/// Evaluates a herd. It runs before there is a context, because the context needs the manifest.
pub struct Evaluate<'a, E: Executor, S: Sink> {
    /// Runs the evaluation.
    executor: &'a E,

    /// Receives the events.
    sink: &'a S,
}

impl<'a, E: Executor, S: Sink> Evaluate<'a, E, S> {
    /// The Evaluate job, which runs Nix with `executor` and reports to `sink`.
    #[must_use]
    pub const fn new(executor: &'a E, sink: &'a S) -> Self {
        Self { executor, sink }
    }

    /// Builds the manifest of the herd at `path`, as the Evaluate step.
    ///
    /// # Errors
    ///
    /// The errors of [`Manifest::load`].
    pub async fn run(&self, path: &Path) -> Result<Manifest> {
        self.sink
            .summarized(
                Step::new(step::Kind::Evaluate, None),
                async |s| Manifest::load(self.executor, path, s).await,
                |m| format!("herd {}", m.herd),
            )
            .await
    }
}
