//! Output without a terminal: every line, with the step it belongs to.

use std::io::Write;
use std::time::Duration;

use senn::event::{Event, Step, step};

use crate::output::Renderer;
use crate::output::elapsed::Elapsed;

/// Prints every event as plain lines, for CI logs, pipes and `--plain`.
pub struct Plain<W: Write> {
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
    fn finished(&mut self, step: &Step, result: &step::Outcome, duration: Duration) -> std::io::Result<()> {
        let (label, time) = (step.label(), Elapsed(duration));
        match result {
            step::Outcome::Ok(summary) => writeln!(self.out, "✓ {label} ({time}) {summary}"),
            step::Outcome::Failed { message, help } => {
                writeln!(self.out, "✗ {label} ({time}) {message}")?;
                help.as_ref()
                    .map_or(Ok(()), |h| writeln!(self.out, "  help: {h}"))
            },
            step::Outcome::Skipped(reason) => writeln!(self.out, "- {label} skipped ({reason})"),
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
            Event::Line { step, text, .. } => writeln!(self.out, "[{}] {text}", step.label()),
            Event::Finished { step, result, duration } => self.finished(step, result, *duration),
            Event::Plan(summary) => write!(self.out, "{}", summary.render(self.diff)),
            _ => Ok(()),
        };
    }

    fn suspend(&mut self, f: &mut dyn FnMut()) {
        f();
    }
}

#[cfg(test)]
mod tests {
    use senn::event::Stream;
    use senn::tools::tofu::plan;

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
            Event::Line {
                step: step.clone(),
                stream: Stream::Stderr,
                text: "### Installing NixOS ###".to_owned(),
            },
            Event::Finished {
                step,
                result: step::Outcome::Ok("installed".to_owned()),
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
        let summary = plan::Summary::parse(json, text).unwrap();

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
        let summary = plan::Summary::parse(json, text).unwrap();
        let mut plain = Plain::new(Vec::new(), true);

        plain.event(&Event::Plan(summary));

        let out = String::from_utf8(plain.into_inner()).unwrap();
        assert!(out.contains("OpenTofu will perform the following actions:"), "{out}");
        assert!(out.ends_with("Plan: 1 to add, 1 to change, 2 to destroy.\n"), "{out}");
    }

    #[test]
    fn an_empty_plan_prints_nothing_without_diff_and_its_text_with_it() {
        let summary = plan::Summary::parse(r#"{"format_version":"1.2"}"#, "No changes.").unwrap();

        assert_eq!(render(&[Event::Plan(summary.clone())]), "");
        let mut plain = Plain::new(Vec::new(), true);
        plain.event(&Event::Plan(summary));
        assert_eq!(String::from_utf8(plain.into_inner()).unwrap(), "No changes.\n");
    }

    #[test]
    fn prints_a_failure_with_its_help() {
        let step = Step::new(step::Kind::Join, Some("cloud-b"));
        let out = render(&[Event::Finished {
            step,
            result: step::Outcome::Failed {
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
