//! A command invocation.

use std::fmt;
use std::path::PathBuf;

use bon::Builder;

/// A command invocation, built with `Command::new(program)`, optional setters and `build()`.
///
/// `env` and `stdin` can carry secrets. [`Debug`] prints only the names of environment
/// variables and hides stdin, so a `Command` is safe to log.
#[derive(Builder, Clone, PartialEq, Eq)]
#[builder(start_fn = new)]
pub struct Command {
    /// The program, a name on `PATH` or a path.
    #[builder(start_fn, into)]
    pub program: String,

    /// The arguments, in order.
    #[builder(default, with = |args: impl IntoIterator<Item = impl Into<String>>| args.into_iter().map(Into::into).collect())]
    pub args: Vec<String>,

    /// Extra environment variables, added to the inherited environment.
    #[builder(default)]
    pub env: Vec<(String, String)>,

    /// Working directory; the current one if `None`.
    #[builder(into)]
    pub cwd: Option<PathBuf>,

    /// Text written to stdin; with `None` the tool gets no input and fails if it asks.
    #[builder(into)]
    pub stdin: Option<String>,

    /// Capture stdout instead of reporting one [`Event::Output`](crate::event::Event::Output) per line.
    #[builder(default, with = || true)]
    pub capture: bool,

    /// Let the program run on when its run is dropped (Ctrl-C), instead of killing it.
    #[builder(default, with = || true)]
    pub keep_on_drop: bool,
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("Command")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &env)
            .field("cwd", &self.cwd)
            .field("stdin", &self.stdin.as_ref().map(|_| "<hidden>"))
            .field("capture", &self.capture)
            .field("keep_on_drop", &self.keep_on_drop)
            .finish()
    }
}

#[cfg(test)]
#[allow(clippy::missing_docs_in_private_items, reason = "test functions need no docs")]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_secrets() {
        let command = Command::new("tofu")
            .env([("TF_VAR_token".to_owned(), "s3cret".to_owned())].to_vec())
            .stdin("s3cret")
            .build();

        let debug = format!("{command:?}");
        assert!(debug.contains("TF_VAR_token"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
    }
}
