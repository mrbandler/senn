//! The receiver of the events of a run.

use std::time::Instant;

use super::{Event, Step, step};
use crate::error::Result;

/// Receives the events of a run, in order. The CLI renders and logs them.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Sink {
    /// Handles one event.
    fn emit(&self, event: &Event);

    /// Runs `work` as `step`: reports the start, then the end with `summary` of the result or
    /// with the failure, and returns the result of `work`.
    ///
    /// # Errors
    ///
    /// The errors of `work`.
    async fn step<T>(
        &self,
        step: Step,
        work: impl AsyncFnOnce(&Step) -> Result<T>,
        summary: impl FnOnce(&T) -> String,
    ) -> Result<T> {
        self.emit(&Event::Started(step.clone()));
        let start = Instant::now();
        let result = work(&step).await;
        let outcome = match &result {
            Ok(value) => step::Outcome::Ok(summary(value)),
            Err(err) => step::Outcome::failed(err),
        };
        self.emit(&Event::Finished {
            step,
            result: outcome,
            duration: start.elapsed(),
        });

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::event::recorder::Recorder;

    #[tokio::test]
    async fn step_reports_start_and_end_with_the_summary() {
        let recorder = Recorder::default();

        let join = Step::new(step::Kind::Join, Some("cloud-b"));

        let n = recorder
            .step(join.clone(), async |_| Ok(7), |n| format!("{n} probes"))
            .await
            .unwrap();

        assert_eq!(n, 7);
        let events = recorder.events();
        assert!(matches!(&events[0], Event::Started(s) if *s == join));
        assert!(matches!(&events[1], Event::Finished { result: step::Outcome::Ok(s), .. } if s == "7 probes"));
    }

    #[tokio::test]
    async fn step_reports_a_failure_with_its_help() {
        let recorder = Recorder::default();

        let result: crate::Result<()> = recorder
            .step(
                Step::new(step::Kind::Join, Some("cloud-b")),
                async |_| Err(Error::NotOnTailnet("cloud-b".to_owned())),
                |()| String::new(),
            )
            .await;

        assert!(result.is_err());
        let Event::Finished {
            result: step::Outcome::Failed { message, help },
            ..
        } = &recorder.events()[1]
        else {
            panic!("no failure event");
        };
        assert_eq!(message, "`cloud-b` did not come up on the tailnet");
        assert!(
            help.as_deref()
                .is_some_and(|h| h.contains("provider console"))
        );
    }
}
