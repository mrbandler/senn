//! One run of `senn`: its log, its output and its Ctrl-C handling.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Mutex;
use std::task::Poll;

use miette::IntoDiagnostic;
use senn::executor::System;
use senn::{Herd, Layout};
use tracing_subscriber::EnvFilter;

use crate::commands::Command;
use crate::output::log::Log;
use crate::output::plain::Plain;
use crate::output::renderer::Renderer;
use crate::output::reporter::Reporter;
use crate::output::reporter::pause::Pause;
use crate::output::tty::Tty;

/// What Senn prints when Ctrl-C ends a run, before it exits with [`INTERRUPTED_CODE`].
const INTERRUPTED: &str = "interrupted; deploy-rs rolls back an unconfirmed activation";

/// What Senn prints when Ctrl-C comes while `tofu apply` runs.
const WAITING: &str = "waiting for tofu apply to stop; Ctrl-C again to exit at once";

/// The exit code after Ctrl-C.
const INTERRUPTED_CODE: i32 = 130;

/// The log, the output and the herd path of one run.
pub struct Session {
    /// The canonical path of the herd.
    path: PathBuf,

    /// Receives the events of the run.
    reporter: Reporter,
}

impl Session {
    /// Starts the run of `command` on the herd at `herd`: creates its log, sends `tracing` there
    /// and picks the output. `plain` forces plain lines; `command` gives the name of the run and
    /// says whether to print the complete plan.
    ///
    /// # Errors
    ///
    /// Any I/O error while finding the herd or creating the log.
    pub fn new<C: Command>(herd: &Path, plain: bool, command: &C) -> miette::Result<Self> {
        let path = std::fs::canonicalize(herd).into_diagnostic()?;
        Layout::new(&path).check()?;

        let log = Self::log(&path, C::NAME)?;
        Self::banner(C::NAME, &path, &log);

        let renderer = Self::renderer(plain, command.diff(), &log);
        let reporter = Reporter::new(renderer, log);

        Ok(Self { path, reporter })
    }

    /// Creates the log of the run `name` in the herd at `path` and sends `tracing` there.
    fn log(path: &Path, name: &str) -> miette::Result<Log> {
        let log = Log::create(path, name).into_diagnostic()?;
        let file = log.file().into_diagnostic()?;
        let writer = Mutex::new(file);
        let filter = EnvFilter::from_default_env();

        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(writer)
            .init();

        Ok(log)
    }

    /// Prints the first line of the run `name`: the command, the herd at `path` and the log.
    fn banner(name: &str, path: &Path, log: &Log) {
        println!("senn {name} · herd {} · log {}", path.display(), log.path().display());
    }

    /// Live sections on a terminal, plain lines everywhere else.
    fn renderer(plain: bool, diff: bool, log: &Log) -> Renderer {
        if plain || !std::io::stdout().is_terminal() {
            let stdout = std::io::stdout();
            Renderer::Plain(Plain::new(stdout, diff))
        } else {
            let log = log.path().to_owned();
            Renderer::Tty(Tty::new(log, diff))
        }
    }

    /// Loads the herd, deletes old logs and runs `command` until it ends or Ctrl-C ends it.
    ///
    /// # Errors
    ///
    /// The errors of [`Herd::load`] and of `command`.
    pub async fn run(&self, command: impl Command) -> miette::Result<()> {
        let executor = System::new(&self.reporter);
        let herd = Herd::load(&executor, &self.reporter, &self.path).await?;
        // Logging must never stop a deploy.
        if let Err(err) = self.reporter.prune(herd.manifest().logs.keep) {
            tracing::error!(%err, "could not delete old logs");
        }

        self.watch(command.execute(&herd, self), &executor).await
    }

    /// Runs `f` with the live output paused and returns its result.
    pub fn suspend<T>(&self, f: impl FnOnce() -> T) -> T {
        self.reporter.suspend(f)
    }

    /// Pauses the live output until the returned [`Pause`] drops, for example while a question
    /// waits for its answer. Ctrl-C during the pause ends the run in [`Session::watch`].
    pub fn pause(&self) -> Pause<'_> {
        self.reporter.pause()
    }

    /// Drives `work` to its end, or exits after Ctrl-C.
    async fn watch(
        &self,
        work: impl Future<Output = senn::Result<()>>,
        executor: &System<'_, Reporter>,
    ) -> miette::Result<()> {
        let mut work = Box::pin(work);
        tokio::select! {
            result = &mut work => return Ok(result?),
            _ = tokio::signal::ctrl_c() => {},
        }
        if executor.guarded() > 0 {
            self.wait_for_guarded(work.as_mut(), executor).await;
        }
        // `exit` runs no destructors, so drop `work` first, and with it every child process
        // (`kill_on_drop`).
        drop(work);

        // The terminal echoes `^C` without a newline, so start a fresh line.
        self.suspend(|| eprintln!("\n{INTERRUPTED}"));
        std::process::exit(INTERRUPTED_CODE);
    }

    /// After a first Ctrl-C: tofu got it too and stops on its own. Dropping `work` would close
    /// its output pipes, and its next write would end it by SIGPIPE before it saves its state.
    /// So `work` runs on until tofu is done, or until a second Ctrl-C.
    async fn wait_for_guarded<F: Future>(&self, mut work: Pin<&mut F>, executor: &System<'_, Reporter>) {
        self.suspend(|| eprintln!("{WAITING}"));
        let stopped = std::future::poll_fn(|cx| {
            if work.as_mut().poll(cx).is_ready() || executor.guarded() == 0 {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        });
        tokio::select! {
            () = stopped => {},
            _ = tokio::signal::ctrl_c() => {},
        }
    }
}
