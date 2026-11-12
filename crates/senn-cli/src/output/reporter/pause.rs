//! A pause of the live output that ends when it drops.

use crate::output::reporter::Reporter;

/// Keeps the live output of a [`Reporter`] paused while it lives, also across an `await`.
#[must_use = "the live output shows again when the pause drops"]
pub struct Pause<'a> {
    /// The reporter whose output is paused.
    reporter: &'a Reporter,
}

impl<'a> Pause<'a> {
    /// Pauses the live output of `reporter`.
    pub fn new(reporter: &'a Reporter) -> Self {
        reporter.renderer.borrow().pause();

        Self { reporter }
    }
}

impl Drop for Pause<'_> {
    /// Shows the live output again.
    fn drop(&mut self) {
        self.reporter.renderer.borrow().resume();
    }
}
