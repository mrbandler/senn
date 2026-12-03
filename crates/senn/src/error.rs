//! Error types of `senn`.

use std::sync::Arc;

use miette::Diagnostic;
use thiserror::Error;

/// Errors returned by this crate.
///
/// Each variant is a [`Diagnostic`], so the CLI can render it with a code and a help text.
/// Messages name programs, hosts and secret references, never secret values. New variants
/// can come in any release.
#[derive(Debug, Error, Diagnostic)]
#[non_exhaustive]
pub enum Error {
    /// A program could not be started, usually because it is not on `PATH`.
    #[error("cannot start `{program}`")]
    #[diagnostic(
        code(senn::spawn),
        help("Senn takes its tools from the herd flake; run it inside the herd repository")
    )]
    Spawn {
        /// The program Senn tried to start.
        program: String,

        /// Why it could not be started.
        #[source]
        source: std::io::Error,
    },

    /// A program exited non-zero. Its own error output is already on the terminal.
    #[error(
        "`{program}` failed {}",
        code.map_or_else(|| "(ended by a signal)".to_owned(), |c| format!("with exit code {c}"))
    )]
    #[diagnostic(code(senn::failed), help("the output above shows the cause"))]
    Failed {
        /// The program that failed.
        program: String,

        /// Its exit code, `None` if a signal ended it.
        code: Option<i32>,
    },

    /// A started program has no pipe for one of its output streams.
    #[error("no {0} pipe")]
    #[diagnostic(
        code(senn::missing_pipe),
        help("Senn always pipes the output of its tools; this is a bug in Senn, please report it")
    )]
    MissingPipe(&'static str),

    /// A tool wrote output that Senn reads as text, but it is not UTF-8.
    #[error("a tool wrote output that is not UTF-8")]
    #[diagnostic(
        code(senn::not_utf8),
        help("check the version of the tool in the herd flake; Senn expects its text output")
    )]
    NotUtf8,

    /// The secrets backend gave a response that is not valid. The message names the reference,
    /// never the response, because the response can contain the secret.
    #[error("the secrets backend returned an invalid response for {0}")]
    #[diagnostic(
        code(senn::invalid_secret_response),
        help("check that the backend in senn.herd.secrets speaks the protocol of this Senn version")
    )]
    InvalidSecretResponse(String),

    /// curl ran, but its output has no HTTP status line.
    #[error("curl gave no status for {0}")]
    #[diagnostic(
        code(senn::no_http_status),
        help("check the curl of the herd flake; Senn reads the status from `--write-out`")
    )]
    NoHttpStatus(String),

    /// A value of an HTTP request contains a newline, which a curl config line cannot hold.
    #[error("an HTTP value contains a newline")]
    #[diagnostic(
        code(senn::newline_in_http_value),
        help("remove the line break from the value, for example at the end of the Tailscale OAuth secret")
    )]
    NewlineInHttpValue,

    /// An HTTP API answered with an error status.
    #[error("{url} answered with HTTP {status}")]
    #[diagnostic(code(senn::http))]
    Http {
        /// The URL of the request.
        url: String,

        /// The status code.
        status: u16,
    },

    /// The Tailscale OAuth client may not remove devices or create auth keys.
    #[error("the Tailscale OAuth client may not remove devices or create auth keys")]
    #[diagnostic(
        code(senn::tailnet_scope),
        help(
            "give the OAuth client in senn.herd.tailnet.oauth the scopes devices:core and auth_keys (write), both with the tags of senn.herd.join.tags"
        )
    )]
    TailnetScope,

    /// Senn needs the tailnet OAuth client but the herd has none.
    #[error("`senn apply` needs senn.herd.tailnet.oauth")]
    #[diagnostic(
        code(senn::tailnet_oauth_missing),
        help("set senn.herd.tailnet.oauth to an OAuth client with the scopes devices:core and auth_keys")
    )]
    TailnetOAuthMissing,

    /// Cleaning up after a destroyed host failed, so its device or host key may be left.
    #[error("cannot clean up `{host}`: {cause}")]
    #[diagnostic(code(senn::cleanup_failed))]
    CleanupFailed {
        /// The destroyed host.
        host: String,

        /// Why the cleanup failed.
        cause: Box<Self>,

        /// The help of `cause`, if any, and how to clean up by hand.
        #[help]
        help: String,
    },

    /// The herd has no host with this name.
    #[error("unknown host `{0}`")]
    #[diagnostic(
        code(senn::unknown_host),
        help("hosts are the files in herd/hosts/; the name is the den host name")
    )]
    UnknownHost(String),

    /// The herd path has no `flake.nix`, so it can't be a herd. A flake without Senn passes
    /// this check and fails at the Evaluate step.
    #[error("{} has no flake.nix", .0.display())]
    #[diagnostic(code(senn::no_flake), help("run senn in a herd repository, or pass --herd <path>"))]
    NoFlake(std::path::PathBuf),

    /// A freshly installed host did not show up on the tailnet in time.
    #[error("`{0}` did not come up on the tailnet")]
    #[diagnostic(
        code(senn::not_on_tailnet),
        help(
            "the install finished, but the host never answered over the tailnet; open its provider \
             console and check that it booted and that tailscaled joined"
        )
    )]
    NotOnTailnet(String),

    /// A host doesn't answer over SSH, so Senn can't run a tool on it.
    #[error("`{0}` does not answer over SSH")]
    #[diagnostic(
        code(senn::unreachable),
        help(
            "check that the host runs and that tailscaled joined, or run `senn apply` to install it; \
             during an install, check that the server still runs the rescue system"
        )
    )]
    Unreachable(String),

    /// A host is not on the tailnet and refuses the install key, so Senn can't install it.
    #[error("`{0}` is not reachable over the tailnet and refuses the install key")]
    #[diagnostic(
        code(senn::install_key_refused),
        help(
            "an installed host refuses the install key; check that it runs and that tailscaled joined, \
             or reset it into the rescue system to reinstall it"
        )
    )]
    InstallKeyRefused(String),

    /// A secret name is not safe to use as a file name on a host.
    #[error("invalid secret name `{0}`")]
    #[diagnostic(
        code(senn::invalid_secret_name),
        help("use lowercase letters, digits and dashes, for example `api-token`")
    )]
    InvalidSecretName(String),

    /// The state passphrase is shorter than OpenTofu accepts. The message never holds the
    /// passphrase or its length.
    #[error("the tofu state passphrase is shorter than {min} characters")]
    #[diagnostic(
        code(senn::passphrase_too_short),
        help("set senn.herd.provision.passphrase to a secret with a longer value")
    )]
    PassphraseTooShort {
        /// The fewest characters OpenTofu accepts.
        min: usize,
    },

    /// The operator declined the plan. Nothing was changed.
    #[error("aborted, nothing was changed")]
    #[diagnostic(code(senn::aborted))]
    Aborted,

    /// One or more hosts failed or were skipped. Their steps show why.
    #[error("host(s) failed: {}", .0.join(", "))]
    #[diagnostic(
        code(senn::hosts_failed),
        help("the output above shows each failed step; the log has every line")
    )]
    HostsFailed(Vec<String>),

    /// A step failed with this error. The step's [`crate::event::Event::Finished`] holds the
    /// same error, so it renders as the error itself.
    #[error(transparent)]
    #[diagnostic(transparent)]
    Step(Arc<Self>),

    /// Reading or writing a file or pipe failed.
    #[error(transparent)]
    #[diagnostic(code(senn::io))]
    Io(#[from] std::io::Error),

    /// JSON from Nix or a tool could not be parsed.
    #[error("invalid JSON")]
    #[diagnostic(code(senn::json))]
    Json(#[from] serde_json::Error),
}

impl Error {
    /// [`Error::CleanupFailed`] for `host`: the host is gone from the state, so a later run
    /// won't clean up again and the help says how to do it by hand.
    pub(crate) fn cleanup(host: &str, cause: Self) -> Self {
        let first = cause.help().map(|h| format!("{h}; ")).unwrap_or_default();
        Self::CleanupFailed {
            host: host.to_owned(),
            help: format!(
                "{first}the host is already destroyed, so remove its device in the Tailscale admin \
                 console and run `ssh-keygen -R {host} -f .known_hosts`"
            ),
            cause: Box::new(cause),
        }
    }
}

/// Result type of this crate, with [`enum@Error`] as the default error type.
pub type Result<T, E = Error> = std::result::Result<T, E>;
