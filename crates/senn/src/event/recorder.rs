//! A [`Sink`] that keeps every event, for tests.

use std::cell::RefCell;

use super::{Event, Sink};

/// Keeps every event in order.
#[derive(Debug, Default)]
pub struct Recorder(
    /// The events so far, oldest first.
    RefCell<Vec<Event>>,
);

impl Recorder {
    /// All events so far.
    pub fn events(&self) -> Vec<Event> {
        self.0.borrow().clone()
    }
}

impl Sink for Recorder {
    fn handle(&self, event: &Event) {
        self.0.borrow_mut().push(event.clone());
    }
}
