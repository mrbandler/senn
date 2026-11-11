//! The real [`Executor`]: runs processes and reports their output.

use std::cell::Cell;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Child;

use crate::error::{Error, Result};
use crate::event::{Event, Sink, Step, Stream};
use crate::executor::{Command, Executor, Output};

/// How long a tool may stay quiet in the middle of a line before the partial line is reported,
/// so prompts without a newline (passphrase, host key) show up.
const PARTIAL_LINE_DELAY: Duration = Duration::from_millis(200);

/// Runs real processes and reports their output line by line to a [`Sink`].
pub struct System<'a, S: Sink> {
    /// Receives the output lines of every process.
    sink: &'a S,

    /// The running [`Command::keep_on_drop`] programs.
    guarded: Cell<usize>,
}

/// Holds one count of [`System::guarded`] while a [`Command::keep_on_drop`] program runs.
///
/// It lives in `exec`, so the count goes down on every way out, a drop included.
struct Guard<'a> {
    /// The counter to take one from on drop.
    count: &'a Cell<usize>,
}

impl<'a> Guard<'a> {
    /// Adds one to `count`; dropping the guard takes it away again.
    fn new(count: &'a Cell<usize>) -> Self {
        count.set(count.get() + 1);
        Self { count }
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.count.set(self.count.get() - 1);
    }
}

impl<'a, S: Sink> System<'a, S> {
    /// A executor that reports to `sink`.
    #[must_use]
    pub const fn new(sink: &'a S) -> Self {
        Self {
            sink,
            guarded: Cell::new(0),
        }
    }

    /// How many [`Command::keep_on_drop`] programs run right now, with their output still read.
    ///
    /// A dropped run no longer counts, even if its program goes on.
    #[must_use]
    pub const fn guarded(&self) -> usize {
        self.guarded.get()
    }

    /// Starts `command` with piped output.
    fn spawn(command: &Command) -> Result<Child> {
        let mut process = tokio::process::Command::new(&command.program);
        process
            .args(&command.args)
            .envs(command.env.iter().map(|(k, v)| (k, v)))
            // Ending a run (Ctrl-C) ends its tools too, unless one must stop on its own.
            .kill_on_drop(!command.keep_on_drop)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &command.cwd {
            process.current_dir(dir);
        }
        // Without input, stdin stays the terminal, so a tool can still prompt.
        process.stdin(if command.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::inherit()
        });

        process.spawn().map_err(|source| Error::Spawn {
            program: command.program.clone(),
            source,
        })
    }

    /// Writes the input of `command` to `child`, then closes the pipe, so the program sees end of
    /// input.
    // ponytail: stdin is written in full before stdout is read; fine for small inputs
    // (requests, secrets), a concurrent writer if a large input ever meets a chatty program.
    async fn feed(child: &mut Child, command: &Command) -> Result<()> {
        if let (Some(input), Some(mut pipe)) = (&command.stdin, child.stdin.take()) {
            pipe.write_all(input.as_bytes()).await?;
        }

        Ok(())
    }

    /// Reads both output streams of `child` to their end and returns what stdout captured.
    async fn drain(&self, child: &mut Child, command: &Command, step: &Step) -> Result<String> {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Protocol("no stdout pipe".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Protocol("no stderr pipe".to_owned()))?;
        let (captured, _) = tokio::try_join!(
            self.read(stdout, step, Stream::Stdout, command.capture),
            self.read(stderr, step, Stream::Stderr, false),
        )?;

        Ok(captured)
    }

    /// Reports `bytes` as one line of `step`, without its line ending.
    fn line(&self, step: &Step, stream: Stream, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes)
            .trim_end_matches(['\n', '\r'])
            .to_owned();
        self.sink.handle(&Event::Output {
            step: step.clone(),
            stream,
            text,
        });
    }

    /// Reads `pipe` to its end. With `capture`, returns everything it read; otherwise sends
    /// each line as an [`Event::Output`] of `step` and returns an empty string.
    async fn read(&self, pipe: impl AsyncRead + Unpin, step: &Step, stream: Stream, capture: bool) -> Result<String> {
        let mut reader = BufReader::new(pipe);
        if capture {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            return String::from_utf8(bytes)
                .map_err(|_| Error::Protocol("a tool wrote output that is not UTF-8".to_owned()));
        }
        let mut pending = Vec::new();
        loop {
            match tokio::time::timeout(PARTIAL_LINE_DELAY, reader.fill_buf()).await {
                Ok(Ok([])) => break,
                Ok(Ok(chunk)) => {
                    pending.extend_from_slice(chunk);
                    let n = chunk.len();
                    reader.consume(n);
                    while let Some(end) = pending.iter().position(|&b| b == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        self.line(step, stream, &line);
                    }
                },
                Ok(Err(err)) => return Err(err.into()),
                // The tool went quiet in the middle of a line, most likely a prompt.
                Err(_) => {
                    if !pending.is_empty() {
                        self.line(step, stream, &pending);
                        pending.clear();
                    }
                },
            }
        }
        if !pending.is_empty() {
            self.line(step, stream, &pending);
        }

        Ok(String::new())
    }
}

impl<S: Sink> Executor for System<'_, S> {
    async fn exec(&self, command: &Command, step: &Step) -> Result<Output> {
        let mut child = Self::spawn(command)?;
        let _guard = command.keep_on_drop.then(|| Guard::new(&self.guarded));
        Self::feed(&mut child, command).await?;
        let captured = self.drain(&mut child, command, step).await?;
        let status = child.wait().await?;

        Ok(Output {
            code: status.code(),
            stdout: captured,
        })
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;
    use crate::event::recorder::Recorder;
    use crate::event::step;

    fn step() -> Step {
        Step::new(step::Kind::Plan, None)
    }

    fn shell(script: &str) -> Command {
        Command::new("sh").args(["-c", script]).build()
    }

    #[tokio::test]
    async fn run_captures_stdout() {
        let out = System::new(&Recorder::default())
            .run(
                &Command {
                    capture: true,
                    ..shell("echo hello")
                },
                &step(),
            )
            .await
            .unwrap();
        assert_eq!(out, "hello\n");
    }

    #[tokio::test]
    async fn run_feeds_stdin() {
        let out = System::new(&Recorder::default())
            .run(&Command::new("cat").stdin("piped").capture().build(), &step())
            .await
            .unwrap();
        assert_eq!(out, "piped");
    }

    #[tokio::test]
    async fn run_fails_on_nonzero_exit() {
        let err = System::new(&Recorder::default())
            .run(&shell("exit 1"), &step())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Failed { code: Some(1), .. }), "{err:?}");
    }

    #[tokio::test]
    async fn exec_reports_exit_code() {
        let out = System::new(&Recorder::default())
            .exec(&shell("exit 3"), &step())
            .await
            .unwrap();
        assert_eq!(out.code, Some(3));
    }

    #[tokio::test]
    async fn missing_program_is_a_spawn_error() {
        let err = System::new(&Recorder::default())
            .run(&Command::new("senn-test-no-such-program").build(), &step())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Spawn { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn lines_of_both_streams_become_events() {
        let recorder = Recorder::default();

        System::new(&recorder)
            .run(&shell("echo out; echo err >&2"), &step())
            .await
            .unwrap();

        let lines: Vec<_> = recorder
            .events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Output { step, stream, text } => Some((step, stream, text)),
                _ => None,
            })
            .collect();
        assert!(lines.contains(&(step(), Stream::Stdout, "out".to_owned())), "{lines:?}");
        assert!(lines.contains(&(step(), Stream::Stderr, "err".to_owned())), "{lines:?}");
    }

    #[tokio::test]
    async fn captured_stdout_never_becomes_an_event() {
        let recorder = Recorder::default();

        let out = System::new(&recorder)
            .run(
                &Command {
                    capture: true,
                    ..shell("echo s3cret")
                },
                &step(),
            )
            .await
            .unwrap();

        assert_eq!(out, "s3cret\n");
        assert!(
            !recorder
                .events()
                .iter()
                .any(|e| matches!(e, Event::Output { text, .. } if text.contains("s3cret"))),
            "captured stdout leaked into an event"
        );
    }

    fn lines(recorder: &Recorder) -> Vec<String> {
        recorder
            .events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Output { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_prompt_without_newline_is_reported_while_the_tool_waits() {
        let recorder = Recorder::default();
        let system = System::new(&recorder);
        let command = shell("printf 'Continue? '; sleep 1");
        let step = step();

        let (result, seen) = tokio::join!(system.run(&command, &step), async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            lines(&recorder)
        });

        result.unwrap();
        assert_eq!(seen, ["Continue? "]);
    }

    #[tokio::test]
    async fn a_kept_program_counts_while_it_runs() {
        let recorder = Recorder::default();
        let system = System::new(&recorder);
        let command = Command {
            keep_on_drop: true,
            ..shell("sleep 0.5")
        };
        let step = step();

        let (result, during) = tokio::join!(system.exec(&command, &step), async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            system.guarded()
        });

        result.unwrap();
        assert_eq!(during, 1);
        assert_eq!(system.guarded(), 0);
    }

    #[tokio::test]
    async fn a_dropped_run_no_longer_counts() {
        let recorder = Recorder::default();
        let system = System::new(&recorder);
        let command = Command {
            keep_on_drop: true,
            ..shell("sleep 2")
        };
        let step = step();
        let mut run = Box::pin(system.exec(&command, &step));

        let timeout = tokio::time::timeout(Duration::from_millis(200), &mut run).await;
        assert!(timeout.is_err(), "sleep 2 ended early");
        assert_eq!(system.guarded(), 1);
        drop(run);

        assert_eq!(system.guarded(), 0);
    }

    #[tokio::test]
    async fn a_final_line_without_newline_is_one_line() {
        let recorder = Recorder::default();

        System::new(&recorder)
            .run(&shell("printf 'last'"), &step())
            .await
            .unwrap();

        assert_eq!(lines(&recorder), ["last"]);
    }

    #[tokio::test]
    async fn carriage_returns_are_trimmed() {
        let recorder = Recorder::default();

        System::new(&recorder)
            .run(&shell("printf 'a\\r\\n'"), &step())
            .await
            .unwrap();

        assert_eq!(lines(&recorder), ["a"]);
    }
}
