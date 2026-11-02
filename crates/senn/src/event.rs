//! Steps of a run and the events the library reports while it works.

mod sink;
pub mod step;

#[cfg(test)]
pub mod recorder;

use std::time::Duration;

use crate::tools::tofu::plan;

pub use sink::Sink;
pub use step::Step;

/// Which output stream of a tool a line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// Standard output.
    Stdout,

    /// Standard error.
    Stderr,
}

/// Something the library reports while it works. The library prints nothing itself.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The steps this run will take, known after the plan. Later steps can start without
    /// being announced here (an install, for example, only runs if a probe fails).
    Planned(Vec<Step>),

    /// A step started.
    Started(Step),

    /// A tool wrote a line. Captured stdout never becomes a line.
    Line {
        /// The step the tool runs in.
        step: Step,

        /// Which stream the line came from.
        stream: Stream,

        /// The line, without its newline.
        text: String,
    },

    /// The plan, after the Plan step and before the confirmation.
    Plan(plan::Summary),

    /// A step ended.
    Finished {
        /// The step.
        step: Step,

        /// How it ended.
        result: step::Outcome,

        /// How long it took.
        duration: Duration,
    },
}
