//! Runs host pipelines concurrently, in one task, with optional edges between hosts.

use std::collections::BTreeMap;

use futures_util::StreamExt;
use futures_util::future::LocalBoxFuture;
use futures_util::stream::FuturesUnordered;

use crate::error::Result;

/// How a host's pipeline ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// It succeeded.
    Done,

    /// It failed; its steps reported why.
    Failed,

    /// It did not run because a host it waits for failed or was skipped.
    Skipped {
        /// The host it waited for.
        because: String,
    },
}

/// One host's pipeline and the hosts it waits for.
struct Job<'a> {
    /// The name of the host.
    host: String,

    /// The hosts that must succeed first.
    after: Vec<String>,

    /// The pipeline itself.
    work: LocalBoxFuture<'a, Result<()>>,
}

/// Host pipelines to run. A pipeline starts when every host in its `after` list succeeded,
/// so pipelines without edges all start at once.
// ponytail: no limit on parallel hosts; add one when herds get big.
#[derive(Default)]
pub struct Schedule<'a> {
    /// The pipelines added so far.
    jobs: Vec<Job<'a>>,
}

impl<'a> Schedule<'a> {
    /// An empty schedule.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the pipeline `work` of `host`, to start after the hosts in `after` succeeded.
    pub fn add(&mut self, host: String, after: Vec<String>, work: LocalBoxFuture<'a, Result<()>>) {
        self.jobs.push(Job { host, after, work });
    }

    /// Runs every pipeline and returns how each ended.
    pub async fn run(self) -> BTreeMap<String, Outcome> {
        let mut waiting = self.jobs;
        let mut outcomes = BTreeMap::new();
        let mut running = FuturesUnordered::new();
        loop {
            let mut i = 0;
            while i < waiting.len() {
                let failed = waiting[i]
                    .after
                    .iter()
                    .find(|h| matches!(outcomes.get(*h), Some(Outcome::Failed | Outcome::Skipped { .. })))
                    .cloned();
                if let Some(because) = failed {
                    let job = waiting.swap_remove(i);
                    outcomes.insert(job.host, Outcome::Skipped { because });
                } else if waiting[i]
                    .after
                    .iter()
                    .all(|h| outcomes.get(h) == Some(&Outcome::Done))
                {
                    let job = waiting.swap_remove(i);
                    running.push(async move { (job.host, job.work.await) });
                } else {
                    i += 1;
                }
            }
            let Some((host, result)) = running.next().await else {
                break;
            };
            outcomes.insert(host, if result.is_ok() { Outcome::Done } else { Outcome::Failed });
        }
        // Left over: edges to hosts that are not in this run.
        for job in waiting {
            let because = job.after.join(", ");
            outcomes.insert(job.host, Outcome::Skipped { because });
        }

        outcomes
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::time::Duration;

    use futures_util::FutureExt;
    use tokio::sync::Barrier;

    use super::*;
    use crate::Error;

    #[tokio::test]
    async fn independent_jobs_run_at_the_same_time() {
        // Both jobs wait at a barrier for two: it only opens if both run concurrently.
        let barrier = Barrier::new(2);
        let mut schedule = Schedule::new();
        for host in ["cloud-a", "cloud-b"] {
            schedule.add(
                host.to_owned(),
                Vec::new(),
                async {
                    barrier.wait().await;
                    Ok(())
                }
                .boxed_local(),
            );
        }

        let outcomes = tokio::time::timeout(Duration::from_secs(5), schedule.run())
            .await
            .expect("jobs ran one after the other");

        assert_eq!(outcomes["cloud-a"], Outcome::Done);
        assert_eq!(outcomes["cloud-b"], Outcome::Done);
    }

    #[tokio::test]
    async fn a_failed_job_fails_only_itself() {
        let mut schedule = Schedule::new();
        schedule.add(
            "cloud-a".to_owned(),
            Vec::new(),
            async { Err(Error::Aborted) }.boxed_local(),
        );
        schedule.add("cloud-b".to_owned(), Vec::new(), async { Ok(()) }.boxed_local());

        let outcomes = schedule.run().await;

        assert_eq!(outcomes["cloud-a"], Outcome::Failed);
        assert_eq!(outcomes["cloud-b"], Outcome::Done);
    }

    #[tokio::test]
    async fn a_job_waits_for_its_edges_and_is_skipped_if_one_fails() {
        let order = std::cell::RefCell::new(Vec::new());
        let mut schedule = Schedule::new();
        schedule.add(
            "db".to_owned(),
            Vec::new(),
            async {
                order.borrow_mut().push("db");
                Ok(())
            }
            .boxed_local(),
        );
        schedule.add(
            "app".to_owned(),
            vec!["db".to_owned()],
            async {
                order.borrow_mut().push("app");
                Ok(())
            }
            .boxed_local(),
        );
        schedule.add(
            "bad".to_owned(),
            Vec::new(),
            async { Err(Error::Aborted) }.boxed_local(),
        );
        schedule.add(
            "after-bad".to_owned(),
            vec!["bad".to_owned()],
            async { panic!("must not run") }.boxed_local(),
        );

        let outcomes = schedule.run().await;

        assert_eq!(*order.borrow(), ["db", "app"]);
        assert_eq!(
            outcomes["after-bad"],
            Outcome::Skipped {
                because: "bad".to_owned()
            }
        );
    }
}
