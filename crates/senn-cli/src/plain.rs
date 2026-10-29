//! Output without a terminal: every line, with the step it belongs to.

use std::collections::HashMap;
use std::io::Write;

use senn::event::{Event, StepResult};

use crate::reporter::{Elapsed, Renderer};

/// Prints every event as plain lines, for CI logs, pipes and `--plain`.
pub struct Plain<W: Write> {
    out: W,

    /// Step labels by ID.
    labels: HashMap<u64, String>,
}

impl<W: Write> Plain<W> {
    /// A renderer that writes to `out`.
    pub fn new(out: W) -> Self {
        Self {
            out,
            labels: HashMap::new(),
        }
    }

    /// The writer, for tests.
    #[cfg(test)]
    pub fn into_inner(self) -> W {
        self.out
    }
}

impl<W: Write> Renderer for Plain<W> {
    fn event(&mut self, event: &Event) {
        // A failed write to stdout is not worth stopping a deploy for.
        let _ = match event {
            Event::StepStarted(step) => {
                self.labels.insert(step.id, step.label());
                writeln!(self.out, "▶ {}", step.label())
            },
            Event::Line { step, text, .. } => {
                let label = self.labels.get(step).map_or("?", String::as_str);
                writeln!(self.out, "[{label}] {text}")
            },
            Event::StepFinished { step, result, duration } => {
                let (label, time) = (step.label(), Elapsed(*duration));
                match result {
                    StepResult::Ok(summary) => writeln!(self.out, "✓ {label} ({time}) {summary}"),
                    StepResult::Failed { message, help } => writeln!(self.out, "✗ {label} ({time}) {message}")
                        .and_then(|()| {
                            help.as_ref()
                                .map_or(Ok(()), |h| writeln!(self.out, "  help: {h}"))
                        }),
                    StepResult::Skipped(reason) => writeln!(self.out, "- {label} skipped ({reason})"),
                    _ => Ok(()),
                }
            },
            _ => Ok(()),
        };
    }

    fn suspend(&mut self, f: &mut dyn FnMut()) {
        f();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use senn::event::{Event, Stage, Step, StepResult, Stream};

    use super::*;
    use crate::reporter::Renderer;

    fn render(events: &[Event]) -> String {
        let mut plain = Plain::new(Vec::new());
        for e in events {
            plain.event(e);
        }
        String::from_utf8(plain.into_inner()).unwrap()
    }

    #[test]
    fn prints_lines_with_their_step_and_a_start_and_end_line() {
        let step = Step::new(2, Stage::Install, Some("cloud-b"));
        let out = render(&[
            Event::StepStarted(step.clone()),
            Event::Line {
                step: 2,
                stream: Stream::Stderr,
                text: "### Installing NixOS ###".to_owned(),
            },
            Event::StepFinished {
                step,
                result: StepResult::Ok("installed".to_owned()),
                duration: Duration::from_secs(372),
            },
        ]);

        assert_eq!(
            out,
            "▶ install cloud-b\n[install cloud-b] ### Installing NixOS ###\n✓ install cloud-b (6m12s) installed\n"
        );
    }

    #[test]
    fn prints_a_failure_with_its_help() {
        let step = Step::new(4, Stage::Join, Some("cloud-b"));
        let out = render(&[Event::StepFinished {
            step,
            result: StepResult::Failed {
                message: "`cloud-b` did not come up on the tailnet".to_owned(),
                help: Some("check the console".to_owned()),
            },
            duration: Duration::from_mins(10),
        }]);

        assert_eq!(
            out,
            "✗ join cloud-b (10m00s) `cloud-b` did not come up on the tailnet\n  help: check the console\n"
        );
    }
}
