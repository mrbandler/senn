//! Turns the events of a run into output and a log file.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use senn::event::{Event, Sink, Stream};
use senn::plan::PlanSummary;

/// How many log files Senn keeps in `.senn/logs`.
const KEEP_LOGS: usize = 20;

/// Shows the events of a run. [`crate::plain::Plain`] implements it.
pub trait Renderer {
    /// Shows one event.
    fn event(&mut self, event: &Event);

    /// Runs `f` with the live output paused, for example to ask a question.
    fn suspend(&mut self, f: &mut dyn FnMut());
}

/// The plan as text, the same for every renderer.
pub struct PlanText;

impl PlanText {
    /// One line per change, with the diff block of updates; with `diff`, the complete plan
    /// after them, even if no resource changes. Empty for an empty plan without `diff`.
    pub fn render(summary: &PlanSummary, diff: bool) -> String {
        use std::fmt::Write as _;

        let mut out = String::new();
        for change in &summary.changes {
            let _ = writeln!(out, "  {change}");
            if let Some(diff) = &change.diff {
                let _ = writeln!(out, "{diff}");
            }
        }
        if diff {
            out.push_str(summary.text.trim_end());
            out.push('\n');
        }
        out
    }
}

/// The [`Sink`] of the CLI: writes every event to the log, then to the renderer.
pub struct Reporter {
    renderer: RefCell<Box<dyn Renderer>>,

    log: RefCell<Log>,
}

impl Reporter {
    /// A reporter that shows events with `renderer` and writes them to `log`.
    pub fn new(renderer: Box<dyn Renderer>, log: Log) -> Self {
        Self {
            renderer: RefCell::new(renderer),
            log: RefCell::new(log),
        }
    }

    /// Runs `f` with the live output paused.
    pub fn suspend(&self, f: &mut dyn FnMut()) {
        self.renderer.borrow_mut().suspend(f);
    }
}

impl Sink for Reporter {
    fn emit(&self, event: &Event) {
        self.log.borrow_mut().write(event);
        self.renderer.borrow_mut().event(event);
    }
}

/// A duration as the output shows it: `4s`, `2m14s`, `1h03m`.
#[derive(Debug, Clone, Copy)]
pub struct Elapsed(pub Duration);

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0.as_secs();
        match secs {
            0..60 => write!(f, "{secs}s"),
            60..3600 => write!(f, "{}m{:02}s", secs / 60, secs % 60),
            _ => write!(f, "{}h{:02}m", secs / 3600, secs % 3600 / 60),
        }
    }
}

/// The log of one run: every event with a time, in `.senn/logs/<time>-<command>.log`.
pub struct Log {
    file: File,

    path: PathBuf,

    /// Step labels by ID, so lines name their step.
    labels: HashMap<u64, String>,
}

impl Log {
    /// Creates the log for `command` in the herd at `herd` (mode 0600) and deletes old logs,
    /// so at most [`KEEP_LOGS`] remain.
    ///
    /// # Errors
    ///
    /// Any I/O error while creating the directory or the file.
    pub fn create(herd: &Path, command: &str) -> std::io::Result<Self> {
        let dir = herd.join(".senn").join("logs");
        std::fs::create_dir_all(&dir)?;
        Self::prune(&dir)?;
        let stamp = format!("{:.0}", jiff::Timestamp::now()).replace(':', "-");
        let path = dir.join(format!("{stamp}-{command}.log"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;

        Ok(Self {
            file,
            path,
            labels: HashMap::new(),
        })
    }

    /// Where the log is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A second handle to the log file, for `tracing`.
    ///
    /// # Errors
    ///
    /// The error of [`File::try_clone`].
    pub fn file(&self) -> std::io::Result<File> {
        self.file.try_clone()
    }

    /// Writes `event` with the current time. A failed write is ignored: logging must never
    /// stop a deploy.
    pub fn write(&mut self, event: &Event) {
        let time = format!("{:.0}", jiff::Timestamp::now());
        let line = match event {
            Event::StepStarted(step) => {
                self.labels.insert(step.id, step.label());
                format!("[{}] started", step.label())
            },
            Event::Line { step, stream, text } => {
                let stream = match stream {
                    Stream::Stdout => "stdout",
                    Stream::Stderr => "stderr",
                };
                format!("[{}] {stream}: {text}", self.label(*step))
            },
            Event::StepFinished { step, result, duration } => {
                format!("[{}] finished after {}: {result:?}", step.label(), Elapsed(*duration))
            },
            Event::Plan(summary) => {
                let mut lines = vec![format!("[plan] {}", summary.counts())];
                lines.extend(summary.changes.iter().map(|c| format!("[plan]   {c}")));
                lines.extend(summary.text.lines().map(|l| format!("[plan] tofu: {l}")));
                lines.join(&format!("\n{time} "))
            },
            other => format!("{other:?}"),
        };
        let _ = writeln!(self.file, "{time} {line}");
    }

    fn label(&self, step: u64) -> &str {
        self.labels.get(&step).map_or("?", String::as_str)
    }

    /// Deletes the oldest logs so that, with the new one, at most [`KEEP_LOGS`] remain. Log
    /// names start with the time, so the name order is the age order.
    fn prune(dir: &Path) -> std::io::Result<()> {
        let mut logs: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "log"))
            .collect();
        logs.sort();
        let excess = (logs.len() + 1).saturating_sub(KEEP_LOGS);
        for old in &logs[..excess] {
            std::fs::remove_file(old)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    use senn::event::{Event, Stage, Step, Stream};

    use super::*;

    #[test]
    fn elapsed_is_short() {
        assert_eq!(Elapsed(Duration::from_millis(4200)).to_string(), "4s");
        assert_eq!(Elapsed(Duration::from_secs(134)).to_string(), "2m14s");
        assert_eq!(Elapsed(Duration::from_mins(63)).to_string(), "1h03m");
    }

    #[test]
    fn log_is_private_and_holds_every_line_with_its_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "apply").unwrap();
        let step = Step::new(1, Stage::Plan, None);

        log.write(&Event::StepStarted(step));
        log.write(&Event::Line {
            step: 1,
            stream: Stream::Stderr,
            text: "Initializing".to_owned(),
        });

        let mode = std::fs::metadata(log.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(text.contains("[plan] stderr: Initializing"), "{text}");
        assert!(log.path().starts_with(dir.path().join(".senn/logs")));
        assert!(log.path().to_string_lossy().ends_with("-apply.log"));
    }

    #[test]
    fn log_writes_the_plan_as_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "plan").unwrap();
        let json = include_str!("../../senn/tests/data/plan.json");
        let text = include_str!("../../senn/tests/data/plan.txt");

        log.write(&Event::Plan(PlanSummary::parse(json, text).unwrap()));

        let out = std::fs::read_to_string(log.path()).unwrap();
        assert!(out.contains("[plan] 2 to add, 1 to change, 2 to destroy\n"), "{out}");
        assert!(out.contains("[plan]   + create   hcloud_server.cloud-b"), "{out}");
        assert!(
            out.contains("[plan] tofu: Plan: 1 to add, 1 to change, 2 to destroy."),
            "{out}"
        );
        assert!(!out.contains("Plan("), "{out}");
    }

    #[test]
    fn log_keeps_the_newest_twenty() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join(".senn/logs");
        std::fs::create_dir_all(&logs).unwrap();
        for i in 0..25 {
            std::fs::write(logs.join(format!("2026-01-01T00-00-{i:02}Z-plan.log")), "").unwrap();
        }

        let log = Log::create(dir.path(), "plan").unwrap();

        let count = std::fs::read_dir(&logs).unwrap().count();
        assert_eq!(count, 20);
        assert!(log.path().exists());
        assert!(!logs.join("2026-01-01T00-00-00Z-plan.log").exists());
    }
}
