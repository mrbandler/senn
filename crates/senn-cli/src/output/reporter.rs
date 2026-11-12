//! The [`Sink`] of the CLI.

pub mod pause;

use std::cell::RefCell;

use senn::event::{Event, Sink};

use crate::output::log::Log;
use crate::output::renderer::Renderer;
use crate::output::reporter::pause::Pause;

/// The [`Sink`] of the CLI: writes every event to the log, then to the renderer.
pub struct Reporter {
    /// Draws the events on the screen.
    renderer: RefCell<Renderer>,

    /// Records the events in the log file.
    log: RefCell<Log>,
}

impl Reporter {
    /// A reporter that shows events with `renderer` and writes them to `log`.
    pub const fn new(renderer: Renderer, log: Log) -> Self {
        Self {
            renderer: RefCell::new(renderer),
            log: RefCell::new(log),
        }
    }

    /// Pauses the live output until the returned [`Pause`] drops.
    pub fn pause(&self) -> Pause<'_> {
        Pause::new(self)
    }

    /// Runs `f` with the live output paused and returns its result.
    pub fn suspend<T>(&self, f: impl FnOnce() -> T) -> T {
        let _pause = self.pause();

        f()
    }

    /// Deletes old logs, so at most `keep` remain.
    ///
    /// # Errors
    ///
    /// The errors of [`Log::prune`].
    pub fn prune(&self, keep: usize) -> std::io::Result<()> {
        self.log.borrow().prune(keep)
    }
}

impl Sink for Reporter {
    fn handle(&self, event: &Event) {
        self.log.borrow_mut().write(event);
        self.renderer.borrow_mut().event(event);
    }
}
