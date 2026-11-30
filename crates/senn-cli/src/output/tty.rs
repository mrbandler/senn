//! Live output on a terminal: one line per step, a tail under each running step.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};
use senn::event::step::Outcome;
use senn::event::{Event, Step};

use crate::output::elapsed::Elapsed;
use crate::output::failure::Failure;
use crate::output::tail::Tail;

/// Lines shown under a running step.
const TAIL_LINES: usize = 5;

/// Lines shown under a failed step.
const FAILURE_LINES: usize = 20;

/// What stands in front of a tail line.
const TAIL_GUTTER: &str = "  │ ";

/// Width of the step kind in a step's line.
const KIND_WIDTH: usize = 11;

/// How often a running step redraws.
const TICK: Duration = Duration::from_millis(100);

/// A step on the screen.
struct Shown {
    /// The spinner line of the step.
    bar: ProgressBar,

    /// The latest output lines of the step.
    tail: Tail,
}

/// Renders live sections with indicatif. Finished steps print above the live area.
pub struct Tty {
    /// The group of live lines on the screen.
    multi: MultiProgress,

    /// The steps on the screen.
    steps: HashMap<Step, Shown>,

    /// Shown under a failed step.
    log: PathBuf,

    /// Print the complete plan.
    diff: bool,
}

impl Tty {
    /// A renderer for a terminal; `log` is the path of this run's log, `diff` prints the
    /// complete plan.
    pub fn new(log: PathBuf, diff: bool) -> Self {
        Self {
            multi: MultiProgress::with_draw_target(ProgressDrawTarget::stdout()),
            steps: HashMap::new(),
            log,
            diff,
        }
    }

    /// The width of the terminal in columns.
    fn width() -> usize {
        usize::from(console::Term::stdout().size().1)
    }

    /// The style of a step that has not started.
    fn pending_style() -> ProgressStyle {
        ProgressStyle::with_template("· {prefix}").expect("valid template")
    }

    /// The style of a running step: spinner, name and elapsed time.
    #[allow(
        clippy::literal_string_with_formatting_args,
        reason = "indicatif template, not a format string"
    )]
    fn running_style() -> ProgressStyle {
        ProgressStyle::with_template("{spinner:.cyan} {prefix} {t:>7}{msg}")
            .expect("valid template")
            .with_key("t", |state: &ProgressState, w: &mut dyn std::fmt::Write| {
                let _ = write!(w, "{}", Elapsed(state.elapsed()));
            })
    }

    /// `Install     cloud-b`: the step kind padded, then the host.
    fn prefix(step: &Step) -> String {
        format!(
            "{:<KIND_WIDTH$} {}",
            step.kind.name(),
            step.host.as_deref().unwrap_or("")
        )
    }

    /// The entry of `step`, added on first use.
    fn shown(&mut self, step: &Step) -> &mut Shown {
        self.steps.entry(step.clone()).or_insert_with(|| Shown {
            bar: self.multi.add(ProgressBar::new_spinner()),
            // Keeps enough lines for a failure; a running step shows only the last few.
            tail: Tail::new(FAILURE_LINES),
        })
    }

    /// Prints `line` above the live area, with each tab replaced by [`Tail::TAB`].
    ///
    /// - `line`: the line to print, for example a line of the plan summary.
    fn print(&self, line: &str) {
        let _ = self.multi.println(line.replace('\t', Tail::TAB));
    }

    /// Shows `steps` as pending.
    fn planned(&mut self, steps: &[Step]) {
        for step in steps {
            let shown = self.shown(step);
            shown.bar.set_style(Self::pending_style());
            shown.bar.set_prefix(Self::prefix(step));
        }
    }

    /// Shows `step` as running.
    fn started(&mut self, step: &Step) {
        let shown = self.shown(step);
        shown.bar.set_style(Self::running_style());
        shown.bar.set_prefix(Self::prefix(step));
        shown.bar.reset_elapsed();
        shown.bar.enable_steady_tick(TICK);
    }

    /// Adds `text` to the tail of `step`.
    fn line(&mut self, step: &Step, text: &str) {
        let width = Self::width();

        if let Some(shown) = self.steps.get_mut(step) {
            shown.tail.push(text);

            let message = Self::tail_message(&shown.tail, width);
            shown.bar.set_message(message);
        }
    }

    /// The live tail under a running step: its last lines, each behind the gutter and cut to
    /// the terminal.
    ///
    /// - `tail`: the latest output lines of the step.
    /// - `width`: the width of the terminal in columns.
    ///
    /// Returns the message of the step's bar, one line per tail line.
    fn tail_message(tail: &Tail, width: usize) -> String {
        let width = width.saturating_sub(TAIL_GUTTER.chars().count());

        let mut message = String::new();
        for line in tail.fitted(TAIL_LINES, width) {
            message.push('\n');
            message.push_str(TAIL_GUTTER);
            message.push_str(&line);
        }

        message
    }

    /// Shows one event.
    pub fn event(&mut self, event: &Event) {
        match event {
            Event::Planned(steps) => self.planned(steps),
            Event::Started(step) => self.started(step),
            Event::Output { step, text, .. } => self.line(step, text),
            Event::Plan(summary) => {
                for line in summary.render(self.diff).lines() {
                    self.print(line);
                }
            },
            Event::Finished {
                step,
                outcome,
                duration,
            } => self.finished(step, outcome, *duration),
        }
    }

    /// Clears the live area and draws nothing until [`Tty::resume`]. Lines printed while
    /// paused do not show.
    pub fn pause(&self) {
        let _ = self.multi.clear();
        self.multi.set_draw_target(ProgressDrawTarget::hidden());
    }

    /// Draws the live area again after [`Tty::pause`], from the next update or tick on.
    pub fn resume(&self) {
        self.multi.set_draw_target(ProgressDrawTarget::stdout());
    }

    /// Replaces the bar of `step` with the lines that say how it ended.
    fn finished(&mut self, step: &Step, outcome: &Outcome, duration: Duration) {
        let shown = self.steps.remove(step);
        if let Some(shown) = &shown {
            shown.bar.finish_and_clear();
        }

        let tail = shown.as_ref().map(|shown| &shown.tail);
        for line in Self::finished_lines(step, outcome, duration, tail, &self.log) {
            self.print(&line);
        }
    }

    /// The lines of a finished step. A failure adds the last lines of its tool, the
    /// diagnostic and the path of the log.
    ///
    /// - `step`, `outcome`, `duration`: the step and how it ended after how long.
    /// - `tail`: the latest output lines of the step, `None` if it showed none.
    /// - `log`: the log of this run.
    ///
    /// Returns the lines, in order.
    fn finished_lines(
        step: &Step,
        outcome: &Outcome,
        duration: Duration,
        tail: Option<&Tail>,
        log: &Path,
    ) -> Vec<String> {
        let (prefix, time) = (Self::prefix(step), Elapsed(duration));

        match outcome {
            Outcome::Ok(None) => vec![format!("✓ {prefix}  {time}")],
            Outcome::Ok(Some(summary)) => vec![format!("✓ {prefix} {summary}  {time}")],
            Outcome::Failed(error) => {
                let mut lines = vec![format!("✗ {prefix}  {time}")];
                if let Some(tail) = tail {
                    lines.extend(
                        tail.last(FAILURE_LINES)
                            .map(|line| format!("{TAIL_GUTTER}{line}")),
                    );
                }
                lines.push(Failure::colored(error).to_string().trim_end().to_owned());
                lines.push(format!("  log: {}", log.display()));

                lines
            },
            Outcome::Skipped(reason) => vec![format!("- {prefix} skipped ({reason})")],
        }
    }
}

impl Drop for Tty {
    /// Removes the bars of steps that never finished, for example after an error.
    fn drop(&mut self) {
        let _ = self.multi.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use senn::Error;
    use senn::event::step;

    use super::*;

    /// The step the tests finish.
    fn step() -> Step {
        Step::new(step::Kind::Join, Some("cloud-b"))
    }

    /// A tail with the lines `line 1` to `line <count>`.
    ///
    /// - `count`: how many lines.
    ///
    /// Returns the tail.
    fn tail(count: usize) -> Tail {
        let mut tail = Tail::new(FAILURE_LINES);
        for n in 1..=count {
            tail.push(&format!("line {n}"));
        }

        tail
    }

    /// The lines of `step()` after `outcome` and 3 seconds, with `tail`.
    ///
    /// - `outcome`: how the step ended.
    /// - `tail`: the output lines of the step, if any.
    ///
    /// Returns the lines.
    fn lines(outcome: &Outcome, tail: Option<&Tail>) -> Vec<String> {
        let log = Path::new("/herd/.senn/logs/run.log");

        Tty::finished_lines(&step(), outcome, Duration::from_secs(3), tail, log)
    }

    #[test]
    fn a_step_that_worked_shows_its_result_and_time() {
        let summary = Outcome::Ok(Some("installed".to_owned()));

        assert_eq!(lines(&Outcome::Ok(None), None), ["✓ Join        cloud-b  3s"]);
        assert_eq!(lines(&summary, None), ["✓ Join        cloud-b installed  3s"]);
    }

    #[test]
    fn a_skipped_step_shows_why() {
        let skipped = Outcome::Skipped("cloud-a failed".to_owned());

        assert_eq!(
            lines(&skipped, None),
            ["- Join        cloud-b skipped (cloud-a failed)"]
        );
    }

    #[test]
    fn a_failed_step_shows_its_last_lines_the_diagnostic_and_the_log() {
        let failed = Outcome::Failed(Arc::new(Error::NotOnTailnet("cloud-b".to_owned())));
        let tail = tail(25);

        let lines = lines(&failed, Some(&tail));

        assert_eq!(lines[0], "✗ Join        cloud-b  3s");
        assert_eq!(lines[1], "  │ line 6");
        assert_eq!(lines[FAILURE_LINES], "  │ line 25");
        assert!(
            lines[FAILURE_LINES + 1].contains("did not come up on the tailnet"),
            "{lines:?}"
        );
        assert_eq!(lines.last().unwrap(), "  log: /herd/.senn/logs/run.log");
        assert_eq!(lines.len(), FAILURE_LINES + 3);
    }

    #[test]
    fn a_failed_step_without_output_shows_no_tail() {
        let failed = Outcome::Failed(Arc::new(Error::NotOnTailnet("cloud-b".to_owned())));

        let lines = lines(&failed, None);

        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(!lines.iter().any(|l| l.starts_with(TAIL_GUTTER)), "{lines:?}");
    }

    #[test]
    fn the_live_tail_shows_the_last_lines_cut_to_the_terminal() {
        let mut tail = tail(6);
        tail.push(&"x".repeat(100));

        let message = Tty::tail_message(&tail, 20);

        let lines: Vec<&str> = message.lines().skip(1).collect();
        assert_eq!(lines.len(), TAIL_LINES, "{message:?}");
        assert_eq!(lines[0], "  │ line 3");
        assert!(lines.iter().all(|l| l.chars().count() <= 20), "{message:?}");
    }
}
