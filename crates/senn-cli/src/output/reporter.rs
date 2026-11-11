//! The [`Sink`] of the CLI.

use std::cell::RefCell;

use senn::event::{Event, Sink};

use crate::output::Renderer;
use crate::output::log::Log;

/// The [`Sink`] of the CLI: writes every event to the log, then to the renderer.
pub struct Reporter {
    /// Draws the events on the screen.
    renderer: RefCell<Box<dyn Renderer>>,

    /// Records the events in the log file.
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
