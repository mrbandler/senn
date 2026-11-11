//! The receiver of the events of a run.

use super::Event;

/// Receives the events of a run, in order. The CLI renders and logs them.
pub trait Sink {
    /// Handles one event.
    fn handle(&self, event: &Event);
}
