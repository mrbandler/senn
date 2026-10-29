//! Running external programs.
//!
//! Every tool Senn orchestrates (nix, tofu, nixos-anywhere, deploy-rs, ssh, the secrets
//! backend) runs through a [`Runner`], so tests can replace it with a fake.

use std::cell::Cell;
use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::error::{Error, Result};
use crate::event::{Event, Sink, Step, Stream};

/// A program invocation, built with chained methods.
///
/// `env` and `stdin` can carry secrets. [`Debug`] prints only the names of environment
/// variables and hides stdin, so a `Cmd` is safe to log.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    /// The program, a name on `PATH` or a path.
    pub program: String,

    /// The arguments, in order.
    pub args: Vec<String>,

    /// Extra environment variables, added to the inherited environment.
    pub env: Vec<(String, String)>,

    /// Working directory; the current one if `None`.
    pub cwd: Option<PathBuf>,

    /// Text written to stdin; stdin is inherited if `None`.
    pub stdin: Option<String>,

    /// Capture stdout instead of passing it through to the terminal.
    pub capture: bool,

    /// Let the program run on when its run is dropped (Ctrl-C), instead of killing it.
    pub keep_on_drop: bool,
}

impl Cmd {
    /// Starts an invocation of `program` without arguments.
    #[must_use]
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    /// Appends one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets an environment variable for the program.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Sets the working directory.
    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Writes `input` to stdin, then closes it.
    #[must_use]
    pub fn stdin(mut self, input: impl Into<String>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    /// Captures stdout instead of passing it through to the terminal.
    #[must_use]
    pub const fn capture(mut self) -> Self {
        self.capture = true;
        self
    }

    /// Lets the program run on when its run is dropped, for a program that must stop on its
    /// own: the terminal's SIGINT reaches it too, and killing it could lose state.
    #[must_use]
    pub const fn keep_on_drop(mut self) -> Self {
        self.keep_on_drop = true;
        self
    }
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("Cmd")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &env)
            .field("cwd", &self.cwd)
            .field("stdin", &self.stdin.as_ref().map(|_| "<hidden>"))
            .field("capture", &self.capture)
            .field("keep_on_drop", &self.keep_on_drop)
            .finish()
    }
}

/// The result of a finished program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Exit code, `None` if a signal ended the program.
    pub code: Option<i32>,
    /// Captured stdout, empty unless the command was built with [`Cmd::capture`].
    pub stdout: String,
}

/// Runs programs. [`System`] runs real processes; tests use a fake.
///
/// Every call belongs to a [`Step`], so the output of a tool lands in the right section.
/// [`System`] reports both output streams of a tool as events.
#[allow(
    async_fn_in_trait,
    reason = "all futures run in one task, so callers never need a Send bound"
)]
pub trait Runner {
    /// Runs `cmd` to completion as part of `step`. A non-zero exit is not an error here; see
    /// [`Runner::run`].
    ///
    /// # Errors
    ///
    /// [`Error::Spawn`] if the program cannot start, [`Error::Io`] if stdin or stdout
    /// fails, [`Error::Protocol`] if captured stdout is not UTF-8.
    async fn exec(&self, cmd: &Cmd, step: &Step) -> Result<Output>;

    /// Runs `cmd` and returns its stdout (empty unless captured).
    ///
    /// # Errors
    ///
    /// The errors of [`Runner::exec`], and [`Error::Failed`] if the program exits non-zero.
    async fn run(&self, cmd: &Cmd, step: &Step) -> Result<String> {
        let out = self.exec(cmd, step).await?;
        if out.code == Some(0) {
            Ok(out.stdout)
        } else {
            Err(Error::Failed {
                program: cmd.program.clone(),
                code: out.code,
            })
        }
    }
}

/// How long a tool may stay quiet in the middle of a line before the partial line is reported,
/// so prompts without a newline (passphrase, host key) show up.
const PARTIAL_LINE_DELAY: Duration = Duration::from_millis(200);

/// Runs real processes and reports their output line by line to a [`Sink`].
pub struct System<'a> {
    sink: &'a dyn Sink,

    guarded: Cell<usize>,
}

/// Holds one count of [`System::guarded`] while a [`Cmd::keep_on_drop`] program runs.
///
/// It lives in `exec`, so the count goes down on every way out, a drop included.
struct Guard<'a> {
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

impl<'a> System<'a> {
    /// A runner that reports to `sink`.
    #[must_use]
    pub const fn new(sink: &'a dyn Sink) -> Self {
        Self {
            sink,
            guarded: Cell::new(0),
        }
    }

    /// How many [`Cmd::keep_on_drop`] programs run right now, with their output still read.
    ///
    /// A dropped run no longer counts, even if its program goes on.
    #[must_use]
    pub const fn guarded(&self) -> usize {
        self.guarded.get()
    }

    /// Reports `bytes` as one line of `step`, without its line ending.
    fn line(&self, step: &Step, stream: Stream, bytes: &[u8]) {
        let text = String::from_utf8_lossy(bytes)
            .trim_end_matches(['\n', '\r'])
            .to_owned();
        self.sink.emit(&Event::Line {
            step: step.id,
            stream,
            text,
        });
    }

    /// Reads `pipe` to its end. With `capture`, returns everything it read; otherwise sends
    /// each line as an [`Event::Line`] of `step` and returns an empty string.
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

impl Runner for System<'_> {
    async fn exec(&self, cmd: &Cmd, step: &Step) -> Result<Output> {
        let mut command = tokio::process::Command::new(&cmd.program);
        command
            .args(&cmd.args)
            .envs(cmd.env.iter().map(|(k, v)| (k, v)))
            // Ending a run (Ctrl-C) ends its tools too, unless one must stop on its own.
            .kill_on_drop(!cmd.keep_on_drop)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &cmd.cwd {
            command.current_dir(dir);
        }
        // Without input, stdin stays the terminal, so a tool can still prompt.
        command.stdin(if cmd.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::inherit()
        });

        let mut child = command.spawn().map_err(|source| Error::Spawn {
            program: cmd.program.clone(),
            source,
        })?;
        let _guard = cmd.keep_on_drop.then(|| Guard::new(&self.guarded));
        // ponytail: stdin is written in full before stdout is read; fine for small inputs
        // (requests, secrets), a concurrent writer if a large input ever meets a chatty program.
        if let (Some(input), Some(mut pipe)) = (&cmd.stdin, child.stdin.take()) {
            pipe.write_all(input.as_bytes()).await?;
        } // The pipe is dropped here, so the program sees end of input.

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::Protocol("no stdout pipe".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| Error::Protocol("no stderr pipe".to_owned()))?;
        let (captured, _) = tokio::try_join!(
            self.read(stdout, step, Stream::Stdout, cmd.capture),
            self.read(stderr, step, Stream::Stderr, false),
        )?;
        let status = child.wait().await?;

        Ok(Output {
            code: status.code(),
            stdout: captured,
        })
    }
}

/// Test double for [`Runner`]: records every command and answers with a closure.
#[cfg(test)]
pub mod fake {
    use std::cell::RefCell;

    use super::{Cmd, Output, Runner};
    use crate::error::Result;
    use crate::event::Step;

    type Respond = Box<dyn Fn(&Cmd) -> Option<String>>;

    /// A [`Runner`] that runs nothing.
    pub struct Fake {
        calls: RefCell<Vec<Cmd>>,

        steps: RefCell<Vec<Step>>,

        respond: Respond,
    }

    impl Fake {
        /// `respond` returns `Some(stdout)` for exit code 0, `None` for exit code 1.
        pub fn new(respond: impl Fn(&Cmd) -> Option<String> + 'static) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                steps: RefCell::new(Vec::new()),
                respond: Box::new(respond),
            }
        }

        /// The step of each command so far, in order.
        pub fn steps(&self) -> Vec<Step> {
            self.steps.borrow().clone()
        }

        /// All commands so far, in order.
        pub fn calls(&self) -> Vec<Cmd> {
            self.calls.borrow().clone()
        }

        /// The programs of all commands so far, in order.
        pub fn programs(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|c| c.program.clone())
                .collect()
        }
    }

    #[allow(clippy::unused_async_trait_impl, reason = "a fake answers at once")]
    impl Runner for Fake {
        async fn exec(&self, cmd: &Cmd, step: &Step) -> Result<Output> {
            self.calls.borrow_mut().push(cmd.clone());
            self.steps.borrow_mut().push(step.clone());
            Ok((self.respond)(cmd).map_or_else(
                || Output {
                    code: Some(1),
                    stdout: String::new(),
                },
                |stdout| Output { code: Some(0), stdout },
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::recorder::Recorder;
    use crate::event::{Event, Stage, Step, Stream};

    fn step() -> Step {
        Step::new(5, Stage::Plan, None)
    }

    fn shell(script: &str) -> Cmd {
        Cmd::new("sh").args(["-c", script])
    }

    #[tokio::test]
    async fn run_captures_stdout() {
        let out = System::new(&Recorder::default())
            .run(&shell("echo hello").capture(), &step())
            .await
            .unwrap();
        assert_eq!(out, "hello\n");
    }

    #[tokio::test]
    async fn run_feeds_stdin() {
        let out = System::new(&Recorder::default())
            .run(&Cmd::new("cat").stdin("piped").capture(), &step())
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
            .run(&Cmd::new("senn-test-no-such-program"), &step())
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Spawn { .. }), "{err:?}");
    }

    #[test]
    fn debug_hides_secrets() {
        let cmd = Cmd::new("tofu")
            .env("TF_VAR_token", "s3cret")
            .stdin("s3cret");
        let debug = format!("{cmd:?}");
        assert!(debug.contains("TF_VAR_token"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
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
                Event::Line { step, stream, text } => Some((step, stream, text)),
                _ => None,
            })
            .collect();
        assert!(lines.contains(&(5, Stream::Stdout, "out".to_owned())), "{lines:?}");
        assert!(lines.contains(&(5, Stream::Stderr, "err".to_owned())), "{lines:?}");
    }

    #[tokio::test]
    async fn captured_stdout_never_becomes_an_event() {
        let recorder = Recorder::default();

        let out = System::new(&recorder)
            .run(&shell("echo s3cret").capture(), &step())
            .await
            .unwrap();

        assert_eq!(out, "s3cret\n");
        assert!(
            !recorder
                .events()
                .iter()
                .any(|e| matches!(e, Event::Line { text, .. } if text.contains("s3cret"))),
            "captured stdout leaked into an event"
        );
    }

    fn lines(recorder: &Recorder) -> Vec<String> {
        recorder
            .events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Line { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_prompt_without_newline_is_reported_while_the_tool_waits() {
        let recorder = Recorder::default();
        let system = System::new(&recorder);
        let cmd = shell("printf 'Continue? '; sleep 1");
        let step = step();

        let (result, seen) = tokio::join!(system.run(&cmd, &step), async {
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
        let cmd = shell("sleep 0.5").keep_on_drop();
        let step = step();

        let (result, during) = tokio::join!(system.exec(&cmd, &step), async {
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
        let cmd = shell("sleep 2").keep_on_drop();
        let step = step();
        let mut run = Box::pin(system.exec(&cmd, &step));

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
