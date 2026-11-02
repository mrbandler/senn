//! Evaluate step: builds the manifest with Nix.

use std::path::Path;

use crate::error::Result;
use crate::event::{Sink, Step, step};
use crate::manifest::Manifest;
use crate::runner::Runner;

/// Evaluates a herd. It runs before there is a context, because the context needs the manifest.
pub struct Evaluate<'a, R: Runner, S: Sink> {
    runner: &'a R,

    sink: &'a S,
}

impl<'a, R: Runner, S: Sink> Evaluate<'a, R, S> {
    /// The Evaluate job, which runs Nix with `runner` and reports to `sink`.
    #[must_use]
    pub const fn new(runner: &'a R, sink: &'a S) -> Self {
        Self { runner, sink }
    }

    /// Builds the manifest of the herd at `path`, as the Evaluate step.
    ///
    /// # Errors
    ///
    /// The errors of [`Manifest::load`].
    pub async fn run(&self, path: &Path) -> Result<Manifest> {
        self.sink
            .step(
                Step::new(step::Kind::Evaluate, None),
                async |s| Manifest::load(self.runner, path, s).await,
                |m| format!("herd {}", m.herd),
            )
            .await
    }
}
