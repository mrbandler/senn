//! Live output on a terminal: one line per step, a tail under each running step.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};
use senn::event::{Event, Step, StepResult};

use crate::reporter::{Elapsed, PlanText, Renderer};

/// Lines shown under a running step.
const TAIL_LINES: usize = 5;

/// Lines shown under a failed step.
const FAILURE_LINES: usize = 20;

/// Text helpers for tool output on a terminal.
pub struct Text;

impl Text {
    /// Removes ANSI escape sequences (`ESC [ … final byte`) and carriage returns.
    pub fn strip_ansi(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            match c {
                '\u{1b}' => {
                    if chars.next() == Some('[') {
                        // Parameters and intermediates end with a byte in '@'..='~'.
                        for c in chars.by_ref() {
                            if ('@'..='~').contains(&c) {
                                break;
                            }
                        }
                    }
                },
                '\r' => {},
                c => out.push(c),
            }
        }
        out
    }

    /// Cuts `s` to `width` characters, ending with `…` if it was longer.
    // ponytail: counts chars, not display width; wide characters can still wrap.
    pub fn fit(s: &str, width: usize) -> String {
        if s.chars().count() <= width {
            return s.to_owned();
        }
        let mut cut: String = s.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// The last lines of a step's output.
pub struct Tail {
    lines: VecDeque<String>,

    cap: usize,
}

impl Tail {
    /// A tail that keeps at most `cap` lines.
    pub fn new(cap: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(cap),
            cap,
        }
    }

    /// Adds `line` without its ANSI codes, dropping the oldest line if full.
    pub fn push(&mut self, line: &str) {
        if self.lines.len() == self.cap {
            self.lines.pop_front();
        }
        self.lines.push_back(Text::strip_ansi(line));
    }

    /// The last `n` lines, oldest first.
    pub fn last(&self, n: usize) -> impl Iterator<Item = &str> {
        self.lines
            .iter()
            .skip(self.lines.len().saturating_sub(n))
            .map(String::as_str)
    }
}

/// A step on the screen.
struct Shown {
    bar: ProgressBar,

    tail: Tail,
}

/// Renders live sections with indicatif. Finished steps print above the live area.
pub struct Tty {
    multi: MultiProgress,

    steps: HashMap<u64, Shown>,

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

    fn width() -> usize {
        usize::from(console::Term::stdout().size().1)
    }

    fn pending_style() -> ProgressStyle {
        ProgressStyle::with_template("· {prefix}").expect("valid template")
    }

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

    /// `Install     cloud-b`: the stage padded, then the host.
    fn prefix(step: &Step) -> String {
        format!("{:<11} {}", step.stage.name(), step.host.as_deref().unwrap_or(""))
    }

    fn shown(&mut self, step: &Step) -> &mut Shown {
        self.steps.entry(step.id).or_insert_with(|| Shown {
            bar: self.multi.add(ProgressBar::new_spinner()),
            // Keeps 20 lines for a failure; a running step shows only the last 5.
            tail: Tail::new(FAILURE_LINES),
        })
    }

    fn print(&self, line: &str) {
        let _ = self.multi.println(line);
    }
}

impl Drop for Tty {
    /// Removes the bars of steps that never finished, for example after an error.
    fn drop(&mut self) {
        let _ = self.multi.clear();
    }
}

impl Renderer for Tty {
    fn event(&mut self, event: &Event) {
        match event {
            Event::Planned(steps) => {
                for step in steps {
                    let shown = self.shown(step);
                    shown.bar.set_style(Self::pending_style());
                    shown.bar.set_prefix(Self::prefix(step));
                }
            },
            Event::StepStarted(step) => {
                let shown = self.shown(step);
                shown.bar.set_style(Self::running_style());
                shown.bar.set_prefix(Self::prefix(step));
                shown.bar.reset_elapsed();
                shown.bar.enable_steady_tick(Duration::from_millis(100));
            },
            Event::Line { step, text, .. } => {
                let width = Self::width().saturating_sub(4);
                if let Some(shown) = self.steps.get_mut(step) {
                    shown.tail.push(text);
                    let mut tail = String::new();
                    for line in shown.tail.last(TAIL_LINES) {
                        tail.push_str("\n  │ ");
                        tail.push_str(&Text::fit(line, width));
                    }
                    shown.bar.set_message(tail);
                }
            },
            Event::Plan(summary) => {
                for line in PlanText::render(summary, self.diff).lines() {
                    self.print(line);
                }
            },
            Event::StepFinished { step, result, duration } => {
                let shown = self.steps.remove(&step.id);
                if let Some(shown) = &shown {
                    shown.bar.finish_and_clear();
                }
                let (prefix, time) = (Self::prefix(step), Elapsed(*duration));
                match result {
                    StepResult::Ok(summary) => self.print(&format!("✓ {prefix} {summary}  {time}")),
                    StepResult::Failed { message, help } => {
                        self.print(&format!("✗ {prefix} {message}  {time}"));
                        if let Some(shown) = &shown {
                            for line in shown.tail.last(FAILURE_LINES) {
                                self.print(&format!("  │ {line}"));
                            }
                        }
                        if let Some(help) = help {
                            self.print(&format!("  help: {help}"));
                        }
                        self.print(&format!("  log: {}", self.log.display()));
                    },
                    StepResult::Skipped(reason) => self.print(&format!("- {prefix} skipped ({reason})")),
                    _ => {},
                }
            },
            _ => {},
        }
    }

    fn suspend(&mut self, f: &mut dyn FnMut()) {
        self.multi.suspend(f);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_removes_colors_and_cursor_codes() {
        assert_eq!(
            Text::strip_ansi("\u{1b}[1m\u{1b}[32mOpenTofu\u{1b}[0m ok"),
            "OpenTofu ok"
        );
        assert_eq!(Text::strip_ansi("\u{1b}[2Kprogress\r"), "progress");
    }

    #[test]
    fn fit_cuts_to_the_width_with_an_ellipsis() {
        assert_eq!(Text::fit("short", 10), "short");
        assert_eq!(Text::fit("copying path /nix/store/abc", 12), "copying pat…");
    }

    #[test]
    fn tail_keeps_the_last_lines_without_ansi() {
        let mut tail = Tail::new(3);
        for line in ["a", "\u{1b}[1mb\u{1b}[0m", "c", "d"] {
            tail.push(line);
        }

        assert_eq!(tail.last(2).collect::<Vec<_>>(), ["c", "d"]);
        assert_eq!(tail.last(5).collect::<Vec<_>>(), ["b", "c", "d"]);
    }
}
