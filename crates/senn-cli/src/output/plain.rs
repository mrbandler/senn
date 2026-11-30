//! Output without a terminal: every line, with the step it belongs to.

use std::io::Write;
use std::time::Duration;

use senn::event::step::Outcome;
use senn::event::{Event, Step};

use crate::output::elapsed::Elapsed;
use crate::output::failure::Failure;

/// Prints every event as plain lines, for CI logs, pipes and `--plain`.
pub struct Plain<W: Write> {
    /// Where the lines go.
    out: W,

    /// Print the complete plan.
    diff: bool,
}

impl<W: Write> Plain<W> {
    /// A renderer that writes to `out`; with `diff` it prints the complete plan.
    pub const fn new(out: W, diff: bool) -> Self {
        Self { out, diff }
    }

    /// Writes how `step` ended after `duration`.
    fn finished(&mut self, step: &Step, outcome: &Outcome, duration: Duration) -> std::io::Result<()> {
        let (label, time) = (step.label(), Elapsed(duration));
        match outcome {
            Outcome::Ok(None) => writeln!(self.out, "✓ {label} ({time})"),
            Outcome::Ok(Some(summary)) => writeln!(self.out, "✓ {label} ({time}) {summary}"),
            Outcome::Failed(error) => {
                writeln!(self.out, "✗ {label} ({time})")?;
                writeln!(self.out, "{}", Failure::new(error).to_string().trim_end())
            },
            Outcome::Skipped(reason) => writeln!(self.out, "- {label} skipped ({reason})"),
        }
    }

    /// Writes one event.
    pub fn event(&mut self, event: &Event) {
        // A failed write to stdout is not worth stopping a deploy for.
        let _ = match event {
            Event::Started(step) => writeln!(self.out, "▶ {}", step.label()),
            Event::Output { step, text, .. } => writeln!(self.out, "[{}] {text}", step.label()),
            Event::Finished {
                step,
                outcome,
                duration,
            } => self.finished(step, outcome, *duration),
            Event::Plan(summary) => write!(self.out, "{}", summary.render(self.diff)),
            Event::Planned(_) => Ok(()), // Plain output shows each step as it starts.
        };
    }

    /// The writer, for tests.
    #[cfg(test)]
    pub fn into_inner(self) -> W {
        self.out
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use senn::Error;
    use senn::Summary;
    use senn::event::Stream;
    use senn::event::step;

    use super::*;

    /// Renders `events` without color.
    ///
    /// Returns the text the renderer wrote.
    fn render(events: &[Event]) -> String {
        let mut plain = Plain::new(Vec::new(), false);
        for e in events {
            plain.event(e);
        }
        String::from_utf8(plain.into_inner()).unwrap()
    }

    #[test]
    fn prints_lines_with_their_step_and_a_start_and_end_line() {
        let step = Step::new(step::Kind::Install, Some("cloud-b"));
        let result = render(&[
            Event::Started(step.clone()),
            Event::Output {
                step: step.clone(),
                stream: Stream::Stderr,
                text: "### Installing NixOS ###".to_owned(),
            },
            Event::Finished {
                step,
                outcome: Outcome::Ok(Some("installed".to_owned())),
                duration: Duration::from_secs(372),
            },
        ]);

        assert_eq!(
            result,
            "▶ install cloud-b\n[install cloud-b] ### Installing NixOS ###\n✓ install cloud-b (6m12s) installed\n"
        );
    }

    #[test]
    fn prints_one_line_per_change_of_the_plan() {
        let json = include_str!("../../../senn/tests/data/plan.json");
        let text = include_str!("../../../senn/tests/data/plan.txt");
        let summary = Summary::parse(json, text).unwrap();

        let result = render(&[Event::Plan(summary)]);

        assert!(result.contains("  + create   hcloud_server.cloud-b"), "{result}");
        assert!(
            result.contains("  ~ update   tailscale_acl.tailnet\n      acl: "),
            "{result}"
        );
        assert!(!result.contains("will be updated in-place"), "without --diff: {result}");
    }

    #[test]
    fn diff_appends_the_complete_plan() {
        let json = include_str!("../../../senn/tests/data/plan.json");
        let text = include_str!("../../../senn/tests/data/plan.txt");
        let summary = Summary::parse(json, text).unwrap();
        let mut plain = Plain::new(Vec::new(), true);

        plain.event(&Event::Plan(summary));

        let result = String::from_utf8(plain.into_inner()).unwrap();
        assert!(
            result.contains("OpenTofu will perform the following actions:"),
            "{result}"
        );
        assert!(
            result.ends_with("Plan: 1 to add, 1 to change, 2 to destroy.\n"),
            "{result}"
        );
    }

    #[test]
    fn an_empty_plan_prints_nothing_without_diff_and_its_text_with_it() {
        let summary = Summary::parse(r#"{"format_version":"1.2"}"#, "No changes.").unwrap();

        assert_eq!(render(&[Event::Plan(summary.clone())]), "");
        let mut plain = Plain::new(Vec::new(), true);
        plain.event(&Event::Plan(summary));
        assert_eq!(String::from_utf8(plain.into_inner()).unwrap(), "No changes.\n");
    }

    #[test]
    fn prints_a_success_without_a_summary_as_the_step_alone() {
        let result = render(&[Event::Finished {
            step: Step::new(step::Kind::Join, Some("cloud-b")),
            outcome: Outcome::Ok(None),
            duration: Duration::from_secs(4),
        }]);

        assert_eq!(result, "✓ join cloud-b (4s)\n");
    }

    #[test]
    fn prints_a_failure_as_its_diagnostic() {
        let step = Step::new(step::Kind::Join, Some("cloud-b"));
        let result = render(&[Event::Finished {
            step,
            outcome: Outcome::Failed(Arc::new(Error::NotOnTailnet("cloud-b".to_owned()))),
            duration: Duration::from_mins(10),
        }]);

        assert!(result.starts_with("✗ join cloud-b (10m00s)\n"), "{result}");
        assert!(result.contains("senn::not_on_tailnet"), "{result}");
        assert!(result.contains("`cloud-b` did not come up on the tailnet"), "{result}");
        assert!(result.contains("help:"), "{result}");
        assert!(result.ends_with('\n'), "{result}");
    }
}
