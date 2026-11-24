//! Live output on a terminal: one line per step, a tail under each running step.

use std::collections::HashMap;
use std::path::PathBuf;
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

    /// Prints `line` above the live area.
    fn print(&self, line: &str) {
        let _ = self.multi.println(line);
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
        let width = Self::width().saturating_sub(TAIL_GUTTER.chars().count());

        if let Some(shown) = self.steps.get_mut(step) {
            shown.tail.push(text);

            let mut tail = String::new();
            for line in shown.tail.fitted(TAIL_LINES, width) {
                tail.push('\n');
                tail.push_str(TAIL_GUTTER);
                tail.push_str(&line);
            }

            shown.bar.set_message(tail);
        }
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
            _ => {},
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

    /// Replaces the bar of `step` with a line that says how it ended.
    fn finished(&mut self, step: &Step, outcome: &Outcome, duration: Duration) {
        let shown = self.steps.remove(step);
        if let Some(shown) = &shown {
            shown.bar.finish_and_clear();
        }
        let (prefix, time) = (Self::prefix(step), Elapsed(duration));
        match outcome {
            Outcome::Ok(None) => self.print(&format!("✓ {prefix}  {time}")),
            Outcome::Ok(Some(summary)) => self.print(&format!("✓ {prefix} {summary}  {time}")),
            Outcome::Failed(error) => {
                self.print(&format!("✗ {prefix}  {time}"));
                if let Some(shown) = &shown {
                    for line in shown.tail.last(FAILURE_LINES) {
                        self.print(&format!("{TAIL_GUTTER}{line}"));
                    }
                }
                self.print(Failure::colored(error).to_string().trim_end());
                self.print(&format!("  log: {}", self.log.display()));
            },
            Outcome::Skipped(reason) => self.print(&format!("- {prefix} skipped ({reason})")),
            _ => {},
        }
    }
}

impl Drop for Tty {
    /// Removes the bars of steps that never finished, for example after an error.
    fn drop(&mut self) {
        let _ = self.multi.clear();
    }
}
