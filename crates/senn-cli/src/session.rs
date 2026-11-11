//! One run of `senn`: its log, its output and its Ctrl-C handling.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::Poll;

use miette::IntoDiagnostic;
use senn::Herd;
use senn::executor::System;
use tracing_subscriber::EnvFilter;

use crate::commands::Command;
use crate::output::Renderer;
use crate::output::log::Log;
use crate::output::plain::Plain;
use crate::output::reporter::Reporter;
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
        let log = Log::create(&path, C::NAME).into_diagnostic()?;
        tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::from_default_env())
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(log.file().into_diagnostic()?))
            .init();
        println!(
            "senn {} · herd {} · log {}",
            C::NAME,
            path.display(),
            log.path().display()
        );
        let reporter = Reporter::new(Self::renderer(plain, command.diff(), &log), log);

        Ok(Self { path, reporter })
    }

    /// Live sections on a terminal, plain lines everywhere else.
    fn renderer(plain: bool, diff: bool, log: &Log) -> Box<dyn Renderer> {
        if plain || !std::io::stdout().is_terminal() {
            Box::new(Plain::new(std::io::stdout(), diff))
        } else {
            Box::new(Tty::new(log.path().to_owned(), diff))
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

    /// Runs `f` with the live output paused.
    pub fn suspend(&self, f: &mut dyn FnMut()) {
        self.reporter.suspend(f);
    }

    /// Waits for `read`, a prompt's answer, from sync code.
    ///
    /// Nothing runs while a prompt is open, so Ctrl-C exits at once. The run waits here in a
    /// sync closure, which can't see the Ctrl-C of [`Session::watch`], so this watches for it
    /// itself.
    pub fn prompt<T>(read: impl Future<Output = T>) -> T {
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                tokio::select! {
                    answer = read => answer,
                    _ = tokio::signal::ctrl_c() => {
                        eprintln!("\n{INTERRUPTED}");
                        std::process::exit(INTERRUPTED_CODE);
                    },
                }
            })
        })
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
        self.suspend(&mut || eprintln!("{INTERRUPTED}"));
        std::process::exit(INTERRUPTED_CODE);
    }

    /// After a first Ctrl-C: tofu got it too and stops on its own. Dropping `work` would close
    /// its output pipes, and its next write would end it by SIGPIPE before it saves its state.
    /// So `work` runs on until tofu is done, or until a second Ctrl-C.
    async fn wait_for_guarded<F: Future>(&self, mut work: Pin<&mut F>, executor: &System<'_, Reporter>) {
        self.suspend(&mut || eprintln!("{WAITING}"));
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
