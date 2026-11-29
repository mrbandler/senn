//! The real [`Executor`]: runs processes and reports their output.

use std::cell::Cell;
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};

use crate::error::{Error, Result};
use crate::event::{Event, Sink, Step, Stream};
use crate::executor::{Command, Executor, Output};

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
    /// An executor that reports to `sink`.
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
            .kill_on_drop(!command.keep_on_drop) // Ending a run (Ctrl-C) ends its tools too, unless one must stop on its own.
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(dir) = &command.cwd {
            process.current_dir(dir);
        }

        // Without input, a tool gets none and fails if it asks.
        let stdin = if command.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        };
        process.stdin(stdin);

        process.spawn().map_err(|source| Error::Spawn {
            program: command.program.clone(),
            source,
        })
    }

    /// Writes `input` to `pipe`, then closes the pipe, so the program sees end of input.
    ///
    /// A program that ends before it reads all of its input is not an error here: its exit code
    /// and its output tell what happened.
    async fn feed(pipe: Option<ChildStdin>, input: Option<&str>) -> Result<()> {
        let (Some(mut pipe), Some(input)) = (pipe, input) else {
            return Ok(());
        };

        match pipe.write_all(input.as_bytes()).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Writes the input of `command` to `child`, reads both of its output streams to their end and
    /// returns what stdout captured. All three run at the same time, so a program that writes much
    /// output before it reads its input can't block on a full pipe.
    async fn drain(&self, child: &mut Child, command: &Command, step: &Step) -> Result<String> {
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or(Error::MissingPipe("stdout"))?;
        let stderr = child.stderr.take().ok_or(Error::MissingPipe("stderr"))?;

        let ((), captured, _) = tokio::try_join!(
            Self::feed(stdin, command.stdin.as_deref()),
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
            return String::from_utf8(bytes).map_err(|_| Error::NotUtf8);
        }

        let mut buf = Vec::new();
        while reader.read_until(b'\n', &mut buf).await? > 0 {
            self.line(step, stream, &buf);
            buf.clear();
        }

        Ok(String::new())
    }
}

impl<S: Sink> Executor for System<'_, S> {
    async fn exec(&self, command: &Command, step: &Step) -> Result<Output> {
        let mut child = Self::spawn(command)?;

        let _guard = command.keep_on_drop.then(|| Guard::new(&self.guarded));

        let captured = self.drain(&mut child, command, step).await?;
        let status = child.wait().await?;

        Ok(Output {
            code: status.code(),
            stdout: captured,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::Poll;

    use super::*;
    use crate::event::recorder::Recorder;
    use crate::event::step;

    /// The step the tests run in.
    fn step() -> Step {
        Step::new(step::Kind::Plan, None)
    }

    /// More bytes than a pipe buffer holds (64 KiB on Linux and macOS).
    const INPUT_LARGER_THAN_A_PIPE: usize = 1 << 20;

    /// A command that runs `script` with `sh -c`.
    ///
    /// Returns the command.
    fn shell(script: &str) -> Command {
        Command::new("sh").args(["-c", script]).build()
    }

    #[tokio::test]
    async fn run_captures_stdout() {
        let command = &Command {
            capture: true,
            ..shell("echo hello")
        };

        let result = System::new(&Recorder::default())
            .run(command, &step())
            .await
            .unwrap();
        assert_eq!(result, "hello\n");
    }

    #[tokio::test]
    async fn run_feeds_stdin() {
        let command = &Command::new("cat").stdin("piped").capture().build();

        let result = System::new(&Recorder::default())
            .run(command, &step())
            .await
            .unwrap();
        assert_eq!(result, "piped");
    }

    #[tokio::test]
    async fn a_program_that_ignores_its_input_keeps_its_exit_code() {
        let input = "x".repeat(INPUT_LARGER_THAN_A_PIPE);
        let command = Command {
            stdin: Some(input),
            ..shell("exit 3")
        };

        let result = System::new(&Recorder::default())
            .exec(&command, &step())
            .await
            .unwrap();

        assert_eq!(result.code, Some(3));
    }

    #[tokio::test]
    async fn a_large_input_and_output_do_not_block_each_other() {
        let input = "x".repeat(INPUT_LARGER_THAN_A_PIPE);
        let command = Command::new("cat").stdin(input.clone()).capture().build();

        let result = System::new(&Recorder::default())
            .run(&command, &step())
            .await
            .unwrap();

        assert_eq!(result, input);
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
        let result = System::new(&Recorder::default())
            .exec(&shell("exit 3"), &step())
            .await
            .unwrap();
        assert_eq!(result.code, Some(3));
    }

    #[tokio::test]
    async fn missing_program_is_a_spawn_error() {
        let command = &Command::new("senn-test-no-such-program").build();

        let err = System::new(&Recorder::default())
            .run(command, &step())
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
        let command = &Command {
            capture: true,
            ..shell("echo s3cret")
        };

        let result = System::new(&recorder).run(command, &step()).await.unwrap();

        assert_eq!(result, "s3cret\n");
        assert!(
            !recorder
                .events()
                .iter()
                .any(|e| matches!(e, Event::Output { text, .. } if text.contains("s3cret"))),
            "captured stdout leaked into an event"
        );
    }

    /// The output lines in the events of `recorder`.
    ///
    /// Returns the text of each line, in order.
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

    /// Polls `run` exactly once.
    ///
    /// - `run`: the future to poll.
    ///
    /// Returns whether it is ready after that one poll.
    async fn poll_once<F: Future>(run: &mut Pin<Box<F>>) -> bool {
        std::future::poll_fn(|cx| Poll::Ready(run.as_mut().poll(cx).is_ready())).await
    }

    #[tokio::test]
    async fn a_kept_program_counts_while_it_runs() {
        let recorder = Recorder::default();
        let system = System::new(&recorder);
        let command = Command {
            keep_on_drop: true,
            ..shell("sleep 0.2")
        };
        let step = step();
        let mut run = Box::pin(system.exec(&command, &step));

        // `exec` holds the guard from its first poll on, before the program can end.
        assert!(!poll_once(&mut run).await, "sleep 0.2 ended in the first poll");
        assert_eq!(system.guarded(), 1);

        run.await.unwrap();
        assert_eq!(system.guarded(), 0);
    }

    #[tokio::test]
    async fn a_dropped_run_no_longer_counts() {
        let recorder = Recorder::default();
        let system = System::new(&recorder);
        let command = Command {
            keep_on_drop: true,
            ..shell("sleep 5")
        };
        let step = step();
        let mut run = Box::pin(system.exec(&command, &step));

        assert!(!poll_once(&mut run).await, "sleep 5 ended in the first poll");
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
