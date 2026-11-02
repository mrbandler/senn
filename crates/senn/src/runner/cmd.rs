//! A program invocation.

use std::fmt;
use std::path::PathBuf;

/// A program invocation, built with chained methods.
///
/// `env` and `stdin` can carry secrets. [`Debug`] prints only the names of environment
/// variables and hides stdin, so a `Cmd` is safe to log.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    /// The program, a name on `PATH` or a path.
    pub program: String,

    /// The arguments, in order.
    pub args: Vec<String>,

    /// Extra environment variables, added to the inherited environment.
    pub env: Vec<(String, String)>,

    /// Working directory; the current one if `None`.
    pub cwd: Option<PathBuf>,

    /// Text written to stdin; stdin is inherited if `None`.
    pub stdin: Option<String>,

    /// Capture stdout instead of passing it through to the terminal.
    pub capture: bool,

    /// Let the program run on when its run is dropped (Ctrl-C), instead of killing it.
    pub keep_on_drop: bool,
}

impl Cmd {
    /// Starts an invocation of `program` without arguments.
    #[must_use]
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            ..Self::default()
        }
    }

    /// Appends one argument.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Appends several arguments.
    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Sets an environment variable for the program.
    #[must_use]
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Sets the working directory.
    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// Writes `input` to stdin, then closes it.
    #[must_use]
    pub fn stdin(mut self, input: impl Into<String>) -> Self {
        self.stdin = Some(input.into());
        self
    }

    /// Captures stdout instead of passing it through to the terminal.
    #[must_use]
    pub const fn capture(mut self) -> Self {
        self.capture = true;
        self
    }

    /// Lets the program run on when its run is dropped, for a program that must stop on its
    /// own: the terminal's SIGINT reaches it too, and killing it could lose state.
    #[must_use]
    pub const fn keep_on_drop(mut self) -> Self {
        self.keep_on_drop = true;
        self
    }
}

impl fmt::Debug for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env: Vec<&str> = self.env.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("Cmd")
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
mod tests {
    use super::*;

    #[test]
    fn debug_hides_secrets() {
        let cmd = Cmd::new("tofu")
            .env("TF_VAR_token", "s3cret")
            .stdin("s3cret");
        let debug = format!("{cmd:?}");
        assert!(debug.contains("TF_VAR_token"), "{debug}");
        assert!(!debug.contains("s3cret"), "{debug}");
    }
}
