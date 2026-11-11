//! Steps of a run and the events the library reports while it works.

mod sink;
pub mod step;

#[cfg(test)]
pub mod recorder;

use std::time::Duration;

pub use sink::Sink;
use step::Outcome;
pub use step::Step;

use crate::tools::tofu::plan::Summary;

/// Which output stream of a tool a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// Standard output.
    Stdout,

    /// Standard error.
    Stderr,
}

/// Something the library reports while it works. The library prints nothing itself.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// The steps this run will take, known after the plan. Later steps can start without
    /// being announced here (an install, for example, only runs if a probe fails).
    Planned(Vec<Step>),

    /// A step started.
    Started(Step),

    /// A tool wrote a line of output. Captured stdout never becomes output.
    Output {
        /// The step the tool runs in.
        step: Step,

        /// Which stream the line came from.
        stream: Stream,

        /// The line, without its newline.
        text: String,
    },

    /// The plan, after the Plan step and before the confirmation.
    Plan(Summary),

    /// A step ended.
    Finished {
        /// The step.
        step: Step,

        /// How it ended.
        outcome: Outcome,

        /// How long it took.
        duration: Duration,
    },
}
