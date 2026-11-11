//! Output without a terminal: every line, with the step it belongs to.

use std::io::Write;
use std::time::Duration;

use senn::event::step::Outcome;
use senn::event::{Event, Step};

use crate::output::Renderer;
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
            _ => Ok(()),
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
            Event::Started(step) => writeln!(self.out, "▶ {}", step.label()),
            Event::Output { step, text, .. } => writeln!(self.out, "[{}] {text}", step.label()),
            Event::Finished {
                step,
                outcome,
                duration,
            } => self.finished(step, outcome, *duration),
            Event::Plan(summary) => write!(self.out, "{}", summary.render(self.diff)),
            _ => Ok(()),
        };
    }

    fn suspend(&mut self, f: &mut dyn FnMut()) {
        f();
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use std::sync::Arc;

    use senn::Error;
    use senn::event::Stream;
    use senn::event::step;
    use senn::tools::tofu::plan::Summary;

    use super::*;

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
        let out = render(&[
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
            out,
            "▶ install cloud-b\n[install cloud-b] ### Installing NixOS ###\n✓ install cloud-b (6m12s) installed\n"
        );
    }

    #[test]
    fn prints_the_plan_with_update_diffs() {
        let json = include_str!("../../../senn/tests/data/plan.json");
        let text = include_str!("../../../senn/tests/data/plan.txt");
        let summary = Summary::parse(json, text).unwrap();

        let out = render(&[Event::Plan(summary)]);

        assert!(out.contains("  + create   hcloud_server.cloud-b"), "{out}");
        assert!(
            out.contains("# tailscale_acl.tailnet will be updated in-place"),
            "{out}"
        );
        assert!(!out.contains("OpenTofu will perform"), "without --diff: {out}");
    }

    #[test]
    fn diff_appends_the_complete_plan() {
        let json = include_str!("../../../senn/tests/data/plan.json");
        let text = include_str!("../../../senn/tests/data/plan.txt");
        let summary = Summary::parse(json, text).unwrap();
        let mut plain = Plain::new(Vec::new(), true);

        plain.event(&Event::Plan(summary));

        let out = String::from_utf8(plain.into_inner()).unwrap();
        assert!(out.contains("OpenTofu will perform the following actions:"), "{out}");
        assert!(out.ends_with("Plan: 1 to add, 1 to change, 2 to destroy.\n"), "{out}");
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
        let out = render(&[Event::Finished {
            step: Step::new(step::Kind::Join, Some("cloud-b")),
            outcome: Outcome::Ok(None),
            duration: Duration::from_secs(4),
        }]);

        assert_eq!(out, "✓ join cloud-b (4s)\n");
    }

    #[test]
    fn prints_a_failure_as_its_diagnostic() {
        let step = Step::new(step::Kind::Join, Some("cloud-b"));
        let out = render(&[Event::Finished {
            step,
            outcome: Outcome::Failed(Arc::new(Error::NotOnTailnet("cloud-b".to_owned()))),
            duration: Duration::from_mins(10),
        }]);

        assert!(out.starts_with("✗ join cloud-b (10m00s)\n"), "{out}");
        assert!(out.contains("senn::not_on_tailnet"), "{out}");
        assert!(out.contains("`cloud-b` did not come up on the tailnet"), "{out}");
        assert!(out.contains("help:"), "{out}");
        assert!(out.ends_with('\n'), "{out}");
    }
}
