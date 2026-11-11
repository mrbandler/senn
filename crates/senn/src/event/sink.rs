//! The receiver of the events of a run.

use std::sync::Arc;
use std::time::Instant;

use super::step::Outcome;
use super::{Event, Step};
use crate::error::{Error, Result};

/// Receives the events of a run, in order. The CLI renders and logs them.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Sink {
    /// Handles one event.
    fn handle(&self, event: &Event);

    /// Runs `work` as `step`: reports the start, then the end, and returns the result of
    /// `work`. A success has no summary.
    ///
    /// # Errors
    ///
    /// The error of `work`, as [`Error::Step`].
    async fn step<T>(&self, step: Step, work: impl AsyncFnOnce(&Step) -> Result<T>) -> Result<T> {
        self.summarized(step, work, |_| None::<String>).await
    }

    /// Runs `work` as `step`: reports the start, then the end with `summary` of the result or
    /// with the error, and returns the result of `work`.
    ///
    /// # Errors
    ///
    /// The error of `work`, as [`Error::Step`]: the event of the end holds the same error.
    async fn summarized<T, S: Into<Option<String>>>(
        &self,
        step: Step,
        work: impl AsyncFnOnce(&Step) -> Result<T>,
        summary: impl FnOnce(&T) -> S,
    ) -> Result<T> {
        self.handle(&Event::Started(step.clone()));

        let start = Instant::now();
        let result = work(&step).await.map_err(Arc::new);
        let outcome = match &result {
            Ok(value) => Outcome::Ok(summary(value).into()),
            Err(err) => Outcome::Failed(Arc::clone(err)),
        };

        self.handle(&Event::Finished {
            step,
            outcome,
            duration: start.elapsed(),
        });

        result.map_err(Error::Step)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::recorder::Recorder;
    use crate::event::step;

    #[tokio::test]
    async fn summarized_reports_start_and_end_with_the_summary() {
        let recorder = Recorder::default();

        let join = Step::new(step::Kind::Join, Some("cloud-b"));

        let n = recorder
            .summarized(join.clone(), async |_| Ok(7), |n| format!("{n} probes"))
            .await
            .unwrap();

        assert_eq!(n, 7);
        let events = recorder.events();
        assert!(matches!(&events[0], Event::Started(s) if *s == join));
        assert!(matches!(&events[1], Event::Finished { outcome: Outcome::Ok(Some(s)), .. } if s == "7 probes"));
    }

    #[tokio::test]
    async fn step_reports_an_end_without_a_summary() {
        let recorder = Recorder::default();

        recorder
            .step(Step::new(step::Kind::Join, Some("cloud-b")), async |_| Ok(()))
            .await
            .unwrap();

        assert!(matches!(
            &recorder.events()[1],
            Event::Finished {
                outcome: Outcome::Ok(None),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn step_reports_the_error_and_returns_it() {
        let recorder = Recorder::default();

        let result: crate::Result<()> = recorder
            .step(Step::new(step::Kind::Join, Some("cloud-b")), async |_| {
                Err(Error::NotOnTailnet("cloud-b".to_owned()))
            })
            .await;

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
}
