//! The log file of a run.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use senn::Layout;
use senn::event::step::Outcome;
use senn::event::{Event, Step, Stream};

use crate::output::elapsed::Elapsed;
use crate::output::failure::Failure;

/// The log of one run: every event with a time, in `.senn/logs/<time>-<command>.log`.
pub struct Log {
    /// The open log file.
    file: File,

    /// Where the log file lives.
    path: PathBuf,
}

impl Log {
    /// The mode of the log file: only the owner can read and write it.
    const FILE_MODE: u32 = 0o600;

    /// Creates the log for `command` in the herd at `herd` (mode 0600).
    ///
    /// # Errors
    ///
    /// Any I/O error while creating the directory or the file.
    pub fn create(herd: &Path, command: &str) -> std::io::Result<Self> {
        let dir = Layout::new(herd).logs();
        std::fs::create_dir_all(&dir)?;

        // Milliseconds, so two runs of the same command in one second get two logs.
        let stamp = format!("{:.3}", jiff::Timestamp::now()).replace(':', "-");
        let path = dir.join(format!("{stamp}-{command}.log"));

        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(Self::FILE_MODE)
            .open(&path)?;

        Ok(Self { file, path })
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
        let line = Self::line(event, &time);
        let _ = writeln!(self.file, "{time} {line}");
    }

    /// `event` as text; the lines of a plan each start with `time`.
    fn line(event: &Event, time: &str) -> String {
        match event {
            Event::Started(step) => format!("[{}] started", step.label()),
            Event::Output { step, stream, text } => {
                let stream = match stream {
                    Stream::Stdout => "stdout",
                    Stream::Stderr => "stderr",
                };
                format!("[{}] {stream}: {text}", step.label())
            },
            Event::Finished {
                step,
                outcome,
                duration,
            } => Self::finished(step, outcome, *duration, time),
            Event::Plan(summary) => {
                let mut lines = vec![format!("[plan] {}", summary.counts())];
                let changes = summary.changes.iter().map(ToString::to_string);
                lines.extend(changes.flat_map(|c| {
                    c.lines()
                        .map(|l| format!("[plan]   {l}"))
                        .collect::<Vec<_>>()
                }));
                lines.extend(summary.text.lines().map(|l| format!("[plan] tofu: {l}")));
                lines.join(&format!("\n{time} "))
            },
            Event::Planned(steps) => {
                let labels: Vec<String> = steps.iter().map(Step::label).collect();
                format!("planned: {}", labels.join(", "))
            },
        }
    }

    /// How `step` ended, as text; the lines of a failure each start with `time`.
    fn finished(step: &Step, outcome: &Outcome, duration: Duration, time: &str) -> String {
        let (label, after) = (step.label(), Elapsed(duration));
        match outcome {
            Outcome::Ok(None) => format!("[{label}] finished after {after}"),
            Outcome::Ok(Some(summary)) => format!("[{label}] finished after {after}: {summary}"),
            Outcome::Failed(error) => {
                let mut lines = vec![format!("[{label}] failed after {after}")];
                let report = Failure::new(error).to_string();
                lines.extend(
                    report
                        .trim_end()
                        .lines()
                        .map(|l| format!("[{label}] {l}").trim_end().to_owned()),
                );
                lines.join(&format!("\n{time} "))
            },
            Outcome::Skipped(reason) => format!("[{label}] skipped: {reason}"),
        }
    }

    /// Deletes the oldest logs so that, with this one, at most `keep` remain. Log names start
    /// with the time, so the name order is the age order.
    ///
    /// # Errors
    ///
    /// Any I/O error while reading the directory or deleting a log.
    pub fn prune(&self, keep: usize) -> std::io::Result<()> {
        let dir = self.path.parent().unwrap_or(&self.path);
        let mut logs: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "log"))
            .collect();

        logs.sort();

        let excess = logs.len().saturating_sub(keep);
        for old in &logs[..excess] {
            std::fs::remove_file(old)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use std::sync::Arc;

    use senn::Error;
    use senn::Summary;
    use senn::event::step;

    use super::*;

    #[test]
    fn log_is_private_and_holds_every_line_with_its_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "apply").unwrap();
        let step = Step::new(step::Kind::Plan, None);

        log.write(&Event::Started(step.clone()));
        log.write(&Event::Output {
            step,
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
    fn the_log_name_and_lines_carry_utc_times() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "apply").unwrap();

        log.write(&Event::Started(Step::new(step::Kind::Plan, None)));

        // `2026-11-29T18-15-03.123Z-apply.log`: milliseconds, no colons in a file name.
        let name = log
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let stamp = name.strip_suffix("-apply.log").unwrap();
        assert_eq!(stamp.len(), 24, "{name}");
        assert_eq!(
            (&stamp[10..11], &stamp[19..20], &stamp[23..]),
            ("T", ".", "Z"),
            "{name}"
        );
        assert!(!name.contains(':'), "{name}");

        // `2026-11-29T18:15:03Z [plan] started`: whole seconds.
        let text = std::fs::read_to_string(log.path()).unwrap();
        let (time, line) = text.split_once(' ').unwrap();
        assert_eq!(time.len(), 20, "{text}");
        assert_eq!((&time[13..14], &time[19..]), (":", "Z"), "{text}");
        assert_eq!(line.trim_end(), "[plan] started");
    }

    #[test]
    fn log_writes_the_plan_as_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "plan").unwrap();
        let json = include_str!("../../../senn/tests/data/plan.json");
        let text = include_str!("../../../senn/tests/data/plan.txt");

        log.write(&Event::Plan(Summary::parse(json, text).unwrap()));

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
    fn log_writes_the_planned_steps_by_their_labels() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "apply").unwrap();
        let steps = vec![
            Step::new(step::Kind::Provision, None),
            Step::new(step::Kind::Deploy, Some("cloud-a")),
        ];

        log.write(&Event::Planned(steps));

        let result = std::fs::read_to_string(log.path()).unwrap();
        assert!(result.ends_with(" planned: provision, deploy cloud-a\n"), "{result}");
    }

    #[test]
    fn log_writes_how_steps_end_with_a_failure_as_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "apply").unwrap();
        let join = Step::new(step::Kind::Join, Some("cloud-b"));

        log.write(&Event::Finished {
            step: Step::new(step::Kind::Deploy, Some("cloud-a")),
            outcome: Outcome::Ok(None),
            duration: Duration::from_secs(3),
        });
        log.write(&Event::Finished {
            step: join,
            outcome: Outcome::Failed(Arc::new(Error::NotOnTailnet("cloud-b".to_owned()))),
            duration: Duration::from_mins(10),
        });

        let out = std::fs::read_to_string(log.path()).unwrap();
        assert!(out.contains("[deploy cloud-a] finished after 3s\n"), "{out}");
        assert!(out.contains("[join cloud-b] failed after 10m00s\n"), "{out}");
        assert!(out.contains("[join cloud-b] senn::not_on_tailnet"), "{out}");
        assert!(out.contains("did not come up on the tailnet"), "{out}");
        assert!(!out.contains('\u{1b}'), "{out}");
    }

    #[test]
    fn prune_keeps_the_newest_with_this_log() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join(".senn/logs");
        std::fs::create_dir_all(&logs).unwrap();
        for i in 0..25 {
            std::fs::write(logs.join(format!("2026-01-01T00-00-{i:02}Z-plan.log")), "").unwrap();
        }

        let log = Log::create(dir.path(), "plan").unwrap();
        assert_eq!(std::fs::read_dir(&logs).unwrap().count(), 26, "create does not prune");

        log.prune(20).unwrap();

        let count = std::fs::read_dir(&logs).unwrap().count();
        assert_eq!(count, 20);
        assert!(log.path().exists());
        assert!(!logs.join("2026-01-01T00-00-00Z-plan.log").exists());
    }

    #[test]
    fn two_runs_in_the_same_second_get_two_logs() {
        let dir = tempfile::tempdir().unwrap();

        let first = Log::create(dir.path(), "plan").unwrap();
        std::thread::sleep(Duration::from_millis(2));
        let second = Log::create(dir.path(), "plan").unwrap();

        assert_ne!(first.path(), second.path());
    }

    #[test]
    fn prune_keeps_as_many_as_asked() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join(".senn/logs");
        std::fs::create_dir_all(&logs).unwrap();
        for i in 0..5 {
            std::fs::write(logs.join(format!("2026-01-01T00-00-{i:02}Z-plan.log")), "").unwrap();
        }
        let log = Log::create(dir.path(), "plan").unwrap();

        log.prune(2).unwrap();

        assert_eq!(std::fs::read_dir(&logs).unwrap().count(), 2);
        assert!(log.path().exists());
        assert!(logs.join("2026-01-01T00-00-04Z-plan.log").exists());
    }
}
