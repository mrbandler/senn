//! The error of a failed step, rendered like the error that ends a run.

use std::fmt;

use miette::{MietteHandlerOpts, ReportHandler};
use senn::Error;

/// Renders an error with miette's report handler: its code, message, causes and help.
pub struct Failure<'a> {
    /// The error to render.
    error: &'a Error,

    /// Whether to color the output.
    color: bool,
}

impl<'a> Failure<'a> {
    /// `error` as plain text, without ANSI escapes or links, for pipes, CI and the log.
    pub const fn new(error: &'a Error) -> Self {
        Self { error, color: false }
    }

    /// `error` as the final error of a run prints, with colors where the terminal has them.
    pub const fn colored(error: &'a Error) -> Self {
        Self { error, color: true }
    }
}

impl fmt::Display for Failure<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let options = MietteHandlerOpts::new();
        let options = if self.color {
            options
        } else {
            options.color(false).terminal_links(false)
        };

        options.build().debug(self.error, f)
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    #[test]
    fn plain_shows_code_message_and_help_without_escapes() {
        let error = Error::NotOnTailnet("cloud-b".to_owned());

        let text = Failure::new(&error).to_string();

        assert!(text.contains("senn::not_on_tailnet"), "{text}");
        assert!(text.contains("`cloud-b` did not come up on the tailnet"), "{text}");
        assert!(text.contains("provider"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
    }
}
