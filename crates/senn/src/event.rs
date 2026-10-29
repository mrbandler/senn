//! Steps of a run and the events the library reports while it works.

/// The stage of a step, in the order `apply` runs them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// Building the manifest with Nix.
    Evaluate,

    /// Planning the core root with OpenTofu.
    Plan,

    /// Applying the plan with OpenTofu.
    Provision,

    /// Removing what a destroyed host leaves behind.
    Cleanup,

    /// Installing NixOS on a host that is not on the tailnet.
    Install,

    /// Waiting for a freshly installed host to join the tailnet.
    Join,

    /// Pushing secrets and deploying with deploy-rs.
    Configure,
}

impl Stage {
    /// The name of the stage as the output shows it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Evaluate => "Evaluate",
            Self::Plan => "Plan",
            Self::Provision => "Provision",
            Self::Cleanup => "Cleanup",
            Self::Install => "Install",
            Self::Join => "Join",
            Self::Configure => "Configure",
        }
    }
}

/// One unit of work in the output: a stage, for the herd or for one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Unique within one run.
    pub id: u64,

    /// What the step does.
    pub stage: Stage,

    /// The host, if the step is for one host.
    pub host: Option<String>,
}

impl Step {
    /// A step with `id` in `stage`, for `host` or for the whole herd.
    #[must_use]
    pub fn new(id: u64, stage: Stage, host: Option<&str>) -> Self {
        Self {
            id,
            stage,
            host: host.map(str::to_owned),
        }
    }

    /// `"install cloud-b"`, or `"plan"` for a step without a host.
    #[must_use]
    pub fn label(&self) -> String {
        let stage = self.stage.name().to_lowercase();
        self.host
            .as_ref()
            .map_or_else(|| stage.clone(), |host| format!("{stage} {host}"))
    }
}

use std::time::{Duration, Instant};

use miette::Diagnostic;

use crate::error::{Error, Result};
use crate::plan::PlanSummary;

/// Which output stream of a tool a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// Standard output.
    Stdout,

    /// Standard error.
    Stderr,
}

/// How a step ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StepResult {
    /// Done, with a short summary such as `1 added`.
    Ok(String),

    /// Failed with this message and the help of its diagnostic.
    Failed {
        /// The error message.
        message: String,

        /// The help text of the diagnostic, if it has one.
        help: Option<String>,
    },

    /// Not run, for this reason.
    Skipped(String),
}

impl StepResult {
    /// The failure for `err`, with its message and help text. Neither holds secret values.
    #[must_use]
    pub fn failed(err: &Error) -> Self {
        Self::Failed {
            message: err.to_string(),
            help: err.help().map(|h| h.to_string()),
        }
    }
}

/// Something the library reports while it works. The library prints nothing itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The steps this run will take, known after the plan. Later steps can start without
    /// being announced here (an install, for example, only runs if a probe fails).
    Planned(Vec<Step>),

    /// A step started.
    StepStarted(Step),

    /// A tool wrote a line. Captured stdout never becomes a line.
    Line {
        /// The ID of the step the tool runs in.
        step: u64,

        /// Which stream the line came from.
        stream: Stream,

        /// The line, without its newline.
        text: String,
    },

    /// The plan, after the Plan step and before the confirmation.
    Plan(PlanSummary),

    /// A step ended.
    StepFinished {
        /// The step.
        step: Step,

        /// How it ended.
        result: StepResult,

        /// How long it took.
        duration: Duration,
    },
}

/// Receives the events of a run, in order. The CLI renders and logs them.
pub trait Sink {
    /// Handles one event.
    fn emit(&self, event: &Event);
}

impl dyn Sink + '_ {
    /// Runs `work` as `step`: reports the start, then the end with `summary` of the result or
    /// with the failure, and returns the result of `work`.
    ///
    /// # Errors
    ///
    /// The errors of `work`.
    pub async fn step<T>(
        &self,
        step: Step,
        work: impl AsyncFnOnce(&Step) -> Result<T>,
        summary: impl FnOnce(&T) -> String,
    ) -> Result<T> {
        self.emit(&Event::StepStarted(step.clone()));
        let start = Instant::now();
        let result = work(&step).await;
        let outcome = match &result {
            Ok(value) => StepResult::Ok(summary(value)),
            Err(err) => StepResult::failed(err),
        };
        self.emit(&Event::StepFinished {
            step,
            result: outcome,
            duration: start.elapsed(),
        });

        result
    }
}

/// A [`Sink`] that keeps every event, for tests.
#[cfg(test)]
pub mod recorder {
    use std::cell::RefCell;

    use super::{Event, Sink};

    /// Keeps every event in order.
    #[derive(Debug, Default)]
    pub struct Recorder(RefCell<Vec<Event>>);

    impl Recorder {
        /// All events so far.
        pub fn events(&self) -> Vec<Event> {
            self.0.borrow().clone()
        }
    }

    impl Sink for Recorder {
        fn emit(&self, event: &Event) {
            self.0.borrow_mut().push(event.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_name_the_stage_and_the_host() {
        assert_eq!(Step::new(0, Stage::Install, Some("cloud-b")).label(), "install cloud-b");
        assert_eq!(Step::new(1, Stage::Plan, None).label(), "plan");
    }

    use crate::error::Error;
    use recorder::Recorder;

    #[tokio::test]
    async fn step_reports_start_and_end_with_the_summary() {
        let recorder = Recorder::default();
        let sink: &dyn Sink = &recorder;

        let n = sink
            .step(
                Step::new(3, Stage::Join, Some("cloud-b")),
                async |_| Ok(7),
                |n| format!("{n} probes"),
            )
            .await
            .unwrap();

        assert_eq!(n, 7);
        let events = recorder.events();
        assert!(matches!(&events[0], Event::StepStarted(s) if s.id == 3));
        assert!(matches!(&events[1], Event::StepFinished { result: StepResult::Ok(s), .. } if s == "7 probes"));
    }

    #[tokio::test]
    async fn step_reports_a_failure_with_its_help() {
        let recorder = Recorder::default();
        let sink: &dyn Sink = &recorder;

        let result: crate::Result<()> = sink
            .step(
                Step::new(0, Stage::Join, Some("cloud-b")),
                async |_| Err(Error::NotOnTailnet("cloud-b".to_owned())),
                |()| String::new(),
            )
            .await;

        assert!(result.is_err());
        let Event::StepFinished {
            result: StepResult::Failed { message, help },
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
