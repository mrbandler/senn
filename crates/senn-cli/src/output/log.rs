//! The log file of a run.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use senn::event::{Event, Stream};

use crate::output::elapsed::Elapsed;

/// The log of one run: every event with a time, in `.senn/logs/<time>-<command>.log`.
pub struct Log {
    file: File,

    path: PathBuf,
}

impl Log {
    /// Creates the log for `command` in the herd at `herd` (mode 0600).
    ///
    /// # Errors
    ///
    /// Any I/O error while creating the directory or the file.
    pub fn create(herd: &Path, command: &str) -> std::io::Result<Self> {
        let dir = herd.join(".senn").join("logs");
        std::fs::create_dir_all(&dir)?;
        let stamp = format!("{:.0}", jiff::Timestamp::now()).replace(':', "-");
        let path = dir.join(format!("{stamp}-{command}.log"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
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
            Event::Line { step, stream, text } => {
                let stream = match stream {
                    Stream::Stdout => "stdout",
                    Stream::Stderr => "stderr",
                };
                format!("[{}] {stream}: {text}", step.label())
            },
            Event::Finished { step, result, duration } => {
                format!("[{}] finished after {}: {result:?}", step.label(), Elapsed(*duration))
            },
            Event::Plan(summary) => {
                let mut lines = vec![format!("[plan] {}", summary.counts())];
                lines.extend(summary.changes.iter().map(|c| format!("[plan]   {c}")));
                lines.extend(summary.text.lines().map(|l| format!("[plan] tofu: {l}")));
                lines.join(&format!("\n{time} "))
            },
            other => format!("{other:?}"),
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

    use senn::event::{Step, step};
    use senn::tools::tofu::plan;

    use super::*;

    #[test]
    fn log_is_private_and_holds_every_line_with_its_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "apply").unwrap();
        let step = Step::new(step::Kind::Plan, None);

        log.write(&Event::Started(step.clone()));
        log.write(&Event::Line {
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
    fn log_writes_the_plan_as_lines() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = Log::create(dir.path(), "plan").unwrap();
        let json = include_str!("../../../senn/tests/data/plan.json");
        let text = include_str!("../../../senn/tests/data/plan.txt");

        log.write(&Event::Plan(plan::Summary::parse(json, text).unwrap()));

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
