//! Turns the events of a run into output and a log file.

pub mod elapsed;
pub mod failure;
pub mod log;
pub mod plain;
pub mod reporter;
pub mod tail;
pub mod tty;

use senn::event::Event;

/// Shows the events of a run. [`plain::Plain`] and [`tty::Tty`] implement it.
pub trait Renderer {
    /// Shows one event.
    fn event(&mut self, event: &Event);

    /// Runs `f` with the live output paused, for example to ask a question.
    fn suspend(&mut self, f: &mut dyn FnMut());
}
