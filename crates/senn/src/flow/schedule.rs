//! Runs host pipelines concurrently, in one task.

use std::collections::BTreeSet;

use futures_util::future::LocalBoxFuture;
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt, StreamExt};

use crate::error::{Error, Result};

/// Host pipelines to run. They all start at once.
#[derive(Default)]
pub struct Schedule<'a> {
    /// The pipelines added so far, each with the name of its host.
    pipelines: Vec<LocalBoxFuture<'a, (String, Result<()>)>>,
}

impl<'a> Schedule<'a> {
    /// An empty schedule.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the pipeline `work` of `host`.
    pub fn add(&mut self, host: String, work: impl Future<Output = Result<()>> + 'a) {
        let pipeline = async move { (host, work.await) };

        self.pipelines.push(pipeline.boxed_local());
    }

    /// Runs every pipeline. A failed pipeline stops only itself; its steps report why.
    ///
    /// # Errors
    ///
    /// [`Error::HostsFailed`] with the failed hosts in order of their names.
    pub async fn run(self) -> Result<()> {
        let failed: BTreeSet<String> = FuturesUnordered::from_iter(self.pipelines)
            .filter_map(async |(host, result)| result.is_err().then_some(host))
            .collect()
            .await;

        if failed.is_empty() {
            Ok(())
        } else {
            Err(Error::HostsFailed(failed.into_iter().collect()))
        }
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::time::Duration;

    use tokio::sync::Barrier;

    use super::*;

    #[tokio::test]
    async fn independent_pipelines_run_at_the_same_time() {
        // Both pipelines wait at a barrier for two: it only opens if both run concurrently.
        let barrier = Barrier::new(2);
        let mut schedule = Schedule::new();
        for host in ["cloud-a", "cloud-b"] {
            schedule.add(host.to_owned(), async {
                barrier.wait().await;
                Ok(())
            });
        }

        let result = tokio::time::timeout(Duration::from_secs(5), schedule.run())
            .await
            .expect("pipelines ran one after the other");

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn a_failed_pipeline_fails_only_its_host() {
        let mut schedule = Schedule::new();
        schedule.add("cloud-c".to_owned(), async { Err(Error::Aborted) });
        schedule.add("cloud-b".to_owned(), async { Ok(()) });
        schedule.add("cloud-a".to_owned(), async { Err(Error::Aborted) });

        let result = schedule.run().await;

        assert!(
            matches!(&result, Err(Error::HostsFailed(h)) if h == &["cloud-a", "cloud-c"]),
            "{result:?}"
        );
    }
}
