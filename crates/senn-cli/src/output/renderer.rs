//! The output of a run on the screen: plain lines or live sections.

use std::io::Stdout;

use senn::event::Event;

use crate::output::plain::Plain;
use crate::output::tty::Tty;

/// Shows the events of a run.
pub enum Renderer {
    /// Plain lines on stdout, for CI logs, pipes and `--plain`.
    Plain(Plain<Stdout>),

    /// Live sections on a terminal.
    Tty(Tty),
}

impl Renderer {
    /// Shows one event.
    pub fn event(&mut self, event: &Event) {
        match self {
            Self::Plain(plain) => plain.event(event),
            Self::Tty(tty) => tty.event(event),
        }
    }

    /// Hides the live output until [`Renderer::resume`], for example while a question waits
    /// for its answer. Plain lines have no live output, so they do not pause.
    pub fn pause(&self) {
        if let Self::Tty(tty) = self {
            tty.pause();
        }
    }

    /// Shows the live output again after [`Renderer::pause`].
    pub fn resume(&self) {
        if let Self::Tty(tty) = self {
            tty.resume();
        }
    }
}
