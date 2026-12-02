//! Runs host pipelines concurrently, in one task.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use futures_util::StreamExt;
use futures_util::stream;

use crate::error::{Error, Result};

/// Host pipelines to run, at most `limit` at the same time.
pub struct Schedule<'a, F: Future<Output = Result<()>>> {
    /// How many pipelines run at the same time; `None` means all of them.
    limit: Option<NonZeroUsize>,

    /// The pipelines added so far, each with the name of its host.
    pipelines: Vec<(&'a str, F)>,
}

impl<'a, F: Future<Output = Result<()>>> Schedule<'a, F> {
    /// An empty schedule that runs at most `limit` pipelines at the same time, or all of them
    /// for `None`.
    #[must_use]
    pub const fn new(limit: Option<NonZeroUsize>) -> Self {
        Self {
            limit,
            pipelines: Vec::new(),
        }
    }

    /// Adds the pipeline `work` of `host`.
    pub fn add(&mut self, host: &'a str, work: F) {
        self.pipelines.push((host, work));
    }

    /// Runs every pipeline. A failed pipeline stops only itself; its steps report why.
    ///
    /// # Errors
    ///
    /// [`Error::HostsFailed`] with the failed hosts in order of their names.
    pub async fn run(self) -> Result<()> {
        let all = self.pipelines.len().max(1); // buffer_unordered(0) never finishes
        let limit = self.limit.map_or(all, NonZeroUsize::get);

        let failed: BTreeSet<&str> = stream::iter(self.pipelines)
            .map(|(host, work)| async move { (host, work.await) })
            .buffer_unordered(limit)
            .filter_map(async |(host, result)| result.is_err().then_some(host))
            .collect()
            .await;

        if failed.is_empty() {
            return Ok(());
        }

        let hosts = failed.into_iter().map(str::to_owned).collect();
        Err(Error::HostsFailed(hosts))
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use tokio::sync::Barrier;

    use super::*;

    #[tokio::test]
    async fn independent_pipelines_run_at_the_same_time() {
        // Both pipelines wait at a barrier for two: it only opens if both run concurrently.
        let barrier = Barrier::new(2);
        let mut schedule = Schedule::new(None);
        for host in ["cloud-a", "cloud-b"] {
            schedule.add(host, async {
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
    async fn a_limit_of_one_runs_one_pipeline_at_a_time() {
        let running = Cell::new(0);
        let most = Cell::new(0);
        let mut schedule = Schedule::new(Some(NonZeroUsize::MIN));
        for host in ["cloud-a", "cloud-b", "cloud-c"] {
            schedule.add(host, async {
                running.set(running.get() + 1);
                most.set(most.get().max(running.get()));

                tokio::task::yield_now().await;

                running.set(running.get() - 1);
                Ok(())
            });
        }

        let result = schedule.run().await;

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(most.get(), 1);
    }

    #[tokio::test]
    async fn an_empty_schedule_finishes() {
        let schedule: Schedule<'_, std::future::Ready<Result<()>>> = Schedule::new(None);

        let result = tokio::time::timeout(Duration::from_secs(5), schedule.run())
            .await
            .expect("the empty schedule never finished");

        assert!(result.is_ok(), "{result:?}");
    }

    #[tokio::test]
    async fn a_failed_pipeline_fails_only_its_host() {
        let mut schedule = Schedule::new(None);
        for (host, fails) in [("cloud-c", true), ("cloud-b", false), ("cloud-a", true)] {
            schedule.add(host, async move { if fails { Err(Error::Aborted) } else { Ok(()) } });
        }

        let result = schedule.run().await;

        assert!(
            matches!(&result, Err(Error::HostsFailed(h)) if h == &["cloud-a", "cloud-c"]),
            "{result:?}"
        );
    }
}
