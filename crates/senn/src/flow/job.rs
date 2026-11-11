//! The work of one step and how it reports.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::error::{Error, Result};
use crate::event::step::Outcome;
use crate::event::{Event, Sink, Step};

/// The work of exactly one step. A job gets its inputs in `new`.
///
/// [`Job::execute`] reports the start and the end of the step to a [`Sink`].
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Job {
    /// What the work returns.
    type Output;

    /// The step the job runs as.
    fn step(&self) -> Step;

    /// Does the work of the step. The tools it runs report to `step`.
    ///
    /// # Errors
    ///
    /// The errors of the job.
    async fn run(&self, step: &Step) -> Result<Self::Output>;

    /// A short summary of `output` for the end of the step, such as `1 added`. The default
    /// has no summary.
    fn summary(&self, _output: &Self::Output) -> Option<String> {
        None
    }

    /// Does the work as the step: reports the start, then the end with the summary or with the
    /// error, and returns the result of the work.
    ///
    /// # Errors
    ///
    /// The error of [`Job::run`], as [`Error::Step`]: the event of the end holds the same error.
    async fn execute<S: Sink>(&self, sink: &S) -> Result<Self::Output> {
        let step = self.step();
        sink.handle(&Event::Started(step.clone()));

        let start = Instant::now();
        let result = self.run(&step).await.map_err(Arc::new);
        let outcome = match &result {
            Ok(output) => Outcome::Ok(self.summary(output)),
            Err(err) => Outcome::Failed(Arc::clone(err)),
        };

        sink.handle(&Event::Finished {
            step,
            outcome,
            duration: start.elapsed(),
        });

        result.map_err(Error::Step)
    }

    /// Reports the step as skipped `because` of an earlier failure. The step never started.
    fn skip<S: Sink>(&self, sink: &S, because: &str) {
        sink.handle(&Event::Finished {
            step: self.step(),
            outcome: Outcome::Skipped(because.to_owned()),
            duration: Duration::ZERO,
        });
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::recorder::Recorder;
    use crate::event::step;

    /// A job that returns `result` as the Join step of `cloud-b`.
    struct Probe {
        /// What the work returns.
        result: fn() -> Result<usize>,
    }

    impl Job for Probe {
        type Output = usize;

        fn step(&self) -> Step {
            Step::new(step::Kind::Join, Some("cloud-b"))
        }

        #[allow(clippy::unused_async_trait_impl, reason = "a test job answers at once")]
        async fn run(&self, _step: &Step) -> Result<usize> {
            (self.result)()
        }

        fn summary(&self, output: &usize) -> Option<String> {
            Some(format!("{output} probes"))
        }
    }

    /// A job without a summary.
    struct Quiet;

    impl Job for Quiet {
        type Output = ();

        fn step(&self) -> Step {
            Step::new(step::Kind::Join, Some("cloud-b"))
        }

        #[allow(clippy::unused_async_trait_impl, reason = "a test job answers at once")]
        async fn run(&self, _step: &Step) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn execute_reports_start_and_end_with_the_summary() {
        let recorder = Recorder::default();
        let probe = Probe { result: || Ok(7) };

        let n = probe.execute(&recorder).await.unwrap();

        assert_eq!(n, 7);
        let events = recorder.events();
        assert!(matches!(&events[0], Event::Started(s) if *s == probe.step()));
        assert!(matches!(&events[1], Event::Finished { outcome: Outcome::Ok(Some(s)), .. } if s == "7 probes"));
    }

    #[tokio::test]
    async fn execute_reports_an_end_without_a_summary() {
        let recorder = Recorder::default();

        Quiet.execute(&recorder).await.unwrap();

        assert!(matches!(
            &recorder.events()[1],
            Event::Finished {
                outcome: Outcome::Ok(None),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn execute_reports_the_error_and_returns_it() {
        let recorder = Recorder::default();
        let probe = Probe {
            result: || Err(Error::NotOnTailnet("cloud-b".to_owned())),
        };

        let result = probe.execute(&recorder).await;

        let Err(Error::Step(returned)) = result else {
            panic!("no step error: {result:?}");
        };
        let Event::Finished {
            outcome: Outcome::Failed(reported),
            ..
        } = &recorder.events()[1]
        else {
            panic!("no failure event");
        };
        assert!(
            Arc::ptr_eq(&returned, reported),
            "one error for the event and the caller"
        );
        assert!(matches!(&**reported, Error::NotOnTailnet(h) if h == "cloud-b"));
    }

    #[test]
    fn skip_reports_only_the_end() {
        let recorder = Recorder::default();

        Quiet.skip(&recorder, "install failed");

        let events = recorder.events();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            Event::Finished { outcome: Outcome::Skipped(r), duration, .. }
                if r == "install failed" && duration.is_zero()
        ));
    }
}
